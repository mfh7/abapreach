//! `call FUNC <NAME>`: the typed parameters of a remote-enabled function module, the simulate
//! that checks the arguments against it and writes the plan file, and the call that sends the
//! arguments once. The SADT transport checks the client and `TFDIR` before the function layer
//! describes the module.

use crate::app::{Exit, Factories, append_note, end_session, stop};
use crate::backend::{BackendKind, Failure};
use crate::cli::ObjectKind;
use crate::config::{Connection, scrub};
use crate::hash::{local_source_lines, source_hash, validate_name_within};
use crate::mcp_read::SECRET_REJECTED;
use crate::operation::call_args::typed_call;
use crate::operation::call_describe::describe_lines;
use crate::operation::call_result::call_result;
use crate::operation::deploy::{CancelFlag, INTERRUPT_EXIT_CODE};
use crate::operation::read::resolve_group;
use crate::operation::read_table::{MAX_OUTPUT_BYTES, ReadTableError, fetch};
use crate::operation::run::{RUN_UNKNOWN, Stop, WAIT_TEXT, check_client, get, join_lines};
use crate::operation::run_plan::{cli_gate_for, plan_changed_text, plan_mismatch_text};
use crate::operation::text::is_dropped;
use crate::operation::transport_check::printable;
use crate::policy::{Confirmer, RunPolicy, Terminal, WritePolicy};
use crate::transport::rfc::{FunctionApi, TypedCall, TypedFunction, TypedResult, TypedValue};
use crate::transport::{SadtTransport, TransportError};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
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
/// The `describe` path and every active source check run this check, each on the transport it was
/// given.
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

/// The checks every `call` shares before any connection: the name rule, `run` not off, an RFC
/// connection and its library. A failure is the `STOP` to return.
fn call_preconditions(
    connection: &Connection,
    name: &str,
    factories: &mut dyn Factories,
) -> Result<String, Exit> {
    let name = function_name(name).map_err(|message| stop(printable(&message)))?;

    if connection.policies.run == RunPolicy::Off {
        return Err(stop(format!(
            "run is off for {} (policy run)",
            connection.id
        )));
    }
    if connection.rfc.is_none() {
        return Err(stop(format!(
            "call needs an RFC connection; connection {} has none",
            connection.id
        )));
    }
    if let Err(reason) = factories.rfc_library(connection) {
        return Err(stop(format!("call needs the SAP RFC library: {reason}")));
    }

    Ok(name)
}

/// What the facts step read and prepared: the active source hash, the session note and the
/// module description with the typed arguments.
pub struct CallFacts {
    pub hash: String,
    pub note: Option<String>,
    pub api: Box<dyn FunctionApi>,
    pub function: TypedFunction,
    pub typed: TypedCall,
}

/// Runs the preconditions, reads the active source hash and the module description, and checks
/// the arguments against the description. A failure is the `Exit` to return.
pub fn typed_facts(
    connection: &Connection,
    name: &str,
    arguments: &[u8],
    factories: &mut dyn Factories,
) -> Result<CallFacts, Exit> {
    let name = call_preconditions(connection, name, factories)?;
    let (hash, note) = read_facts(connection, &name, factories)?;
    let (api, function, typed) = match describe_and_type(connection, &name, arguments, factories) {
        Ok(prepared) => prepared,
        Err(exit) => return Err(with_note(exit, note)),
    };

    Ok(CallFacts {
        hash,
        note,
        api,
        function,
        typed,
    })
}

/// Prints the parameter lines of a remote-enabled function module without calling it.
pub fn describe(connection: &Connection, name: &str, factories: &mut dyn Factories) -> Exit {
    let name = match call_preconditions(connection, name, factories) {
        Ok(name) => name,
        Err(exit) => return exit,
    };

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

/// Checks the arguments against the module description and writes the plan file of the later
/// call. No module is called.
pub fn simulate(
    connection: &Connection,
    name: &str,
    args: Option<&Path>,
    plan: Option<&Path>,
    factories: &mut dyn Factories,
) -> Exit {
    let name = match call_preconditions(connection, name, factories) {
        Ok(name) => name,
        Err(exit) => return exit,
    };

    if let Err(message) = cli_gate_for("call", &connection.policies, &connection.id, true, plan) {
        return stop(printable(&message));
    }

    let arguments = match read_arguments(args) {
        Ok(arguments) => arguments,
        Err(message) => return stop(printable(&message)),
    };

    let mut transport = match factories.rfc(connection) {
        Ok(transport) => transport,
        Err(error) => return error_exit(&error.to_string()),
    };
    let inspected = active_source_hash(&mut *transport, connection, &name);
    let note = end_session(&mut *transport);
    let hash = match inspected {
        Ok(hash) => hash,
        Err(reason) => return with_note(stop_exit(reason), note),
    };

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
    if let Err(message) = typed_call(&function, &arguments) {
        return with_note(stop(printable(&message)), note);
    }

    let mut stdout = format!(
        "SIMULATED_OK call FUNC {name}\nHASH {hash}\nCLIENT {} (not productive)",
        connection.client
    );
    let plan_file = CallPlan {
        version: PLAN_VERSION,
        conn: connection.id.clone(),
        client: connection.client.clone(),
        backend: BackendKind::RfcSadt.token().to_owned(),
        kind: "FUNC".to_owned(),
        name,
        hash,
        args_sha256: args.map(|_| sha256_hex_bytes(&arguments)),
    };
    if let Some(path) = plan {
        if let Err(message) = plan_file.save(path) {
            return with_note(error_exit(&message), note);
        }
        stdout.push_str(&format!("\nplan -> {}", path.display()));
    }

    with_note(
        Exit {
            code: 0,
            stdout,
            stderr: String::new(),
        },
        note,
    )
}

/// Calls the module once with the typed arguments and prints the result as JSON. Nothing is
/// retried: a lost reply is `RUN_UNKNOWN`.
pub fn call(
    connection: &Connection,
    name: &str,
    args: Option<&Path>,
    plan: Option<&Path>,
    rows: usize,
    factories: &mut dyn Factories,
) -> Exit {
    call_with_confirmer(connection, name, args, plan, rows, factories, &Terminal)
}

/// [`call`] with the confirmer the `write: off` question asks on.
pub(crate) fn call_with_confirmer(
    connection: &Connection,
    name: &str,
    args: Option<&Path>,
    plan: Option<&Path>,
    rows: usize,
    factories: &mut dyn Factories,
    confirmer: &dyn Confirmer,
) -> Exit {
    let name = match call_preconditions(connection, name, factories) {
        Ok(name) => name,
        Err(exit) => return exit,
    };

    if let Err(message) = cli_gate_for("call", &connection.policies, &connection.id, false, plan) {
        return stop(printable(&message));
    }
    let asks = connection.policies.write == WritePolicy::Off;
    if asks && !confirmer.interactive() {
        return stop(format!(
            "call on {} asks before it calls and needs a terminal (policy write: off)",
            connection.id
        ));
    }

    let arguments = match read_arguments(args) {
        Ok(arguments) => arguments,
        Err(message) => return stop(printable(&message)),
    };
    // The source hash is compared after the facts are read, so the expected plan leaves it out.
    let expected = CallPlan {
        version: PLAN_VERSION,
        conn: connection.id.clone(),
        client: connection.client.clone(),
        backend: BackendKind::RfcSadt.token().to_owned(),
        kind: "FUNC".to_owned(),
        name: name.clone(),
        hash: String::new(),
        args_sha256: args.map(|_| sha256_hex_bytes(&arguments)),
    };
    let loaded = match plan {
        Some(path) => match CallPlan::load(path) {
            Ok(plan) => match plan.argument_mismatch(&expected) {
                Some(message) => return stop(printable(&message)),
                None => Some(plan),
            },
            Err(message) => return stop(printable(&message)),
        },
        None => None,
    };

    let mut transport = match factories.rfc(connection) {
        Ok(transport) => transport,
        Err(error) => return error_exit(&error.to_string()),
    };
    let inspected = active_source_hash(&mut *transport, connection, &name);
    let note = end_session(&mut *transport);
    let hash = match inspected {
        Ok(hash) => hash,
        Err(reason) => return with_note(stop_exit(reason), note),
    };
    if let Some(plan) = &loaded
        && let Some(message) = plan.source_mismatch(&hash)
    {
        return with_note(stop(printable(&message)), note);
    }

    if asks {
        let prepared = match describe_and_type(connection, &name, &arguments, factories) {
            Ok(prepared) => prepared,
            Err(exit) => return with_note(exit, note),
        };
        drop(prepared);
        let prompt = prompt_text(connection, &name, &hash, &arguments, args.is_some());
        if !confirmer.confirm(&prompt) {
            return with_note(
                rejected_exit("call declined at the prompt; nothing was sent"),
                note,
            );
        }
        let reloaded = match load_plan_for_call(plan, &expected) {
            Ok(plan) => plan,
            Err(message) => return with_note(stop(printable(&message)), note),
        };

        return execute_call(
            connection,
            &name,
            &arguments,
            reloaded.as_ref(),
            Some(&hash),
            rows,
            factories,
            note,
            hold_run_guard,
        );
    }

    execute_call(
        connection,
        &name,
        &arguments,
        loaded.as_ref(),
        None,
        rows,
        factories,
        note,
        hold_run_guard,
    )
}

/// Calls the module once with the typed arguments and prints the result as JSON. With
/// `expected_hash`, `read_facts` runs first and its hash must match; the plan, when given, must
/// still bind that hash. The guard holds its interrupt scope around the one call.
#[allow(clippy::too_many_arguments)]
pub fn execute_call<F>(
    connection: &Connection,
    name: &str,
    arguments: &[u8],
    plan: Option<&CallPlan>,
    expected_hash: Option<&str>,
    rows: usize,
    factories: &mut dyn Factories,
    note: Option<String>,
    guard: F,
) -> Exit
where
    F: FnOnce(
        &CancelFlag,
        &mut dyn FnMut() -> Result<TypedResult, TransportError>,
    ) -> Result<TypedResult, TransportError>,
{
    let mut note = note;
    if let Some(expected_hash) = expected_hash {
        let (live_hash, close_note) = match read_facts(connection, name, factories) {
            Ok(result) => result,
            Err(exit) => return with_note(exit, note),
        };
        merge_note(&mut note, close_note);
        if live_hash != expected_hash {
            return with_note(stop(printable(&plan_changed_text("source hash"))), note);
        }
        if let Some(plan) = plan
            && let Some(message) = plan.source_mismatch(&live_hash)
        {
            return with_note(stop(printable(&message)), note);
        }
    }
    let (mut api, function, typed) = match describe_and_type(connection, name, arguments, factories)
    {
        Ok(prepared) => prepared,
        Err(exit) => return with_note(exit, note),
    };
    let cancel = factories.cancel();
    let result = {
        let mut send = || api.call_function_typed(&typed);

        guard(&cancel, &mut send)
    };
    let interrupted = cancel.run_interrupted();
    let result = match result {
        Ok(result) => result,
        Err(error) => return finish_call(call_error_exit(&error), interrupted, note),
    };
    let rendered = match call_result(&function, &result, rows, MAX_OUTPUT_BYTES) {
        Ok(rendered) => rendered,
        Err(message) => {
            return finish_call(
                Exit {
                    code: 1,
                    stdout: String::new(),
                    stderr: format!("ERROR: {}; the module has run", printable(&message)),
                },
                interrupted,
                note,
            );
        }
    };
    if result_holds_secret(connection, &rendered.json, &result) {
        return finish_call(
            Exit {
                code: 1,
                stdout: String::new(),
                stderr: format!("{SECRET_REJECTED}; the module has run"),
            },
            interrupted,
            note,
        );
    }
    if rendered.json.len() > MAX_OUTPUT_BYTES {
        return finish_call(
            Exit {
                code: 1,
                stdout: String::new(),
                stderr: format!(
                    "ERROR: the result is {} bytes, over the limit of {MAX_OUTPUT_BYTES} bytes; \
                     the module has run",
                    rendered.json.len()
                ),
            },
            interrupted,
            note,
        );
    }
    let mut stderr = rendered.warnings;
    stderr.push("W: call is not a dry run: what the module writes stays written".to_owned());

    finish_call(
        Exit {
            code: 0,
            stdout: rendered.json,
            stderr: stderr.join("\n"),
        },
        interrupted,
        note,
    )
}

/// Holds the interrupt guard while `send` runs.
fn hold_run_guard(
    cancel: &CancelFlag,
    send: &mut dyn FnMut() -> Result<TypedResult, TransportError>,
) -> Result<TypedResult, TransportError> {
    let _running = cancel.hold_run(WAIT_TEXT);

    send()
}

/// Appends `extra` to `note`, on a new line when `note` already has text.
pub(crate) fn merge_note(note: &mut Option<String>, extra: Option<String>) {
    let Some(extra) = extra else { return };
    if let Some(existing) = note {
        existing.push('\n');
        existing.push_str(&extra);
    } else {
        *note = Some(extra);
    }
}

/// Loads the plan file when one is given and refuses it when its arguments do not match.
fn load_plan_for_call(
    plan: Option<&Path>,
    expected: &CallPlan,
) -> Result<Option<CallPlan>, String> {
    let Some(path) = plan else { return Ok(None) };
    let plan = CallPlan::load(path)?;
    if let Some(message) = plan.argument_mismatch(expected) {
        return Err(message);
    }
    Ok(Some(plan))
}

/// Reads the active source hash over RFC, with the session note of the close.
fn read_facts(
    connection: &Connection,
    name: &str,
    factories: &mut dyn Factories,
) -> Result<(String, Option<String>), Exit> {
    let mut transport = match factories.rfc(connection) {
        Ok(transport) => transport,
        Err(error) => return Err(error_exit(&error.to_string())),
    };
    let inspected = active_source_hash(&mut *transport, connection, name);
    let note = end_session(&mut *transport);
    match inspected {
        Ok(hash) => Ok((hash, note)),
        Err(reason) => Err(with_note(stop_exit(reason), note)),
    }
}

/// Describes the function module and checks the arguments against that description.
fn describe_and_type(
    connection: &Connection,
    name: &str,
    arguments: &[u8],
    factories: &mut dyn Factories,
) -> Result<(Box<dyn FunctionApi>, TypedFunction, TypedCall), Exit> {
    let mut api = match factories.function_api(connection) {
        Ok(api) => api,
        Err(error) => return Err(error_exit(&error.to_string())),
    };
    let function = match api.describe_function_types(name) {
        Ok(Some(function)) => function,
        Ok(None) => {
            return Err(rejected_exit(&format!(
                "function module {name} does not exist"
            )));
        }
        Err(error) => return Err(error_exit(&error.to_string())),
    };
    let typed = match typed_call(&function, arguments) {
        Ok(typed) => typed,
        Err(message) => return Err(stop(printable(&message))),
    };
    Ok((api, function, typed))
}

/// The confirmation prompt for a call: connection, module, hash and arguments with secrets
/// scrubbed.
fn prompt_text(
    connection: &Connection,
    name: &str,
    hash: &str,
    arguments: &[u8],
    has_args: bool,
) -> String {
    let secrets = connection.secrets();
    let line = |text: &str| escape_prompt(&scrub(text, &secrets));
    let mut lines = vec![
        line(&format!("Connection: {}", connection.id)),
        line(&format!(
            "SAP system: {} client {}",
            connection.system_id, connection.client
        )),
        line("Backend: rfc"),
        line(&format!("Logon user: {}", connection.user)),
        line(&format!("Module: {name}")),
        line(&format!("Source hash: {hash}")),
    ];
    if has_args {
        lines.push(line("Arguments:"));
        for argument_line in String::from_utf8_lossy(arguments).split('\n') {
            lines.push(line(argument_line));
        }
    } else {
        lines.push(line("Arguments: no arguments"));
    }
    lines.push(line(
        "the module can change the system, also with write: off",
    ));
    lines.push(line("Call? [y/N] "));
    scrub(lines.join("\n"), &secrets)
}

/// Escapes dropped characters and Unicode line separators for the terminal prompt.
pub(crate) fn escape_prompt(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if is_dropped(character) || matches!(character, '\u{2028}' | '\u{2029}') {
            escaped.extend(character.escape_unicode());
        } else {
            escaped.push(character);
        }
    }
    escaped
}

pub(crate) fn finish_call(mut exit: Exit, interrupted: bool, note: Option<String>) -> Exit {
    if interrupted {
        if exit.code == 0 {
            exit.code = INTERRUPT_EXIT_CODE;
        }
        if !exit.stderr.lines().any(|line| line == RUN_UNKNOWN) {
            exit.stderr = join_lines([
                exit.stderr.as_str(),
                "I: interrupted; the call had finished before the reply was read",
            ]);
        }
    }

    with_note(exit, note)
}

fn result_holds_secret(connection: &Connection, json: &str, result: &TypedResult) -> bool {
    if connection.holds_secret(json) {
        return true;
    }
    if result.outputs.iter().any(|(name, value)| {
        connection.holds_secret(name) || raw_value_holds_secret(connection, value)
    }) {
        return true;
    }
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return false;
    };

    value_holds_secret(connection, &value)
}

fn raw_value_holds_secret(connection: &Connection, value: &TypedValue) -> bool {
    match value {
        TypedValue::Text(text) => connection.holds_secret(text),
        TypedValue::Bytes(bytes) => connection.holds_secret(&String::from_utf8_lossy(bytes)),
        TypedValue::Structure(entries) => entries.iter().any(|(name, value)| {
            connection.holds_secret(name) || raw_value_holds_secret(connection, value)
        }),
        TypedValue::Table(rows) => rows.iter().flatten().any(|(name, value)| {
            connection.holds_secret(name) || raw_value_holds_secret(connection, value)
        }),
    }
}

fn value_holds_secret(connection: &Connection, value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::String(text) => connection.holds_secret(text),
        serde_json::Value::Array(values) => values
            .iter()
            .any(|value| value_holds_secret(connection, value)),
        serde_json::Value::Object(entries) => entries.iter().any(|(key, value)| {
            connection.holds_secret(key) || value_holds_secret(connection, value)
        }),
        _ => false,
    }
}

/// The exit of a call that reached the module: a lost reply is `RUN_UNKNOWN`, any other error
/// names the ABAP exception key when SAP sent one.
fn call_error_exit(error: &TransportError) -> Exit {
    let text = printable(&error.to_string());

    if error.is_post_send_uncertain() {
        Exit {
            code: 1,
            stdout: String::new(),
            stderr: format!("{RUN_UNKNOWN}\nW: {text}"),
        }
    } else {
        Exit {
            code: 1,
            stdout: String::new(),
            stderr: format!("ERROR: {text}"),
        }
    }
}

fn read_arguments(path: Option<&Path>) -> Result<Vec<u8>, String> {
    match path {
        Some(path) => fs::read(path)
            .map_err(|error| format!("cannot read arguments file {}: {error}", path.display())),
        None => Ok(b"{}".to_vec()),
    }
}

fn sha256_hex_bytes(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The client, `TFDIR`, function group and active source checks on one transport; returns the
/// active source hash.
fn active_source_hash(
    transport: &mut dyn SadtTransport,
    connection: &Connection,
    name: &str,
) -> Result<String, Stop> {
    check_remote_function(transport, &connection.client, name)?;

    let group = resolve_group(transport, name, None).map_err(|error| Stop::Failed {
        failure: error.failure,
        message: error.message,
    })?;
    let uri = ObjectKind::Func
        .object_uri(name, Some(&group))
        .map_err(Stop::Rejected)?;
    let source = get(
        transport,
        &format!("{uri}/source/main?version=active"),
        "text/plain",
    )?;

    match source.status {
        200 => {}
        404 => {
            return Err(Stop::Rejected(format!(
                "function module {name} has no active version; activate it first"
            )));
        }
        status => {
            return Err(Stop::Rejected(format!(
                "the active source of function module {name} cannot be read: HTTP {status}"
            )));
        }
    }

    Ok(source_hash(&local_source_lines(&String::from_utf8_lossy(
        &source.body,
    ))))
}
