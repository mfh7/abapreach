use crate::adt::{MessageClass, parse_message_class};
use crate::app::{Exit, Factories, append_note, end_session, preview_error_attempt};
use crate::backend::{BackendKind, Failure, OperationKind::DeployMsag};
use crate::config::Connection;
use crate::domain::Origin;
use crate::object::check_request;
use crate::operation::deploy::{
    INTERRUPT_EXIT_CODE, LOCK_ACCEPT, LockInfo, NO_REQUEST, encode_lock_handle, parse_lock,
    sap_text,
};
use crate::operation::dictionary::PreviewError;
use crate::operation::msag::{check_language, open_language_session, read_message_class, render};
use crate::operation::msag_evidence::{self, Evidence};
use crate::operation::msag_lookup::{Findings, long_text_rows, lookup};
use crate::operation::msag_plan::{ParsedFile, Plan, plan};
use crate::operation::msag_put::put_body;
use crate::operation::msag_route::{ClassState, Outcome, retired_line, runner_line, stopped_lines};
use crate::operation::msag_runner::{self, MsagWrite};
use crate::operation::msag_simulate::{Pass, first_session, runner_numbers};
use crate::operation::read_table::CLI_MAX_ROWS;
use crate::operation::run_runner::unix_now;
use crate::operation::runner_reconcile::{Clock, SystemClock};
use crate::operation::text::squeeze;
use crate::operation::transport_check::{CheckError, in_list, request_rows, statement, values};
use crate::operation::transport_request::check_open_request;
use crate::policy::Policies;
use crate::transport::{Request, Response, SadtTransport, TransportError};
use std::collections::{BTreeMap, BTreeSet};
const CHANGED: &str = "STOP: the message class, its translations or its long texts changed since the first read: nothing was written";
pub(crate) const BEFORE: &str = "CANCELED: interrupted before the lock was taken";
pub(crate) const HELD: &str = "CANCELED: interrupted while the lock was held";
const E070: &str = "E070";
const E071: &str = "E071";
const MAX_E070_ROWS: usize = 50;
pub fn deploy(
    conn: &Connection,
    factories: &mut dyn Factories,
    backend: Option<BackendKind>,
    name: &str,
    file: &ParsedFile,
    base: Option<&str>,
    tr: Option<&str>,
) -> Exit {
    let mut clock = SystemClock::new();
    run_deploy(
        conn,
        factories,
        backend,
        name,
        file,
        base,
        tr,
        Origin::Cli,
        RunnerRun {
            announce: None,
            clock: &mut clock,
        },
    )
}

/// The deploy entry for a caller that supplies the announcer and the clock; like [`deploy`] and
/// [`deploy_mcp`] it writes the runner numbers through the runner under the lock.
#[allow(clippy::too_many_arguments)]
pub fn deploy_with_runner(
    conn: &Connection,
    factories: &mut dyn Factories,
    backend: Option<BackendKind>,
    name: &str,
    file: &ParsedFile,
    base: Option<&str>,
    tr: Option<&str>,
    announce: fn(&str),
    clock: &mut dyn Clock,
) -> Exit {
    run_deploy(
        conn,
        factories,
        backend,
        name,
        file,
        base,
        tr,
        Origin::Cli,
        RunnerRun {
            announce: Some(announce),
            clock,
        },
    )
}

struct RunnerRun<'a> {
    announce: Option<fn(&str)>,
    clock: &'a mut dyn Clock,
}

/// The MCP deploy: [`deploy`] with the secret guard on and the MCP base text.
pub(crate) fn deploy_mcp(
    conn: &Connection,
    factories: &mut dyn Factories,
    backend: Option<BackendKind>,
    name: &str,
    file: &ParsedFile,
    base: Option<&str>,
    tr: Option<&str>,
) -> Exit {
    let mut clock = SystemClock::new();
    run_deploy(
        conn,
        factories,
        backend,
        name,
        file,
        base,
        tr,
        Origin::Mcp,
        RunnerRun {
            announce: None,
            clock: &mut clock,
        },
    )
}

#[allow(clippy::too_many_arguments)]
fn run_deploy(
    conn: &Connection,
    factories: &mut dyn Factories,
    backend: Option<BackendKind>,
    name: &str,
    file: &ParsedFile,
    base: Option<&str>,
    tr: Option<&str>,
    origin: Origin,
    runner: RunnerRun<'_>,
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
        DeployMsag, conn, factories, backend, name, file, base, origin,
    );
    let Some(pass) = pass else { return exit };
    let head = exit.stderr;
    let mut report = pass.lines.clone();
    if cancel.is_set() {
        return exit_with(&head, report, BEFORE, INTERRUPT_EXIT_CODE);
    }
    if pass.note.is_some() {
        return exit_with(&head, report, no_stateful_session(conn, origin), 2);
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
    let RunnerRun { announce, clock } = runner;
    let runner_numbers = runner_numbers(&pass.findings);
    let split = crate::operation::msag_route::split(&pass.plan, &runner_numbers);
    let runner_rows = split.runner;
    let rows: Vec<(&str, &str)> = runner_rows
        .iter()
        .map(|(number, text)| (number.as_str(), text.as_str()))
        .collect();
    let put_needed = split.put_needed;
    let mut package = String::new();
    let mut request: Option<String> = None;
    let _scope = cancel.hold_lock();
    let _write = (!runner_numbers.is_empty()).then(|| cancel.hold_write());
    if cancel.is_set() {
        let note = end_session(&mut *b);
        let mut end = stop(BEFORE.to_owned(), INTERRUPT_EXIT_CODE);
        append_note(&mut end.stderr, note);

        return exit_with(&head, report, &end.stderr, end.code);
    }
    let uri = format!("/sap/bc/adt/messageclass/{}", name.to_ascii_lowercase());
    let mut end = match lock(&mut *b, &uri, name) {
        Ok(lock) => {
            let mut check = || -> Result<(End, bool), End> {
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
                let put_plan = if !runner_numbers.is_empty() {
                    &split.put
                } else {
                    &pass.plan
                };
                let body = match put_body(&class, put_plan, &findings.changed_without_t100u) {
                    Ok(body) => body,
                    Err(reason) => {
                        let mut end = stop(format!("STOP: {reason}"), 2);
                        append_note(&mut end.stderr, close_note);

                        return Err(end);
                    }
                };
                if b.stateful_supported() == Some(false) {
                    let mut end = stop(no_stateful_session(conn, origin).to_owned(), 2);
                    append_note(&mut end.stderr, close_note);

                    return Err(end);
                }
                if !runner_numbers.is_empty() {
                    package = class
                        .package
                        .as_deref()
                        .filter(|package| !package.is_empty())
                        .expect("put_body accepted the package")
                        .to_owned();
                    request = chosen.clone();
                    let before = match read_evidence(
                        conn,
                        factories,
                        pass.backend,
                        &pass.master,
                        name,
                        &file.master_language,
                        &runner_numbers,
                    ) {
                        Ok(before) => before,
                        Err(reason) => {
                            let mut end = stop(
                                format!(
                                    "STOP: documentation, flags and translations cannot be read ({reason}): nothing was written"
                                ),
                                2,
                            );
                            append_note(&mut end.stderr, close_note);

                            return Err(end);
                        }
                    };
                    let mut written = match msag_runner::write(MsagWrite {
                        connection: conn,
                        backend: pass.backend,
                        master: &pass.master,
                        factories,
                        name,
                        package: &package,
                        tr: request.as_deref(),
                        messages: &rows,
                        now: unix_now(),
                        cancel: &cancel,
                        announce,
                        clock: &mut *clock,
                    }) {
                        Ok(written) => written,
                        Err(reason) => {
                            let mut end = stop(format!("STOP: {reason}"), 2);
                            append_note(&mut end.stderr, close_note);

                            return Err(end);
                        }
                    };
                    if let Some(line) = &written.runner_line {
                        report.push(line.clone());
                    }
                    let mut end = if let Outcome::NothingWritten { line, code } = &written.outcome {
                        let mut end = stop(line.clone(), *code);
                        append_note(&mut end.stderr, close_note);

                        end
                    } else if !(written.outcome.is_done() && put_needed) {
                        let transport_line = transport_line(chosen.as_deref(), &lock);
                        if let Some(line) = transport_line {
                            report.push(line);
                        }
                        let back = read_back(&mut *b, name, file, pass.backend, &pass.master);
                        let mut proof = match &back {
                            Ok(back) => Some(prove_after_put(
                                &class,
                                &back.class,
                                &back.plan,
                                &pass.plan,
                                name,
                                chosen.as_deref(),
                                pass.backend,
                                &pass.master,
                                conn,
                                written.factories(),
                                &findings.long_text_rows,
                            )),
                            Err(_) => None,
                        };
                        if let Some(proof) = proof.as_mut()
                            && back.is_ok()
                        {
                            let after = read_evidence(
                                conn,
                                written.factories(),
                                pass.backend,
                                &pass.master,
                                name,
                                &file.master_language,
                                &runner_numbers,
                            );
                            apply_evidence(proof, &before, after);
                        }
                        let stopped = match &written.outcome {
                            Outcome::Unfinished {
                                done,
                                not_done,
                                reason,
                            } => Some(Stopped {
                                reason: reason.as_str(),
                                done,
                                not_done,
                                retired: written.retired,
                            }),
                            _ => None,
                        };
                        let code = match stopped.as_ref() {
                            Some(stopped) => stopped_lines_for(
                                &mut report,
                                &back,
                                &pass.live_hash,
                                proof.as_ref(),
                                stopped,
                            ),
                            None => result_lines_for(
                                &mut report,
                                None,
                                &back,
                                &pass.live_hash,
                                proof.as_ref(),
                                true,
                                true,
                            ),
                        };
                        let mut end = stop(String::new(), code);
                        append_note(&mut end.stderr, close_note);
                        append_note(&mut end.stderr, proof.and_then(|p| p.note));

                        end
                    } else {
                        let transport_line = transport_line(chosen.as_deref(), &lock);
                        let put = put_request(&uri, &lock, chosen.as_deref(), body.into_bytes());
                        let (put_written, put_error) = match send_and_read_back(
                            &mut *b,
                            conn,
                            written.factories(),
                            name,
                            file,
                            &pass,
                            put,
                        ) {
                            Ok(written) => (written, None),
                            Err(error) => {
                                let (back, extra_note) = read_back_in_new_session(
                                    conn,
                                    written.factories(),
                                    &pass,
                                    name,
                                    file,
                                );

                                (
                                    Written {
                                        sent: None,
                                        back,
                                        extra_note,
                                    },
                                    Some(error.to_string()),
                                )
                            }
                        };
                        if let Some(line) = transport_line {
                            report.push(line);
                        }
                        let mut proof = match &put_written.back {
                            Ok(back) => Some(prove_after_put(
                                &class,
                                &back.class,
                                &back.plan,
                                &pass.plan,
                                name,
                                chosen.as_deref(),
                                pass.backend,
                                &pass.master,
                                conn,
                                written.factories(),
                                &findings.long_text_rows,
                            )),
                            Err(_) => None,
                        };
                        if let Some(proof) = proof.as_mut()
                            && put_written.back.is_ok()
                        {
                            let after = read_evidence(
                                conn,
                                written.factories(),
                                pass.backend,
                                &pass.master,
                                name,
                                &file.master_language,
                                &runner_numbers,
                            );
                            apply_evidence(proof, &before, after);
                        }
                        let code = result_lines(
                            &mut report,
                            put_written.sent.as_ref(),
                            &put_written.back,
                            &pass.live_hash,
                            proof.as_ref(),
                            false,
                            put_error.is_some(),
                        );
                        let mut end = stop(
                            put_error
                                .map(|error| format!("ERROR: {error}"))
                                .unwrap_or_default(),
                            code,
                        );
                        append_note(&mut end.stderr, close_note);
                        append_note(&mut end.stderr, put_written.extra_note);
                        append_note(&mut end.stderr, proof.and_then(|p| p.note));

                        end
                    };
                    if let Err(reason) = unlock(&mut *b, &uri, &lock.handle) {
                        let note =
                            format!("UNLOCK FAILED ({reason}); the lock on {name} may remain");
                        append_note(&mut end.stderr, Some(note));
                        end.code = 1;
                    }
                    let retired = written.retired;
                    let mut notes = std::mem::take(&mut written.notes);
                    let closed = written.close();
                    notes.extend(closed.notes);
                    notes.extend(closed.leftovers);
                    for note in notes {
                        append_note(&mut end.stderr, Some(note));
                    }
                    if (retired || closed.left_a_class) && end.code != INTERRUPT_EXIT_CODE {
                        end.code = 1;
                    }

                    return Ok((end, true));
                }
                let transport_line = transport_line(chosen.as_deref(), &lock);
                let put = put_request(&uri, &lock, chosen.as_deref(), body.into_bytes());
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
                        &back.plan,
                        &pass.plan,
                        name,
                        chosen.as_deref(),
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
                    false,
                    false,
                );
                let mut end = stop(String::new(), code);
                append_note(&mut end.stderr, close_note);
                append_note(&mut end.stderr, written.extra_note);
                append_note(&mut end.stderr, proof.and_then(|p| p.note));
                Ok((end, false))
            };
            let (mut end, unlocked) = check().unwrap_or_else(|e| (e, false));
            if !unlocked && let Err(reason) = unlock(&mut *b, &uri, &lock.handle) {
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
fn no_stateful_session(conn: &Connection, origin: Origin) -> &'static str {
    if conn.rfc.is_some() {
        match origin {
            Origin::Cli => "STOP: ADT HTTP keeps no stateful session; deploy needs --backend rfc",
            Origin::Mcp => "STOP: ADT HTTP keeps no stateful session; simulate again",
        }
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
    let (back, extra_note) = match &sent {
        Some(_) => (
            read_back(transport, name, file, pass.backend, &pass.master),
            None,
        ),
        None => read_back_in_new_session(conn, factories, pass, name, file),
    };

    Ok(Written {
        sent,
        back,
        extra_note,
    })
}

fn transport_line(request: Option<&str>, lock: &LockInfo) -> Option<String> {
    request.map(|request| {
        if lock.corrnr.is_empty() {
            format!("transport request {request} (object added)")
        } else {
            format!("transport request {request}")
        }
    })
}

fn put_request(uri: &str, lock: &LockInfo, request: Option<&str>, body: Vec<u8>) -> Request {
    let mut put_uri = format!("{uri}?lockHandle={}", encode_lock_handle(&lock.handle));
    if let Some(request) = request {
        put_uri.push_str(&format!("&corrNr={request}"));
    }
    let mut put = Request::put(put_uri, body);
    put.headers.insert(
        "Content-Type".to_owned(),
        "application/vnd.sap.adt.mc.messageclass+xml".to_owned(),
    );
    put.headers.insert("Accept".to_owned(), "*/*".to_owned());

    put
}

fn read_back_in_new_session(
    conn: &Connection,
    factories: &mut dyn Factories,
    pass: &Pass,
    name: &str,
    file: &ParsedFile,
) -> (Result<Back, String>, Option<String>) {
    match open_language_session(pass.backend, &pass.master, conn, factories) {
        Ok(mut c) => {
            let back = read_back(&mut *c, name, file, pass.backend, &pass.master);
            let note = end_session(&mut *c);

            (back, note)
        }
        Err(error) => (Err(error.to_string()), None),
    }
}
struct Proof {
    flags: Vec<String>,
    long_texts: Vec<String>,
    documents: Vec<String>,
    warnings: Vec<String>,
    recording: Option<Recording>,
    note: Option<String>,
}

fn read_evidence(
    conn: &Connection,
    factories: &mut dyn Factories,
    backend: BackendKind,
    master: &str,
    name: &str,
    master_language: &str,
    numbers: &BTreeSet<String>,
) -> Result<Evidence, String> {
    let mut open = |_: &str| open_language_session(backend, master, conn, factories);
    msag_evidence::read(&mut open, name, master_language, numbers, &conn.policies)
}

fn apply_evidence(proof: &mut Proof, before: &Evidence, after: Result<Evidence, String>) {
    match after {
        Ok(after) => proof.documents = msag_evidence::compare(before, &after),
        Err(reason) => proof.warnings.push(format!(
            "W: documentation, flags and translations not checked ({reason})"
        )),
    }
}

pub(crate) enum Recording {
    Recorded,
    Missing(String),
    NotChecked(String),
}
pub(crate) enum RecordingTarget<'a> {
    Plan(&'a Plan),
    Class,
    Numbers(&'a BTreeSet<String>),
}
const PARTIAL_HEADER: &str = "PARTIAL: the message class still differs from the file after the PUT as listed below (flag and long text lines: before -> after); check with read before retrying";
const PARTIAL_RUNNER_HEADER: &str = "PARTIAL: the message class still differs from the file after the runner as listed below (flag and long text lines: before -> after); check with read before retrying";
const REJECTED_RUNNER: &str =
    "REJECTED: the message class is unchanged after the runner; check with read before retrying";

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

struct Stopped<'a> {
    reason: &'a str,
    done: &'a [String],
    not_done: &'a [String],
    retired: bool,
}

fn result_lines(
    report: &mut Vec<String>,
    sent: Option<&Response>,
    back: &Result<Back, String>,
    live_hash: &str,
    proof: Option<&Proof>,
    confirmed: bool,
    runner_header: bool,
) -> i32 {
    result_lines_for(
        report,
        sent,
        back,
        live_hash,
        proof,
        confirmed,
        runner_header,
    )
}

#[allow(clippy::too_many_arguments)]
fn result_lines_for(
    report: &mut Vec<String>,
    sent: Option<&Response>,
    back: &Result<Back, String>,
    live_hash: &str,
    proof: Option<&Proof>,
    confirmed: bool,
    runner_header: bool,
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
            let differs = !proof.flags.is_empty()
                || !proof.long_texts.is_empty()
                || !proof.documents.is_empty();
            let ok =
                confirmed || sent.is_some_and(|response| (200..300).contains(&response.status));
            let recording = proof.recording.as_ref();
            let mut lines = Vec::new();
            let code = if back.plan == Plan::default() && !differs {
                if let Some(Recording::Missing(line)) = recording {
                    lines.push(line.clone());
                    if let Some(line) = refused_put_line(sent) {
                        lines.push(line);
                    }
                    1
                } else {
                    lines.push(if ok {
                        "ACTIVE".to_owned()
                    } else {
                        "ACTIVE (reconciled): the message class equals the file; check with read before retrying".to_owned()
                    });
                    lines.push(format!("hash {}", back.hash));
                    i32::from(!ok)
                }
            } else if back.plan != Plan::default() && back.hash == live_hash && !differs {
                lines.push(match refused_put_line(sent) {
                    Some(line) => format!("REJECTED: {line}"),
                    None if runner_header => REJECTED_RUNNER.to_owned(),
                    None => "REJECTED: the message class is unchanged after the PUT; check with read before retrying".to_owned(),
                });
                1
            } else {
                lines.push(if runner_header {
                    PARTIAL_RUNNER_HEADER.to_owned()
                } else {
                    PARTIAL_HEADER.to_owned()
                });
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
                lines.extend(proof.documents.iter().cloned());
                if back.plan == Plan::default()
                    && let Some(Recording::Missing(line)) = recording
                {
                    lines.push(line.clone());
                }
                1
            };
            lines.extend(proof.warnings.iter().cloned());
            let not_checked = matches!(recording, Some(Recording::NotChecked(_)));
            if let Some(Recording::NotChecked(line)) = recording {
                lines.push(line.clone());
            }
            report.extend(lines);
            if not_checked || !proof.warnings.is_empty() {
                return 1;
            }
            code
        }
    }
}

fn stopped_lines_for(
    report: &mut Vec<String>,
    back: &Result<Back, String>,
    live_hash: &str,
    proof: Option<&Proof>,
    stopped: &Stopped<'_>,
) -> i32 {
    let back = match back {
        Ok(back) => back,
        Err(reason) => {
            report.push(format!(
                "PARTIAL: outcome unknown, the message class cannot be read back ({reason}); check with read before retrying"
            ));
            report.push(runner_line(stopped.done, stopped.not_done));
            if let Some(line) = retired_line(stopped.retired) {
                report.push(line);
            }
            return 1;
        }
    };
    let proof = proof.expect("a readable read back has its proof");
    let differs =
        !proof.flags.is_empty() || !proof.long_texts.is_empty() || !proof.documents.is_empty();
    let state = if back.plan == Plan::default() && !differs {
        ClassState::EqualsFile
    } else if back.plan != Plan::default() && back.hash == live_hash && !differs {
        ClassState::Unchanged
    } else {
        ClassState::Differs
    };
    let recording = proof.recording.as_ref();
    let mut lines = stopped_lines(
        stopped.reason,
        stopped.done,
        stopped.not_done,
        stopped.retired,
        state,
    );
    match state {
        ClassState::EqualsFile => {
            if let Some(Recording::Missing(line)) = recording {
                lines[0] = line.clone();
            } else {
                lines.push(format!("hash {}", back.hash));
            }
        }
        ClassState::Unchanged => {}
        ClassState::Differs => {
            if back.plan != Plan::default() {
                lines.extend(
                    crate::operation::msag_report::report(&back.plan, &Findings::default()).lines,
                );
            }
            lines.extend(proof.flags.iter().cloned());
            lines.extend(proof.long_texts.iter().cloned());
            lines.extend(proof.documents.iter().cloned());
            if back.plan == Plan::default()
                && let Some(Recording::Missing(line)) = recording
            {
                lines.push(line.clone());
            }
        }
    }
    lines.extend(proof.warnings.iter().cloned());
    if let Some(Recording::NotChecked(line)) = recording {
        lines.push(line.clone());
    }
    report.extend(lines);
    1
}
#[allow(clippy::too_many_arguments)]
fn prove_after_put(
    locked: &MessageClass,
    back: &MessageClass,
    back_plan: &Plan,
    plan: &Plan,
    name: &str,
    chosen: Option<&str>,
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
        documents: Vec::new(),
        warnings: Vec::new(),
        recording: None,
        note: None,
    };
    let message_changes =
        !plan.added.is_empty() || !plan.changed.is_empty() || !plan.deleted.is_empty();
    let request = chosen.filter(|_| *back_plan == Plan::default());
    if !message_changes && (plan.description.is_none() || request.is_none()) {
        return proof;
    }
    let after = match open_language_session(backend, master, conn, factories) {
        Ok(mut c) => {
            let rows = if message_changes {
                long_text_rows(&mut *c, name, plan, &conn.policies)
            } else {
                Ok(BTreeMap::new())
            };
            if rows.is_ok()
                && let Some(request) = request
            {
                proof.recording = Some(check_recording(
                    &mut *c,
                    request,
                    name,
                    RecordingTarget::Plan(plan),
                    &conn.policies,
                ));
            }
            proof.note = end_session(&mut *c);
            rows
        }
        Err(error) => Err(error.to_string()),
    };
    match after {
        Ok(after) => {
            if message_changes {
                proof.long_texts = long_text_differences(plan, back, before, &after);
            }
        }
        Err(reason) => {
            if message_changes {
                proof
                    .warnings
                    .push(format!("W: long texts not checked ({reason})"));
            }
            if let Some(request) = request {
                proof
                    .warnings
                    .push(format!("W: request {request} not checked ({reason})"));
            }
        }
    }
    proof
}
fn check_reason(table: &str, error: CheckError) -> String {
    let message = match error {
        CheckError::Stop(message) | CheckError::Unusable(message) => message,
        CheckError::Read(PreviewError::Refused(message))
        | CheckError::Read(PreviewError::Rejected(message))
        | CheckError::Read(PreviewError::Failed { message, .. }) => message,
    };
    format!("{table}: {message}")
}
fn plan_numbers(plan: &Plan) -> BTreeSet<String> {
    plan.added
        .iter()
        .map(|(number, _)| number.clone())
        .chain(plan.changed.iter().map(|(number, ..)| number.clone()))
        .chain(plan.deleted.iter().map(|(number, _)| number.clone()))
        .collect()
}
pub(crate) fn check_recording(
    transport: &mut dyn SadtTransport,
    request: &str,
    class: &str,
    target: RecordingTarget<'_>,
    policies: &Policies,
) -> Recording {
    let warn = |reason: String| {
        Recording::NotChecked(format!("W: request {request} not checked ({reason})"))
    };
    let mut incomplete = Vec::new();
    let data = match request_rows(transport, request, policies, &mut incomplete) {
        Ok(data) => data,
        Err(error) => return warn(check_reason(E070, error)),
    };
    if data.rows.len() > MAX_E070_ROWS {
        return warn(format!(
            "{E070}: the reply has more than {MAX_E070_ROWS} rows"
        ));
    }
    let trkorr = match values(&data, "TRKORR") {
        Ok(values) => values,
        Err(error) => return warn(check_reason(E070, error)),
    };
    let strkorr = match values(&data, "STRKORR") {
        Ok(values) => values,
        Err(error) => return warn(check_reason(E070, error)),
    };
    let Some(head) = trkorr
        .iter()
        .position(|value| value.eq_ignore_ascii_case(request))
    else {
        return warn(format!("{E070}: the reply lacks the request {request}"));
    };
    let mut own = vec![request.to_owned()];
    let mut tasks: Vec<String> = trkorr
        .iter()
        .enumerate()
        .filter(|(at, _)| *at != head && strkorr[*at].eq_ignore_ascii_case(request))
        .map(|(_, task)| task.clone())
        .collect();
    tasks.sort();
    own.extend(tasks);
    let text = format!(
        "SELECT PGMID, OBJECT, OBJ_NAME FROM {E071} WHERE TRKORR IN ( {} ) AND OBJ_NAME LIKE '{class}%'",
        in_list(&own)
    );
    let data = match statement(transport, E071, &text, policies, &mut incomplete) {
        Ok(data) => data,
        Err(error) => return warn(check_reason(E071, error)),
    };
    if data.rows.len() >= CLI_MAX_ROWS as usize {
        return warn(format!(
            "{E071}: the reply reached the {CLI_MAX_ROWS} row limit"
        ));
    }
    let pgmid = match values(&data, "PGMID") {
        Ok(values) => values,
        Err(error) => return warn(check_reason(E071, error)),
    };
    let object = match values(&data, "OBJECT") {
        Ok(values) => values,
        Err(error) => return warn(check_reason(E071, error)),
    };
    let names = match values(&data, "OBJ_NAME") {
        Ok(values) => values,
        Err(error) => return warn(check_reason(E071, error)),
    };
    let (numbers, description, class_only) = match target {
        RecordingTarget::Plan(plan) => (plan_numbers(plan), plan.description.is_some(), false),
        RecordingTarget::Class => (BTreeSet::new(), false, true),
        RecordingTarget::Numbers(numbers) => (numbers.clone(), false, false),
    };
    let expected: BTreeMap<String, String> = numbers
        .iter()
        .map(|number| {
            (
                format!("{class}{number}").to_ascii_uppercase(),
                number.clone(),
            )
        })
        .collect();
    let mut found = BTreeSet::new();
    let mut description_found = false;
    for at in 0..pgmid.len() {
        let name: String = names[at].chars().filter(|c| !c.is_whitespace()).collect();
        if pgmid[at].eq_ignore_ascii_case("R3TR")
            && object[at].eq_ignore_ascii_case("MSAG")
            && name.eq_ignore_ascii_case(class)
        {
            return Recording::Recorded;
        }
        if class_only {
            continue;
        }
        if pgmid[at].eq_ignore_ascii_case("LIMU")
            && object[at].eq_ignore_ascii_case("MESS")
            && let Some(number) = expected.get(&name.to_ascii_uppercase())
        {
            found.insert(number.clone());
        }
        if description
            && pgmid[at].eq_ignore_ascii_case("LIMU")
            && (object[at].eq_ignore_ascii_case("MESS") || object[at].eq_ignore_ascii_case("MSAD"))
            && name.eq_ignore_ascii_case(class)
        {
            description_found = true;
        }
    }
    if class_only {
        return Recording::Missing(format!(
            "not recorded in the request {request} (no R3TR MSAG {class}); check the request before releasing it"
        ));
    }
    let missing_description = description && !description_found;
    if (!numbers.is_empty() || description_found)
        && found.len() == numbers.len()
        && !missing_description
    {
        return Recording::Recorded;
    }
    let mut missing: Vec<String> = numbers
        .into_iter()
        .filter(|number| !found.contains(number))
        .collect();
    if missing_description {
        missing.push("the description".to_owned());
    }
    Recording::Missing(format!(
        "PARTIAL: not recorded in the request {request} (neither R3TR MSAG {class} nor LIMU MESS for {}); check the request before releasing it",
        missing.join(", ")
    ))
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
pub(crate) fn choose_request(lock: &LockInfo, tr: Option<&str>) -> Result<Option<String>, End> {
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

pub(crate) struct End {
    pub(crate) stderr: String,
    pub(crate) code: i32,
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
pub(crate) fn lock(
    transport: &mut dyn SadtTransport,
    uri: &str,
    name: &str,
) -> Result<LockInfo, End> {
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
pub(crate) fn unlock(
    transport: &mut dyn SadtTransport,
    uri: &str,
    handle: &str,
) -> Result<(), String> {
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
