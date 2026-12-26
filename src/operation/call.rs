//! `call FUNC <NAME> --describe`: the typed parameters of a remote-enabled function module. The
//! SADT transport checks the client and `TFDIR` before the function layer describes the module.

use crate::app::{Exit, Factories, append_note, end_session, stop};
use crate::backend::Failure;
use crate::config::Connection;
use crate::hash::validate_name_within;
use crate::operation::call_describe::describe_lines;
use crate::operation::read_table::{ReadTableError, fetch};
use crate::operation::run::{Stop, check_client};
use crate::operation::transport_check::printable;
use crate::policy::RunPolicy;
use crate::transport::SadtTransport;
use crate::transport::rfc::FunctionApi;
use clap::ValueEnum;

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
