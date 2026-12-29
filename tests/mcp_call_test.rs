//! The MCP tool `abap_call` against a scripted SAP and a fake function layer: the listing, the
//! `mcp_run` gate with the exact `FUNC:NAME` entry, `describe: true`, the `simulate` argument
//! check and their errors.

mod common;

use abapreach::config::{Config, ConfigPaths, Connection};
use abapreach::mcp::{
    Answer, Form, NoSession, Session, ToolHandler, ToolResult, holds_slot, tool_list_for,
    tool_list_running,
};
use abapreach::mcp_read::ReadTools;
use abapreach::mcp_write::{McpTools, TokenGate};
use abapreach::operation::deploy::CancelFlag;
use abapreach::transport::rfc::{
    AbapType, Direction, FieldType, FunctionApi, FunctionCall, FunctionInfo, FunctionResult,
    MAX_CALL_ROWS, TypedCall, TypedFunction, TypedParameter, TypedResult, TypedValue,
};
use abapreach::transport::{Request, Response, SadtTransport, TransportError};
use abapreach::{Factories, Opened, RfcLibraryIdentity, RfcLibraryInfo};
use common::{ScriptedTransport, preview};
use serde_json::{Map, Value, json};
use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::rc::Rc;
use std::time::Duration;

type Reply = Result<Response, TransportError>;

const PASSWORD: &str = "secret-pw";
const CLOSE_FIRST: &str = "W: session close failed: protocol error: first";
const CLOSE_SECOND: &str = "W: session close failed: protocol error: second";
const CANCELED: &str = "CANCELED: the request was cancelled before anything was sent";
const DESCRIPTION: &str =
    "IMPORTING IV_TEXT CHAR 5 characters required\nEXPORTING EV_COUNT INT4 4 bytes";
const SOURCE: &str = "FUNCTION ztest.\n* comment\nENDFUNCTION.\n";
const SOURCE_HASH: &str = "3fd6afa557a3bfaf4bbc55e835e15678e263d8a31a6ef6aac2d95d0b2e5db45c";
const SEARCH: &str = concat!(
    r#"<adtcore:objectReferences xmlns:adtcore="http://www.sap.com/adt/core">"#,
    r#"<adtcore:objectReference adtcore:type="FUGR/FF" adtcore:name="ZTEST" "#,
    r#"adtcore:uri="/sap/bc/adt/functions/groups/zfg/fmodules/ztest"/>"#,
    r#"</adtcore:objectReferences>"#
);

struct ApiState {
    reply: Result<Option<TypedFunction>, TransportError>,
    described: Vec<String>,
    called: usize,
    sent: Vec<TypedCall>,
    call_replies: VecDeque<Result<TypedResult, TransportError>>,
    cancel: Option<CancelFlag>,
}

#[derive(Clone)]
struct FakeApi(Rc<RefCell<ApiState>>);

impl FakeApi {
    fn new(reply: Result<Option<TypedFunction>, TransportError>) -> Self {
        Self::with_call(
            reply,
            Ok(TypedResult {
                outputs: vec![("EV_COUNT".to_owned(), TypedValue::Text("7".to_owned()))],
            }),
        )
    }

    fn with_call(
        reply: Result<Option<TypedFunction>, TransportError>,
        call_reply: Result<TypedResult, TransportError>,
    ) -> Self {
        Self::with_calls(reply, vec![call_reply])
    }

    fn with_calls(
        reply: Result<Option<TypedFunction>, TransportError>,
        call_replies: Vec<Result<TypedResult, TransportError>>,
    ) -> Self {
        Self(Rc::new(RefCell::new(ApiState {
            reply,
            described: Vec::new(),
            called: 0,
            sent: Vec::new(),
            call_replies: call_replies.into(),
            cancel: None,
        })))
    }

    fn setting_cancel_on_call(self, cancel: CancelFlag) -> Self {
        self.0.borrow_mut().cancel = Some(cancel);
        self
    }
}

impl FunctionApi for FakeApi {
    fn describe_function(&mut self, _: &str) -> Result<Option<FunctionInfo>, TransportError> {
        unimplemented!("abap_call uses the typed description")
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
        self.0.borrow_mut().called += 1;
        panic!("abap_call never calls a module")
    }

    fn call_function_typed(&mut self, call: &TypedCall) -> Result<TypedResult, TransportError> {
        let mut state = self.0.borrow_mut();
        state.called += 1;
        state.sent.push(call.clone());
        let reply = state
            .call_replies
            .pop_front()
            .expect("a queued reply for every typed call");
        if let Some(cancel) = &state.cancel {
            cancel.set();
        }
        reply
    }
}

struct Shared {
    session: Rc<RefCell<ScriptedTransport>>,
    close_failure: Option<TransportError>,
}

impl SadtTransport for Shared {
    fn request(&mut self, request: Request) -> Reply {
        self.session.borrow_mut().request(request)
    }

    fn close(&mut self) -> Result<(), TransportError> {
        let _ = self.session.borrow_mut().close();
        match &self.close_failure {
            Some(error) => Err(error.clone()),
            None => Ok(()),
        }
    }
}

struct Fake {
    rfc_replies: VecDeque<Vec<Reply>>,
    library: Result<RfcLibraryInfo, String>,
    logon: VecDeque<FakeApi>,
    opened: usize,
    libraries: usize,
    apis: usize,
    rfc_sessions: Vec<Rc<RefCell<ScriptedTransport>>>,
    close_failures: VecDeque<TransportError>,
}

impl Fake {
    fn new() -> Self {
        let identity = RfcLibraryIdentity {
            path: "/opt/sap/nwrfcsdk/lib/libsapnwrfc.so".to_owned(),
            version: "7.6.2".to_owned(),
            architecture: "x86-64".to_owned(),
            family: "NW RFC SDK".to_owned(),
            source: "discovered".to_owned(),
            chars: "UTF-16".to_owned(),
        };

        Self {
            rfc_replies: VecDeque::new(),
            library: Ok(RfcLibraryInfo {
                identity,
                notes: Vec::new(),
            }),
            logon: VecDeque::new(),
            opened: 0,
            libraries: 0,
            apis: 0,
            rfc_sessions: Vec::new(),
            close_failures: VecDeque::new(),
        }
    }

    fn activity(&self) -> [usize; 3] {
        [self.opened, self.libraries, self.apis]
    }
}

impl Factories for Fake {
    fn adt(&mut self, _: &Connection) -> Opened {
        panic!("abap_call never opens ADT")
    }

    fn rfc(&mut self, _: &Connection) -> Opened {
        self.opened += 1;
        let replies = self.rfc_replies.pop_front().expect("unexpected RFC open");
        let script = Rc::new(RefCell::new(ScriptedTransport::replies(replies)));
        self.rfc_sessions.push(Rc::clone(&script));
        let close_failure = self.close_failures.pop_front();

        Ok(Box::new(Shared {
            session: script,
            close_failure,
        }))
    }

    fn rfc_library(&mut self, _: &Connection) -> Result<RfcLibraryInfo, String> {
        self.libraries += 1;
        self.library.clone()
    }

    fn rfc_ping(&mut self, _: &Connection) -> Result<(), TransportError> {
        panic!("abap_call makes no RfcPing")
    }

    fn function_api(&mut self, _: &Connection) -> Result<Box<dyn FunctionApi>, TransportError> {
        self.apis += 1;
        let api = self
            .logon
            .pop_front()
            .expect("unexpected function_api call");

        Ok(Box::new(api))
    }

    fn cancel(&self) -> CancelFlag {
        CancelFlag::new()
    }
}

struct Rig {
    fake: Fake,
    env: BTreeMap<String, String>,
    _directory: tempfile::TempDir,
}

fn rig_for(policies: &str, rfc: bool) -> Rig {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("connections.json");
    let route = if rfc {
        r#","rfc":{"ashost":"example.com","sysnr":"00"}"#
    } else {
        ""
    };

    fs::write(
        &path,
        format!(
            r#"{{"servers":[{{"systemId":"DEV","host":"example.com","port":443,"clients":["100"]{route},"policies":{policies}}}]}}"#
        ),
    )
    .unwrap();

    Rig {
        fake: Fake::new(),
        env: BTreeMap::from([
            ("ABAP_CONNECTIONS".to_owned(), path.display().to_string()),
            ("DEV_100_USER".to_owned(), "user".to_owned()),
            ("DEV_100_PASS".to_owned(), PASSWORD.to_owned()),
        ]),
        _directory: directory,
    }
}

impl Rig {
    fn tools(&mut self) -> McpTools<'_, TokenGate> {
        let config = Config::load(ConfigPaths::from_env(&self.env).unwrap(), &self.env).unwrap();
        McpTools::new(
            ReadTools::new(config, self.env.clone(), &mut self.fake),
            TokenGate::new(),
        )
    }

    fn call(&mut self, session: &mut dyn Session, arguments: Value) -> ToolResult {
        let mut tools = self.tools();

        tools.call_in("abap_call", arguments.as_object().unwrap(), session)
    }

    fn call_job(&mut self, session: &mut dyn Session, arguments: Value) -> ToolResult {
        let mut tools = self.tools();

        tools.call_in("abap_job", arguments.as_object().unwrap(), session)
    }
}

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

fn trdir(subc: Option<&str>) -> Reply {
    let values: &[Option<&str>] = match subc {
        Some(subc) => &[Some(subc)],
        None => &[],
    };

    reply(preview(&[("SUBC", values)]))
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

struct Capable;

impl Session for Capable {
    fn can_elicit(&self) -> bool {
        true
    }

    fn cancel(&self) -> CancelFlag {
        CancelFlag::new()
    }

    fn elicit(
        &mut self,
        _: &Form,
        _: Duration,
        _: &mut dyn FnMut(&str, &Map<String, Value>) -> ToolResult,
    ) -> Answer {
        panic!("simulate asks nobody")
    }

    fn log(&mut self, _: &str) {}
}

/// A client that answers every form with `answer` and keeps the forms it saw.
struct Human {
    answer: Answer,
    can_elicit: bool,
    forms: Vec<Form>,
    timeouts: Vec<Duration>,
    cancel: CancelFlag,
    cancel_on_answer: bool,
}

impl Human {
    fn typing(text: &str) -> Self {
        Self {
            answer: Answer::Accepted(text.to_owned()),
            can_elicit: true,
            forms: Vec::new(),
            timeouts: Vec::new(),
            cancel: CancelFlag::new(),
            cancel_on_answer: false,
        }
    }

    fn answering(answer: Answer) -> Self {
        Self {
            answer,
            ..Self::typing("")
        }
    }

    fn blind() -> Self {
        Self {
            can_elicit: false,
            ..Self::typing("ZTEST")
        }
    }

    fn cancelling_on_answer(mut self) -> Self {
        self.cancel_on_answer = true;

        self
    }
}

impl Session for Human {
    fn can_elicit(&self) -> bool {
        self.can_elicit
    }

    fn cancel(&self) -> CancelFlag {
        self.cancel.clone()
    }

    fn elicit(
        &mut self,
        form: &Form,
        timeout: Duration,
        _: &mut dyn FnMut(&str, &Map<String, Value>) -> ToolResult,
    ) -> Answer {
        self.forms.push(form.clone());
        self.timeouts.push(timeout);
        if self.cancel_on_answer {
            self.cancel.set();
        }

        self.answer.clone()
    }

    fn log(&mut self, _: &str) {}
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

fn text_function() -> TypedFunction {
    TypedFunction {
        name: "ZTEST".to_owned(),
        parameters: vec![parameter(
            "IV_TEXT",
            Direction::Import,
            AbapType::String,
            0,
            true,
        )],
    }
}

fn job_text(name: &str, value: &str) -> (String, TypedValue) {
    (name.to_owned(), TypedValue::Text(value.to_owned()))
}

fn job_return(kind: &str, id: &str, number: &str, message: &str) -> TypedValue {
    TypedValue::Structure(vec![
        job_text("TYPE", kind),
        job_text("ID", id),
        job_text("NUMBER", number),
        job_text("MESSAGE", message),
    ])
}

fn job_ok(outputs: Vec<(String, TypedValue)>) -> Result<TypedResult, TransportError> {
    Ok(TypedResult { outputs })
}

fn job_return_ok() -> Result<TypedResult, TransportError> {
    job_ok(vec![("RETURN".to_owned(), job_return("S", "", "000", ""))])
}

fn job_open_ok() -> Result<TypedResult, TransportError> {
    job_ok(vec![
        job_text("JOBCOUNT", "12345678"),
        ("RETURN".to_owned(), job_return("S", "", "000", "")),
    ])
}

fn job_add_step_ok(params: bool) -> Result<TypedResult, TransportError> {
    let mut outputs = vec![job_text("STEP_NUMBER", "1")];
    if params {
        outputs.push(job_text("TEMP_VARIANT", "TMPVAR1"));
    }
    outputs.push(("RETURN".to_owned(), job_return("S", "", "000", "")));
    job_ok(outputs)
}

fn job_head_ok() -> Result<TypedResult, TransportError> {
    job_ok(vec![
        (
            "JOB_HEAD".to_owned(),
            TypedValue::Structure(vec![job_text("SDLUNAME", "USER")]),
        ),
        ("RETURN".to_owned(), job_return("S", "", "000", "")),
    ])
}

fn job_status_ok(code: &str) -> Result<TypedResult, TransportError> {
    job_ok(vec![
        job_text("STATUS", code),
        ("RETURN".to_owned(), job_return("S", "", "000", "")),
    ])
}

fn job_protocol_row(
    enterdate: &str,
    entertime: &str,
    msgid: &str,
    msgno: &str,
    message: &str,
) -> Vec<(String, TypedValue)> {
    vec![
        job_text("ENTERDATE", enterdate),
        job_text("ENTERTIME", entertime),
        job_text("MSGID", msgid),
        job_text("MSGNO", msgno),
        job_text("TEXT", message),
    ]
}

fn job_log_ok(rows: Vec<Vec<(String, TypedValue)>>) -> Result<TypedResult, TransportError> {
    job_ok(vec![
        ("JOB_PROTOCOL".to_owned(), TypedValue::Table(rows)),
        ("RETURN".to_owned(), job_return("S", "", "000", "")),
    ])
}

fn job_spool_ok(lines: &[&str]) -> Result<TypedResult, TransportError> {
    job_ok(vec![
        (
            "SPOOL_LIST_PLAIN".to_owned(),
            TypedValue::Table(
                lines
                    .iter()
                    .map(|line| vec![job_text("LINE", line)])
                    .collect(),
            ),
        ),
        ("RETURN".to_owned(), job_return("S", "", "000", "")),
    ])
}

fn job_api(replies: Vec<Result<TypedResult, TransportError>>) -> FakeApi {
    FakeApi::with_calls(Ok::<Option<TypedFunction>, TransportError>(None), replies)
}

fn screen_result(rows: Vec<(String, String)>) -> Result<TypedResult, TransportError> {
    let table = rows
        .iter()
        .map(|(name, kind)| vec![job_text("NAME", name), job_text("KIND", kind)])
        .collect();
    job_ok(vec![
        ("FIELD_INFO".to_owned(), TypedValue::Table(table)),
        ("RETURN".to_owned(), job_return("S", "", "000", "")),
    ])
}

fn names(tools: &[Value]) -> Vec<&str> {
    tools
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect()
}

#[test]
fn abap_call_is_listed_with_the_run_tools_and_takes_the_slot() {
    let plain = tool_list_for(&["DEV_100".to_owned()]);
    let running = tool_list_running(&[], &["DEV_100".to_owned()], &[]);

    assert!(!names(&plain).contains(&"abap_call"));
    assert!(names(&running).contains(&"abap_call"));

    let call = running
        .iter()
        .find(|tool| tool["name"] == "abap_call")
        .unwrap();
    let description = call["description"].as_str().unwrap();

    assert!(description.contains("function module"), "{description}");
    assert!(description.contains("standard or custom"), "{description}");
    assert!(description.contains("NOT a dry run"), "{description}");
    assert!(description.contains("always confirms"), "{description}");
    assert!(description.contains("every argument"), "{description}");
    assert!(description.contains("FUNC:NAME"), "{description}");
    assert!(
        description.contains("describe and simulate included"),
        "{description}"
    );
    assert!(description.contains("DEV_100"), "{description}");
    assert_eq!(call["inputSchema"]["required"], json!(["conn", "name"]));

    let properties = call["inputSchema"]["properties"].as_object().unwrap();

    assert_eq!(properties["conn"]["type"], "string");
    assert_eq!(properties["name"]["type"], "string");
    assert_eq!(properties["describe"]["type"], "boolean");
    assert_eq!(call["annotations"]["readOnlyHint"], false);
    assert_eq!(call["annotations"]["destructiveHint"], true);

    assert!(abapreach::mcp::RUN_TOOLS.contains(&"abap_call"));
    assert!(holds_slot("abap_call", None));
    assert!(holds_slot("abap_call", Some(&Map::new())));
}

#[test]
fn abap_call_needs_mcp_run_and_the_func_entry_before_any_connection() {
    let cases = [
        (
            r#"{"run":"off","mcp_run":"confirm","mcp_run_allow":["FUNC:ZTEST"]}"#,
            json!({"conn": "DEV_100", "name": "ztest", "describe": true}),
            "run is off for DEV_100 (policy run)",
        ),
        (
            "{}",
            json!({"conn": "DEV_100", "name": "ztest", "describe": true}),
            "MCP runs are off for DEV_100 (policy mcp_run)",
        ),
        (
            r#"{"mcp_run":"confirm","mcp_run_allow":["CLAS:ZTEST","FUGR:ZTEST"]}"#,
            json!({"conn": "DEV_100", "name": "ztest", "describe": true}),
            "FUNC:ZTEST is not on mcp_run_allow",
        ),
        (
            r#"{"mcp_run":"confirm","mcp_run_allow":["FUNC:ZTEST"]}"#,
            json!({"conn": "DEV_100", "name": "ztest"}),
            "abap_call always needs a human confirmation",
        ),
        (
            r#"{"mcp_run":"confirm","mcp_run_allow":["FUNC:ZTEST"]}"#,
            json!({"conn": "DEV_100", "name": "ztest", "describe": true, "simulate": true}),
            "abap_call takes describe or simulate, not both",
        ),
        (
            r#"{"mcp_run":"confirm","mcp_run_allow":["FUNC:ZTEST"]}"#,
            json!({
                "conn": "DEV_100",
                "name": "ztest",
                "describe": true,
                "args": {"IMPORTING": {"IV_TEXT": "HELLO"}}
            }),
            "abap_call takes args with simulate, not with describe",
        ),
        (
            r#"{"mcp_run":"confirm","mcp_run_allow":["FUNC:ZTEST"]}"#,
            json!({"conn": "DEV_100", "name": "Z BAD", "describe": true}),
            "object name",
        ),
    ];

    for (policies, arguments, reason) in cases {
        let mut rig = rig_for(policies, true);
        let result = rig.call(&mut NoSession::new(), arguments);

        assert!(result.is_error, "{policies}");
        assert!(result.text.starts_with("STOP: "), "{}", result.text);
        assert!(result.text.contains(reason), "{policies}: {}", result.text);
        assert_eq!(rig.fake.activity(), [0, 0, 0], "{policies}");
    }
}

#[test]
fn abap_job_reads_status_log_and_spool_of_an_own_job() {
    let policy = r#"{"mcp_run":"confirm"}"#;

    let mut rig = rig_for(policy, true);
    rig.fake.rfc_replies.push_back(vec![client("C")]);
    rig.fake.logon.push_back(job_api(vec![
        job_return_ok(),
        job_head_ok(),
        job_status_ok("F"),
        job_return_ok(),
    ]));
    let result = rig.call_job(
        &mut NoSession::new(),
        json!({
            "conn": "DEV_100",
            "action": "status",
            "jobname": "ZJOB",
            "jobcount": "12345678"
        }),
    );

    assert!(!result.is_error, "{}", result.text);
    assert_eq!(result.text, "STATUS ZJOB 12345678 F finished");
    assert_eq!(result.structured["type"], "JOB");
    assert_eq!(result.structured["name"], "ZJOB");
    assert_eq!(rig.fake.activity(), [1, 1, 1]);

    let mut rig = rig_for(policy, true);
    rig.fake.rfc_replies.push_back(vec![client("C")]);
    rig.fake.logon.push_back(job_api(vec![
        job_return_ok(),
        job_head_ok(),
        job_log_ok(vec![job_protocol_row(
            "20261228",
            "101501",
            "00",
            "516",
            "Job started",
        )]),
        job_return_ok(),
    ]));
    let result = rig.call_job(
        &mut NoSession::new(),
        json!({
            "conn": "DEV_100",
            "action": "log",
            "jobname": "ZJOB",
            "jobcount": "12345678"
        }),
    );

    assert!(!result.is_error, "{}", result.text);
    assert_eq!(result.text, "20261228 101501 00 516 Job started");
    assert_eq!(result.structured["type"], "JOB");
    assert_eq!(result.structured["name"], "ZJOB");

    let mut rig = rig_for(policy, true);
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("spool.txt");
    rig.fake.rfc_replies.push_back(vec![client("C")]);
    let api = job_api(vec![
        job_return_ok(),
        job_head_ok(),
        job_spool_ok(&["line one", "line two"]),
        job_return_ok(),
    ]);
    rig.fake.logon.push_back(api.clone());
    let result = rig.call_job(
        &mut NoSession::new(),
        json!({
            "conn": "DEV_100",
            "action": "spool",
            "jobname": "ZJOB",
            "jobcount": "12345678",
            "step": 2,
            "out": path.display().to_string(),
            "force": true
        }),
    );

    assert!(!result.is_error, "{}", result.text);
    assert_eq!(result.text, "line one\nline two");
    assert_eq!(result.structured["type"], "JOB");
    assert_eq!(result.structured["name"], "ZJOB");
    assert!(!path.exists());
    let sent = api.0.borrow().sent.clone();
    let spool_call = sent
        .iter()
        .find(|call| call.function == "BAPI_XBP_JOB_SPOOLLIST_READ_20")
        .unwrap();
    assert!(spool_call.inputs.contains(&job_text("STEP_NUMBER", "2")));
    assert!(spool_call.inputs.contains(&job_text("PLAIN", "X")));
}

#[test]
fn abap_job_submit_is_refused_without_the_allow_entry_or_rfc() {
    let mut rig = rig_for(
        r#"{"mcp_run":"confirm","mcp_run_allow":["CLAS:ZREPORT"]}"#,
        true,
    );
    let result = rig.call_job(
        &mut NoSession::new(),
        json!({"conn": "DEV_100", "action": "submit", "name": "zreport"}),
    );

    assert!(result.is_error);
    assert_eq!(
        result.text,
        "STOP: PROG:ZREPORT is not on mcp_run_allow of DEV_100"
    );
    assert_eq!(rig.fake.activity(), [0, 0, 0]);

    let mut rig = rig_for(
        r#"{"mcp_run":"confirm","mcp_run_allow":["PROG:ZREPORT"]}"#,
        false,
    );
    let result = rig.call_job(
        &mut NoSession::new(),
        json!({"conn": "DEV_100", "action": "submit", "name": "zreport"}),
    );

    assert!(result.is_error);
    assert_eq!(
        result.text,
        "STOP: job needs an RFC connection; connection DEV_100 has none"
    );
    assert_eq!(rig.fake.activity(), [0, 0, 0]);

    let mut rig = rig_for(
        r#"{"mcp_run":"confirm","mcp_run_allow":["PROG:ZREPORT"]}"#,
        true,
    );
    rig.fake.library = Err("libsapnwrfc.so not found".to_owned());
    let result = rig.call_job(
        &mut NoSession::new(),
        json!({"conn": "DEV_100", "action": "submit", "name": "zreport"}),
    );

    assert!(result.is_error);
    assert_eq!(
        result.text,
        "STOP: job needs the SAP RFC library: libsapnwrfc.so not found"
    );
    assert_eq!(rig.fake.activity(), [0, 1, 0]);
}

#[test]
fn abap_job_submit_refuses_bad_arguments() {
    let policy = r#"{"mcp_run":"confirm","mcp_run_allow":["PROG:ZREPORT"]}"#;

    let mut rig = rig_for(policy, true);
    let result = rig.call_job(
        &mut NoSession::new(),
        json!({
            "conn": "DEV_100",
            "action": "submit",
            "name": "zreport",
            "params": {"P=X": "1"}
        }),
    );

    assert!(result.is_error);
    assert_eq!(
        result.text,
        "STOP: parameter name must be 1-8 characters of A-Z, 0-9 and _: \"P=X\""
    );
    assert_eq!(rig.fake.activity(), [0, 0, 0]);

    let mut rig = rig_for(policy, true);
    let result = rig.call_job(
        &mut NoSession::new(),
        json!({
            "conn": "DEV_100",
            "action": "submit",
            "name": "zreport",
            "variant": "ZVAR",
            "params": {"P_X": "1"}
        }),
    );

    assert!(result.is_error);
    assert_eq!(result.text, "STOP: variant and params cannot be combined");
    assert_eq!(rig.fake.activity(), [0, 0, 0]);

    let mut rig = rig_for(policy, true);
    let result = rig.call_job(
        &mut NoSession::new(),
        json!({
            "conn": "DEV_100",
            "action": "submit",
            "name": "zreport",
            "jobcount": "12345678"
        }),
    );

    assert!(result.is_error);
    assert_eq!(
        result.text,
        "STOP: abap_job takes jobcount with action status, log or spool only"
    );
    assert_eq!(rig.fake.activity(), [0, 0, 0]);

    let mut rig = rig_for(policy, true);
    let result = rig.call_job(
        &mut NoSession::new(),
        json!({
            "conn": "DEV_100",
            "action": "submit",
            "name": "zreport",
            "simulate": "yes"
        }),
    );

    assert!(result.is_error);
    assert_eq!(result.text, "STOP: simulate must be a boolean");
    assert_eq!(rig.fake.activity(), [0, 1, 0]);
}

fn boundary_params(extra: usize) -> Value {
    let mut params = Map::new();
    for index in 0..89 {
        let name = format!("P_{index:06}");
        let length = if index < 86 {
            45
        } else if index == 88 {
            6 + extra
        } else {
            6
        };
        params.insert(name, Value::String("A".repeat(length)));
    }
    Value::Object(params)
}

#[test]
fn abap_job_submit_simulate_reads_and_sends_nothing() {
    let policy = r#"{"write":"off","mcp_run":"confirm","mcp_run_allow":["PROG:ZREPORT"]}"#;
    let facts = || vec![client("C"), reply(SOURCE.to_owned()), trdir(Some("1"))];

    let mut rig = rig_for(policy, true);
    rig.fake.rfc_replies.push_back(facts());
    let result = rig.call_job(
        &mut NoSession::new(),
        json!({
            "conn": "DEV_100",
            "action": "submit",
            "name": "zreport",
            "simulate": true
        }),
    );

    let expected = format!(
        "SIMULATED_OK job submit PROG ZREPORT\nJOBNAME ZREPORT\nHASH {SOURCE_HASH}\n\
         CLIENT 100 (not productive)\n\
         W: a submit leaves the job, its spool request and an XMI log entry in SAP"
    );
    assert!(!result.is_error, "{}", result.text);
    assert_eq!(result.text, expected);
    assert_eq!(result.structured["type"], "JOB");
    assert_eq!(result.structured["name"], "ZREPORT");
    assert!(result.structured.get("plan_token").is_none());
    assert_eq!(rig.fake.activity(), [1, 1, 0]);

    let mut rig = rig_for(policy, true);
    let api = FakeApi::with_calls(
        Ok::<Option<TypedFunction>, TransportError>(None),
        vec![screen_result(vec![("P_X".to_owned(), "P".to_owned())])],
    );
    rig.fake.rfc_replies.push_back(facts());
    rig.fake.logon.push_back(api.clone());
    let result = rig.call_job(
        &mut NoSession::new(),
        json!({
            "conn": "DEV_100",
            "action": "submit",
            "name": "zreport",
            "simulate": true,
            "params": {"P_X": "1"}
        }),
    );

    let expected = format!(
        "SIMULATED_OK job submit PROG ZREPORT\nJOBNAME ZREPORT\nHASH {SOURCE_HASH}\n\
         CLIENT 100 (not productive)\n\
         W: a submit leaves the job, its spool request and an XMI log entry in SAP\n\
         W: params leaves a temporary variant in SAP"
    );
    assert!(!result.is_error, "{}", result.text);
    assert_eq!(result.text, expected);
    assert_eq!(result.structured["type"], "JOB");
    assert_eq!(result.structured["name"], "ZREPORT");
    assert!(result.structured.get("plan_token").is_none());
    assert_eq!(rig.fake.activity(), [1, 1, 1]);
    let sent = api.0.borrow().sent.clone();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].function, "RS_SELECTIONS_DESCRIPTION_RFC");
}

#[test]
fn abap_job_submit_simulate_refuses_what_the_reads_find() {
    let policy = r#"{"write":"off","mcp_run":"confirm","mcp_run_allow":["PROG:ZREPORT"]}"#;
    let facts = || vec![client("C"), reply(SOURCE.to_owned()), trdir(Some("1"))];

    let mut rig = rig_for(policy, true);
    let api = FakeApi::with_calls(
        Ok::<Option<TypedFunction>, TransportError>(None),
        vec![screen_result(vec![("P_X".to_owned(), "P".to_owned())])],
    );
    rig.fake.rfc_replies.push_back(facts());
    rig.fake.logon.push_back(api.clone());
    let result = rig.call_job(
        &mut NoSession::new(),
        json!({
            "conn": "DEV_100",
            "action": "submit",
            "name": "zreport",
            "simulate": true,
            "params": {"P_BAD": "1"}
        }),
    );

    assert!(result.is_error);
    assert_eq!(
        result.text,
        "REJECTED: parameter P_BAD is not on the selection screen of report ZREPORT"
    );
    assert!(result.structured.get("plan_token").is_none());
    assert_eq!(rig.fake.activity(), [1, 1, 1]);
    assert_eq!(api.0.borrow().sent.len(), 1);

    let mut rig = rig_for(policy, true);
    rig.fake
        .rfc_replies
        .push_back(vec![Ok(Response::text(401, ""))]);
    let result = rig.call_job(
        &mut NoSession::new(),
        json!({
            "conn": "DEV_100",
            "action": "submit",
            "name": "zreport",
            "simulate": true,
            "params": {"P_X": "1"}
        }),
    );

    assert!(result.is_error);
    assert!(result.text.contains("HTTP 401"), "{}", result.text);
    assert_eq!(rig.fake.activity(), [1, 1, 0]);
    assert_eq!(rig.fake.rfc_sessions.len(), 1);
    assert_eq!(rig.fake.rfc_sessions[0].borrow().calls.len(), 1);
}

#[test]
fn abap_job_submit_sends_nothing_without_a_yes() {
    let policy = r#"{"write":"off","mcp_run":"confirm","mcp_run_allow":["PROG:ZREPORT"]}"#;
    let facts = || vec![client("C"), reply(SOURCE.to_owned()), trdir(Some("1"))];
    let arguments = json!({"conn": "DEV_100", "action": "submit", "name": "zreport"});

    let mut rig = rig_for(policy, true);
    let mut human = Human::blind();
    let result = rig.call_job(&mut human, arguments.clone());

    assert!(result.is_error);
    assert_eq!(
        result.text,
        "STOP: abap_job submit always needs a human confirmation and this client cannot answer \
         one (it did not advertise elicitation, or its protocol is older than 2025-06-18); \
         DEV_100 allows an MCP submit only with it"
    );
    assert!(human.forms.is_empty());
    assert_eq!(rig.fake.opened, 0);
    assert_eq!(rig.fake.apis, 0);

    for (answer, reason) in [
        (Answer::Declined, "submit not confirmed: declined"),
        (
            Answer::TimedOut,
            "submit not confirmed: timed out after 300 s",
        ),
    ] {
        let mut rig = rig_for(policy, true);
        rig.fake.rfc_replies.push_back(facts());
        let mut human = Human::answering(answer);
        let result = rig.call_job(&mut human, arguments.clone());

        assert!(result.is_error, "{reason}");
        assert_eq!(result.text, format!("STOP: {reason}"));
        assert_eq!(human.forms.len(), 1, "{reason}");
        assert_eq!(human.timeouts, [Duration::from_secs(300)], "{reason}");
        assert_eq!(rig.fake.rfc_sessions.len(), 1, "{reason}");
        assert_eq!(rig.fake.rfc_sessions[0].borrow().calls.len(), 3, "{reason}");
        assert_eq!(rig.fake.opened, 1, "{reason}");
        assert_eq!(rig.fake.apis, 0, "{reason}");
    }
}

#[test]
fn abap_job_submit_reads_the_facts_again_after_the_yes() {
    let policy = r#"{"write":"off","mcp_run":"confirm","mcp_run_allow":["PROG:ZREPORT"]}"#;
    let facts = || vec![client("C"), reply(SOURCE.to_owned()), trdir(Some("1"))];
    let arguments = json!({"conn": "DEV_100", "action": "submit", "name": "zreport"});
    let expected_form = format!(
        "Connection: DEV_100\nSAP system: DEV client 100\nBackend: rfc\n\
         Logon user: user\nReport: ZREPORT\nJob name: ZREPORT\n\
         Source hash: {SOURCE_HASH}\nArguments: no arguments\n\
         the report can change the system, also with write: off\n\
         Type ZREPORT to confirm."
    );

    let mut rig = rig_for(policy, true);
    rig.fake.rfc_replies.push_back(facts());
    rig.fake.rfc_replies.push_back(vec![
        client("C"),
        reply("REPORT zreport.\n* changed\n".to_owned()),
        trdir(Some("1")),
    ]);
    rig.fake
        .close_failures
        .push_back(TransportError::Protocol("first".to_owned()));
    rig.fake
        .close_failures
        .push_back(TransportError::Protocol("second".to_owned()));
    let mut human = Human::typing("ZREPORT");
    let result = rig.call_job(&mut human, arguments.clone());

    assert!(result.is_error);
    assert_eq!(
        result.text,
        format!(
            "STOP: plan changed since simulate (source hash); simulate again\n{CLOSE_FIRST}\n{CLOSE_SECOND}"
        )
    );
    assert_eq!(human.forms.len(), 1);
    assert_eq!(human.forms[0].message, expected_form);
    assert_eq!(human.forms[0].label, "Type ZREPORT to confirm");
    assert_eq!(human.timeouts, [Duration::from_secs(300)]);
    assert_eq!(rig.fake.rfc_sessions.len(), 2);
    assert_eq!(rig.fake.apis, 0);

    let mut rig = rig_for(policy, true);
    rig.fake.rfc_replies.push_back(facts());
    rig.fake
        .rfc_replies
        .push_back(vec![Ok(Response::text(401, ""))]);
    rig.fake
        .close_failures
        .push_back(TransportError::Protocol("first".to_owned()));
    rig.fake
        .close_failures
        .push_back(TransportError::Protocol("second".to_owned()));
    let mut human = Human::typing("ZREPORT");
    let result = rig.call_job(&mut human, arguments);

    assert!(result.is_error);
    assert!(result.text.contains("HTTP 401"), "{}", result.text);
    assert_eq!(
        result.text.matches("W: session close failed:").count(),
        2,
        "{}",
        result.text
    );
    assert_eq!(human.forms.len(), 1);
    assert_eq!(rig.fake.rfc_sessions.len(), 2);
    assert_eq!(rig.fake.rfc_sessions[1].borrow().calls.len(), 1);
    assert_eq!(rig.fake.apis, 0);
}

#[test]
fn abap_job_submit_sends_once_after_the_typed_name() {
    let policy = r#"{"write":"off","mcp_run":"confirm","mcp_run_allow":["PROG:ZREPORT"]}"#;
    let facts = || vec![client("C"), reply(SOURCE.to_owned()), trdir(Some("1"))];
    let screen = || {
        FakeApi::with_calls(
            Ok::<Option<TypedFunction>, TransportError>(None),
            vec![screen_result(vec![("P_X".to_owned(), "P".to_owned())])],
        )
    };

    let mut rig = rig_for(policy, true);
    rig.fake.rfc_replies.push_back(facts());
    rig.fake.rfc_replies.push_back(facts());
    rig.fake
        .close_failures
        .push_back(TransportError::Protocol("first".to_owned()));
    rig.fake
        .close_failures
        .push_back(TransportError::Protocol("second".to_owned()));
    let check = screen();
    rig.fake.logon.push_back(check.clone());
    let send = job_api(vec![
        screen_result(vec![("P_X".to_owned(), "P".to_owned())]),
        job_return_ok(),
        job_open_ok(),
        job_add_step_ok(true),
        job_return_ok(),
        job_return_ok(),
        job_return_ok(),
    ]);
    rig.fake.logon.push_back(send.clone());
    let mut human = Human::typing("ZREPORT");
    let result = rig.call_job(
        &mut human,
        json!({
            "conn": "DEV_100",
            "action": "submit",
            "name": "zreport",
            "params": {"P_X": "1"}
        }),
    );

    assert!(!result.is_error, "{}", result.text);
    assert!(
        result.text.starts_with("SUBMITTED job ZREPORT 12345678"),
        "{}",
        result.text
    );
    assert_eq!(result.structured["type"], "JOB");
    assert_eq!(result.structured["name"], "ZREPORT");
    assert_eq!(human.forms.len(), 1);
    assert_eq!(rig.fake.opened, 2);
    assert_eq!(rig.fake.apis, 2);
    assert_eq!(check.0.borrow().sent.len(), 1);
    let sent = send.0.borrow().sent.clone();
    assert_eq!(
        sent.iter()
            .filter(|call| call.function == "BAPI_XBP_JOB_START_ASAP")
            .count(),
        1
    );
    assert_eq!(sent.len(), 7);
    assert_eq!(
        result.text.matches("W: session close failed:").count(),
        2,
        "{}",
        result.text
    );
    assert!(result.text.contains(CLOSE_FIRST), "{}", result.text);
    assert!(result.text.contains(CLOSE_SECOND), "{}", result.text);
}

#[test]
fn abap_job_submit_cancelled_before_the_logon_sends_nothing() {
    let policy = r#"{"write":"off","mcp_run":"confirm","mcp_run_allow":["PROG:ZREPORT"]}"#;
    let facts = || vec![client("C"), reply(SOURCE.to_owned()), trdir(Some("1"))];

    let mut rig = rig_for(policy, true);
    rig.fake.rfc_replies.push_back(facts());
    rig.fake.rfc_replies.push_back(facts());
    let check = job_api(vec![screen_result(vec![(
        "P_X".to_owned(),
        "P".to_owned(),
    )])]);
    rig.fake.logon.push_back(check.clone());
    let mut human = Human::typing("ZREPORT");
    let send = job_api(vec![screen_result(vec![(
        "P_X".to_owned(),
        "P".to_owned(),
    )])])
    .setting_cancel_on_call(human.cancel.clone());
    rig.fake.logon.push_back(send.clone());
    let result = rig.call_job(
        &mut human,
        json!({
            "conn": "DEV_100",
            "action": "submit",
            "name": "zreport",
            "params": {"P_X": "1"}
        }),
    );

    assert!(result.is_error);
    assert_eq!(result.text, CANCELED);
    assert_eq!(human.forms.len(), 1);
    assert_eq!(rig.fake.opened, 2);
    assert_eq!(rig.fake.apis, 2);
    let sent = send.0.borrow().sent.clone();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].function, "RS_SELECTIONS_DESCRIPTION_RFC");

    let mut rig = rig_for(policy, true);
    rig.fake.rfc_replies.push_back(facts());
    rig.fake.rfc_replies.push_back(facts());
    let check = job_api(vec![screen_result(vec![(
        "P_X".to_owned(),
        "P".to_owned(),
    )])]);
    rig.fake.logon.push_back(check);
    let mut human = Human::typing("ZREPORT");
    let send = job_api(vec![Err(TransportError::Protocol(
        "screen read failed".to_owned(),
    ))])
    .setting_cancel_on_call(human.cancel.clone());
    rig.fake.logon.push_back(send.clone());
    let result = rig.call_job(
        &mut human,
        json!({
            "conn": "DEV_100",
            "action": "submit",
            "name": "zreport",
            "params": {"P_X": "1"}
        }),
    );

    assert!(result.is_error);
    assert_eq!(result.text, CANCELED);
    assert_eq!(human.forms.len(), 1);
    assert_eq!(rig.fake.opened, 2);
    assert_eq!(rig.fake.apis, 2);
    let sent = send.0.borrow().sent.clone();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].function, "RS_SELECTIONS_DESCRIPTION_RFC");

    let mut rig = rig_for(policy, true);
    rig.fake.rfc_replies.push_back(facts());
    let mut human = Human::typing("ZREPORT").cancelling_on_answer();
    let result = rig.call_job(
        &mut human,
        json!({"conn": "DEV_100", "action": "submit", "name": "zreport"}),
    );

    assert!(result.is_error);
    assert_eq!(result.text, CANCELED);
    assert_eq!(human.forms.len(), 1);
    assert_eq!(rig.fake.opened, 1);
    assert_eq!(rig.fake.apis, 0);
    assert_eq!(rig.fake.rfc_sessions.len(), 1);
}

#[test]
fn abap_job_submit_refuses_a_parameter_off_the_screen_before_the_form() {
    let policy = r#"{"write":"off","mcp_run":"confirm","mcp_run_allow":["PROG:ZREPORT"]}"#;
    let mut rig = rig_for(policy, true);
    rig.fake.rfc_replies.push_back(vec![
        client("C"),
        reply(SOURCE.to_owned()),
        trdir(Some("1")),
    ]);
    let check = job_api(vec![screen_result(vec![(
        "P_X".to_owned(),
        "P".to_owned(),
    )])]);
    rig.fake.logon.push_back(check.clone());
    let mut human = Human::typing("ZREPORT");
    let result = rig.call_job(
        &mut human,
        json!({
            "conn": "DEV_100",
            "action": "submit",
            "name": "zreport",
            "params": {"P_BAD": "1"}
        }),
    );

    assert!(result.is_error);
    assert!(
        result
            .text
            .contains("parameter P_BAD is not on the selection screen of report ZREPORT"),
        "{}",
        result.text
    );
    assert_eq!(human.forms.len(), 0);
    assert_eq!(rig.fake.opened, 1);
    assert_eq!(rig.fake.apis, 1);
    let sent = check.0.borrow().sent.clone();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].function, "RS_SELECTIONS_DESCRIPTION_RFC");
}

#[test]
fn abap_job_submit_never_repeats_a_job_call() {
    let policy = r#"{"write":"off","mcp_run":"confirm","mcp_run_allow":["PROG:ZREPORT"]}"#;
    let facts = || vec![client("C"), reply(SOURCE.to_owned()), trdir(Some("1"))];
    let arguments = json!({"conn": "DEV_100", "action": "submit", "name": "zreport"});

    let mut rig = rig_for(policy, true);
    rig.fake.rfc_replies.push_back(facts());
    rig.fake.rfc_replies.push_back(facts());
    let send = job_api(vec![
        job_return_ok(),
        job_open_ok(),
        job_add_step_ok(false),
        job_return_ok(),
        Err(TransportError::PostSendUncertain("lost".to_owned())),
    ]);
    rig.fake.logon.push_back(send.clone());
    let mut human = Human::typing("ZREPORT");
    let result = rig.call_job(&mut human, arguments.clone());

    assert!(result.is_error, "{}", result.text);
    assert!(
        result.text.contains("whether it started is unknown"),
        "{}",
        result.text
    );
    assert!(result.text.contains("RUN_UNKNOWN"), "{}", result.text);
    let sent = send.0.borrow().sent.clone();
    assert_eq!(
        sent.iter()
            .filter(|call| call.function == "BAPI_XBP_JOB_START_ASAP")
            .count(),
        1
    );
    assert_eq!(sent.len(), 5);

    let mut rig = rig_for(policy, true);
    rig.fake.rfc_replies.push_back(facts());
    rig.fake.rfc_replies.push_back(facts());
    let send = job_api(vec![job_ok(vec![(
        "RETURN".to_owned(),
        job_return("E", "X", "001", "logon refused"),
    )])]);
    rig.fake.logon.push_back(send.clone());
    let mut human = Human::typing("ZREPORT");
    let result = rig.call_job(&mut human, arguments);

    assert!(result.is_error, "{}", result.text);
    assert!(result.text.contains("BAPI_XMI_LOGON"), "{}", result.text);
    let state = send.0.borrow();
    assert_eq!(state.sent.len(), 1);
    assert_eq!(state.called, 1);
    drop(state);

    let mut rig = rig_for(policy, true);
    rig.fake.rfc_replies.push_back(facts());
    rig.fake.rfc_replies.push_back(facts());
    let mut human = Human::typing("ZREPORT");
    let send = job_api(vec![
        job_return_ok(),
        job_open_ok(),
        job_add_step_ok(false),
        job_return_ok(),
        job_return_ok(),
        job_return_ok(),
    ])
    .setting_cancel_on_call(human.cancel.clone());
    rig.fake.logon.push_back(send);
    let mut tools = rig.tools();
    let first = tools.call_in(
        "abap_job",
        json!({"conn": "DEV_100", "action": "submit", "name": "zreport"})
            .as_object()
            .unwrap(),
        &mut human,
    );

    assert!(!first.is_error, "{}", first.text);
    assert!(
        first.text.starts_with("SUBMITTED job ZREPORT 12345678"),
        "{}",
        first.text
    );
    assert!(!first.text.contains("was cancelled"), "{}", first.text);

    let second = tools.call_in(
        "abap_job",
        json!({"conn": "DEV_100", "action": "delete"})
            .as_object()
            .unwrap(),
        &mut NoSession::new(),
    );
    let notice = "W: abap_job ZREPORT was cancelled while it ran and ended with exit 0 status -; \
         check the object before retrying";
    assert!(second.text.ends_with(notice), "{}", second.text);
    assert_eq!(second.structured["warnings"], json!([notice]));
}

#[test]
fn abap_job_submit_refuses_what_the_form_cannot_show() {
    let policy = r#"{"write":"off","mcp_run":"confirm","mcp_run_allow":["PROG:ZREPORT"]}"#;

    let mut rig = rig_for(policy, true);
    let result = rig.call_job(
        &mut NoSession::new(),
        json!({
            "conn": "DEV_100",
            "action": "submit",
            "name": "zreport",
            "params": {"P_X": format!("value {PASSWORD}")}
        }),
    );

    assert!(result.is_error);
    assert_eq!(
        result.text,
        "REJECTED: payload contains a configured secret"
    );
    assert!(!result.text.contains("not available yet"));
    assert!(!result.text.contains(PASSWORD));
    assert_eq!(rig.fake.activity(), [0, 1, 0]);

    let hidden = "A\u{202e}B";
    let mut rig = rig_for(policy, true);
    let result = rig.call_job(
        &mut NoSession::new(),
        json!({
            "conn": "DEV_100",
            "action": "submit",
            "name": "zreport",
            "simulate": true,
            "params": {"P_X": hidden}
        }),
    );

    assert!(result.is_error);
    assert_eq!(
        result.text,
        "STOP: the confirmation text has control or invisible characters, which the form cannot \
         show; remove them"
    );
    assert!(!result.text.contains('\u{202e}'));
    assert!(!result.structured.to_string().contains('\u{202e}'));
    assert_eq!(rig.fake.activity(), [0, 1, 0]);

    let mut rig = rig_for(policy, true);
    let readable = boundary_params(0);
    let api = FakeApi::with_calls(
        Ok::<Option<TypedFunction>, TransportError>(None),
        vec![screen_result(
            readable
                .as_object()
                .unwrap()
                .keys()
                .map(|name| (name.clone(), "P".to_owned()))
                .collect(),
        )],
    );
    rig.fake.rfc_replies.push_back(vec![
        client("C"),
        reply(SOURCE.to_owned()),
        trdir(Some("1")),
    ]);
    rig.fake.logon.push_back(api);
    let result = rig.call_job(
        &mut NoSession::new(),
        json!({
            "conn": "DEV_100",
            "action": "submit",
            "name": "zreport",
            "simulate": true,
            "params": readable
        }),
    );

    assert!(!result.is_error, "{}", result.text);
    assert!(
        result
            .text
            .starts_with("SIMULATED_OK job submit PROG ZREPORT"),
        "{}",
        result.text
    );
    assert_eq!(
        result.text.lines().last(),
        Some("W: params leaves a temporary variant in SAP")
    );

    let mut rig = rig_for(policy, true);
    let result = rig.call_job(
        &mut NoSession::new(),
        json!({
            "conn": "DEV_100",
            "action": "submit",
            "name": "zreport",
            "simulate": true,
            "params": boundary_params(1)
        }),
    );

    assert!(result.is_error);
    assert_eq!(
        result.text,
        "STOP: the confirmation of this job has 6001 characters; the form shows at most 6000 and \
         a job is never confirmed from a cut summary"
    );
    assert_eq!(rig.fake.activity(), [0, 1, 0]);
}

#[test]
fn abap_job_is_listed_with_the_run_tools_and_refused_before_any_connection() {
    let plain = tool_list_for(&["DEV_100".to_owned()]);
    let running = tool_list_running(&[], &["DEV_100".to_owned()], &[]);

    assert!(!names(&plain).contains(&"abap_job"));
    assert!(names(&running).contains(&"abap_job"));

    let job = running
        .iter()
        .find(|tool| tool["name"] == "abap_job")
        .unwrap();
    let description = job["description"].as_str().unwrap();

    assert!(description.contains("logon user"), "{description}");
    assert!(description.contains("RFC connection"), "{description}");
    assert!(description.contains("DEV_100"), "{description}");
    assert!(!description.contains("not available yet"), "{description}");
    assert!(description.contains("typed report name"), "{description}");
    assert!(description.contains("sends the job once"), "{description}");
    assert!(description.contains("simulate"), "{description}");
    assert!(description.contains("PROG:NAME"), "{description}");
    assert!(description.contains("mcp_run_allow"), "{description}");
    assert_eq!(job["annotations"]["readOnlyHint"], false);
    assert_eq!(job["annotations"]["destructiveHint"], true);
    assert_eq!(job["inputSchema"]["required"], json!(["conn", "action"]));
    let properties: Vec<&str> = job["inputSchema"]["properties"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        properties,
        [
            "action", "conn", "jobcount", "jobname", "name", "params", "simulate", "step",
            "variant"
        ]
    );
    assert_eq!(
        job["inputSchema"]["properties"]["simulate"]["type"],
        "boolean"
    );
    assert!(
        job["inputSchema"]["properties"]["jobname"]["description"]
            .as_str()
            .unwrap()
            .contains("required for status, log and spool"),
        "{}",
        description
    );
    assert!(
        job["inputSchema"]["properties"]["jobname"]["description"]
            .as_str()
            .unwrap()
            .contains("optional with submit")
    );
    assert!(
        job["inputSchema"]["properties"]["jobcount"]["description"]
            .as_str()
            .unwrap()
            .contains("required for status, log and spool")
    );
    assert_eq!(
        job["inputSchema"]["properties"]["action"]["enum"],
        json!(["status", "log", "spool", "submit"])
    );
    assert_eq!(job["inputSchema"]["properties"]["step"]["minimum"], 1);
    assert_eq!(
        job["inputSchema"]["properties"]["step"]["maximum"],
        2147483647
    );
    assert!(abapreach::mcp::RUN_TOOLS.contains(&"abap_job"));
    assert!(holds_slot("abap_job", None));
    assert!(holds_slot("abap_job", Some(&Map::new())));

    let mut rig = rig_for("{}", true);
    let result = rig.call_job(
        &mut NoSession::new(),
        json!({
            "conn": "DEV_100",
            "action": "status",
            "jobname": "ZJOB",
            "jobcount": "12345678"
        }),
    );

    assert!(result.is_error);
    assert_eq!(
        result.text,
        "STOP: MCP runs are off for DEV_100 (policy mcp_run)"
    );
    assert_eq!(rig.fake.activity(), [0, 0, 0]);

    let mut rig = rig_for(r#"{"mcp_run":"confirm"}"#, true);
    let result = rig.call_job(
        &mut NoSession::new(),
        json!({
            "conn": "DEV_100",
            "action": "log",
            "jobname": "ZJOB",
            "jobcount": "12345678",
            "step": 2
        }),
    );

    assert!(result.is_error);
    assert_eq!(
        result.text,
        "STOP: abap_job takes step with action spool only"
    );
    assert_eq!(rig.fake.activity(), [0, 0, 0]);

    let mut rig = rig_for(r#"{"mcp_run":"confirm"}"#, true);
    let result = rig.call_job(
        &mut NoSession::new(),
        json!({
            "conn": "DEV_100",
            "action": "delete",
            "jobname": "ZJOB",
            "jobcount": "12345678"
        }),
    );

    assert!(result.is_error);
    assert_eq!(
        result.text,
        "STOP: abap_job action must be status, log, spool or submit"
    );
    assert_eq!(rig.fake.activity(), [0, 0, 0]);

    let mut rig = rig_for(
        r#"{"mcp_run":"confirm","mcp_run_allow":["PROG:ZREPORT"]}"#,
        true,
    );
    let result = rig.call_job(
        &mut NoSession::new(),
        json!({"conn": "DEV_100", "action": "submit", "name": "zreport"}),
    );

    assert!(result.is_error);
    assert_eq!(
        result.text,
        "STOP: abap_job submit always needs a human confirmation and this client cannot answer \
         one (it did not advertise elicitation, or its protocol is older than 2025-06-18); \
         DEV_100 allows an MCP submit only with it"
    );
    assert_eq!(rig.fake.opened, 0);
    assert_eq!(rig.fake.apis, 0);
}

#[test]
fn abap_job_log_is_cut_at_1_mib_and_withheld_with_a_secret() {
    let policy = r#"{"mcp_run":"confirm"}"#;
    let prefix = "20261228 101501 00 516 ";
    let huge = "A".repeat(1048580 - prefix.len());

    let mut rig = rig_for(policy, true);
    rig.fake.rfc_replies.push_back(vec![client("C")]);
    rig.fake.logon.push_back(job_api(vec![
        job_return_ok(),
        job_head_ok(),
        job_log_ok(vec![job_protocol_row(
            "20261228", "101501", "00", "516", &huge,
        )]),
        job_return_ok(),
    ]));
    let result = rig.call_job(
        &mut NoSession::new(),
        json!({
            "conn": "DEV_100",
            "action": "log",
            "jobname": "ZJOB",
            "jobcount": "12345678"
        }),
    );

    assert!(!result.is_error, "{}", result.text);
    assert_eq!(result.structured["output"].as_str().unwrap().len(), 1048576);
    assert!(
        result
            .text
            .ends_with("W: output cut at 1048576 bytes; 4 bytes left out"),
        "{}",
        result.text.len()
    );

    let mut rig = rig_for(policy, true);
    rig.fake.rfc_replies.push_back(vec![client("C")]);
    rig.fake.logon.push_back(job_api(vec![
        job_return_ok(),
        job_head_ok(),
        job_log_ok(vec![job_protocol_row(
            "20261228",
            "101501",
            "00",
            "516",
            &format!("value {PASSWORD}"),
        )]),
        job_return_ok(),
    ]));
    let result = rig.call_job(
        &mut NoSession::new(),
        json!({
            "conn": "DEV_100",
            "action": "log",
            "jobname": "ZJOB",
            "jobcount": "12345678"
        }),
    );

    assert!(result.is_error);
    assert_eq!(
        result.text,
        "REJECTED: payload contains a configured secret"
    );
    assert!(!result.text.contains(PASSWORD));
    assert!(!result.structured.to_string().contains(PASSWORD));
}

#[test]
fn abap_job_log_with_a_secret_across_the_limit_shows_none_of_it() {
    let policy = r#"{"mcp_run":"confirm"}"#;
    let prefix = "20261228 101501 00 516 ";
    let lead = (1 << 20) - prefix.len() - "secret-p".len();
    let line = format!("{}{PASSWORD}", "A".repeat(lead));

    let mut rig = rig_for(policy, true);
    rig.fake.rfc_replies.push_back(vec![client("C")]);
    rig.fake.logon.push_back(job_api(vec![
        job_return_ok(),
        job_head_ok(),
        job_log_ok(vec![job_protocol_row(
            "20261228", "101501", "00", "516", &line,
        )]),
        job_return_ok(),
    ]));
    let result = rig.call_job(
        &mut NoSession::new(),
        json!({
            "conn": "DEV_100",
            "action": "log",
            "jobname": "ZJOB",
            "jobcount": "12345678"
        }),
    );

    assert!(result.is_error);
    assert_eq!(
        result.text,
        "REJECTED: payload contains a configured secret"
    );
    assert!(!result.text.contains("secret-"), "{}", result.text);
    assert!(!result.text.contains("output cut"), "{}", result.text);
    assert!(!result.structured.to_string().contains("secret-"));
    assert!(!result.structured.to_string().contains("output cut"));
}

#[test]
fn abap_job_spool_over_the_limit_is_an_error_without_the_out_hint() {
    let line = "A".repeat(1048577);
    let mut rig = rig_for(r#"{"mcp_run":"confirm"}"#, true);

    rig.fake.rfc_replies.push_back(vec![client("C")]);
    rig.fake.logon.push_back(job_api(vec![
        job_return_ok(),
        job_head_ok(),
        job_spool_ok(&[line.as_str()]),
        job_return_ok(),
    ]));
    let result = rig.call_job(
        &mut NoSession::new(),
        json!({
            "conn": "DEV_100",
            "action": "spool",
            "jobname": "ZJOB",
            "jobcount": "12345678"
        }),
    );

    assert!(result.is_error);
    assert_eq!(
        result.text,
        "ERROR: the spool is 1048577 bytes, over the limit of 1048576 bytes"
    );

    // A failed logoff appends its W: line; the out hint stays out of the error line.
    let line = "A".repeat(1048577);
    let mut rig = rig_for(r#"{"mcp_run":"confirm"}"#, true);
    rig.fake.rfc_replies.push_back(vec![client("C")]);
    rig.fake.logon.push_back(job_api(vec![
        job_return_ok(),
        job_head_ok(),
        job_spool_ok(&[line.as_str()]),
        job_ok(vec![(
            "RETURN".to_owned(),
            job_return("E", "ZBAPI", "001", "logoff refused"),
        )]),
    ]));
    let result = rig.call_job(
        &mut NoSession::new(),
        json!({
            "conn": "DEV_100",
            "action": "spool",
            "jobname": "ZJOB",
            "jobcount": "12345678"
        }),
    );

    assert!(result.is_error);
    assert_eq!(
        result.text,
        "ERROR: the spool is 1048577 bytes, over the limit of 1048576 bytes\nW: XMI logoff failed"
    );
}

#[test]
fn abap_call_simulate_checks_the_arguments_calls_nothing_and_asks_nobody() {
    let mut rig = rig_for(
        r#"{"write":"off","run":"direct","mcp_run":"confirm","mcp_run_allow":["FUNC:ZTEST"]}"#,
        true,
    );
    let arguments = json!({
        "conn": "DEV_100",
        "name": "ztest",
        "simulate": true,
        "args": {"IMPORTING": {"IV_TEXT": "HELLO"}}
    });
    let expected =
        format!("SIMULATED_OK call FUNC ZTEST\nHASH {SOURCE_HASH}\nCLIENT 100 (not productive)");

    let api = FakeApi::new(Ok(Some(example_function())));
    rig.fake.rfc_replies.push_back(simulate_replies());
    rig.fake.logon.push_back(api.clone());
    let result = rig.call(&mut Capable, arguments.clone());

    assert!(!result.is_error, "{}", result.text);
    assert_eq!(result.text, expected);
    assert_eq!(result.structured["type"], "FUNC");
    assert_eq!(result.structured["name"], "ZTEST");
    assert_eq!(result.structured["output"], expected);
    assert_eq!(result.structured["exit"], 0);
    assert!(result.structured.get("plan_token").is_none());
    assert_eq!(api.0.borrow().described, ["ZTEST"]);
    assert_eq!(api.0.borrow().called, 0);
    assert_eq!(rig.fake.activity(), [1, 1, 1]);

    let api = FakeApi::new(Ok(Some(example_function())));
    rig.fake.rfc_replies.push_back(simulate_replies());
    rig.fake.logon.push_back(api.clone());
    let result = rig.call(&mut NoSession::new(), arguments);

    assert!(!result.is_error, "{}", result.text);
    assert_eq!(result.text, expected);
    assert_eq!(api.0.borrow().called, 0);
    assert_eq!(rig.fake.activity(), [2, 2, 2]);
}

#[test]
fn abap_call_refuses_a_bad_argument_without_its_value() {
    let api = FakeApi::new(Ok(Some(example_function())));
    let mut rig = rig_for(
        r#"{"write":"off","run":"direct","mcp_run":"confirm","mcp_run_allow":["FUNC:ZTEST"]}"#,
        true,
    );

    rig.fake.rfc_replies.push_back(simulate_replies());
    rig.fake.logon.push_back(api.clone());

    let result = rig.call(
        &mut NoSession::new(),
        json!({
            "conn": "DEV_100",
            "name": "ztest",
            "simulate": true,
            "args": {"IMPORTING": {"IV_TEXT": "TOOLONG"}}
        }),
    );

    assert!(result.is_error);
    assert_eq!(
        result.text,
        "STOP: IV_TEXT is over the limit of 5 characters"
    );
    assert!(!result.text.contains("TOOLONG"));
    assert!(!result.structured.to_string().contains("TOOLONG"));
    assert_eq!(api.0.borrow().described, ["ZTEST"]);
    assert_eq!(api.0.borrow().called, 0);
    assert_eq!(rig.fake.activity(), [1, 1, 1]);

    let mut rig = rig_for(
        r#"{"write":"off","run":"direct","mcp_run":"confirm","mcp_run_allow":["FUNC:ZTEST"]}"#,
        true,
    );

    let result = rig.call(
        &mut NoSession::new(),
        json!({
            "conn": "DEV_100",
            "name": "ztest",
            "simulate": true,
            "args": "not an object"
        }),
    );

    assert!(result.is_error);
    assert_eq!(result.text, "STOP: abap_call args must be an object");
    assert_eq!(rig.fake.activity(), [0, 0, 0]);
}

#[test]
fn abap_call_simulate_refuses_arguments_the_form_cannot_show() {
    let mut rig = rig_for(
        r#"{"write":"off","run":"direct","mcp_run":"confirm","mcp_run_allow":["FUNC:ZTEST"]}"#,
        true,
    );
    let api = FakeApi::new(Ok(Some(text_function())));
    rig.fake.rfc_replies.push_back(simulate_replies());
    rig.fake.logon.push_back(api.clone());
    let hidden = "A\u{202e}B";
    let result = rig.call(
        &mut NoSession::new(),
        json!({
            "conn": "DEV_100",
            "name": "ztest",
            "simulate": true,
            "args": {"IMPORTING": {"IV_TEXT": hidden}}
        }),
    );

    assert!(result.is_error);
    assert!(result.text.starts_with("STOP: "), "{}", result.text);
    assert!(result.text.contains("form cannot show"), "{}", result.text);
    assert!(!result.text.contains(hidden));
    assert!(!result.structured.to_string().contains('\u{202e}'));
    assert_eq!(api.0.borrow().called, 0);

    let api = FakeApi::new(Ok(Some(text_function())));
    rig.fake.rfc_replies.push_back(simulate_replies());
    rig.fake.logon.push_back(api.clone());
    let long = "A".repeat(7000);
    let result = rig.call(
        &mut NoSession::new(),
        json!({
            "conn": "DEV_100",
            "name": "ztest",
            "simulate": true,
            "args": {"IMPORTING": {"IV_TEXT": long}}
        }),
    );

    assert!(result.is_error);
    assert!(result.text.starts_with("STOP: "), "{}", result.text);
    assert!(result.text.contains("6000"), "{}", result.text);
    assert!(!result.text.contains(&long));
    assert!(!result.structured.to_string().contains(&long));
    assert_eq!(api.0.borrow().called, 0);
}

#[test]
fn abap_call_simulate_refuses_a_configured_secret_in_an_argument() {
    let mut rig = rig_for(
        r#"{"write":"off","run":"direct","mcp_run":"confirm","mcp_run_allow":["FUNC:ZTEST"]}"#,
        true,
    );
    let api = FakeApi::new(Ok(Some(text_function())));
    rig.fake.rfc_replies.push_back(simulate_replies());
    rig.fake.logon.push_back(api.clone());
    let result = rig.call(
        &mut NoSession::new(),
        json!({
            "conn": "DEV_100",
            "name": "ztest",
            "simulate": true,
            "args": {"IMPORTING": {"IV_TEXT": format!("value {PASSWORD}")}}
        }),
    );

    assert!(result.is_error);
    assert_eq!(
        result.text,
        "REJECTED: payload contains a configured secret"
    );
    assert!(!result.text.contains(PASSWORD));
    assert!(!result.structured.to_string().contains(PASSWORD));
    assert_eq!(api.0.borrow().called, 0);

    let escaped = "sec\"ret";
    let mut rig = rig_for(
        r#"{"write":"off","run":"direct","mcp_run":"confirm","mcp_run_allow":["FUNC:ZTEST"]}"#,
        true,
    );
    rig.env
        .insert("DEV_100_PASS".to_owned(), escaped.to_owned());
    let api = FakeApi::new(Ok(Some(text_function())));
    rig.fake.rfc_replies.push_back(simulate_replies());
    rig.fake.logon.push_back(api.clone());
    let result = rig.call(
        &mut NoSession::new(),
        json!({
            "conn": "DEV_100",
            "name": "ztest",
            "simulate": true,
            "args": {"IMPORTING": {"IV_TEXT": format!("value {escaped}")}}
        }),
    );

    assert!(result.is_error);
    assert_eq!(
        result.text,
        "REJECTED: payload contains a configured secret"
    );
    assert!(!result.text.contains(escaped));
    assert!(!result.structured.to_string().contains(escaped));
    assert_eq!(api.0.borrow().called, 0);
}

#[test]
fn abap_call_describe_returns_the_parameter_lines_and_asks_nobody() {
    let api = FakeApi::new(Ok(Some(example_function())));
    let mut rig = rig_for(
        r#"{"write":"off","run":"direct","mcp_run":"confirm","mcp_run_allow":["FUNC:ZTEST"]}"#,
        true,
    );

    rig.fake.rfc_replies.push_back(ok_replies());
    rig.fake.logon.push_back(api.clone());

    let result = rig.call(
        &mut NoSession::new(),
        json!({"conn": "DEV_100", "name": "ztest", "describe": true}),
    );

    assert!(!result.is_error, "{}", result.text);
    assert_eq!(result.text, DESCRIPTION);
    assert_eq!(result.structured["type"], "FUNC");
    assert_eq!(result.structured["name"], "ZTEST");
    assert_eq!(result.structured["output"], DESCRIPTION);
    assert_eq!(result.structured["exit"], 0);
    assert_eq!(rig.fake.activity(), [1, 1, 1]);
    assert_eq!(rig.fake.rfc_sessions[0].borrow().closes, 1);

    let bodies: Vec<String> = rig.fake.rfc_sessions[0]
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
    assert_eq!(api.0.borrow().called, 0);
}

#[test]
fn abap_call_describe_reports_a_stop_and_a_refusal_as_errors() {
    // A stop of the preconditions: the connection has no RFC library.
    let mut rig = rig_for(
        r#"{"mcp_run":"confirm","mcp_run_allow":["FUNC:ZTEST"]}"#,
        true,
    );

    rig.fake.library = Err("libsapnwrfc.so not found".to_owned());

    let result = rig.call(
        &mut NoSession::new(),
        json!({"conn": "DEV_100", "name": "ZTEST", "describe": true}),
    );

    assert!(result.is_error);
    assert_eq!(
        result.text,
        "STOP: call needs the SAP RFC library: libsapnwrfc.so not found"
    );
    assert_eq!(rig.fake.activity(), [0, 1, 0]);

    // A refusal: the module is not remote-enabled.
    let api = FakeApi::new(Ok(Some(example_function())));
    let mut rig = rig_for(
        r#"{"mcp_run":"confirm","mcp_run_allow":["FUNC:ZTEST"]}"#,
        true,
    );

    rig.fake
        .rfc_replies
        .push_back(vec![client("C"), tfdir(Some("X"))]);
    rig.fake.logon.push_back(api.clone());

    let result = rig.call(
        &mut NoSession::new(),
        json!({"conn": "DEV_100", "name": "ZTEST", "describe": true}),
    );

    assert!(result.is_error);
    assert_eq!(
        result.text,
        "REJECTED: function module ZTEST is not remote-enabled"
    );
    assert!(api.0.borrow().described.is_empty());

    // A description that carries the connection password is withheld.
    let secret = TypedFunction {
        name: "ZTEST".to_owned(),
        parameters: vec![parameter(
            "secret-pw",
            Direction::Export,
            AbapType::Char,
            5,
            true,
        )],
    };
    let api = FakeApi::new(Ok(Some(secret)));
    let mut rig = rig_for(
        r#"{"mcp_run":"confirm","mcp_run_allow":["FUNC:ZTEST"]}"#,
        true,
    );

    rig.fake.rfc_replies.push_back(ok_replies());
    rig.fake.logon.push_back(api);

    let result = rig.call(
        &mut NoSession::new(),
        json!({"conn": "DEV_100", "name": "ZTEST", "describe": true}),
    );

    assert!(result.is_error);
    assert_eq!(
        result.text,
        "REJECTED: payload contains a configured secret"
    );
    assert!(!result.text.contains(PASSWORD));
}

#[test]
fn abap_call_shows_every_argument_and_calls_once_after_the_yes_also_with_write_off() {
    for policies in [
        r#"{"write":"on","run":"plan","mcp_run":"confirm","mcp_run_allow":["FUNC:ZTEST"]}"#,
        r#"{"write":"off","run":"direct","mcp_run":"confirm","mcp_run_allow":["FUNC:ZTEST"]}"#,
        r#"{"write":"off","run":"plan","mcp_write":"token","mcp_run":"confirm","mcp_run_allow":["FUNC:ZTEST"]}"#,
    ] {
        let mut rig = rig_for(policies, true);
        let pre = FakeApi::new(Ok(Some(example_function())));
        let post = FakeApi::with_call(
            Ok(Some(example_function())),
            Ok(TypedResult {
                outputs: vec![("EV_COUNT".to_owned(), TypedValue::Text("7".to_owned()))],
            }),
        );
        rig.fake.rfc_replies.push_back(simulate_replies());
        rig.fake.rfc_replies.push_back(simulate_replies());
        rig.fake.logon.push_back(pre.clone());
        rig.fake.logon.push_back(post.clone());

        let mut human = Human::typing("ZTEST");
        let result = rig.call(
            &mut human,
            json!({
                "conn": "DEV_100",
                "name": "ztest",
                "args": {"IMPORTING": {"IV_TEXT": "HELLO"}}
            }),
        );

        assert!(!result.is_error, "{policies}: {}", result.text);
        let expected_form = format!(
            "Module: ZTEST\nConnection: DEV_100\nSAP system: DEV client 100\nBackend: rfc\n\
             Logon user: user\nSource hash: {SOURCE_HASH}\n\
             the module can change the system, also with write: off\nArguments:\n\
             {{\n  \"IMPORTING\": {{\n    \"IV_TEXT\": \"HELLO\"\n  }}\n}}\n\
             Type ZTEST to confirm."
        );
        assert_eq!(human.forms.len(), 1, "{policies}");
        assert_eq!(human.forms[0].message, expected_form, "{policies}");
        assert_eq!(human.forms[0].label, "Type ZTEST to confirm", "{policies}");
        assert_eq!(human.timeouts, [Duration::from_secs(300)], "{policies}");
        assert_eq!(
            result.text,
            "{\"EXPORTING\":{\"EV_COUNT\":\"7\"}}\n\
             W: call is not a dry run: what the module writes stays written",
            "{policies}"
        );
        assert_eq!(result.structured["type"], "FUNC", "{policies}");
        assert_eq!(result.structured["name"], "ZTEST", "{policies}");
        assert_eq!(result.structured["exit"], 0, "{policies}");
        assert_eq!(
            result.structured["output"], "{\"EXPORTING\":{\"EV_COUNT\":\"7\"}}",
            "{policies}"
        );
        assert!(result.structured.get("plan_token").is_none(), "{policies}");
        assert_eq!(pre.0.borrow().described, ["ZTEST"], "{policies}");
        assert_eq!(pre.0.borrow().called, 0, "{policies}");
        assert_eq!(post.0.borrow().described, ["ZTEST"], "{policies}");
        assert_eq!(post.0.borrow().called, 1, "{policies}");
        assert_eq!(
            post.0.borrow().sent,
            [TypedCall {
                function: "ZTEST".to_owned(),
                inputs: vec![("IV_TEXT".to_owned(), TypedValue::Text("HELLO".to_owned()))],
                outputs: vec!["EV_COUNT".to_owned()],
            }],
            "{policies}"
        );
        assert_eq!(rig.fake.activity(), [2, 1, 2], "{policies}");
        assert_eq!(rig.fake.rfc_sessions.len(), 2, "{policies}");
        for session in &rig.fake.rfc_sessions {
            let session = session.borrow();
            assert_eq!(session.closes, 1, "{policies}");
            let bodies: Vec<String> = session
                .calls
                .iter()
                .map(|call| String::from_utf8(call.body.clone()).unwrap())
                .collect();
            assert_eq!(
                bodies[..2],
                [
                    "SELECT CCCATEGORY FROM T000 WHERE MANDT = '100'",
                    "SELECT FMODE FROM TFDIR WHERE FUNCNAME = 'ZTEST'",
                ],
                "{policies}"
            );
        }
    }
}

#[test]
fn abap_call_without_a_yes_calls_nothing() {
    for (answer, reason) in [
        (Answer::Declined, "call not confirmed: declined"),
        (Answer::Cancelled, "call not confirmed: cancelled"),
        (
            Answer::TimedOut,
            "call not confirmed: timed out after 300 s",
        ),
        (
            Answer::Accepted("ZCL_B".to_owned()),
            "call not confirmed: the typed text did not match",
        ),
    ] {
        let mut rig = rig_for(
            r#"{"write":"off","run":"direct","mcp_run":"confirm","mcp_run_allow":["FUNC:ZTEST"]}"#,
            true,
        );
        let pre = FakeApi::new(Ok(Some(output_only_function())));
        rig.fake.rfc_replies.push_back(simulate_replies());
        rig.fake.logon.push_back(pre.clone());

        let mut human = Human::answering(answer);
        let result = rig.call(&mut human, json!({"conn": "DEV_100", "name": "ztest"}));

        assert!(result.is_error, "{reason}");
        assert_eq!(result.text, format!("STOP: {reason}"));
        assert_eq!(human.forms.len(), 1, "{reason}");
        assert_eq!(human.timeouts, [Duration::from_secs(300)], "{reason}");
        assert_eq!(pre.0.borrow().described, ["ZTEST"], "{reason}");
        assert_eq!(pre.0.borrow().called, 0, "{reason}");
        assert_eq!(rig.fake.activity(), [1, 1, 1], "{reason}");
        assert_eq!(rig.fake.rfc_sessions[0].borrow().closes, 1, "{reason}");
    }

    let mut rig = rig_for(
        r#"{"write":"off","run":"direct","mcp_run":"confirm","mcp_run_allow":["FUNC:ZTEST"]}"#,
        true,
    );
    let pre = FakeApi::new(Ok(Some(output_only_function())));
    rig.fake.rfc_replies.push_back(simulate_replies());
    rig.fake.logon.push_back(pre.clone());
    let mut human = Human::typing("ZTEST");

    human.cancel.set();

    let result = rig.call(&mut human, json!({"conn": "DEV_100", "name": "ztest"}));

    assert!(result.is_error);
    assert!(result.text.starts_with("CANCELED: "), "{}", result.text);
    assert_eq!(pre.0.borrow().called, 0);
    assert_eq!(rig.fake.activity(), [1, 1, 1]);
}

#[test]
fn abap_call_for_a_client_that_cannot_answer_a_form_stops_before_any_request() {
    let mut rig = rig_for(
        r#"{"write":"off","run":"direct","mcp_run":"confirm","mcp_run_allow":["FUNC:ZTEST"]}"#,
        true,
    );
    let result = rig.call(
        &mut NoSession::new(),
        json!({"conn": "DEV_100", "name": "ztest"}),
    );

    assert!(result.is_error);
    assert!(result.text.starts_with("STOP: "), "{}", result.text);
    assert!(
        result
            .text
            .contains("abap_call always needs a human confirmation"),
        "{}",
        result.text
    );
    assert_eq!(rig.fake.activity(), [0, 0, 0]);

    let mut human = Human::blind();
    let result = rig.call(&mut human, json!({"conn": "DEV_100", "name": "ztest"}));

    assert!(result.is_error);
    assert!(
        result
            .text
            .contains("abap_call always needs a human confirmation"),
        "{}",
        result.text
    );
    assert!(human.forms.is_empty());
    assert_eq!(rig.fake.activity(), [0, 0, 0]);
}

#[test]
fn abap_call_with_a_changed_source_after_the_yes_calls_nothing() {
    let mut rig = rig_for(
        r#"{"write":"off","run":"direct","mcp_run":"confirm","mcp_run_allow":["FUNC:ZTEST"]}"#,
        true,
    );
    let pre = FakeApi::new(Ok(Some(output_only_function())));
    let mut changed = simulate_replies();
    changed[3] = reply("FUNCTION ztest.\n* changed\nENDFUNCTION.\n".to_owned());
    rig.fake.rfc_replies.push_back(simulate_replies());
    rig.fake.rfc_replies.push_back(changed);
    rig.fake.logon.push_back(pre.clone());

    let mut human = Human::typing("ZTEST");
    let result = rig.call(&mut human, json!({"conn": "DEV_100", "name": "ztest"}));

    assert!(result.is_error);
    assert_eq!(
        result.text,
        "STOP: plan changed since simulate (source hash); simulate again"
    );
    assert_eq!(human.forms.len(), 1);
    assert_eq!(pre.0.borrow().described, ["ZTEST"]);
    assert_eq!(pre.0.borrow().called, 0);
    assert_eq!(rig.fake.activity(), [2, 1, 1]);
    assert_eq!(rig.fake.rfc_sessions.len(), 2);
    for session in &rig.fake.rfc_sessions {
        assert_eq!(session.borrow().closes, 1);
    }
    let second: Vec<String> = rig.fake.rfc_sessions[1]
        .borrow()
        .calls
        .iter()
        .map(|call| String::from_utf8(call.body.clone()).unwrap())
        .collect();
    assert_eq!(
        second[..2],
        [
            "SELECT CCCATEGORY FROM T000 WHERE MANDT = '100'",
            "SELECT FMODE FROM TFDIR WHERE FUNCNAME = 'ZTEST'",
        ]
    );
}

fn table_function() -> TypedFunction {
    TypedFunction {
        name: "ZTEST".to_owned(),
        parameters: vec![
            parameter("EV_COUNT", Direction::Export, AbapType::Int4, 4, true),
            TypedParameter {
                name: "ET_ROWS".to_owned(),
                direction: Direction::Tables,
                abap_type: AbapType::Table,
                length: 10,
                decimals: 0,
                optional: true,
                fields: vec![FieldType {
                    name: "LINE".to_owned(),
                    abap_type: AbapType::Char,
                    length: 10,
                    decimals: 0,
                }],
            },
        ],
    }
}

fn table_rows(count: usize) -> TypedResult {
    TypedResult {
        outputs: vec![
            ("EV_COUNT".to_owned(), TypedValue::Text("7".to_owned())),
            (
                "ET_ROWS".to_owned(),
                TypedValue::Table(
                    (0..count)
                        .map(|index| {
                            vec![("LINE".to_owned(), TypedValue::Text(format!("R{index}")))]
                        })
                        .collect(),
                ),
            ),
        ],
    }
}

/// Runs one call through the form with the given call reply, as the 4a2 tests do.
fn call_with_reply(
    rig: &mut Rig,
    human: &mut dyn Session,
    function: TypedFunction,
    call_reply: Result<TypedResult, TransportError>,
    arguments: Value,
) -> (ToolResult, FakeApi) {
    let pre = FakeApi::new(Ok(Some(function.clone())));
    let post = FakeApi::with_call(Ok(Some(function)), call_reply);
    rig.fake.rfc_replies.push_back(simulate_replies());
    rig.fake.rfc_replies.push_back(simulate_replies());
    rig.fake.logon.push_back(pre);
    rig.fake.logon.push_back(post.clone());

    (rig.call(human, arguments), post)
}

#[test]
fn abap_call_reports_an_abap_exception_and_a_lost_reply() {
    let policy =
        r#"{"write":"off","run":"direct","mcp_run":"confirm","mcp_run_allow":["FUNC:ZTEST"]}"#;

    // An ABAP exception: error, exit 1, its key named.
    let mut rig = rig_for(policy, true);
    let mut human = Human::typing("ZTEST");
    let (result, post) = call_with_reply(
        &mut rig,
        &mut human,
        output_only_function(),
        Err(TransportError::Sent(Box::new(TransportError::Protocol(
            "RfcInvoke [ZCX_BOOM]: abap exception (RFC code 10)".to_owned(),
        )))),
        json!({"conn": "DEV_100", "name": "ztest"}),
    );

    assert!(result.is_error, "{}", result.text);
    assert!(result.text.starts_with("ERROR: "), "{}", result.text);
    assert!(result.text.contains("ZCX_BOOM"), "{}", result.text);
    assert!(!result.text.contains("RUN_UNKNOWN"), "{}", result.text);
    assert_eq!(result.structured["exit"], 1);
    assert_eq!(post.0.borrow().called, 1);

    // A lost reply: RUN_UNKNOWN, never a retry.
    let mut rig = rig_for(policy, true);
    let mut human = Human::typing("ZTEST");
    let (result, post) = call_with_reply(
        &mut rig,
        &mut human,
        output_only_function(),
        Err(TransportError::PostSendUncertain(
            "RfcInvoke: connection closed (RFC code 5)".to_owned(),
        )),
        json!({"conn": "DEV_100", "name": "ztest"}),
    );

    assert!(result.is_error, "{}", result.text);
    assert!(
        result
            .text
            .starts_with("RUN_UNKNOWN: the reply was lost; the code may have run"),
        "{}",
        result.text
    );
    assert!(result.text.contains("connection closed"), "{}", result.text);
    assert_eq!(result.structured["exit"], 1);
    assert_eq!(post.0.borrow().called, 1);

    // A result that cannot be read after a successful invoke: the module has run, not RUN_UNKNOWN.
    let mut rig = rig_for(policy, true);
    let mut human = Human::typing("ZTEST");
    let (result, post) = call_with_reply(
        &mut rig,
        &mut human,
        output_only_function(),
        Ok(TypedResult {
            outputs: Vec::new(),
        }),
        json!({"conn": "DEV_100", "name": "ztest"}),
    );

    assert!(result.is_error, "{}", result.text);
    assert!(result.text.starts_with("ERROR: "), "{}", result.text);
    assert!(
        result.text.contains("the module has run"),
        "{}",
        result.text
    );
    assert!(!result.text.contains("RUN_UNKNOWN"), "{}", result.text);
    assert_eq!(result.structured["exit"], 1);
    assert_eq!(post.0.borrow().called, 1);
}

#[test]
fn abap_call_bounds_rows_and_cuts_the_result_with_a_warning() {
    let policy =
        r#"{"write":"off","run":"direct","mcp_run":"confirm","mcp_run_allow":["FUNC:ZTEST"]}"#;

    for (arguments, reason) in [
        (
            json!({"conn": "DEV_100", "name": "ztest", "rows": 0}),
            "rows must be between 1 and 100000",
        ),
        (
            json!({"conn": "DEV_100", "name": "ztest", "rows": MAX_CALL_ROWS + 1}),
            "rows must be between 1 and 100000",
        ),
        (
            json!({"conn": "DEV_100", "name": "ztest", "describe": true, "rows": 10}),
            "abap_call takes rows with the call, not with describe or simulate",
        ),
        (
            json!({"conn": "DEV_100", "name": "ztest", "simulate": true, "rows": 10}),
            "abap_call takes rows with the call, not with describe or simulate",
        ),
    ] {
        let mut rig = rig_for(policy, true);
        let mut human = Human::typing("ZTEST");
        let result = rig.call(&mut human, arguments);

        assert!(result.is_error, "{reason}");
        assert!(result.text.starts_with("STOP: "), "{}", result.text);
        assert!(result.text.contains(reason), "{}", result.text);
        assert_eq!(rig.fake.activity(), [0, 0, 0], "{reason}");
        assert!(human.forms.is_empty(), "{reason}");
    }

    let listed = tool_list_running(&[], &["DEV_100".to_owned()], &[]);
    let call = listed
        .iter()
        .find(|tool| tool["name"] == "abap_call")
        .unwrap();
    let rows = &call["inputSchema"]["properties"]["rows"];

    assert_eq!(rows["type"], "integer");
    assert_eq!(rows["minimum"], 1);
    assert_eq!(rows["maximum"], MAX_CALL_ROWS);

    let mut rig = rig_for(policy, true);
    let mut human = Human::typing("ZTEST");
    let (result, post) = call_with_reply(
        &mut rig,
        &mut human,
        table_function(),
        Ok(table_rows(3)),
        json!({"conn": "DEV_100", "name": "ztest", "rows": 1}),
    );
    assert_eq!(post.0.borrow().called, 1);

    assert!(!result.is_error, "{}", result.text);
    let value: Value = serde_json::from_str(result.structured["output"].as_str().unwrap()).unwrap();
    assert_eq!(value["TABLES"]["ET_ROWS"].as_array().unwrap().len(), 1);
    assert!(
        result
            .text
            .contains("W: table ET_ROWS: 2 rows left out by the row limit"),
        "{}",
        result.text
    );
}

#[test]
fn abap_call_with_a_secret_in_the_result_shows_nothing_of_it_and_says_it_ran() {
    let policy =
        r#"{"write":"off","run":"direct","mcp_run":"confirm","mcp_run_allow":["FUNC:ZTEST"]}"#;
    let mut rig = rig_for(policy, true);
    let mut human = Human::typing("ZTEST");
    let (result, post) = call_with_reply(
        &mut rig,
        &mut human,
        output_only_function(),
        Ok(TypedResult {
            outputs: vec![(
                "EV_COUNT".to_owned(),
                TypedValue::Text(format!("value {PASSWORD}")),
            )],
        }),
        json!({"conn": "DEV_100", "name": "ztest"}),
    );

    assert!(result.is_error, "{}", result.text);
    assert_eq!(
        result.text,
        "REJECTED: payload contains a configured secret; the module has run"
    );
    assert!(!result.text.contains(PASSWORD));
    assert!(!result.structured.to_string().contains(PASSWORD));
    assert_eq!(result.structured["exit"], 1);
    assert_eq!(post.0.borrow().called, 1);
}

#[test]
fn abap_call_cancelled_during_the_call_leaves_a_notice_for_the_next_result() {
    let policy =
        r#"{"write":"off","run":"direct","mcp_run":"confirm","mcp_run_allow":["FUNC:ZTEST"]}"#;
    let mut rig = rig_for(policy, true);
    let mut human = Human::typing("ZTEST");
    let pre = FakeApi::new(Ok(Some(output_only_function())));
    let post = FakeApi::with_call(
        Ok(Some(output_only_function())),
        Ok(TypedResult {
            outputs: vec![("EV_COUNT".to_owned(), TypedValue::Text("7".to_owned()))],
        }),
    )
    .setting_cancel_on_call(human.cancel.clone());
    rig.fake.rfc_replies.push_back(simulate_replies());
    rig.fake.rfc_replies.push_back(simulate_replies());
    rig.fake.logon.push_back(pre);
    rig.fake.logon.push_back(post);
    let describe_api = FakeApi::new(Ok(Some(output_only_function())));
    rig.fake.rfc_replies.push_back(ok_replies());
    rig.fake.logon.push_back(describe_api);

    let mut tools = rig.tools();
    let first = tools.call_in(
        "abap_call",
        json!({"conn": "DEV_100", "name": "ztest"})
            .as_object()
            .unwrap(),
        &mut human,
    );

    assert!(!first.is_error, "{}", first.text);
    assert!(!first.text.contains("was cancelled"), "{}", first.text);

    let second = tools.call_in(
        "abap_call",
        json!({"conn": "DEV_100", "name": "ztest", "describe": true})
            .as_object()
            .unwrap(),
        &mut human,
    );

    assert!(!second.is_error, "{}", second.text);
    let notice = "W: abap_call ZTEST was cancelled while it ran and ended with exit 0 status -; check the \
         object before retrying";
    assert!(second.text.ends_with(notice), "{}", second.text);
    assert_eq!(second.structured["warnings"], json!([notice]));
}
