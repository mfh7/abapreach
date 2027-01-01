//! The public binary without an extension against the output of the old M5 branch (`f7881c8`).
//! `tests/golden/new/` is what it must print; `tests/golden/old/` is what the old branch printed;
//! `tests/golden/README.md` states the rule that relates the two.

use abapreach::config::{Config, ConfigPaths, Connection};
use abapreach::domain::Outcome;
use abapreach::extension::{
    Backend, Connection as ExtensionConnection, CreateRequest, Extension, ExtensionDelete,
    ExtensionKind, ExtensionOp, KindSpec, Normalize, OptionSpec, ReadRequest, Registry, RunContext,
    Verbs,
};
use abapreach::mcp::{NoTools, Server, ToolHandler, serve};
use abapreach::mcp_read::ReadTools;
use abapreach::mcp_write::{McpTools, TokenGate};
use abapreach::operation::deploy::CancelFlag;
use abapreach::transport::{SadtTransport, TransportError};
use abapreach::{Factories, RfcLibraryInfo};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};

fn golden(directory: &str, name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("golden")
        .join(directory)
        .join(name);

    fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn binary(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_abapreach"))
        .args(args)
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    // clap names the program after the executable file: `abapreach.exe` on Windows.
    String::from_utf8(bytes.to_vec())
        .unwrap()
        .replace("abapreach.exe", "abapreach")
}

/// File name, arguments, and whether the text is on stdout (help, version) or stderr (a STOP).
const COMMANDS: [(&str, &[&str], bool); 38] = [
    ("help-top.txt", &["--help"], true),
    ("help-read.txt", &["read", "--help"], true),
    ("help-deploy.txt", &["deploy", "--help"], true),
    ("help-create.txt", &["create", "--help"], true),
    ("help-read-table.txt", &["read-table", "--help"], true),
    ("help-sql.txt", &["sql", "--help"], true),
    ("help-search.txt", &["search", "--help"], true),
    ("help-versions.txt", &["versions", "--help"], true),
    ("help-dumps.txt", &["dumps", "--help"], true),
    ("help-dump.txt", &["dump", "--help"], true),
    ("help-where-used.txt", &["where-used", "--help"], true),
    ("help-transport-log.txt", &["transport-log", "--help"], true),
    ("help-gate.txt", &["gate", "--help"], true),
    ("help-locks.txt", &["locks", "--help"], true),
    ("help-unlock.txt", &["unlock", "--help"], true),
    ("help-status.txt", &["status", "--help"], true),
    ("help-fields.txt", &["fields", "--help"], true),
    ("help-delete.txt", &["delete", "--help"], true),
    ("help-run.txt", &["run", "--help"], true),
    ("help-atc.txt", &["atc", "--help"], true),
    ("help-call.txt", &["call", "--help"], true),
    ("help-job.txt", &["job", "--help"], true),
    ("help-job-submit.txt", &["job", "submit", "--help"], true),
    ("help-job-status.txt", &["job", "status", "--help"], true),
    ("help-job-log.txt", &["job", "log", "--help"], true),
    ("help-job-spool.txt", &["job", "spool", "--help"], true),
    ("help-mcp.txt", &["mcp", "--help"], true),
    ("help-doctor.txt", &["doctor", "--help"], true),
    ("help-ping.txt", &["ping", "--help"], true),
    ("help-check.txt", &["check", "--help"], true),
    ("help-export.txt", &["export", "--help"], true),
    ("help-drift.txt", &["drift", "--help"], true),
    ("version.txt", &["--version"], true),
    (
        "err-read-unknown-type.txt",
        &["read", "BOGUS", "x", "out", "--conn", "c"],
        false,
    ),
    (
        "err-deploy-unknown-type.txt",
        &["deploy", "BOGUS", "x", "f", "--conn", "c"],
        false,
    ),
    (
        "err-create-unknown-type.txt",
        &["create", "BOGUS", "x", "--text", "t", "--conn", "c"],
        false,
    ),
    (
        "err-delete-unknown-type.txt",
        &["delete", "BOGUS:X", "--plan", "p", "--conn", "c"],
        false,
    ),
    (
        "err-delete-bad-target.txt",
        &["delete", "PROG", "--plan", "p", "--conn", "c"],
        false,
    ),
];

#[cfg(unix)]
#[test]
fn help_runs_with_a_one_megabyte_stack() {
    let output = Command::new("sh")
        .arg("-c")
        .arg("ulimit -s 1008 && exec \"$1\" --help")
        .arg("sh")
        .arg(env!("CARGO_BIN_EXE_abapreach"))
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(0));
    assert_eq!(text(&output.stdout), golden("new", "help-top.txt"));
}

#[test]
fn every_help_version_and_grammar_error_is_the_golden_text() {
    for (file, args, on_stdout) in COMMANDS {
        let output = binary(args);
        let (printed, other) = if on_stdout {
            (text(&output.stdout), text(&output.stderr))
        } else {
            (text(&output.stderr), text(&output.stdout))
        };

        assert_eq!(printed, golden("new", file), "{file}: {args:?}");
        assert_eq!(other, "", "{file}: {args:?}");
        assert_eq!(
            output.status.code(),
            Some(if on_stdout { 0 } else { 2 }),
            "{file}"
        );
    }
}

/// The M6 contract: the DDIC types and `TRAN` are types, `--prog` is an option of `create`, and
/// the footprint of the temporary class is in the help of `read` and of the simulate options.
#[test]
fn the_cli_golden_texts_name_the_new_types_the_prog_option_and_the_footprint() {
    for file in [
        "err-read-unknown-type.txt",
        "err-deploy-unknown-type.txt",
        "err-create-unknown-type.txt",
        "help-read.txt",
        "help-deploy.txt",
        "help-create.txt",
    ] {
        assert!(
            golden("new", file).contains("DTEL, DOMA, TABL, TTYP, TRAN"),
            "{file}"
        );
    }

    for file in ["err-delete-unknown-type.txt", "err-delete-bad-target.txt"] {
        assert!(
            golden("new", file)
                .contains("(PROG|FUGR|FUNC|CLAS|INTF|DTEL|DOMA|TABL|TTYP|TRAN|TEXT|MSAG|TR)"),
            "{file}"
        );
    }

    assert!(golden("new", "help-create.txt").contains("--prog <PROG>"));

    for file in ["help-deploy.txt", "help-create.txt", "help-delete.txt"] {
        assert!(
            golden("new", file).contains("a temporary class in $TMP"),
            "{file}"
        );
    }

    assert!(golden("new", "help-read.txt").contains("temporary class"));
    // The old help had no description for the `described` commands, so their lines are cut to the
    // name; without the `added` lines the rest still equals the old text.
    let described = ["read", "deploy", "create", "doctor"];
    let name_only = |text: &str| -> String {
        text.lines()
            .map(|line| {
                let first = line.split_whitespace().next().unwrap_or("");

                if line.starts_with("  ") && described.contains(&first) {
                    format!("  {first}\n")
                } else if line.starts_with("  ") {
                    // The command column widens when a longer command joins; compare the words,
                    // not the padding between them.
                    format!(
                        "  {}\n",
                        line.split_whitespace().collect::<Vec<_>>().join(" ")
                    )
                } else {
                    format!("{line}\n")
                }
            })
            .collect()
    };
    let added = [
        "sql",
        "search",
        "versions",
        "dumps",
        "dump",
        "where-used",
        "transport-log",
        "gate",
        "locks",
        "unlock",
        "status",
        "fields",
        "ping",
        "inactive",
        "activate",
        "aunit",
        "atc",
        "run",
        "call",
        "job",
        "check",
        "export",
        "drift",
    ];
    let top = golden("new", "help-top.txt");
    let without: String = top
        .lines()
        .filter(|line| {
            !added
                .iter()
                .any(|name| line.trim_start().starts_with(&format!("{name} ")))
        })
        .map(|line| format!("{line}\n"))
        .collect();

    assert_eq!(
        name_only(&minus_tran(&golden("old", "help-top.txt"))),
        name_only(&without)
    );

    for name in added {
        assert!(top.contains(&format!("  {name} ")), "{name}");
    }

    for name in described {
        assert!(
            top.lines()
                .any(|line| line.split_whitespace().next() == Some(name)
                    && line.split_whitespace().count() > 1),
            "{name} has a description"
        );
    }
}

// ---- the rule against the old branch (MCP schema) ------------------------------------------------

/// Text: no line that names `--prog`, and `TRAN` gone from the lists that remain.
fn minus_tran(old: &str) -> String {
    let mut text = old
        .lines()
        .filter(|line| !line.contains("--prog"))
        .map(|line| line.replace(", TRAN", "").replace("|TRAN", ""))
        .collect::<Vec<_>>()
        .join("\n");

    text.push('\n');
    text
}

/// The tools that only read, by name: the hints are checked against this list, not against the
/// list the server derives its own behavior from.
const READ_ONLY_TOOLS: [&str; 10] = [
    "abap_read_table",
    "abap_inactive",
    "abap_sql",
    "abap_search",
    "abap_where_used",
    "abap_dumps",
    "abap_dump",
    "abap_ping",
    "abap_locks",
    "abap_transport_check",
];
/// The tools that write, by name. `abap_read_source` is neither: it can create a temporary class.
const WRITE_TOOLS_LISTED: [&str; 8] = [
    "abap_simulate",
    "abap_deploy",
    "abap_create_simulate",
    "abap_create",
    "abap_delete_simulate",
    "abap_delete",
    "abap_activate_simulate",
    "abap_activate",
];

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Capture {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);

        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn tools_list(write_offered: bool) -> Value {
    let mut server = Server::new(NoTools, write_offered);
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}});
    let output = Capture::default();
    let mut log = Vec::new();

    serve(
        &mut server,
        std::io::Cursor::new(format!("{request}\n").into_bytes()),
        output.clone(),
        &mut log,
    )
    .unwrap();

    let printed = String::from_utf8(output.0.lock().unwrap().clone()).unwrap();
    let frame: Value = serde_json::from_str(printed.lines().next().unwrap()).unwrap();

    frame["result"]["tools"].clone()
}

#[test]
fn the_mcp_tool_list_is_the_golden_schema_of_the_m6_contract() {
    for (file, write_offered) in [
        ("mcp-tools-write.json", true),
        ("mcp-tools-read.json", false),
    ] {
        let tools = tools_list(write_offered);
        let expected: Value = serde_json::from_str(&golden("new", file)).unwrap();

        assert_eq!(tools, expected, "{file}");
        assert_eq!(
            format!("{}\n", serde_json::to_string_pretty(&tools).unwrap()),
            golden("new", file),
            "{file}"
        );
    }

    // Since M6 Task 26 the schema no longer relates to the old branch by a deletion: it carries
    // the DDIC and transaction types, `prog`, the XML `source` of a create, and the footprint.
    let write = golden("new", "mcp-tools-write.json");

    for needle in [
        "\"TRAN\"",
        "\"DTEL\"",
        "\"prog\"",
        "temporary class in $TMP",
    ] {
        assert!(write.contains(needle), "{needle}");
    }

    let tools = tools_list(true);
    let tools = tools.as_array().unwrap();
    let find = |name: &str| tools.iter().find(|tool| tool["name"] == name).unwrap();

    // `abap_read_source` and `abap_transport_log` create a temporary class, so neither is
    // read-only.
    for tool in tools {
        let name = tool["name"].as_str().unwrap();

        assert_eq!(
            tool["annotations"]["readOnlyHint"],
            READ_ONLY_TOOLS.contains(&name) && name != "abap_transport_log",
            "{name}"
        );
        assert_eq!(
            tool["annotations"]["destructiveHint"],
            WRITE_TOOLS_LISTED.contains(&name),
            "{name}"
        );
    }

    for name in [
        "abap_read_source",
        "abap_simulate",
        "abap_create_simulate",
        "abap_delete_simulate",
    ] {
        assert!(
            find(name)["description"]
                .as_str()
                .unwrap()
                .contains("temporary class in $TMP"),
            "{name}"
        );
    }

    // The TEXT deploy exception is on that tool only: a create binds tr, and a delete and an
    // activate never take a request of their own.
    let plain = "plan_token from the matching simulate call with identical arguments";

    for name in ["abap_create", "abap_delete", "abap_activate"] {
        assert_eq!(
            find(name)["inputSchema"]["properties"]["plan_token"]["description"],
            plain,
            "{name}"
        );
    }

    assert!(
        find("abap_deploy")["inputSchema"]["properties"]["plan_token"]["description"]
            .as_str()
            .unwrap()
            .starts_with(&format!("{plain}. A TEXT deploy is the exception")),
        "abap_deploy"
    );
}

#[test]
fn the_mcp_delete_descriptions_state_the_remains_footprint_and_the_run_off_refusal() {
    let tools = tools_list(true);
    let tools = tools.as_array().unwrap();
    let description = |name: &str| {
        tools.iter().find(|tool| tool["name"] == name).unwrap()["description"]
            .as_str()
            .unwrap()
    };

    let shared = ["With remains true", "run policy is off"];

    for name in ["abap_delete_simulate", "abap_delete"] {
        for needle in shared {
            assert!(description(name).contains(needle), "{name}: {needle}");
        }
    }

    let simulate = description("abap_delete_simulate");

    for needle in [
        "For DTEL, DOMA, TABL, TTYP and TRAN rows it creates and deletes a temporary class in $TMP per row",
        "creates nothing",
    ] {
        assert!(simulate.contains(needle), "abap_delete_simulate: {needle}");
    }

    let delete = description("abap_delete");

    for needle in ["temporary class in $TMP", "runs it and removes it"] {
        assert!(delete.contains(needle), "abap_delete: {needle}");
    }
}

// ---- the MCP type errors ------------------------------------------------------------------------

struct NoFactories;

type Opened = Result<Box<dyn SadtTransport>, TransportError>;

impl Factories for NoFactories {
    fn adt(&mut self, _: &Connection) -> Opened {
        panic!("a type error opens no connection")
    }

    fn rfc(&mut self, _: &Connection) -> Opened {
        panic!("a type error opens no connection")
    }

    fn rfc_library(&mut self, _: &Connection) -> Result<RfcLibraryInfo, String> {
        panic!("a type error probes no library")
    }

    fn rfc_ping(&mut self, _: &Connection) -> Result<(), TransportError> {
        panic!("a type error pings nothing")
    }

    fn cancel(&self) -> CancelFlag {
        CancelFlag::new()
    }
}

fn mcp_text(tool: &str, arguments: Value) -> (bool, String) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("connections.json");

    fs::write(
        &path,
        r#"{"servers":[{"systemId":"DEV","host":"example.com","port":443,"clients":["100"],"adt":{"insecure":true},"policies":{"mcp_write":"token"}}]}"#,
    )
    .unwrap();

    let env = BTreeMap::from([
        ("ABAP_CONNECTIONS".to_owned(), path.display().to_string()),
        ("DEV_100_USER".to_owned(), "user".to_owned()),
        ("DEV_100_PASS".to_owned(), "secret-pw".to_owned()),
    ]);
    let config = Config::load(ConfigPaths::from_env(&env).unwrap(), &env).unwrap();
    let mut factories = NoFactories;
    let mut tools = McpTools::new(
        ReadTools::new(config, env, &mut factories),
        TokenGate::new(),
    );
    let result = tools.call(tool, arguments.as_object().unwrap());

    (result.is_error, result.text)
}

#[test]
fn an_unknown_mcp_type_is_refused_with_the_list_that_names_the_ddic_and_transaction_types() {
    let source = "STOP: type must be one of PROG, FUNC, CLAS, INTF, DTEL, DOMA, TABL, TTYP, TRAN, TEXT, MSAG";
    let write_source = "STOP: type must be one of PROG, FUNC, CLAS, INTF, DTEL, DOMA, TABL, TTYP, TRAN, TEXT, MSAG";
    let create = "STOP: type must be one of PROG, FUGR, FUNC, CLAS, INTF, DTEL, DOMA, TABL, TTYP, TRAN, TEXT, MSAG";

    for (tool, arguments, expected) in [
        (
            "abap_create_simulate",
            json!({"conn": "DEV_100", "type": "BOGUS", "name": "ZT", "text": "t"}),
            create,
        ),
        (
            "abap_create",
            json!({"conn": "DEV_100", "type": "BOGUS", "name": "ZT", "text": "t", "plan_token": "x"}),
            create,
        ),
        (
            "abap_read_source",
            json!({"conn": "DEV_100", "type": "BOGUS", "name": "ZT"}),
            source,
        ),
        (
            "abap_simulate",
            json!({"conn": "DEV_100", "type": "BOGUS", "name": "ZT", "source": "x"}),
            write_source,
        ),
    ] {
        let (is_error, message) = mcp_text(tool, arguments);

        assert!(is_error, "{tool}");
        assert_eq!(message, expected, "{tool}");
    }

    let (is_error, message) = mcp_text(
        "abap_delete_simulate",
        json!({"conn": "DEV_100", "objects": ["BOGUS:ZT"]}),
    );

    assert!(is_error);
    assert!(
        message.contains(
            "delete target must be TYPE:NAME (PROG|FUGR|FUNC|CLAS|INTF|DTEL|DOMA|TABL|TTYP|TRAN|MSAG)"
        ),
        "{message}"
    );

    // The MCP write tool does not take `TEXT` yet.
    let (is_error, message) = mcp_text(
        "abap_delete_simulate",
        json!({"conn": "DEV_100", "objects": ["TEXT:ZT"]}),
    );

    assert!(is_error);
    assert!(
        message.ends_with("TTYP|TRAN|MSAG): \"TEXT:ZT\""),
        "{message}"
    );
}

// ---- the built-in owner of a TEXT create against the extension options --------------------------

/// One option whose id is the built-in `owner` of a TEXT create.
static OWNER_OPTION: [OptionSpec; 1] = [OptionSpec {
    id: "owner",
    long: "yowner",
    value_name: "V",
    help: "",
    mcp_description: "",
    normalize: Normalize::Verbatim,
    misuse: "",
}];

static OWNER_KIND: KindSpec = KindSpec {
    token: "YKIND",
    help: "",
    verbs: Verbs::CREATE,
    deploy_refusal: None,
    max_name: 20,
    max_text: 36,
    create_options: &OWNER_OPTION,
    delete_rank: 0,
    backend_label: "y (YKIND)",
    plan_backend_optional: false,
    is_self: None,
    mcp_read_refusal: None,
};

static OWNER_KINDS: [ExtensionKind; 1] = [ExtensionKind::new(&OWNER_KIND)];

struct OwnerExtension;

impl Extension for OwnerExtension {
    fn name(&self) -> &'static str {
        "owner-taker"
    }

    fn kinds(&self) -> &'static [ExtensionKind] {
        &OWNER_KINDS
    }

    fn preflight(
        &self,
        _: ExtensionOp,
        _: ExtensionKind,
        _: &ExtensionConnection,
        _: Option<Backend>,
    ) -> Result<(), String> {
        Ok(())
    }

    fn read(&self, _: ExtensionKind, _: &ReadRequest<'_>, _: RunContext<'_>) -> Outcome {
        unreachable!()
    }

    fn create(&self, _: ExtensionKind, _: &CreateRequest<'_>, _: RunContext<'_>) -> Outcome {
        unreachable!()
    }

    fn delete_backend<'r>(
        &'r self,
        _: RunContext<'r>,
    ) -> Result<Box<dyn ExtensionDelete + 'r>, Outcome> {
        unreachable!()
    }
}

/// The collision rule of a TEXT create: an extension option that reuses a built-in key is refused
/// at load with a text that names the extension and the option, and the built-in owner keeps its
/// meaning and description in the create tools.
#[test]
fn an_extension_option_named_owner_is_refused_at_load_and_the_text_owner_keeps_its_description() {
    let error = std::panic::catch_unwind(|| {
        let _ = Registry::new().with(OwnerExtension);
    })
    .expect_err("an option id owner must be refused at load");
    let message = error
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| error.downcast_ref::<&str>().copied())
        .unwrap_or_default();

    assert_eq!(
        message, "extension owner-taker: option owner is a standard create argument",
        "{message}"
    );

    // Without the extension, the built-in owner of a TEXT create is in both create tools with
    // the description it has always had.
    let tools = tools_list(true);
    let tools = tools.as_array().unwrap();
    let find = |name: &str| tools.iter().find(|tool| tool["name"] == name).unwrap();

    for name in ["abap_create_simulate", "abap_create"] {
        assert_eq!(
            find(name)["inputSchema"]["properties"]["owner"]["description"],
            "TEXT only: the owner of the text pool when several objects share the name: PROG, CLAS or FUGR",
            "{name}"
        );
    }
}
