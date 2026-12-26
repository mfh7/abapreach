//! `call FUNC <NAME> --describe`: the typed parameters of a remote-enabled function module. The
//! SADT transport checks the client and `TFDIR` before the function layer describes the module.

use crate::app::{Exit, Factories, append_note, end_session, stop};
use crate::backend::Failure;
use crate::config::Connection;
use crate::hash::validate_name_within;
use crate::operation::call_describe::describe_lines;
use crate::operation::read_table::{ReadTableError, fetch};
use crate::operation::run::{Stop, check_client};
use crate::operation::run_plan::{plan_changed_text, plan_mismatch_text};
use crate::operation::transport_check::printable;
use crate::policy::RunPolicy;
use crate::transport::SadtTransport;
use crate::transport::rfc::FunctionApi;
use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// The object kinds `call` accepts.
#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub enum Kind {
    #[value(name = "FUNC")]
    Func,
}

/// The upper-case function module name, after the 30-character name rule.
pub fn function_name(name: &str) -> Result<String, String> {
    let name = name.to_ascii_uppercase();

    validate_name_within(&name, 30)?;

    Ok(name)
}

/// Steps 1 and 2 of every `call` action: refuse a productive client and read `TFDIR-FMODE`.
/// Tickets 3b to 3d call this again on the same session.
pub fn check_remote_function(
    transport: &mut dyn SadtTransport,
    client: &str,
    name: &str,
) -> Result<(), Stop> {
    check_client(transport, client)?;

    let query = format!("SELECT FMODE FROM TFDIR WHERE FUNCNAME = '{name}'");
    let data = fetch(transport, "TFDIR", &query, 1).map_err(read_stop)?;
    let Some(row) = data.rows.first() else {
        return Err(Stop::Rejected(format!(
            "function module {name} does not exist"
        )));
    };
    let Some(mode) = data.column("FMODE").and_then(|index| row.get(index)) else {
        return Err(Stop::Failed {
            failure: Failure::Validation,
            message: "the TFDIR reply has no FMODE column".to_owned(),
        });
    };

    if mode.trim() != "R" {
        return Err(Stop::Rejected(format!(
            "function module {name} is not remote-enabled"
        )));
    }

    Ok(())
}

fn read_stop(error: ReadTableError) -> Stop {
    match error {
        ReadTableError::Failed { failure, message } => Stop::Failed { failure, message },
        ReadTableError::Rejected(message) => Stop::Failed {
            failure: Failure::Validation,
            message,
        },
    }
}

fn error_exit(message: &str) -> Exit {
    Exit {
        code: 1,
        stdout: String::new(),
        stderr: format!("ERROR: {}", printable(message)),
    }
}

fn rejected_exit(message: &str) -> Exit {
    Exit {
        code: 1,
        stdout: String::new(),
        stderr: format!("REJECTED: {}", printable(message)),
    }
}

fn stop_exit(reason: Stop) -> Exit {
    match reason {
        Stop::Rejected(message) => rejected_exit(&message),
        Stop::Failed { message, .. } => error_exit(&message),
    }
}

fn with_note(mut exit: Exit, note: Option<String>) -> Exit {
    append_note(&mut exit.stderr, note);

    exit
}

/// The version of the call plan file; a file of another version is refused.
const PLAN_VERSION: u32 = 1;

/// The plan file of a `call`: written by `--simulate`, read by the call that follows. It binds
/// the connection, the client, the module, its active source hash and the arguments hash, and
/// holds no argument value.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CallPlan {
    pub version: u32,
    pub conn: String,
    pub client: String,
    /// The backend token the simulate ran on; the call is pinned to it.
    pub backend: String,
    pub kind: String,
    pub name: String,
    pub hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args_sha256: Option<String>,
}

impl CallPlan {
    /// Reads the plan file of a call.
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|error| format!("plan file cannot be read: {}: {error}", path.display()))?;
        let plan: Self = serde_json::from_str(&text)
            .map_err(|error| format!("plan file cannot be read: {}: {error}", path.display()))?;

        if plan.version != PLAN_VERSION {
            return Err(format!(
                "plan file {} has version {}; this program writes version {PLAN_VERSION}; \
                 simulate again",
                path.display(),
                plan.version
            ));
        }

        Ok(plan)
    }

    /// Writes the plan file; an existing file is replaced.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let json = serde_json::to_string_pretty(self).map_err(|error| error.to_string())?;

        std::fs::write(path, json)
            .map_err(|error| format!("plan file cannot be written: {}: {error}", path.display()))
    }

    /// The first argument field this plan and `expected` differ on, as the mismatch text, or
    /// `None` when they agree. The source hash is not looked at here.
    pub fn argument_mismatch(&self, expected: &Self) -> Option<String> {
        [
            ("conn", self.conn == expected.conn),
            ("client", self.client == expected.client),
            ("backend", self.backend == expected.backend),
            ("kind", self.kind == expected.kind),
            ("name", self.name == expected.name),
            ("args_sha256", self.args_sha256 == expected.args_sha256),
        ]
        .into_iter()
        .find_map(|(field, equal)| (!equal).then(|| plan_mismatch_text(field)))
    }

    /// The changed-source text when `live_hash` is not the hash the plan binds, or `None` when
    /// they match.
    pub fn source_mismatch(&self, live_hash: &str) -> Option<String> {
        (self.hash != live_hash).then(|| plan_changed_text("source hash"))
    }
}

/// Prints the parameter lines of a remote-enabled function module without calling it.
pub fn describe(connection: &Connection, name: &str, factories: &mut dyn Factories) -> Exit {
    let name = match function_name(name) {
        Ok(name) => name,
        Err(message) => return stop(printable(&message)),
    };

    if connection.policies.run == RunPolicy::Off {
        return stop(format!("run is off for {} (policy run)", connection.id));
    }
    if connection.rfc.is_none() {
        return stop(format!(
            "call needs an RFC connection; connection {} has none",
            connection.id
        ));
    }
    if let Err(reason) = factories.rfc_library(connection) {
        return stop(format!("call needs the SAP RFC library: {reason}"));
    }

    let mut transport = match factories.rfc(connection) {
        Ok(transport) => transport,
        Err(error) => return error_exit(&error.to_string()),
    };
    let checked = check_remote_function(&mut *transport, &connection.client, &name);
    let note = end_session(&mut *transport);
    if let Err(reason) = checked {
        return with_note(stop_exit(reason), note);
    }

    let mut api = match factories.function_api(connection) {
        Ok(api) => api,
        Err(error) => return with_note(error_exit(&error.to_string()), note),
    };
    let function = match api.describe_function_types(&name) {
        Ok(Some(function)) => function,
        Ok(None) => {
            return with_note(
                rejected_exit(&format!("function module {name} does not exist")),
                note,
            );
        }
        Err(error) => return with_note(error_exit(&error.to_string()), note),
    };

    with_note(
        Exit {
            code: 0,
            stdout: describe_lines(&function).join("\n"),
            stderr: String::new(),
        },
        note,
    )
}
