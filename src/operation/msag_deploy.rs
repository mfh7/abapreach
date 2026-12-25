use crate::adt::{MessageClass, parse_message_class};
use crate::app::{Exit, Factories, append_note, end_session, preview_error_attempt};
use crate::backend::{BackendKind, Failure, OperationKind::DeployMsag};
use crate::config::Connection;
use crate::operation::deploy::{
    INTERRUPT_EXIT_CODE, LOCK_ACCEPT, LockInfo, encode_lock_handle, parse_lock, sap_text,
};
use crate::operation::dictionary::PreviewError;
use crate::operation::msag::{check_language, open_language_session, read_message_class, render};
use crate::operation::msag_lookup::lookup;
use crate::operation::msag_plan::{ParsedFile, plan};
use crate::operation::msag_simulate::first_session;
use crate::operation::text::squeeze;
use crate::transport::{Request, SadtTransport};
const CHANGED: &str = "STOP: the message class, its translations or its long texts changed since the first read: nothing was written";
const NOT_YET: &str = "STOP: deploy for message classes is not available yet";
const BEFORE: &str = "CANCELED: interrupted before the lock was taken";
const HELD: &str = "CANCELED: interrupted while the lock was held";
pub fn deploy(
    conn: &Connection,
    factories: &mut dyn Factories,
    backend: Option<BackendKind>,
    name: &str,
    file: &ParsedFile,
    base: Option<&str>,
) -> Exit {
    let cancel = factories.cancel();
    let (exit, pass) = first_session(
        DeployMsag, conn, factories, backend, name, file, base, false,
    );
    let Some(pass) = pass else { return exit };
    let head = exit.stderr;
    let mut report = pass.lines.clone();
    if cancel.is_set() {
        return exit_with(&head, report, BEFORE, INTERRUPT_EXIT_CODE);
    }
    if pass.note.is_some() {
        let stop = if conn.rfc.is_some() {
            "STOP: ADT HTTP keeps no stateful session; deploy needs --backend rfc"
        } else {
            "STOP: ADT HTTP keeps no stateful session; deploy needs an RFC connection, none is configured"
        };
        return exit_with(&head, report, stop, 2);
    }
    let mut b = match open_language_session(pass.backend, &pass.master, conn, factories) {
        Ok(b) => b,
        Err(error) => {
            let e = PreviewError::Failed {
                failure: Failure::from(&error),
                message: error.to_string(),
            };
            let e = preview(e);
            return exit_with(&head, report, &e.stderr, e.code);
        }
    };
    let _scope = cancel.hold_lock();
    let uri = format!("/sap/bc/adt/messageclass/{}", name.to_ascii_lowercase());
    let mut end = match lock(&mut *b, &uri, name) {
        Ok(lock) => {
            let mut check = || -> Result<End, End> {
                if cancel.is_set() {
                    return Err(stop(HELD.to_owned(), INTERRUPT_EXIT_CODE));
                }
                let class = read_class(&mut *b, name).map_err(preview)?;
                check_language(&class, &pass.master, pass.backend).map_err(preview)?;
                let same = render(&class).is_ok_and(|live| live.hash == pass.live_hash)
                    && plan(file, &class).is_ok_and(|live| live == pass.plan);
                if !same {
                    return Err(stop(CHANGED.to_owned(), 2));
                }
                let findings = lookup(
                    &mut *b,
                    name,
                    &file.master_language,
                    &pass.plan,
                    &conn.policies,
                );
                let findings = findings.map_err(|m| preview(PreviewError::Rejected(m)))?;
                if findings != pass.findings {
                    return Err(stop(CHANGED.to_owned(), 2));
                }
                if cancel.is_set() {
                    return Err(stop(HELD.to_owned(), INTERRUPT_EXIT_CODE));
                }
                report.push(format!("live hash {}", pass.live_hash));
                Ok(End {
                    stderr: NOT_YET.to_owned(),
                    code: 2,
                })
            };
            let mut end = check().unwrap_or_else(|e| e);
            if let Err(reason) = unlock(&mut *b, &uri, &lock.handle) {
                let note = format!("UNLOCK FAILED ({reason}); the lock on {name} may remain");
                append_note(&mut end.stderr, Some(note));
                end.code = 1;
            }
            end
        }
        Err(end) => end,
    };
    append_note(&mut end.stderr, end_session(&mut *b));
    exit_with(&head, report, &end.stderr, end.code)
}
struct End {
    stderr: String,
    code: i32,
}
fn stop(stderr: String, code: i32) -> End {
    End { stderr, code }
}
fn preview(error: PreviewError) -> End {
    let a = preview_error_attempt(error);
    stop(a.outcome.stderr, a.outcome.exit)
}
fn read_class(transport: &mut dyn SadtTransport, name: &str) -> Result<MessageClass, PreviewError> {
    let bad = PreviewError::Rejected;
    let xml = String::from_utf8(read_message_class(transport, name)?);
    let xml = xml.map_err(|e| bad(format!("the message class reply is not UTF-8: {e}")))?;
    let class = parse_message_class(&xml).map_err(|m| bad(format!("reply: {}", squeeze(&m))))?;
    if class.name.eq_ignore_ascii_case(name) {
        return Ok(class);
    }
    Err(bad(format!("adtcore:name {:?} is not {name}", class.name)))
}
fn lock(transport: &mut dyn SadtTransport, uri: &str, name: &str) -> Result<LockInfo, End> {
    let mut request = Request::post(format!("{uri}?_action=LOCK&accessMode=MODIFY"), Vec::new());
    request
        .headers
        .insert("Accept".to_owned(), LOCK_ACCEPT.to_owned());
    let response = match transport.request(request) {
        Ok(response) => response,
        Err(error) => {
            let mut text = format!("ERROR: {error}");
            if error.was_sent() {
                let note = format!(
                    "W: the lock request got no reply; a lock on {name} may remain, check SM12"
                );
                text.push_str(&format!("\n{note}"));
            }
            return Err(stop(text, 1));
        }
    };
    if !(200..300).contains(&response.status) {
        let line = match sap_text(&response) {
            Some(text) => format!("REJECTED: lock failed: HTTP {}: {text}", response.status),
            None => format!("REJECTED: lock failed: HTTP {}", response.status),
        };
        return Err(stop(line, 1));
    }
    let body = String::from_utf8_lossy(&response.body);
    parse_lock(&body).map_err(|message| {
        let note = format!("W: the lock on {name} may remain (the lock handle is unknown)");
        stop(
            format!("STOP: unreadable lock response: {message}\n{note}"),
            2,
        )
    })
}
fn unlock(transport: &mut dyn SadtTransport, uri: &str, handle: &str) -> Result<(), String> {
    let path = format!(
        "{uri}?_action=UNLOCK&lockHandle={}",
        encode_lock_handle(handle)
    );
    let request = Request::post(path, Vec::new());
    match transport.request(request) {
        Ok(response) if (200..300).contains(&response.status) => Ok(()),
        Ok(response) => Err(format!("HTTP {}", response.status)),
        Err(error) => Err(error.to_string()),
    }
}
fn exit_with(head: &str, stdout: Vec<String>, stderr: &str, code: i32) -> Exit {
    let stderr = format!("{head}\n{stderr}").trim_matches('\n').to_owned();
    Exit {
        code,
        stdout: stdout.join("\n"),
        stderr,
    }
}
