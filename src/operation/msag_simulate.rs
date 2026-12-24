//! Message class deploy simulate: the plan, the live hash and the data previews behind a
//! message class deploy.

use crate::adt::MessageClass;
use crate::app::{Attempt, Exit, Factories, preview_error_attempt};
use crate::backend::{BackendKind, OperationKind};
use crate::config::Connection;
use crate::domain::Outcome;
use crate::operation::delete_remains::SESSION_PREVIEWS;
use crate::operation::dictionary::PreviewError;
use crate::operation::msag::{holds_raw_secret, master_session, render};
use crate::operation::msag_lookup::{lookup, previews};
use crate::operation::msag_plan::{ParsedFile, Plan, plan};
use crate::operation::msag_report::report;
use crate::policy::Policies;
use crate::transport::SadtTransport;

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
    master_session(
        OperationKind::SimulateMsag,
        backend,
        base.is_some(),
        connection,
        factories,
        name,
        |transport, class, _master, backend| {
            run(
                transport,
                class,
                backend,
                name,
                file,
                base,
                &connection.policies,
                guard_secrets.then_some(connection),
            )
        },
    )
}

#[allow(clippy::too_many_arguments)]
fn run(
    transport: &mut dyn SadtTransport,
    class: &MessageClass,
    backend: BackendKind,
    name: &str,
    file: &ParsedFile,
    base: Option<&str>,
    policies: &Policies,
    secret_guard: Option<&Connection>,
) -> Attempt {
    if let Some(connection) = secret_guard {
        let live = std::iter::once(class.description.as_str()).chain(
            class
                .messages
                .iter()
                .filter_map(|message| message.text.as_deref()),
        );
        let file_texts = std::iter::once(file.description.as_str())
            .chain(file.messages.iter().map(|message| message.1.as_str()));

        if holds_raw_secret(connection, live) || holds_raw_secret(connection, file_texts) {
            return preview_error_attempt(PreviewError::Refused(
                "payload contains a configured secret".to_owned(),
            ));
        }
    }
    let live = match render(class) {
        Ok(file) => file,
        Err(message) => {
            return preview_error_attempt(PreviewError::Rejected(format!(
                "cannot render the message class: {message}"
            )));
        }
    };
    if let Some(base) = base
        && !base.eq_ignore_ascii_case(&live.hash)
    {
        return preview_error_attempt(PreviewError::Refused(format!(
            "live changed: live hash {} != --base {base}",
            live.hash
        )));
    }
    let plan = match plan(file, class) {
        Ok(plan) => plan,
        Err(message) => return preview_error_attempt(PreviewError::Rejected(message)),
    };
    if backend == BackendKind::RfcSadt {
        let needed = previews(&plan);
        if needed > SESSION_PREVIEWS {
            return preview_error_attempt(PreviewError::Rejected(format!(
                "the change needs {needed} data previews, one RFC connection takes {SESSION_PREVIEWS}: use ADT HTTP, or change fewer messages at a time"
            )));
        }
    }
    let findings = match lookup(transport, name, &file.master_language, &plan, policies) {
        Ok(findings) => findings,
        Err(message) => return preview_error_attempt(PreviewError::Rejected(message)),
    };
    let report = report(&plan, &findings);
    if !report.refused.is_empty() {
        let mut lines = report.lines;
        lines.extend(report.refused);
        return output(lines, 1);
    }
    if plan == Plan::default() {
        return output(report.lines, 0);
    }
    let mut lines = report.lines;
    lines.push(format!("live hash {}", live.hash));
    lines.push("SIMULATED_OK".to_owned());
    lines.push("deploy for message classes is not available yet".to_owned());
    output(lines, 0)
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
