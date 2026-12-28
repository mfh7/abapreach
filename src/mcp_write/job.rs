//! The MCP tool `abap_job`: the status, log and spool of one own background job through the
//! shared read operation, and the local refusals of `submit`.
//!
//! The read actions sit behind `mcp_run` (own jobs only, no allow list); `submit` also needs the
//! exact `PROG:NAME` on `mcp_run_allow`, and refuses after the local checks until job i-2. The
//! tool takes the single in-flight slot and never asks the human; a read never writes a local
//! file (`out` and `force` are ignored).

use super::run::cut_output;
use super::{McpTools, WriteGate};
use crate::config::Connection;
use crate::mcp::{Session, ToolResult};
use crate::mcp_read::{count, optional, required};
use crate::operation::job::{JobRead, job_step, read_job};
use crate::operation::run_plan::{mcp_object_gate, mcp_switches};
use serde_json::{Map, Value, json};

#[derive(Clone, Copy)]
enum Action {
    Status,
    Log,
    Spool,
}

impl<G: WriteGate> McpTools<'_, G> {
    pub(super) fn job(
        &mut self,
        arguments: &Map<String, Value>,
        _session: &mut dyn Session,
    ) -> Result<ToolResult, String> {
        let mut connection = self.read.connection(arguments)?;

        connection.policies = connection.policies.for_mcp();

        mcp_switches(&connection.policies, &connection.id)?;

        let action = required(arguments, "action")?;
        if action == "submit" {
            return self.job_submit(arguments, &connection);
        }
        let action = match action {
            "status" => Action::Status,
            "log" => Action::Log,
            "spool" => Action::Spool,
            _ => return Err("abap_job action must be status, log, spool or submit".to_owned()),
        };
        let jobname = required(arguments, "jobname")?;
        let jobcount = required(arguments, "jobcount")?;
        let step = count(arguments, "step", &(1..=2147483647))?;

        if step.is_some() && !matches!(action, Action::Spool) {
            return Err("abap_job takes step with action spool only".to_owned());
        }

        let read = match action {
            Action::Status => JobRead::Status,
            Action::Log => JobRead::Log,
            Action::Spool => JobRead::Spool {
                step: step.unwrap_or(1),
                out: None,
                force: false,
            },
        };
        let mut exit = read_job(&connection, read, jobname, jobcount, self.read.factories());

        if matches!(action, Action::Log)
            && let Some(note) = cut_output(&mut exit.stdout)
        {
            exit.stderr = if exit.stderr.is_empty() {
                note
            } else {
                format!("{}\n{note}", exit.stderr)
            };
        }
        if matches!(action, Action::Spool) && exit.stderr.contains("; use --out <FILE>") {
            exit.stderr = exit
                .stderr
                .split('\n')
                .map(|line| line.strip_suffix("; use --out <FILE>").unwrap_or(line))
                .collect::<Vec<_>>()
                .join("\n");
        }

        Ok(self.finish(
            &connection,
            &exit,
            None,
            None,
            json!({"type": "JOB", "name": jobname}),
            false,
            None,
        ))
    }

    fn job_submit(
        &mut self,
        arguments: &Map<String, Value>,
        connection: &Connection,
    ) -> Result<ToolResult, String> {
        if arguments
            .get("jobcount")
            .is_some_and(|value| !value.is_null())
        {
            return Err("abap_job takes jobcount with action status, log or spool only".to_owned());
        }
        if count(arguments, "step", &(1..=2147483647))?.is_some() {
            return Err("abap_job takes step with action spool only".to_owned());
        }

        let name = required(arguments, "name")?;
        let variant = optional(arguments, "variant")?;
        let jobname = optional(arguments, "jobname")?;
        let params = submit_params(arguments)?;
        let step = job_step(name, variant, &params, jobname, true).map_err(|message| {
            message
                .replace("--param", "params")
                .replace("--variant", "variant")
        })?;

        mcp_object_gate(&connection.policies, &connection.id, "PROG", &step.program)?;

        if connection.rfc.is_none() {
            return Err(format!(
                "job needs an RFC connection; connection {} has none",
                connection.id
            ));
        }
        if let Err(reason) = self.read.factories().rfc_library(connection) {
            return Err(format!("job needs the SAP RFC library: {reason}"));
        }

        Err("abap_job submit is not available yet".to_owned())
    }
}

/// The `NAME=VALUE` parameters of a submit, refusing a key that holds `=` so it cannot split
/// into another name.
fn submit_params(arguments: &Map<String, Value>) -> Result<Vec<String>, String> {
    let entries = match arguments.get("params") {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Object(entries)) => entries,
        Some(_) => return Err("abap_job params must be an object".to_owned()),
    };
    let mut params = Vec::with_capacity(entries.len());
    for (key, value) in entries {
        let Some(value) = value.as_str() else {
            return Err("abap_job params values must be strings".to_owned());
        };
        if key.contains('=') {
            let name = key.trim().to_ascii_uppercase();
            return Err(format!(
                "parameter name must be 1-8 characters of A-Z, 0-9 and _: {name:?}"
            ));
        }
        params.push(format!("{key}={value}"));
    }
    Ok(params)
}
