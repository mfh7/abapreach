//! The MCP tool `abap_job`: the status, log and spool of one own background job through the
//! shared read operation, and `submit`, which refuses a form it cannot show, simulates a passed
//! one, or sends it once after the typed report name.
//!
//! The read actions sit behind `mcp_run` (own jobs only, no allow list); `submit` also needs the
//! exact `PROG:NAME` on `mcp_run_allow`. A submit with `simulate` reads the facts and the selection
//! screen and sends nothing; a real submit shows the job in a form and sends it once, and an MCP
//! cancel or Ctrl-C is held from the first job call until the result is settled. The tool takes
//! the single in-flight slot; status, log and spool never ask the human, a submit does. A read
//! never writes a local file (`out` and `force` are ignored).

use super::run::cut_output;
use super::{MAX_SUMMARY, McpTools, Settled, WriteGate, ask_form, flag, sanitize};
use crate::app::{append_note, stop};
use crate::config::Connection;
use crate::mcp::{Session, ToolHandler, ToolResult};
use crate::mcp_read::{SECRET_REJECTED, count, optional, required};
use crate::operation::call::merge_note;
use crate::operation::job::{
    CANCELED_BEFORE_SEND, JobRead, JobStep, SendOutcome, check_params, job_step, prompt_lines,
    read_job, send_job, simulated_exit, submit_facts,
};
use crate::operation::run_plan::{mcp_object_gate, mcp_switches, plan_changed_text};
use serde_json::{Map, Value, json};

/// The refusal of a value that would show control or invisible characters in the confirmation.
const FORM_INVISIBLE: &str = "the confirmation text has control or invisible characters, which \
                             the form cannot show; remove them";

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
        session: &mut dyn Session,
    ) -> Result<ToolResult, String> {
        let mut connection = self.read.connection(arguments)?;

        connection.policies = connection.policies.for_mcp();

        mcp_switches(&connection.policies, &connection.id)?;

        let action = required(arguments, "action")?;
        if action == "submit" {
            return self.job_submit(arguments, &connection, session);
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
            && let Some(note) = cut_output(&connection, &mut exit.stdout)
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
        session: &mut dyn Session,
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

        let simulate = flag(arguments, "simulate")?;
        check_form(connection, arguments, &step)?;
        if !simulate && !session.can_elicit() {
            return Err(format!(
                "abap_job submit always needs a human confirmation and this client cannot answer \
                 one (it did not advertise elicitation, or its protocol is older than \
                 2025-06-18); {} allows an MCP submit only with it",
                connection.id
            ));
        }

        let data = json!({"type": "JOB", "name": step.jobname});
        let (hash, mut note) = match submit_facts(connection, &step, self.read.factories()) {
            Ok(facts) => facts,
            Err(exit) => {
                return Ok(self.finish(connection, &exit, None, None, data, false, None));
            }
        };
        if let Err(mut exit) = check_params(connection, &step, self.read.factories()) {
            append_note(&mut exit.stderr, note);
            return Ok(self.finish(connection, &exit, None, None, data, false, None));
        }

        if simulate {
            let mut exit = simulated_exit(connection, &step, &hash, "params");
            append_note(&mut exit.stderr, note);

            return Ok(self.finish(connection, &exit, None, None, data, false, None));
        }

        let summary = prompt_lines(connection, &step, &hash).join("\n");
        let cancel = session.cancel();
        let elicit = self.limits.elicit;
        let read = &mut self.read;
        ask_form(
            connection,
            &summary,
            &step.program,
            elicit,
            session,
            &mut |name, args| read.call(name, args),
        )
        .map_err(|message| message.replacen("write not confirmed", "submit not confirmed", 1))?;

        if cancel.is_set() {
            return Err(CANCELED_BEFORE_SEND.to_owned());
        }

        let _write = cancel.hold_write();
        let (live_hash, second_note) = match submit_facts(connection, &step, self.read.factories())
        {
            Ok(facts) => facts,
            Err(mut exit) => {
                append_note(&mut exit.stderr, note);
                return Ok(self.finish(connection, &exit, None, None, data, false, None));
            }
        };
        merge_note(&mut note, second_note);

        if live_hash != hash {
            let mut exit = stop(plan_changed_text("source hash"));
            append_note(&mut exit.stderr, note);
            return Ok(self.finish(connection, &exit, None, None, data, false, None));
        }

        match send_job(
            connection,
            &step,
            self.read.factories(),
            note,
            Some(&cancel),
        ) {
            SendOutcome::Cancelled => Err(CANCELED_BEFORE_SEND.to_owned()),
            SendOutcome::Sent(exit) => Ok(self.finish(
                connection,
                &exit,
                None,
                None,
                data,
                false,
                Some(Settled::new("abap_job", &step.jobname, &cancel, session)),
            )),
        }
    }
}

/// The checks every submit passes before any session: no configured secret in the arguments or
/// the step, no character the form cannot show, and a form that fits `MAX_SUMMARY`.
fn check_form(
    connection: &Connection,
    arguments: &Map<String, Value>,
    step: &JobStep,
) -> Result<(), String> {
    if submit_holds_secret(connection, arguments, step) {
        return Err(SECRET_REJECTED.to_owned());
    }

    let shown = [
        connection.id.as_str(),
        connection.system_id.as_str(),
        connection.client.as_str(),
        connection.user.as_str(),
        step.program.as_str(),
        step.jobname.as_str(),
    ]
    .into_iter()
    .chain(step.variant.iter().map(String::as_str))
    .chain(
        step.params
            .iter()
            .flat_map(|(name, value)| [name.as_str(), value.as_str()]),
    );
    for value in shown {
        if sanitize(value, usize::MAX).as_str() != value {
            return Err(FORM_INVISIBLE.to_owned());
        }
    }

    let hash = "0".repeat(64);
    let length = prompt_lines(connection, step, &hash)
        .join("\n")
        .chars()
        .count();
    if length > MAX_SUMMARY {
        return Err(format!(
            "the confirmation of this job has {length} characters; the form shows at most \
             {MAX_SUMMARY} and a job is never confirmed from a cut summary"
        ));
    }

    Ok(())
}

/// Whether any argument as the client sent it, or any value the step holds, carries a configured
/// secret.
fn submit_holds_secret(
    connection: &Connection,
    arguments: &Map<String, Value>,
    step: &JobStep,
) -> bool {
    let sent = ["name", "variant", "jobname"]
        .into_iter()
        .filter_map(|key| arguments.get(key).and_then(Value::as_str))
        .any(|value| connection.holds_secret(value));
    let params_sent = arguments
        .get("params")
        .and_then(Value::as_object)
        .is_some_and(|entries| {
            entries.iter().any(|(key, value)| {
                connection.holds_secret(key)
                    || value
                        .as_str()
                        .is_some_and(|text| connection.holds_secret(text))
            })
        });
    let kept = connection.holds_secret(&step.program)
        || connection.holds_secret(&step.jobname)
        || step
            .variant
            .as_deref()
            .is_some_and(|variant| connection.holds_secret(variant))
        || step
            .params
            .iter()
            .any(|(name, value)| connection.holds_secret(name) || connection.holds_secret(value));

    sent || params_sent || kept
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
