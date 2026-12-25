use crate::adt::{MessageClass, parse_message_class};
use crate::app::{Exit, Factories, append_note, end_session, preview_error_attempt};
use crate::backend::{BackendKind, Failure, OperationKind::DeployMsag};
use crate::config::Connection;
use crate::object::check_request;
use crate::operation::deploy::{
    INTERRUPT_EXIT_CODE, LOCK_ACCEPT, LockInfo, NO_REQUEST, encode_lock_handle, parse_lock,
    sap_text,
};
use crate::operation::dictionary::PreviewError;
use crate::operation::msag::{check_language, open_language_session, read_message_class, render};
use crate::operation::msag_lookup::{Findings, long_text_rows, lookup};
use crate::operation::msag_plan::{ParsedFile, Plan, plan};
use crate::operation::msag_put::put_body;
use crate::operation::msag_simulate::{Pass, first_session};
use crate::operation::text::squeeze;
use crate::operation::transport_request::check_open_request;
use crate::transport::{Request, Response, SadtTransport, TransportError};
use std::collections::{BTreeMap, BTreeSet};
const CHANGED: &str = "STOP: the message class, its translations or its long texts changed since the first read: nothing was written";
const BEFORE: &str = "CANCELED: interrupted before the lock was taken";
const HELD: &str = "CANCELED: interrupted while the lock was held";
pub fn deploy(
    conn: &Connection,
    factories: &mut dyn Factories,
    backend: Option<BackendKind>,
    name: &str,
    file: &ParsedFile,
    base: Option<&str>,
    tr: Option<&str>,
) -> Exit {
    if let Some(tr) = tr
        && let Err(reason) = check_request(tr)
    {
        return Exit {
            code: 2,
            stdout: String::new(),
            stderr: format!("STOP: {reason}"),
        };
    }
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
        return exit_with(&head, report, no_stateful_session(conn), 2);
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
    if cancel.is_set() {
        let note = end_session(&mut *b);
        let mut end = stop(BEFORE.to_owned(), INTERRUPT_EXIT_CODE);
        append_note(&mut end.stderr, note);

        return exit_with(&head, report, &end.stderr, end.code);
    }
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
                let chosen = choose_request(&lock, tr)?;
                let mut close_note = None;
                if let Some(request) = chosen.as_deref() {
                    close_note = check_request_in_session(
                        pass.backend,
                        &pass.master,
                        conn,
                        factories,
                        request,
                    )?;
                }
                if cancel.is_set() {
                    let mut end = stop(HELD.to_owned(), INTERRUPT_EXIT_CODE);
                    append_note(&mut end.stderr, close_note);

                    return Err(end);
                }
                let body = match put_body(&class, &pass.plan, &findings.changed_without_t100u) {
                    Ok(body) => body,
                    Err(reason) => {
                        let mut end = stop(format!("STOP: {reason}"), 2);
                        append_note(&mut end.stderr, close_note);

                        return Err(end);
                    }
                };
                if b.stateful_supported() == Some(false) {
                    let mut end = stop(no_stateful_session(conn).to_owned(), 2);
                    append_note(&mut end.stderr, close_note);

                    return Err(end);
                }
                let mut put_uri = format!("{uri}?lockHandle={}", encode_lock_handle(&lock.handle));
                let transport_line = chosen.as_ref().map(|request| {
                    if lock.corrnr.is_empty() {
                        format!("transport request {request} (object added)")
                    } else {
                        format!("transport request {request}")
                    }
                });
                if let Some(request) = chosen.as_deref() {
                    put_uri.push_str(&format!("&corrNr={request}"));
                }
                let mut put = Request::put(put_uri, body.into_bytes());
                put.headers.insert(
                    "Content-Type".to_owned(),
                    "application/vnd.sap.adt.mc.messageclass+xml".to_owned(),
                );
                put.headers.insert("Accept".to_owned(), "*/*".to_owned());
                let written =
                    match send_and_read_back(&mut *b, conn, factories, name, file, &pass, put) {
                        Ok(written) => written,
                        Err(error) => {
                            let mut end = stop(format!("ERROR: {error}"), 1);
                            append_note(&mut end.stderr, close_note);

                            return Err(end);
                        }
                    };
                if let Some(line) = transport_line {
                    report.push(line);
                }
                let proof = match &written.back {
                    Ok(back) => Some(prove_after_put(
                        &class,
                        &back.class,
                        &pass.plan,
                        name,
                        pass.backend,
                        &pass.master,
                        conn,
                        factories,
                        &findings.long_text_rows,
                    )),
                    Err(_) => None,
                };
                let code = result_lines(
                    &mut report,
                    written.sent.as_ref(),
                    &written.back,
                    &pass.live_hash,
                    proof.as_ref(),
                );
                let mut end = stop(String::new(), code);
                append_note(&mut end.stderr, close_note);
                append_note(&mut end.stderr, written.extra_note);
                append_note(&mut end.stderr, proof.and_then(|p| p.note));
                Ok(end)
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
fn no_stateful_session(conn: &Connection) -> &'static str {
    if conn.rfc.is_some() {
        "STOP: ADT HTTP keeps no stateful session; deploy needs --backend rfc"
    } else {
        "STOP: ADT HTTP keeps no stateful session; deploy needs an RFC connection, none is configured"
    }
}
fn preview_reason(error: PreviewError) -> String {
    match error {
        PreviewError::Refused(message) | PreviewError::Rejected(message) => message,
        PreviewError::Failed { message, .. } => message,
    }
}
struct Back {
    class: MessageClass,
    plan: Plan,
    hash: String,
}

struct Written {
    sent: Option<Response>,
    back: Result<Back, String>,
    extra_note: Option<String>,
}
fn send_and_read_back(
    transport: &mut dyn SadtTransport,
    conn: &Connection,
    factories: &mut dyn Factories,
    name: &str,
    file: &ParsedFile,
    pass: &Pass,
    put: Request,
) -> Result<Written, TransportError> {
    let sent = match transport.request(put) {
        Ok(response) => Some(response),
        Err(error) if error.was_sent() => None,
        Err(error) => return Err(error),
    };
    let mut extra_note = None;
    let back = match &sent {
        Some(_) => read_back(transport, name, file, pass.backend, &pass.master),
        None => match open_language_session(pass.backend, &pass.master, conn, factories) {
            Ok(mut c) => {
                let back = read_back(&mut *c, name, file, pass.backend, &pass.master);
                extra_note = end_session(&mut *c);

                back
            }
            Err(error) => Err(error.to_string()),
        },
    };

    Ok(Written {
        sent,
        back,
        extra_note,
    })
}
struct Proof {
    flags: Vec<String>,
    long_texts: Vec<String>,
    warning: Option<String>,
    note: Option<String>,
}

const PARTIAL_HEADER: &str = "PARTIAL: the message class still differs from the file after the PUT as listed below (flag and long text lines: before -> after); check with read before retrying";

fn refused_put_line(sent: Option<&Response>) -> Option<String> {
    let response = sent?;
    if (200..300).contains(&response.status) {
        return None;
    }
    Some(match sap_text(response) {
        Some(text) => format!("PUT failed: HTTP {}: {text}", response.status),
        None => format!("PUT failed: HTTP {}", response.status),
    })
}

fn result_lines(
    report: &mut Vec<String>,
    sent: Option<&Response>,
    back: &Result<Back, String>,
    live_hash: &str,
    proof: Option<&Proof>,
) -> i32 {
    match back {
        Err(reason) => {
            report.push(format!(
                "PARTIAL: outcome unknown, the message class cannot be read back ({reason}); check with read before retrying"
            ));
            if let Some(line) = refused_put_line(sent) {
                report.push(line);
            }
            1
        }
        Ok(back) => {
            let proof = proof.expect("a readable read back has its proof");
            let differs = !proof.flags.is_empty() || !proof.long_texts.is_empty();
            let ok = sent.is_some_and(|response| (200..300).contains(&response.status));
            let mut lines = Vec::new();
            let code = if back.plan == Plan::default() && !differs {
                lines.push(if ok {
                    "ACTIVE".to_owned()
                } else {
                    "ACTIVE (reconciled): the message class equals the file; check with read before retrying".to_owned()
                });
                lines.push(format!("hash {}", back.hash));
                i32::from(!ok)
            } else if back.plan != Plan::default() && back.hash == live_hash && !differs {
                lines.push(match refused_put_line(sent) {
                    Some(line) => format!("REJECTED: {line}"),
                    None => "REJECTED: the message class is unchanged after the PUT; check with read before retrying".to_owned(),
                });
                1
            } else {
                lines.push(PARTIAL_HEADER.to_owned());
                if let Some(line) = refused_put_line(sent) {
                    lines.push(line);
                }
                if back.plan != Plan::default() {
                    lines.extend(
                        crate::operation::msag_report::report(&back.plan, &Findings::default())
                            .lines,
                    );
                }
                lines.extend(proof.flags.iter().cloned());
                lines.extend(proof.long_texts.iter().cloned());
                1
            };
            if let Some(warning) = &proof.warning {
                lines.push(warning.clone());
                report.extend(lines);
                return 1;
            }
            report.extend(lines);
            code
        }
    }
}
#[allow(clippy::too_many_arguments)]
fn prove_after_put(
    locked: &MessageClass,
    back: &MessageClass,
    plan: &Plan,
    name: &str,
    backend: BackendKind,
    master: &str,
    conn: &Connection,
    factories: &mut dyn Factories,
    before: &BTreeMap<String, BTreeSet<(String, String)>>,
) -> Proof {
    let flags = flag_differences(locked, back, plan);
    let mut proof = Proof {
        flags,
        long_texts: Vec::new(),
        warning: None,
        note: None,
    };
    if plan.added.is_empty() && plan.changed.is_empty() && plan.deleted.is_empty() {
        return proof;
    }
    let after = match open_language_session(backend, master, conn, factories) {
        Ok(mut c) => {
            let rows = long_text_rows(&mut *c, name, plan, &conn.policies);
            proof.note = end_session(&mut *c);
            rows
        }
        Err(error) => Err(error.to_string()),
    };
    match after {
        Ok(after) => proof.long_texts = long_text_differences(plan, back, before, &after),
        Err(reason) => proof.warning = Some(format!("W: long texts not checked ({reason})")),
    }
    proof
}
fn flag_text(flag: Option<&str>) -> String {
    match flag {
        Some(value) => format!("\"{value}\""),
        None => "none".to_owned(),
    }
}
fn flag_differences(locked: &MessageClass, back: &MessageClass, plan: &Plan) -> Vec<String> {
    let back_by_number: BTreeMap<&str, &crate::adt::MessageClassMessage> = back
        .messages
        .iter()
        .map(|message| (message.number.as_str(), message))
        .collect();
    let added: BTreeSet<&str> = plan
        .added
        .iter()
        .map(|(number, _)| number.as_str())
        .collect();
    let numbers: BTreeSet<&str> = locked
        .messages
        .iter()
        .map(|message| message.number.as_str())
        .filter(|number| back_by_number.contains_key(number))
        .chain(
            added
                .iter()
                .copied()
                .filter(|number| back_by_number.contains_key(number)),
        )
        .collect();
    let mut lines = Vec::new();
    for number in numbers {
        let before = locked.messages.iter().find(|m| m.number == number);
        let after = back_by_number[number];
        let before_flag = before.and_then(|m| m.self_explainatory.as_deref());
        let after_flag = after.self_explainatory.as_deref();
        let differs = if added.contains(number) {
            after_flag != Some("false")
        } else {
            before_flag != after_flag
        };
        if differs {
            lines.push(format!(
                "flag {number}: selfexplainatory {} -> {}",
                flag_text(before_flag),
                flag_text(after_flag)
            ));
        }
    }
    lines
}
fn clean_rows(rows: Option<&BTreeSet<(String, String)>>) -> BTreeSet<(String, String)> {
    rows.map(|rows| {
        rows.iter()
            .filter(|(_, state)| !state.eq_ignore_ascii_case("N"))
            .cloned()
            .collect()
    })
    .unwrap_or_default()
}
fn rows_text(rows: &BTreeSet<(String, String)>) -> String {
    if rows.is_empty() {
        return "none".to_owned();
    }
    rows.iter()
        .map(|(language, state)| format!("{language} {state}"))
        .collect::<Vec<_>>()
        .join(", ")
}
fn long_text_differences(
    plan: &Plan,
    back: &MessageClass,
    before: &BTreeMap<String, BTreeSet<(String, String)>>,
    after: &BTreeMap<String, BTreeSet<(String, String)>>,
) -> Vec<String> {
    let deleted: BTreeSet<&str> = plan
        .deleted
        .iter()
        .map(|(number, _)| number.as_str())
        .collect();
    let added: BTreeSet<&str> = plan
        .added
        .iter()
        .map(|(number, _)| number.as_str())
        .collect();
    let present: BTreeSet<&str> = back
        .messages
        .iter()
        .map(|message| message.number.as_str())
        .collect();
    let numbers: BTreeSet<String> = plan
        .added
        .iter()
        .map(|(number, _)| number.clone())
        .chain(plan.changed.iter().map(|(number, ..)| number.clone()))
        .chain(plan.deleted.iter().map(|(number, _)| number.clone()))
        .collect();
    let mut lines = Vec::new();
    for number in numbers {
        let gone = deleted.contains(number.as_str()) && !present.contains(number.as_str());
        let there = added.contains(number.as_str()) && present.contains(number.as_str());
        if gone || there {
            continue;
        }
        let before = clean_rows(before.get(&number));
        let after = clean_rows(after.get(&number));
        if before != after {
            lines.push(format!(
                "long text {number}: {} -> {}",
                rows_text(&before),
                rows_text(&after)
            ));
        }
    }
    lines
}
fn read_back(
    transport: &mut dyn SadtTransport,
    name: &str,
    file: &ParsedFile,
    backend: BackendKind,
    master: &str,
) -> Result<Back, String> {
    let class = read_class(transport, name).map_err(preview_reason)?;
    check_language(&class, master, backend).map_err(preview_reason)?;
    let back = plan(file, &class)?;
    let hash = render(&class)?;

    Ok(Back {
        class,
        plan: back,
        hash: hash.hash,
    })
}
fn choose_request(lock: &LockInfo, tr: Option<&str>) -> Result<Option<String>, End> {
    let corrnr = lock.corrnr.as_str();

    match (lock.is_local, tr) {
        (true, Some(_)) => Err(stop(
            "STOP: --tr is not allowed for a local ($TMP) object".to_owned(),
            2,
        )),
        (true, None) => Ok(None),
        (false, None) if corrnr.is_empty() => Err(stop(format!("STOP: {NO_REQUEST}"), 2)),
        (false, Some(tr)) if corrnr.is_empty() => Ok(Some(tr.to_ascii_uppercase())),
        (false, Some(tr)) if !tr.eq_ignore_ascii_case(corrnr) => Err(stop(
            format!("STOP: --tr {tr} does not match the transport request {corrnr} of the lock"),
            2,
        )),
        (false, _) => {
            check_request(corrnr).map_err(|_| {
                stop(
                    format!("STOP: the lock returned an invalid transport request {corrnr}"),
                    2,
                )
            })?;

            Ok(Some(corrnr.to_owned()))
        }
    }
}

fn check_request_in_session(
    backend: BackendKind,
    master: &str,
    conn: &Connection,
    factories: &mut dyn Factories,
    request: &str,
) -> Result<Option<String>, End> {
    let mut c = match open_language_session(backend, master, conn, factories) {
        Ok(c) => c,
        Err(error) => {
            let e = PreviewError::Failed {
                failure: Failure::from(&error),
                message: error.to_string(),
            };

            return Err(preview(e));
        }
    };
    let checked = check_open_request(&mut *c, request, &conn.user);
    let note = end_session(&mut *c);

    match checked {
        Ok(()) => Ok(note),
        Err(reason) => {
            let mut end = stop(format!("STOP: {reason}"), 2);
            append_note(&mut end.stderr, note);

            Err(end)
        }
    }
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
