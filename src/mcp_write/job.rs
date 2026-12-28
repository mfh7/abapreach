//! The MCP tool `abap_job`: the status, log and spool of one own background job through the
//! shared read operation.
//!
//! The tool sits behind `mcp_run` (own jobs only, no allow list) and takes the single in-flight
//! slot. It never asks the human and never writes a local file: `out` and `force` are ignored.

use super::run::cut_output;
use super::{McpTools, WriteGate};
use crate::mcp::{Session, ToolResult};
use crate::mcp_read::{count, required};
use crate::operation::job::{JobRead, read_job};
use crate::operation::run_plan::mcp_switches;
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

        let action = match required(arguments, "action")? {
            "status" => Action::Status,
            "log" => Action::Log,
            "spool" => Action::Spool,
            _ => return Err("abap_job action must be status, log or spool".to_owned()),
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
}
