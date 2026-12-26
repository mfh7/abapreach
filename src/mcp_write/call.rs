//! The MCP tool `abap_call`: what a remote-enabled function module takes and returns.
//!
//! Only `describe: true` exists for now; it prints the parameter lines and calls no module. The
//! tool sits behind `mcp_run` and the exact `FUNC:NAME` entry on `mcp_run_allow`, and it asks
//! nobody, so a client without elicitation and a `write: off` connection describe too.

use super::{McpTools, WriteGate};
use crate::mcp::ToolResult;
use crate::mcp_read::required;
use crate::operation::call::{describe, function_name};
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

        if !matches!(arguments.get("describe"), Some(Value::Bool(true))) {
            return Err("abap_call needs describe: true".to_owned());
        }

        let exit = describe(&connection, &name, self.read.factories());
        let data = json!({"type": "FUNC", "name": name});

        Ok(self.finish(&connection, &exit, None, None, data, false, None))
    }
}
