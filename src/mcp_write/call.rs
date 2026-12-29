//! The MCP tool `abap_call`: what a remote-enabled function module takes and returns, the
//! argument check of `simulate`, and the call after the human confirms.
//!
//! `describe` prints the parameter lines; `simulate` checks the arguments against the module.
//! Both ask nobody and call nothing, so a client without elicitation and a `write: off`
//! connection both work. Without either flag the tool reads the facts, shows a form with every
//! argument, and after the typed module name calls the module once against the same hash. The
//! tool sits behind `mcp_run` and the exact `FUNC:NAME` entry on `mcp_run_allow`.

use super::{MAX_SUMMARY, McpTools, Settled, WriteGate, ask_form, flag, sanitize};
use crate::app::{Exit, append_note};
use crate::config::Connection;
use crate::mcp::{Session, ToolHandler, ToolResult};
use crate::mcp_read::{SECRET_REJECTED, count, required};
use crate::operation::call::{describe, execute_call, function_name, typed_facts};
use crate::operation::job::CANCELED_BEFORE_SEND;
use crate::operation::run_plan::mcp_object_gate;
use crate::transport::rfc::MAX_CALL_ROWS;
use serde_json::{Map, Value, json};

/// The rows each table of the call result keeps when `rows` is absent.
const DEFAULT_CALL_ROWS: usize = 100;

impl<G: WriteGate> McpTools<'_, G> {
    pub(super) fn call_module(
        &mut self,
        arguments: &Map<String, Value>,
        session: &mut dyn Session,
    ) -> Result<ToolResult, String> {
        let mut connection = self.read.connection(arguments)?;

        connection.policies = connection.policies.for_mcp();

        let name = function_name(required(arguments, "name")?)?;

        mcp_object_gate(&connection.policies, &connection.id, "FUNC", &name)?;

        let wants_describe = flag(arguments, "describe")?;
        let simulate = flag(arguments, "simulate")?;
        let raw_args = arguments.get("args");

        if wants_describe && simulate {
            return Err("abap_call takes describe or simulate, not both".to_owned());
        }
        if wants_describe && !matches!(raw_args, None | Some(Value::Null)) {
            return Err("abap_call takes args with simulate, not with describe".to_owned());
        }
        let rows = count(arguments, "rows", &(1..=MAX_CALL_ROWS as u32))?;

        if rows.is_some() && (wants_describe || simulate) {
            return Err(
                "abap_call takes rows with the call, not with describe or simulate".to_owned(),
            );
        }

        let rows = rows.map_or(DEFAULT_CALL_ROWS, |rows| rows as usize);
        let has_args = !matches!(raw_args, None | Some(Value::Null));
        let args = match raw_args {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(map)) => map.clone(),
            Some(_) => return Err("abap_call args must be an object".to_owned()),
        };
        if !wants_describe && !simulate && !session.can_elicit() {
            return Err(format!(
                "abap_call always needs a human confirmation and this client cannot answer one \
                 (it did not advertise elicitation, or its protocol is older than 2025-06-18); \
                 {} allows MCP calls only with it",
                connection.id
            ));
        }

        if wants_describe {
            let exit = describe(&connection, &name, self.read.factories());
            let data = json!({"type": "FUNC", "name": name});

            return Ok(self.finish(&connection, &exit, None, None, data, false, None));
        }

        let bytes = serde_json::to_string_pretty(&args)
            .map_err(|error| format!("abap_call args cannot be written: {error}"))?;
        let facts = match typed_facts(&connection, &name, bytes.as_bytes(), self.read.factories()) {
            Ok(facts) => facts,
            Err(exit) => {
                let data = json!({"type": "FUNC", "name": name});
                return Ok(self.finish(&connection, &exit, None, None, data, false, None));
            }
        };
        let summary = confirmation_text(
            &connection,
            &name,
            &facts.hash,
            bytes.as_bytes(),
            has_args,
            &args,
        )?;
        let hash = facts.hash.clone();
        let note = facts.note.clone();
        drop(facts);

        if simulate {
            let mut exit = Exit {
                code: 0,
                stdout: format!(
                    "SIMULATED_OK call FUNC {name}\nHASH {hash}\nCLIENT {} (not productive)",
                    connection.client
                ),
                stderr: String::new(),
            };
            append_note(&mut exit.stderr, note);
            let data = json!({"type": "FUNC", "name": name});

            return Ok(self.finish(&connection, &exit, None, None, data, false, None));
        }

        let cancel = session.cancel();
        let elicit = self.limits.elicit;
        let read = &mut self.read;
        ask_form(
            &connection,
            &summary,
            &name,
            elicit,
            session,
            &mut |name, args| read.call(name, args),
        )
        .map_err(|message| message.replacen("write not confirmed", "call not confirmed", 1))?;

        if cancel.is_set() {
            return Err(CANCELED_BEFORE_SEND.to_owned());
        }

        let _write = cancel.hold_write();
        let factories = self.read.factories();
        let exit = execute_call(
            &connection,
            &name,
            bytes.as_bytes(),
            None,
            Some(&hash),
            rows,
            factories,
            note,
            |_, send| send(),
        );
        let data = json!({"type": "FUNC", "name": name});

        Ok(self.finish(
            &connection,
            &exit,
            None,
            None,
            data,
            false,
            Some(Settled::new("abap_call", &name, &cancel, session)),
        ))
    }
}

/// The text a human confirms before a call, refused when it cannot be shown whole and safe.
fn confirmation_text(
    connection: &Connection,
    name: &str,
    hash: &str,
    arguments: &[u8],
    has_args: bool,
    args: &Map<String, Value>,
) -> Result<String, String> {
    let mut lines = vec![
        format!("Module: {name}"),
        format!("Connection: {}", connection.id),
        format!(
            "SAP system: {} client {}",
            connection.system_id, connection.client
        ),
        "Backend: rfc".to_owned(),
        format!("Logon user: {}", connection.user),
        format!("Source hash: {hash}"),
        "the module can change the system, also with write: off".to_owned(),
    ];

    if has_args {
        lines.push("Arguments:".to_owned());
        let text = String::from_utf8_lossy(arguments);
        for line in text.split('\n') {
            lines.push(line.to_owned());
        }
    } else {
        lines.push("Arguments: no arguments".to_owned());
    }

    // A line the form cannot show as it is is refused rather than cleaned: an invisible
    // character could hide part of the call from the human.
    for line in &lines {
        if sanitize(line, usize::MAX) != *line {
            return Err(
                "the confirmation text has control or invisible characters, which the form \
                 cannot show; remove them"
                    .to_owned(),
            );
        }
    }

    let summary = lines.join("\n");
    let length = summary.chars().count();

    if length > MAX_SUMMARY {
        return Err(format!(
            "the confirmation of this call has {length} characters; the form shows at most \
             {MAX_SUMMARY} and a call is never confirmed from a cut summary"
        ));
    }

    // JSON escaping can hide the secret from the text, so check each argument string as given.
    if connection.holds_secret(&summary) || arguments_hold_secret(connection, args) {
        return Err(SECRET_REJECTED.to_owned());
    }

    Ok(summary)
}

fn arguments_hold_secret(connection: &Connection, args: &Map<String, Value>) -> bool {
    args.iter()
        .any(|(key, value)| connection.holds_secret(key) || value_holds_secret(connection, value))
}

fn value_holds_secret(connection: &Connection, value: &Value) -> bool {
    match value {
        Value::String(text) => connection.holds_secret(text),
        Value::Array(values) => values
            .iter()
            .any(|value| value_holds_secret(connection, value)),
        Value::Object(entries) => entries.iter().any(|(key, value)| {
            connection.holds_secret(key) || value_holds_secret(connection, value)
        }),
        _ => false,
    }
}
