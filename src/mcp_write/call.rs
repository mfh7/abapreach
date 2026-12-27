//! The MCP tool `abap_call`: what a remote-enabled function module takes and returns, and the
//! argument check of `simulate`.
//!
//! `describe` prints the parameter lines; `simulate` checks the arguments against the module.
//! Neither calls a module or asks anyone, so a client without elicitation and a `write: off`
//! connection both work. The tool sits behind `mcp_run` and the exact `FUNC:NAME` entry on
//! `mcp_run_allow`.

use super::{McpTools, WriteGate, flag};
use crate::app::{Exit, append_note};
use crate::mcp::ToolResult;
use crate::mcp_read::required;
use crate::operation::call::{describe, function_name, typed_facts};
use crate::operation::run_plan::mcp_object_gate;
use serde_json::{Map, Value, json};

impl<G: WriteGate> McpTools<'_, G> {
    pub(super) fn call_module(
        &mut self,
        arguments: &Map<String, Value>,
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
        let args = match raw_args {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(map)) => map.clone(),
            Some(_) => return Err("abap_call args must be an object".to_owned()),
        };
        if !wants_describe && !simulate {
            return Err("abap_call needs describe or simulate".to_owned());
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
        let mut exit = Exit {
            code: 0,
            stdout: format!(
                "SIMULATED_OK call FUNC {name}\nHASH {}\nCLIENT {} (not productive)",
                facts.hash, connection.client
            ),
            stderr: String::new(),
        };
        append_note(&mut exit.stderr, facts.note);
        let data = json!({"type": "FUNC", "name": name});

        Ok(self.finish(&connection, &exit, None, None, data, false, None))
    }
}
