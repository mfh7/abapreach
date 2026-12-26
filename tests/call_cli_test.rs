//! `call FUNC <NAME> --describe`: the CLI command, the SADT checks and the typed description.

mod common;

use abapreach::config::Connection;
use abapreach::operation::call::CallPlan;
use abapreach::operation::deploy::CancelFlag;
use abapreach::transport::rfc::{
    AbapType, Direction, FunctionApi, FunctionCall, FunctionInfo, FunctionResult, TypedCall,
    TypedFunction, TypedParameter, TypedResult, TypedValue,
};
use abapreach::transport::{Request, Response, SadtTransport, TransportError};
use abapreach::{Exit, Factories, Opened, RfcLibraryIdentity, RfcLibraryInfo, run};
use common::{ScriptedTransport, preview};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::rc::Rc;

type Reply = Result<Response, TransportError>;

const CONFIG: &str = concat!(
    r#"{"servers":["#,
    r#"{"systemId":"DEV","host":"example.com","port":443,"clients":["100"],"#,
    r#""rfc":{"ashost":"example.com","sysnr":"00"}},"#,
    r#"{"systemId":"NORFC","host":"example.com","port":443,"clients":["100"]},"#,
    r#"{"systemId":"OFF","host":"example.com","port":443,"clients":["100"],"#,
    r#""rfc":{"ashost":"example.com","sysnr":"00"},"policies":{"run":"off"}},"#,
    r#"{"systemId":"WRITEOFF","host":"example.com","port":443,"clients":["100"],"#,
    r#""rfc":{"ashost":"example.com","sysnr":"00"},"#,
    r#""policies":{"write":"off","run":"direct"}},"#,
    r#"{"systemId":"DIRECT","host":"example.com","port":443,"clients":["100"],"#,
    r#""rfc":{"ashost":"example.com","sysnr":"00"},"policies":{"run":"direct"}}]}"#,
);
const DESCRIPTION: &str =
    "IMPORTING IV_TEXT CHAR 5 characters required\nEXPORTING EV_COUNT INT4 4 bytes";
const SOURCE: &str = "FUNCTION ztest.\n* comment\nENDFUNCTION.\n";
const SOURCE_HASH: &str = "3fd6afa557a3bfaf4bbc55e835e15678e263d8a31a6ef6aac2d95d0b2e5db45c";
const ARGUMENTS: &str = r#"{"IMPORTING":{"IV_TEXT":"HELLO"}}"#;
const ARGUMENTS_SHA: &str = "2c9eaec1a91727e6b7302a2c29955e7af0170ef9db75beed1439129cbf9972f9";
const SEARCH: &str = concat!(
    r#"<adtcore:objectReferences xmlns:adtcore="http://www.sap.com/adt/core">"#,
    r#"<adtcore:objectReference adtcore:type="FUGR/FF" adtcore:name="ZTEST" "#,
    r#"adtcore:uri="/sap/bc/adt/functions/groups/zfg/fmodules/ztest"/>"#,
    r#"</adtcore:objectReferences>"#
);

fn reply(xml: String) -> Reply {
    Ok(Response::text(200, xml))
}

fn client(category: &str) -> Reply {
    reply(preview(&[("CCCATEGORY", &[Some(category)])]))
}

fn tfdir(mode: Option<&str>) -> Reply {
    let values: &[Option<&str>] = match mode {
        Some(mode) => &[Some(mode)],
        None => &[],
    };
    reply(preview(&[("FMODE", values)]))
}

fn parameter(
    name: &str,
    direction: Direction,
    abap_type: AbapType,
    length: u32,
    optional: bool,
) -> TypedParameter {
    TypedParameter {
        name: name.to_owned(),
        direction,
        abap_type,
        length,
        decimals: 0,
        optional,
        fields: Vec::new(),
    }
}

fn example_function() -> TypedFunction {
    TypedFunction {
        name: "ZTEST".to_owned(),
        parameters: vec![
            parameter("IV_TEXT", Direction::Import, AbapType::Char, 5, false),
            parameter("EV_COUNT", Direction::Export, AbapType::Int4, 4, true),
        ],
    }
}

fn output_only_function() -> TypedFunction {
    TypedFunction {
        name: "ZTEST".to_owned(),
        parameters: vec![parameter(
            "EV_COUNT",
            Direction::Export,
            AbapType::Int4,
            4,
            true,
        )],
    }
}

struct ApiState {
    reply: Result<Option<TypedFunction>, TransportError>,
    described: Vec<String>,
    calls: usize,
    sent: Vec<TypedCall>,
    call_reply: CallReply,
}

#[derive(Clone)]
enum CallReply {
    Result(TypedResult),
    Error(TransportError),
    Unexpected,
}

#[derive(Clone)]
struct FakeApi(Rc<RefCell<ApiState>>);

impl FakeApi {
    fn new(reply: Result<Option<TypedFunction>, TransportError>) -> Self {
        Self::with_call(reply, CallReply::Unexpected)
    }

    fn with_call(
        reply: Result<Option<TypedFunction>, TransportError>,
        call_reply: CallReply,
    ) -> Self {
        Self(Rc::new(RefCell::new(ApiState {
            reply,
            described: Vec::new(),
            calls: 0,
            sent: Vec::new(),
            call_reply,
        })))
    }
}

impl FunctionApi for FakeApi {
    fn describe_function(&mut self, _: &str) -> Result<Option<FunctionInfo>, TransportError> {
        unimplemented!("the call command uses the typed description")
    }

    fn describe_function_types(
        &mut self,
        name: &str,
    ) -> Result<Option<TypedFunction>, TransportError> {
        let mut state = self.0.borrow_mut();
        state.described.push(name.to_owned());
        state.reply.clone()
    }

    fn call_function(&mut self, _: &FunctionCall) -> Result<FunctionResult, TransportError> {
        self.0.borrow_mut().calls += 1;
        panic!("describe never calls a module")
    }

    fn call_function_typed(&mut self, call: &TypedCall) -> Result<TypedResult, TransportError> {
        let mut state = self.0.borrow_mut();
        state.calls += 1;
        state.sent.push(call.clone());
        match &state.call_reply {
            CallReply::Result(result) => Ok(result.clone()),
            CallReply::Error(error) => Err(error.clone()),
            CallReply::Unexpected => panic!("unexpected typed call"),
        }
    }
}

struct Shared(Rc<RefCell<ScriptedTransport>>);

impl SadtTransport for Shared {
    fn request(&mut self, request: Request) -> Reply {
        self.0.borrow_mut().request(request)
    }

    fn close(&mut self) -> Result<(), TransportError> {
        self.0.borrow_mut().close()
    }
}

struct Fake {
    rfc_replies: Option<Vec<Reply>>,
    library: Result<RfcLibraryInfo, String>,
    logon: Option<FakeApi>,
    counts: [usize; 4],
    rfc_sessions: Vec<Rc<RefCell<ScriptedTransport>>>,
}

impl Fake {
    fn new(replies: Option<Vec<Reply>>, api: Option<FakeApi>) -> Self {
        let identity = RfcLibraryIdentity {
            path: "/opt/sap/nwrfcsdk/lib/libsapnwrfc.so".to_owned(),
            version: "7.6.2".to_owned(),
            architecture: "x86-64".to_owned(),
            family: "NW RFC SDK".to_owned(),
            source: "discovered".to_owned(),
            chars: "UTF-16".to_owned(),
        };

        Self {
            rfc_replies: replies,
            library: Ok(RfcLibraryInfo {
                identity,
                notes: Vec::new(),
            }),
            logon: api,
            counts: [0; 4],
            rfc_sessions: Vec::new(),
        }
    }
}

impl Factories for Fake {
    fn adt(&mut self, _: &Connection) -> Opened {
        panic!("call never opens ADT")
    }

    fn rfc(&mut self, _: &Connection) -> Opened {
        self.counts[1] += 1;
        let replies = self.rfc_replies.take().expect("unexpected RFC open");
        let script = Rc::new(RefCell::new(ScriptedTransport::replies(replies)));
        self.rfc_sessions.push(Rc::clone(&script));

        Ok(Box::new(Shared(script)))
    }

    fn rfc_library(&mut self, _: &Connection) -> Result<RfcLibraryInfo, String> {
        self.counts[2] += 1;
        self.library.clone()
    }

    fn rfc_ping(&mut self, _: &Connection) -> Result<(), TransportError> {
        panic!("call makes no RfcPing")
    }

    fn function_api(&mut self, _: &Connection) -> Result<Box<dyn FunctionApi>, TransportError> {
        self.counts[3] += 1;
        match self.logon.take() {
            Some(api) => Ok(Box::new(api)),
            None => panic!("unexpected function_api call"),
        }
    }

    fn cancel(&self) -> CancelFlag {
        CancelFlag::new()
    }
}

fn run_args(args: &[&str], fake: &mut Fake) -> Exit {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("connections.json");
    fs::write(&path, CONFIG).unwrap();
    let mut env = BTreeMap::from([("ABAP_CONNECTIONS".to_owned(), path.display().to_string())]);
    for prefix in ["DEV", "NORFC", "OFF", "WRITEOFF", "DIRECT"] {
        env.insert(format!("{prefix}_100_USER"), "user".to_owned());
        env.insert(format!("{prefix}_100_PASS"), "secret-pw".to_owned());
    }
    let mut all = vec!["abapreach".to_owned()];
    all.extend(args.iter().map(|arg| (*arg).to_owned()));

    run(all, env, fake)
}

fn describe_args<'a>(name: &'a str, conn: &'a str) -> [&'a str; 6] {
    ["call", "FUNC", name, "--describe", "--conn", conn]
}

fn ok_replies() -> Vec<Reply> {
    vec![client("C"), tfdir(Some("R"))]
}

fn simulate_replies() -> Vec<Reply> {
    vec![
        client("C"),
        tfdir(Some("R")),
        reply(SEARCH.to_owned()),
        reply(SOURCE.to_owned()),
    ]
}

fn simulate_command<'a>(
    name: &'a str,
    conn: &'a str,
    args: Option<&'a str>,
    plan: Option<&'a str>,
) -> Vec<&'a str> {
    let mut command = vec!["call", "FUNC", name, "--simulate"];
    if let Some(args) = args {
        command.extend(["--args", args]);
    }
    if let Some(plan) = plan {
        command.extend(["--plan", plan]);
    }
    command.extend(["--conn", conn]);
    command
}

#[test]
fn describe_prints_the_parameter_lines_and_calls_no_module() {
    let api = FakeApi::new(Ok(Some(example_function())));
    let mut fake = Fake::new(Some(ok_replies()), Some(api.clone()));
    let exit = run_args(&describe_args("ztest", "DEV_100"), &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stdout, DESCRIPTION);
    assert_eq!(exit.stderr, "");
    assert_eq!(fake.counts, [0, 1, 1, 1]);
    assert_eq!(fake.rfc_sessions[0].borrow().closes, 1);
    let bodies: Vec<String> = fake.rfc_sessions[0]
        .borrow()
        .calls
        .iter()
        .map(|call| String::from_utf8(call.body.clone()).unwrap())
        .collect();
    assert_eq!(
        bodies,
        [
            "SELECT CCCATEGORY FROM T000 WHERE MANDT = '100'",
            "SELECT FMODE FROM TFDIR WHERE FUNCNAME = 'ZTEST'",
        ]
    );
    assert_eq!(api.0.borrow().described, ["ZTEST"]);
    assert_eq!(api.0.borrow().calls, 0);
}

#[test]
fn describe_asks_nothing_and_runs_with_write_off() {
    let api = FakeApi::new(Ok(Some(example_function())));
    let mut fake = Fake::new(Some(ok_replies()), Some(api));
    let exit = run_args(&describe_args("ZTEST", "WRITEOFF_100"), &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stdout, DESCRIPTION);
    assert_eq!(exit.stderr, "");
    assert_eq!(fake.counts, [0, 1, 1, 1]);
}

#[test]
fn describe_is_refused_with_run_off_before_any_connection() {
    let mut fake = Fake::new(None, None);
    let exit = run_args(&describe_args("ZTEST", "OFF_100"), &mut fake);

    assert_eq!(exit.code, 2);
    assert_eq!(exit.stdout, "");
    assert_eq!(exit.stderr, "STOP: run is off for OFF_100 (policy run)");
    assert_eq!(fake.counts, [0, 0, 0, 0]);
}

#[test]
fn call_needs_an_rfc_connection_and_the_library() {
    let mut fake = Fake::new(None, None);
    let exit = run_args(&describe_args("ZTEST", "NORFC_100"), &mut fake);

    assert_eq!((exit.code, exit.stdout.as_str()), (2, ""));
    assert_eq!(
        exit.stderr,
        "STOP: call needs an RFC connection; connection NORFC_100 has none"
    );
    assert_eq!(fake.counts, [0, 0, 0, 0]);

    let mut fake = Fake::new(None, None);
    fake.library = Err("libsapnwrfc.so not found".to_owned());
    let exit = run_args(&describe_args("ZTEST", "DEV_100"), &mut fake);

    assert_eq!((exit.code, exit.stdout.as_str()), (2, ""));
    assert_eq!(
        exit.stderr,
        "STOP: call needs the SAP RFC library: libsapnwrfc.so not found"
    );
    assert_eq!(fake.counts, [0, 0, 1, 0]);
}

#[test]
fn a_bad_module_name_stops_before_any_connection() {
    let long = "Z".repeat(31);

    for name in ["Z BAD", "", long.as_str()] {
        let mut fake = Fake::new(None, None);
        let exit = run_args(&describe_args(name, "DEV_100"), &mut fake);

        assert_eq!((exit.code, exit.stdout.as_str()), (2, ""), "{name:?}");
        assert!(
            exit.stderr.starts_with("STOP: object name"),
            "{name:?}: {}",
            exit.stderr
        );
        assert_eq!(fake.counts, [0, 0, 0, 0], "{name:?}");
    }
}

#[test]
fn a_productive_client_is_refused_before_the_function_layer() {
    let api = FakeApi::new(Ok(Some(example_function())));
    let mut fake = Fake::new(Some(vec![client("P")]), Some(api.clone()));
    let exit = run_args(&describe_args("ZTEST", "DEV_100"), &mut fake);

    assert_eq!(exit.code, 1);
    assert_eq!(exit.stdout, "");
    assert!(
        exit.stderr
            .starts_with("REJECTED: client 100 is productive"),
        "{}",
        exit.stderr
    );
    assert_eq!(fake.counts, [0, 1, 1, 0]);
    assert_eq!(fake.rfc_sessions[0].borrow().calls.len(), 1);
    assert!(api.0.borrow().described.is_empty());
}

#[test]
fn an_unknown_or_not_remote_enabled_module_is_refused() {
    for (replies, expected) in [
        (
            vec![client("C"), tfdir(None)],
            "REJECTED: function module ZTEST does not exist",
        ),
        (
            vec![client("C"), tfdir(Some("X"))],
            "REJECTED: function module ZTEST is not remote-enabled",
        ),
    ] {
        let api = FakeApi::new(Ok(Some(example_function())));
        let mut fake = Fake::new(Some(replies), Some(api.clone()));
        let exit = run_args(&describe_args("ZTEST", "DEV_100"), &mut fake);

        assert_eq!(exit.code, 1, "{expected}");
        assert_eq!(exit.stdout, "", "{expected}");
        assert_eq!(exit.stderr, expected);
        assert_eq!(fake.counts, [0, 1, 1, 0], "{expected}");
        assert!(api.0.borrow().described.is_empty(), "{expected}");
    }

    let api = FakeApi::new(Ok(None));
    let mut fake = Fake::new(Some(ok_replies()), Some(api.clone()));
    let exit = run_args(&describe_args("ZTEST", "DEV_100"), &mut fake);

    assert_eq!(exit.code, 1);
    assert_eq!(
        exit.stderr,
        "REJECTED: function module ZTEST does not exist"
    );
    assert_eq!(api.0.borrow().described, ["ZTEST"]);
}

#[test]
fn a_failed_read_or_rfc_call_is_an_error_with_control_characters_masked() {
    let failed_read = vec![
        client("C"),
        Err(TransportError::Protocol("bad\nreply".to_owned())),
    ];
    let mut fake = Fake::new(Some(failed_read), None);
    let exit = run_args(&describe_args("ZTEST", "DEV_100"), &mut fake);

    assert_eq!(exit.code, 1);
    assert_eq!(exit.stderr, "ERROR: protocol error: bad?reply");
    assert_eq!(fake.counts, [0, 1, 1, 0]);

    let api = FakeApi::new(Err(TransportError::Protocol("call\nfailed".to_owned())));
    let mut fake = Fake::new(Some(ok_replies()), Some(api));
    let exit = run_args(&describe_args("ZTEST", "DEV_100"), &mut fake);

    assert_eq!(exit.code, 1);
    assert_eq!(exit.stdout, "");
    assert_eq!(exit.stderr, "ERROR: protocol error: call?failed");
    assert_eq!(fake.counts, [0, 1, 1, 1]);
}

#[test]
fn simulate_writes_a_plan_that_binds_hash_and_arguments_and_holds_no_value() {
    let directory = tempfile::tempdir().unwrap();
    let args_path = directory.path().join("args.json");
    let plan_path = directory.path().join("plan.json");
    fs::write(&args_path, ARGUMENTS).unwrap();
    let api = FakeApi::new(Ok(Some(example_function())));
    let mut fake = Fake::new(Some(simulate_replies()), Some(api.clone()));
    let command = simulate_command(
        "ztest",
        "DEV_100",
        Some(args_path.to_str().unwrap()),
        Some(plan_path.to_str().unwrap()),
    );
    let exit = run_args(&command, &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stderr, "");
    assert_eq!(
        exit.stdout,
        format!(
            "SIMULATED_OK call FUNC ZTEST\nHASH {SOURCE_HASH}\nCLIENT 100 (not productive)\nplan -> {}",
            plan_path.display()
        )
    );
    assert_eq!(
        CallPlan::load(&plan_path).unwrap(),
        CallPlan {
            version: 1,
            conn: "DEV_100".to_owned(),
            client: "100".to_owned(),
            backend: "rfc".to_owned(),
            kind: "FUNC".to_owned(),
            name: "ZTEST".to_owned(),
            hash: SOURCE_HASH.to_owned(),
            args_sha256: Some(ARGUMENTS_SHA.to_owned()),
        }
    );
    let text = fs::read_to_string(&plan_path).unwrap();
    assert!(!text.contains("HELLO"), "{text}");
    assert_eq!(fake.counts, [0, 1, 1, 1]);
    assert_eq!(api.0.borrow().described, ["ZTEST"]);
    assert_eq!(api.0.borrow().calls, 0);
    assert!(fake.rfc_sessions[0].borrow().calls.iter().any(|call| {
        call.uri == "/sap/bc/adt/functions/groups/zfg/fmodules/ztest/source/main?version=active"
    }));
}

#[test]
fn simulate_needs_a_plan_path_with_run_plan_and_none_with_run_direct() {
    let mut fake = Fake::new(None, None);
    let command = simulate_command("ZTEST", "DEV_100", None, None);
    let exit = run_args(&command, &mut fake);

    assert_eq!(exit.code, 2);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        "STOP: --simulate needs --plan <FILE> to write the plan for DEV_100 (policy run is plan)"
    );
    assert_eq!(fake.counts, [0, 0, 1, 0]);

    let api = FakeApi::new(Ok(Some(output_only_function())));
    let mut fake = Fake::new(Some(simulate_replies()), Some(api));
    let command = simulate_command("ZTEST", "WRITEOFF_100", None, None);
    let exit = run_args(&command, &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stderr, "");
    assert_eq!(
        exit.stdout,
        format!("SIMULATED_OK call FUNC ZTEST\nHASH {SOURCE_HASH}\nCLIENT 100 (not productive)")
    );
    assert_eq!(fake.counts, [0, 1, 1, 1]);
}

#[test]
fn an_unreadable_arguments_file_stops_before_any_connection() {
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("missing.json");
    let plan_path = directory.path().join("plan.json");
    let mut fake = Fake::new(None, None);
    let command = simulate_command(
        "ZTEST",
        "DEV_100",
        Some(missing.to_str().unwrap()),
        Some(plan_path.to_str().unwrap()),
    );
    let exit = run_args(&command, &mut fake);

    assert_eq!(exit.code, 2);
    assert_eq!(exit.stdout, "");
    assert!(
        exit.stderr.starts_with("STOP: cannot read arguments file"),
        "{}",
        exit.stderr
    );
    assert_eq!(fake.counts, [0, 0, 1, 0]);
    assert!(!plan_path.exists());
}

#[test]
fn a_refused_argument_stops_without_a_plan_and_without_its_value() {
    let directory = tempfile::tempdir().unwrap();
    let args_path = directory.path().join("args.json");
    let plan_path = directory.path().join("plan.json");
    fs::write(&args_path, r#"{"IMPORTING":{"IV_TEXT":"SECRETVALUE"}}"#).unwrap();
    let api = FakeApi::new(Ok(Some(example_function())));
    let mut fake = Fake::new(Some(simulate_replies()), Some(api.clone()));
    let command = simulate_command(
        "ZTEST",
        "DEV_100",
        Some(args_path.to_str().unwrap()),
        Some(plan_path.to_str().unwrap()),
    );
    let exit = run_args(&command, &mut fake);

    assert_eq!(exit.code, 2);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        "STOP: IV_TEXT is over the limit of 5 characters"
    );
    assert!(!exit.stderr.contains("SECRETVALUE"));
    assert!(!plan_path.exists());
    assert_eq!(fake.counts, [0, 1, 1, 1]);
    assert_eq!(api.0.borrow().calls, 0);
}

#[test]
fn a_module_without_active_source_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let plan_path = directory.path().join("plan.json");
    let api = FakeApi::new(Ok(Some(output_only_function())));
    let replies = vec![
        client("C"),
        tfdir(Some("R")),
        reply(SEARCH.to_owned()),
        Ok(Response::empty(404)),
    ];
    let mut fake = Fake::new(Some(replies), Some(api.clone()));
    let command = simulate_command("ZTEST", "DEV_100", None, Some(plan_path.to_str().unwrap()));
    let exit = run_args(&command, &mut fake);

    assert_eq!(exit.code, 1);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        "REJECTED: function module ZTEST has no active version; activate it first"
    );
    assert_eq!(fake.counts, [0, 1, 1, 0]);
    assert!(api.0.borrow().described.is_empty());
    assert!(!plan_path.exists());
}

#[test]
fn an_unwritable_plan_file_is_an_error_without_simulated_ok() {
    let directory = tempfile::tempdir().unwrap();
    let plan_path = directory.path().join("missing").join("plan.json");
    let api = FakeApi::new(Ok(Some(output_only_function())));
    let mut fake = Fake::new(Some(simulate_replies()), Some(api));
    let command = simulate_command("ZTEST", "DEV_100", None, Some(plan_path.to_str().unwrap()));
    let exit = run_args(&command, &mut fake);

    assert_eq!(exit.code, 1);
    assert_eq!(exit.stdout, "");
    assert!(
        exit.stderr
            .starts_with("ERROR: plan file cannot be written"),
        "{}",
        exit.stderr
    );
    assert!(!exit.stderr.contains("SIMULATED_OK"));
    assert_eq!(fake.counts, [0, 1, 1, 1]);
    assert!(!plan_path.exists());
}

fn call_args<'a>(name: &'a str, conn: &'a str) -> [&'a str; 5] {
    ["call", "FUNC", name, "--conn", conn]
}

fn plan_file(
    directory: &tempfile::TempDir,
    hash: &str,
    args_sha256: Option<&str>,
) -> std::path::PathBuf {
    let path = directory.path().join("plan.json");
    CallPlan {
        version: 1,
        conn: "DIRECT_100".to_owned(),
        client: "100".to_owned(),
        backend: "rfc".to_owned(),
        kind: "FUNC".to_owned(),
        name: "ZTEST".to_owned(),
        hash: hash.to_owned(),
        args_sha256: args_sha256.map(str::to_owned),
    }
    .save(&path)
    .unwrap();
    path
}

#[test]
fn a_call_sends_the_typed_arguments_once_and_prints_the_json() {
    let directory = tempfile::tempdir().unwrap();
    let args_path = directory.path().join("args.json");
    fs::write(&args_path, ARGUMENTS).unwrap();
    let api = FakeApi::with_call(
        Ok(Some(example_function())),
        CallReply::Result(TypedResult {
            outputs: vec![("EV_COUNT".to_owned(), TypedValue::Text("7".to_owned()))],
        }),
    );
    let mut fake = Fake::new(Some(simulate_replies()), Some(api.clone()));
    let exit = run_args(
        &[
            "call",
            "FUNC",
            "ztest",
            "--args",
            args_path.to_str().unwrap(),
            "--conn",
            "DIRECT_100",
        ],
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stdout, r#"{"EXPORTING":{"EV_COUNT":"7"}}"#);
    assert_eq!(
        exit.stderr,
        "W: call is not a dry run: what the module writes stays written"
    );
    assert_eq!(fake.counts, [0, 1, 1, 1]);
    let state = api.0.borrow();
    assert_eq!(state.described, ["ZTEST"]);
    assert_eq!(state.calls, 1);
    assert_eq!(
        state.sent,
        [TypedCall {
            function: "ZTEST".to_owned(),
            inputs: vec![("IV_TEXT".to_owned(), TypedValue::Text("HELLO".to_owned()),)],
            outputs: vec!["EV_COUNT".to_owned()],
        }]
    );
}

#[test]
fn a_call_with_run_plan_needs_the_plan_and_direct_does_not() {
    let mut fake = Fake::new(None, None);
    let exit = run_args(&call_args("ZTEST", "DEV_100"), &mut fake);

    assert_eq!(exit.code, 2);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        "STOP: call needs --plan <FILE> from call --simulate for DEV_100 (policy run is plan)"
    );
    assert_eq!(fake.counts, [0, 0, 1, 0]);

    let api = FakeApi::with_call(
        Ok(Some(output_only_function())),
        CallReply::Result(TypedResult {
            outputs: vec![("EV_COUNT".to_owned(), TypedValue::Text("7".to_owned()))],
        }),
    );
    let mut fake = Fake::new(Some(simulate_replies()), Some(api.clone()));
    let exit = run_args(&call_args("ZTEST", "DIRECT_100"), &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stdout, r#"{"EXPORTING":{"EV_COUNT":"7"}}"#);
    assert_eq!(api.0.borrow().calls, 1);
}

#[test]
fn a_plan_for_other_arguments_stops_before_any_connection() {
    let directory = tempfile::tempdir().unwrap();
    let args_path = directory.path().join("args.json");
    fs::write(&args_path, r#"{"IMPORTING":{"IV_TEXT":"WORLD"}}"#).unwrap();
    let plan_path = plan_file(&directory, SOURCE_HASH, Some(ARGUMENTS_SHA));
    let api = FakeApi::new(Ok(Some(example_function())));
    let mut fake = Fake::new(None, Some(api.clone()));
    let exit = run_args(
        &[
            "call",
            "FUNC",
            "ZTEST",
            "--args",
            args_path.to_str().unwrap(),
            "--plan",
            plan_path.to_str().unwrap(),
            "--conn",
            "DIRECT_100",
        ],
        &mut fake,
    );

    assert_eq!(exit.code, 2);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        "STOP: plan does not match the arguments (args_sha256); simulate again"
    );
    assert_eq!(fake.counts, [0, 0, 1, 0]);
    assert!(api.0.borrow().sent.is_empty());
}

#[test]
fn a_changed_source_hash_stops_without_a_call() {
    let directory = tempfile::tempdir().unwrap();
    let args_path = directory.path().join("args.json");
    fs::write(&args_path, ARGUMENTS).unwrap();
    let plan_path = plan_file(&directory, &"0".repeat(64), Some(ARGUMENTS_SHA));
    let api = FakeApi::new(Ok(Some(example_function())));
    let mut fake = Fake::new(Some(simulate_replies()), Some(api.clone()));
    let exit = run_args(
        &[
            "call",
            "FUNC",
            "ZTEST",
            "--args",
            args_path.to_str().unwrap(),
            "--plan",
            plan_path.to_str().unwrap(),
            "--conn",
            "DIRECT_100",
        ],
        &mut fake,
    );

    assert_eq!(exit.code, 2);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        "STOP: plan changed since simulate (source hash); simulate again"
    );
    assert_eq!(fake.counts, [0, 1, 1, 0]);
    let state = api.0.borrow();
    assert!(state.described.is_empty());
    assert!(state.sent.is_empty());
}

#[test]
fn a_write_off_connection_is_refused_for_the_call() {
    let api = FakeApi::new(Ok(Some(example_function())));
    let mut fake = Fake::new(None, Some(api.clone()));
    let exit = run_args(&call_args("ZTEST", "WRITEOFF_100"), &mut fake);

    assert_eq!(exit.code, 2);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        "STOP: call is refused for WRITEOFF_100 (policy write: off)"
    );
    assert_eq!(fake.counts, [0, 0, 1, 0]);
    assert!(api.0.borrow().sent.is_empty());
}

#[test]
fn an_abap_exception_is_exit_1_with_its_key_and_a_lost_reply_is_run_unknown() {
    let api = FakeApi::with_call(
        Ok(Some(output_only_function())),
        CallReply::Error(TransportError::Sent(Box::new(TransportError::Protocol(
            "RfcInvoke [ZCX_BOOM]: abap exception (RFC code 10)".to_owned(),
        )))),
    );
    let mut fake = Fake::new(Some(simulate_replies()), Some(api.clone()));
    let exit = run_args(&call_args("ZTEST", "DIRECT_100"), &mut fake);

    assert_eq!(exit.code, 1);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        "ERROR: protocol error: RfcInvoke [ZCX_BOOM]: abap exception (RFC code 10)"
    );
    assert_eq!(api.0.borrow().calls, 1);

    let api = FakeApi::with_call(
        Ok(Some(output_only_function())),
        CallReply::Error(TransportError::PostSendUncertain(
            "RfcInvoke: connection closed (RFC code 5)".to_owned(),
        )),
    );
    let mut fake = Fake::new(Some(simulate_replies()), Some(api.clone()));
    let exit = run_args(&call_args("ZTEST", "DIRECT_100"), &mut fake);

    assert_eq!(exit.code, 1);
    assert_eq!(exit.stdout, "");
    assert!(
        exit.stderr
            .starts_with("RUN_UNKNOWN: the reply was lost; the code may have run"),
        "{}",
        exit.stderr
    );
    assert!(exit.stderr.contains("connection closed"), "{}", exit.stderr);
    assert!(!exit.stderr.contains("was not sent"), "{}", exit.stderr);
    assert_eq!(api.0.borrow().calls, 1);
}

#[test]
fn a_call_whose_result_cannot_be_rendered_is_exit_1_with_no_stdout_and_says_the_module_has_run() {
    let api = FakeApi::with_call(
        Ok(Some(output_only_function())),
        CallReply::Result(TypedResult {
            outputs: Vec::new(),
        }),
    );
    let mut fake = Fake::new(Some(simulate_replies()), Some(api.clone()));
    let exit = run_args(&call_args("ZTEST", "DIRECT_100"), &mut fake);

    assert_eq!(exit.code, 1);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        "ERROR: the result lacks output EV_COUNT; the module has run"
    );
    assert_eq!(api.0.borrow().calls, 1);
}
