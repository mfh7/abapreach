//! Message class deploy simulate: the plan, the live hash and the SELECT statements behind a
//! message class deploy.

use crate::adt::MessageClass;
use crate::app::{Attempt, Exit, Factories, exit_of, preview_error_attempt};
use crate::backend::{BackendKind, OperationKind};
use crate::config::Connection;
use crate::domain::Outcome;
use crate::operation::dictionary::PreviewError;
use crate::operation::msag::{holds_raw_secret, master_session, render};
use crate::operation::msag_lookup::{Findings, SESSION_STATEMENTS, lookup, statement_count};
use crate::operation::msag_plan::{ParsedFile, Plan, plan};
use crate::operation::msag_report::report;
use crate::transport::SadtTransport;

const NOTE_RFC_SWITCH: &str = "NOTE: ADT HTTP keeps no stateful session; using RFC SADT";
const NOTE_NEEDS_RFC: &str = "NOTE: ADT HTTP keeps no stateful session; deploy needs --backend rfc";
const NOTE_NO_RFC: &str =
    "NOTE: ADT HTTP keeps no stateful session; deploy needs an RFC connection, none is configured";

/// What the checks of one simulate session give: an attempt that already finished (a refusal or
/// an error), the report lines and exit code for the caller to print, or the signal that an
/// unpinned stateless ADT HTTP session must run the whole session again over RFC.
pub(crate) enum Checked {
    Finished(Attempt),
    Report {
        lines: Vec<String>,
        code: i32,
        note: Option<String>,
    },
    RerunOverRfc,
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
    run_operation(connection, factories, backend, name, file, base, false)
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
) -> Exit {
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
) -> Exit {
    let mut rerun_over_rfc = false;
    let first = master_session(
        OperationKind::SimulateMsag,
        backend,
        base.is_some(),
        connection,
        factories,
        name,
        |transport, class, _master, live_backend| match check_session(
            transport,
            class,
            name,
            file,
            base,
            backend,
            connection,
            guard_secrets,
            live_backend,
        ) {
            Checked::Finished(attempt) => attempt,
            Checked::Report { lines, code, note } => output(lines, code).noted(note),
            Checked::RerunOverRfc => {
                rerun_over_rfc = true;
                output(Vec::new(), 0)
            }
        },
    );
    if !rerun_over_rfc {
        return first;
    }
    let second = master_session(
        OperationKind::SimulateMsag,
        Some(BackendKind::RfcSadt),
        base.is_some(),
        connection,
        factories,
        name,
        |transport, class, _master, live_backend| match check_session(
            transport,
            class,
            name,
            file,
            base,
            backend,
            connection,
            guard_secrets,
            live_backend,
        ) {
            Checked::Finished(attempt) => attempt,
            Checked::Report { lines, code, note } => output(lines, code).noted(note),
            Checked::RerunOverRfc => unreachable!("RFC SADT keeps its session"),
        },
    );
    exit_of(
        vec![first.stderr, NOTE_RFC_SWITCH.to_owned()],
        Outcome {
            status: None,
            exit: second.code,
            stdout: second.stdout,
            stderr: second.stderr,
        },
    )
}

/// The checks of one simulate session: the secret guard, render, base, plan, the stateless ADT
/// HTTP rule, the statement limit, lookup and report.
#[allow(clippy::too_many_arguments)]
pub(crate) fn check_session(
    transport: &mut dyn SadtTransport,
    class: &MessageClass,
    name: &str,
    file: &ParsedFile,
    base: Option<&str>,
    backend: Option<BackendKind>,
    connection: &Connection,
    guard_secrets: bool,
    live_backend: BackendKind,
) -> Checked {
    if guard_secrets {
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
        return Checked::Finished(preview_error_attempt(PreviewError::Refused(format!(
            "live changed: live hash {} != --base {base}",
            live.hash
        ))));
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
            NOTE_NEEDS_RFC.to_owned()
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
    if !report.refused.is_empty() {
        let mut lines = report.lines;
        lines.extend(report.refused);
        return Checked::Report {
            lines,
            code: 1,
            note,
        };
    }
    let mut lines = report.lines;
    lines.push(format!("live hash {}", live.hash));
    lines.push("SIMULATED_OK".to_owned());
    lines.push("deploy for message classes is not available yet".to_owned());
    Checked::Report {
        lines,
        code: 0,
        note,
    }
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
