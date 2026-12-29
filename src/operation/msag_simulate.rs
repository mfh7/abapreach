//! Message class deploy simulate: the plan, the live hash and the SELECT statements behind a
//! message class deploy.

use crate::adt::MessageClass;
use crate::app::{Attempt, Exit, Factories, exit_of, preview_error_attempt, stop};
use crate::backend::{BackendKind, OperationKind, OperationKind::SimulateMsag};
use crate::config::Connection;
use crate::domain::{Origin, Outcome};
use crate::hash::BASE_FORM;
use crate::operation::dictionary::PreviewError;
use crate::operation::msag::{holds_raw_secret, master_session, render};
use crate::operation::msag_lookup::{Findings, SESSION_STATEMENTS, lookup, statement_count};
use crate::operation::msag_plan::{ParsedFile, Plan, plan};
use crate::operation::msag_report::report;
use crate::transport::SadtTransport;
use std::collections::BTreeSet;

pub(crate) const NOTE_RFC_SWITCH: &str = "NOTE: ADT HTTP keeps no stateful session; using RFC SADT";
const NOTE_NEEDS_RFC: &str = "NOTE: ADT HTTP keeps no stateful session; deploy needs --backend rfc";
const NOTE_SIMULATE_AGAIN: &str = "NOTE: ADT HTTP keeps no stateful session; simulate again";
const NOTE_NO_RFC: &str =
    "NOTE: ADT HTTP keeps no stateful session; deploy needs an RFC connection, none is configured";
const PAYLOAD_REFUSED: &str =
    "the text holds a control character or line break, which the temporary class cannot write";

/// What the checks of one simulate session give: an attempt that already finished (a refusal or
/// an error), the report lines and exit code for the caller to print, or the signal that an
/// unpinned stateless ADT HTTP session must run the whole session again over RFC.
#[allow(clippy::large_enum_variant)]
pub(crate) enum Checked {
    Finished(Attempt),
    Report {
        lines: Vec<String>,
        code: i32,
        note: Option<String>,
    },
    Passed {
        lines: Vec<String>,
        live_hash: String,
        plan: Plan,
        findings: Findings,
        note: Option<String>,
    },
    RerunOverRfc,
}

pub(crate) struct Pass {
    pub lines: Vec<String>,
    pub live_hash: String,
    pub plan: Plan,
    pub findings: Findings,
    pub note: Option<String>,
    pub backend: BackendKind,
    pub master: String,
}
/// Simulates a deploy of the checked file onto the message class `name` in the master language
/// session: `base` pins the backend and must equal the live hash.
pub fn simulate(
    connection: &Connection,
    factories: &mut dyn Factories,
    backend: Option<BackendKind>,
    name: &str,
    file: &ParsedFile,
    base: Option<&str>,
) -> Exit {
    run_operation(connection, factories, backend, name, file, base, false).0
}

/// The MCP simulate: [`simulate`] plus the secret guard on the raw description and message texts
/// of the live class and of the parsed file, before the plan.
pub(crate) fn simulate_mcp(
    connection: &Connection,
    factories: &mut dyn Factories,
    backend: Option<BackendKind>,
    name: &str,
    file: &ParsedFile,
    base: Option<&str>,
) -> (Exit, Option<Pass>) {
    run_operation(connection, factories, backend, name, file, base, true)
}

fn run_operation(
    connection: &Connection,
    factories: &mut dyn Factories,
    backend: Option<BackendKind>,
    name: &str,
    file: &ParsedFile,
    base: Option<&str>,
    guard_secrets: bool,
) -> (Exit, Option<Pass>) {
    let origin = if guard_secrets {
        Origin::Mcp
    } else {
        Origin::Cli
    };
    first_session(
        SimulateMsag,
        connection,
        factories,
        backend,
        name,
        file,
        base,
        origin,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn first_session(
    op: OperationKind,
    conn: &Connection,
    factories: &mut dyn Factories,
    backend: Option<BackendKind>,
    name: &str,
    file: &ParsedFile,
    base: Option<&str>,
    origin: Origin,
) -> (Exit, Option<Pass>) {
    let upper = name.to_ascii_uppercase();

    if !upper.starts_with(['Z', 'Y']) {
        return (
            stop(format!(
                "write and delete accept only Z and Y names: {upper}"
            )),
            None,
        );
    }

    let mut earlier = Vec::new();
    let mut pick = backend;
    loop {
        let (mut rerun, mut got) = (false, None);
        let exit = master_session(
            op,
            pick,
            base.is_some(),
            conn,
            factories,
            name,
            |t, c, m, on| match check_session(op, t, c, name, file, base, backend, conn, origin, on)
            {
                Checked::Finished(a) => a,
                Checked::Report { lines, code, note } => output(lines, code).noted(note),
                Checked::RerunOverRfc => {
                    rerun = true;
                    output(Vec::new(), 0)
                }
                Checked::Passed {
                    lines,
                    live_hash,
                    plan,
                    findings,
                    note,
                } => {
                    let pass = Pass {
                        lines,
                        live_hash,
                        plan,
                        findings,
                        note,
                        backend: on,
                        master: m.to_owned(),
                    };
                    let a = if op == SimulateMsag {
                        let mut l = pass.lines.clone();
                        l.push(format!("live hash {}", pass.live_hash));
                        l.push("SIMULATED_OK".to_owned());
                        output(l, 0).noted(pass.note.clone())
                    } else {
                        output(Vec::new(), 0)
                    };
                    got = Some(pass);
                    a
                }
            },
        );
        if got.is_some() || !rerun {
            if earlier.is_empty() {
                return (exit, got);
            }
            let o = Outcome {
                status: None,
                exit: exit.code,
                stdout: exit.stdout,
                stderr: exit.stderr,
            };
            return (exit_of(earlier, o), got);
        }
        earlier.push(exit.stderr);
        earlier.push(NOTE_RFC_SWITCH.to_owned());
        pick = Some(BackendKind::RfcSadt);
    }
}

/// The checks of one simulate session: the secret guard, render, base, plan, the stateless ADT
/// HTTP rule, the statement limit, lookup and report.
#[allow(clippy::too_many_arguments)]
pub(crate) fn check_session(
    op: OperationKind,
    transport: &mut dyn SadtTransport,
    class: &MessageClass,
    name: &str,
    file: &ParsedFile,
    base: Option<&str>,
    backend: Option<BackendKind>,
    connection: &Connection,
    origin: Origin,
    live_backend: BackendKind,
) -> Checked {
    if origin == Origin::Mcp {
        let live = std::iter::once(class.description.as_str()).chain(
            class
                .messages
                .iter()
                .filter_map(|message| message.text.as_deref()),
        );
        let file_texts = std::iter::once(file.description.as_str())
            .chain(file.messages.iter().map(|message| message.1.as_str()));

        if holds_raw_secret(connection, live) || holds_raw_secret(connection, file_texts) {
            return Checked::Finished(preview_error_attempt(PreviewError::Refused(
                "payload contains a configured secret".to_owned(),
            )));
        }
    }
    let live = match render(class) {
        Ok(file) => file,
        Err(message) => {
            return Checked::Finished(preview_error_attempt(PreviewError::Rejected(format!(
                "cannot render the message class: {message}"
            ))));
        }
    };
    if let Some(base) = base
        && !base.eq_ignore_ascii_case(&live.hash)
    {
        let message = match origin {
            Origin::Cli => format!(
                "live changed: live hash {} != --base {base} ({BASE_FORM})",
                live.hash
            ),
            Origin::Mcp => "live changed since your read: base does not match".to_owned(),
        };
        return Checked::Finished(preview_error_attempt(PreviewError::Refused(message)));
    }
    let plan = match plan(file, class) {
        Ok(plan) => plan,
        Err(message) => {
            return Checked::Finished(preview_error_attempt(PreviewError::Rejected(message)));
        }
    };
    if plan == Plan::default() {
        return Checked::Report {
            lines: report(&plan, &Findings::default()).lines,
            code: 0,
            note: None,
        };
    }
    let stateless_http =
        live_backend == BackendKind::AdtHttp && transport.stateful_supported() == Some(false);
    let note = if stateless_http {
        if backend.is_none() && base.is_none() && connection.rfc.is_some() {
            return Checked::RerunOverRfc;
        }
        Some(if connection.rfc.is_some() {
            match origin {
                Origin::Cli => NOTE_NEEDS_RFC.to_owned(),
                Origin::Mcp => NOTE_SIMULATE_AGAIN.to_owned(),
            }
        } else {
            NOTE_NO_RFC.to_owned()
        })
    } else {
        None
    };
    let needed = statement_count(&plan);
    if needed > SESSION_STATEMENTS && transport.stateful_supported() != Some(false) {
        return Checked::Finished(preview_error_attempt(PreviewError::Rejected(format!(
            "the change needs {needed} SELECT statements, one SAP session takes {SESSION_STATEMENTS}: change fewer messages at a time"
        ))));
    }
    let findings = match lookup(
        transport,
        name,
        &file.master_language,
        &plan,
        &connection.policies,
    ) {
        Ok(findings) => findings,
        Err(message) => {
            return Checked::Finished(
                preview_error_attempt(PreviewError::Rejected(message)).noted(note),
            );
        }
    };
    let report = report(&plan, &findings);
    let mut refused = report.refused;
    if op == SimulateMsag {
        refused.extend(payload_refused_lines(&plan, &findings));
    }
    if !refused.is_empty() {
        let mut lines = report.lines;
        lines.extend(refused);
        return Checked::Report {
            lines,
            code: 1,
            note,
        };
    }
    Checked::Passed {
        lines: report.lines,
        live_hash: live.hash,
        plan,
        findings,
        note,
    }
}

/// The numbers the deploy sends through the runner: cases (a), (b) and (d).
pub(crate) fn runner_numbers(findings: &Findings) -> BTreeSet<String> {
    findings
        .runner_selfdef
        .iter()
        .chain(&findings.runner_flag_true)
        .chain(&findings.runner_long_text_without_english)
        .cloned()
        .collect()
}

/// The characters the plan admits and the runner payload refuses: `payload.rs` is the source.
fn payload_refused(character: char) -> bool {
    crate::operation::payload::refused_text_character(character)
}

fn payload_refused_lines(plan: &Plan, findings: &Findings) -> Vec<String> {
    let numbers = runner_numbers(findings);
    let split = crate::operation::msag_route::split(plan, &numbers);
    let refused: BTreeSet<String> = split
        .runner
        .into_iter()
        .filter(|(_, text)| text.chars().any(payload_refused))
        .map(|(number, _)| number)
        .collect();
    refused
        .into_iter()
        .map(|number| format!("REJECTED: {number}: {PAYLOAD_REFUSED}"))
        .collect()
}

fn output(lines: Vec<String>, code: i32) -> Attempt {
    Attempt {
        outcome: Outcome {
            status: None,
            exit: code,
            stdout: lines.join("\n"),
            stderr: String::new(),
        },
        failure: None,
        fallback_allowed: false,
        detail: None,
    }
}
