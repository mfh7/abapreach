//! `read TRAN` through the data preview: TSTC, TSTCT and TADIR by SELECT.
use crate::app::{Attempt, Exit, Factories, end_session, route, stop};
use crate::backend::{BackendKind, Failure, OperationKind};
use crate::config::Connection;
use crate::domain::{Outcome, Status};
use crate::operation::dictionary::PreviewError;
use crate::operation::language::sap_language;
use crate::operation::read::{emit_lines, package_value, stamp_package};
use crate::operation::read_table::{CLI_MAX_ROWS, TableData};
use crate::operation::runner_tran::{self, TranRead};
use crate::operation::sql;
use crate::transport::SadtTransport;
use std::path::Path;

pub enum Fallback<'a> {
    Class,
    /// CLI `--no-write`: the NOTE on stderr, then the STOP of `--no-write`, exit 2.
    NoWrite,
    /// CLI connection with `write: off`: the NOTE, then the policy STOP.
    WriteOff(&'a str),
    /// MCP with `mcp_write: off`: the refusal text for the connection id.
    Off(&'a str),
}

pub fn read(
    connection: &Connection,
    explicit: Option<BackendKind>,
    request: &TranRead<'_>,
    factories: &mut dyn Factories,
    fallback: Fallback<'_>,
) -> Exit {
    let name = request.name.to_ascii_uppercase();
    let mut refused: Option<String> = None;
    let preview_exit = route(
        OperationKind::ReadTable,
        explicit,
        false,
        connection,
        factories,
        |transport, _, _, _| {
            refused = None;
            let result = preview(transport, connection, &name, request.out);
            let note = end_session(transport);
            let attempt = match result {
                Ok(outcome) => Attempt {
                    outcome,
                    failure: None,
                    fallback_allowed: false,
                    detail: None,
                },
                Err(error) => classify(error, &mut refused),
            };
            attempt.noted(note)
        },
    );
    let Some(reason) = refused else {
        return preview_exit;
    };
    let note =
        format!("NOTE: read TRAN by data preview failed ({reason}); using the temporary class");
    match fallback {
        Fallback::Class => {
            let read = TranRead {
                name: &name,
                out: request.out,
            };
            let class = runner_tran::read(connection, explicit, &read, factories);
            Exit {
                code: class.code,
                stdout: class.stdout,
                stderr: join(&[&preview_exit.stderr, &note, &class.stderr]),
            }
        }
        Fallback::NoWrite => {
            let stopped =
                stop("read TRAN needs a temporary class in $TMP, which --no-write refuses");
            Exit {
                stderr: join(&[&preview_exit.stderr, &note, &stopped.stderr]),
                ..stopped
            }
        }
        Fallback::WriteOff(id) => {
            let stopped = stop(format!(
                "read TRAN needs a temporary class in $TMP, which policy write: off refuses for {id}"
            ));
            Exit {
                stderr: join(&[&preview_exit.stderr, &note, &stopped.stderr]),
                ..stopped
            }
        }
        Fallback::Off(id) => stop(format!(
            "reading TRAN needs a temporary class; mcp_write is off for {id}"
        )),
    }
}

fn join(blocks: &[&str]) -> String {
    blocks
        .iter()
        .filter(|block| !block.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join("\n")
}

/// `Refused`, `Rejected` and `Failed` with `Validation` (for example HTTP 403) fall back; a 401,
/// a connectivity failure or a lost reply ends the read.
fn classify(error: PreviewError, refused: &mut Option<String>) -> Attempt {
    match error {
        PreviewError::Refused(message)
        | PreviewError::Rejected(message)
        | PreviewError::Failed {
            failure: Failure::Validation,
            message,
        } => {
            *refused = Some(message);
            Attempt {
                outcome: Outcome {
                    status: None,
                    exit: 0,
                    stdout: String::new(),
                    stderr: String::new(),
                },
                failure: None,
                fallback_allowed: false,
                detail: None,
            }
        }
        PreviewError::Failed { failure, message } => Attempt::failed(message, failure),
    }
}

fn column<'a>(data: &'a TableData, name: &str) -> Result<Vec<&'a str>, PreviewError> {
    let index = data.column(name).ok_or_else(|| PreviewError::Failed {
        failure: Failure::Validation,
        message: format!("the data preview returned no {name} column"),
    })?;
    Ok(data
        .rows
        .iter()
        .map(|row| row[index].trim_matches(' '))
        .collect())
}

fn first(data: &TableData, name: &str) -> Result<String, PreviewError> {
    Ok(column(data, name)?
        .first()
        .map_or(String::new(), |value| (*value).to_owned()))
}

fn error(message: String) -> Outcome {
    Outcome {
        status: None,
        exit: 1,
        stdout: String::new(),
        stderr: format!("ERROR: {message}"),
    }
}

fn preview(
    transport: &mut dyn SadtTransport,
    connection: &Connection,
    name: &str,
    out: &Path,
) -> Result<Outcome, PreviewError> {
    let policies = &connection.policies;
    let Some(key) = sap_language(&connection.lang) else {
        return Err(PreviewError::Rejected(format!(
            "language code {:?} is not a known SAP language code",
            connection.lang
        )));
    };
    let mut fetch = |text: String, rows: u32| {
        let query = sql::Query::new(&text, rows, CLI_MAX_ROWS, policies).map_err(|message| {
            PreviewError::Refused(format!("{message}; no statement was sent"))
        })?;
        sql::run(transport, query, policies)
    };
    let tstc = fetch(
        format!("SELECT PGMNA, DYPNO, CINFO FROM TSTC WHERE TCODE = '{name}'"),
        1,
    )?;
    if tstc.rows.is_empty() {
        return Ok(error(format!("Transaction {name} does not exist (TSTC)")));
    }
    let program = first(&tstc, "PGMNA")?;
    let dynpro = first(&tstc, "DYPNO")?;
    let cinfo = first(&tstc, "CINFO")?;
    let tstct = fetch(
        format!("SELECT TTEXT FROM TSTCT WHERE SPRSL = '{key}' AND TCODE = '{name}'"),
        1,
    )?;
    let text = first(&tstct, "TTEXT")?;
    let tadir = fetch(
        format!(
            "SELECT DEVCLASS FROM TADIR WHERE PGMID = 'R3TR' AND OBJECT = 'TRAN' \
                 AND OBJ_NAME = '{name}'"
        ),
        1,
    )?;
    let package = first(&tadir, "DEVCLASS")?;
    let mut warning = None;
    if tstct.rows.is_empty() {
        let languages = fetch(
            format!("SELECT DISTINCT SPRSL FROM TSTCT WHERE TCODE = '{name}'"),
            100,
        )?;
        let keys: Vec<&str> = column(&languages, "SPRSL")?
            .into_iter()
            .filter(|key| !key.is_empty())
            .collect();
        if !keys.is_empty() {
            warning = Some(format!(
                "W: no text in language {}; the transaction has texts in: {}",
                connection.lang,
                keys.join(", ")
            ));
        }
    }
    let lines = vec![
        format!("TRAN {name}"),
        format!("program={program}"),
        format!("dynpro={dynpro}"),
        format!("cinfo={cinfo}"),
        format!("text={text}"),
        format!("package={package}"),
    ];
    if lines.iter().any(|line| line.chars().any(char::is_control)) {
        return Ok(error(
            "the data preview returned a line with a control character".to_owned(),
        ));
    }
    let written = match emit_lines(&lines, None, out, None) {
        Ok(written) => written,
        Err(written) => return Ok(error(written.message)),
    };
    let (stdout, package_warning) = stamp_package(&written.stdout, package_value(&package));
    let stderr = warning
        .into_iter()
        .chain(package_warning)
        .collect::<Vec<_>>()
        .join("\n");
    Ok(Outcome {
        status: Some(Status::Active),
        exit: 0,
        stdout,
        stderr,
    })
}
