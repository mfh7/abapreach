//! `call FUNC <NAME> --describe`: the CLI command, the SADT checks and the typed description.

mod common;

use abapreach::app::run_with_confirmer;
use abapreach::config::Connection;
use abapreach::operation::call::CallPlan;
use abapreach::operation::call_result::call_result;
use abapreach::operation::deploy::{CancelFlag, InterruptAction};
use abapreach::operation::job::JobPlan;
use abapreach::operation::read_table::MAX_OUTPUT_BYTES;
use abapreach::operation::run::WAIT_TEXT;
use abapreach::policy::Confirmer;
use abapreach::transport::rfc::{
    AbapType, Direction, FieldType, FunctionApi, FunctionCall, FunctionInfo, FunctionResult,
    TypedCall, TypedFunction, TypedParameter, TypedResult, TypedValue,
};
use abapreach::transport::{Request, Response, SadtTransport, TransportError};
use abapreach::{Exit, Factories, Opened, RfcLibraryIdentity, RfcLibraryInfo};
use common::{ScriptedTransport, preview};
use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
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
    r#"{"systemId":"OFFNORFC","host":"example.com","port":443,"clients":["100"],"#,
    r#""policies":{"run":"off"}},"#,
    r#"{"systemId":"WRITEOFF","host":"example.com","port":443,"clients":["100"],"#,
    r#""rfc":{"ashost":"example.com","sysnr":"00"},"#,
    r#""policies":{"write":"off","run":"direct"}},"#,
    r#"{"systemId":"WRITEPLAN","host":"example.com","port":443,"clients":["100"],"#,
    r#""rfc":{"ashost":"example.com","sysnr":"00"},"#,
    r#""policies":{"write":"off"}},"#,
    r#"{"systemId":"INSECURE","host":"example.com","port":443,"clients":["100"],"#,
    r#""rfc":{"ashost":"example.com","sysnr":"00"},"adt":{"insecure":true},"#,
    r#""policies":{"run":"direct"}},"#,
    r#"{"systemId":"DIRECT","host":"example.com","port":443,"clients":["100"],"#,
    r#""rfc":{"ashost":"example.com","sysnr":"00"},"policies":{"run":"direct"}}]}"#,
);

const DESCRIPTION: &str =
    "IMPORTING IV_TEXT CHAR 5 characters required\nEXPORTING EV_COUNT INT4 4 bytes";

const SOURCE: &str = "FUNCTION ztest.\n* comment\nENDFUNCTION.\n";

const SOURCE_HASH: &str = "3fd6afa557a3bfaf4bbc55e835e15678e263d8a31a6ef6aac2d95d0b2e5db45c";

const ARGUMENTS: &str = r#"{"IMPORTING":{"IV_TEXT":"HELLO"}}"#;

const ARGUMENTS_SHA: &str = "2c9eaec1a91727e6b7302a2c29955e7af0170ef9db75beed1439129cbf9972f9";

const SECRET_REJECTED: &str = "REJECTED: payload contains a configured secret";

const INTERRUPTED: &str = "I: interrupted; the call had finished before the reply was read";

const CLOSE_NOTE: &str = "W: session close failed: protocol error: gone";

const CLOSE_FIRST: &str = "W: session close failed: protocol error: first";

const CLOSE_SECOND: &str = "W: session close failed: protocol error: second";

const DONE: &str = "W: the job, its spool request and the XMI log entry stay in SAP";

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

fn trdir(subc: Option<&str>) -> Reply {
    let values: &[Option<&str>] = match subc {
        Some(subc) => &[Some(subc)],
        None => &[],
    };
    reply(preview(&[("SUBC", values)]))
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
    cancel: CancelFlag,
    interrupts: usize,
    seen_interrupts: Vec<InterruptAction>,
    seen_leftovers: Vec<Option<String>>,
}

#[derive(Clone)]
enum CallReply {
    Result(TypedResult),
    Error(TransportError),
    Unexpected,
    Sequence(VecDeque<CallReply>),
}

impl CallReply {
    fn next(&mut self) -> CallReply {
        match self {
            CallReply::Sequence(replies) => replies.pop_front().expect("unexpected typed call"),
            other => other.clone(),
        }
    }
}

fn screen_result(rows: &[(&str, &str)]) -> CallReply {
    let rows = rows
        .iter()
        .map(|(name, kind)| {
            vec![
                ("NAME".to_owned(), TypedValue::Text((*name).to_owned())),
                ("KIND".to_owned(), TypedValue::Text((*kind).to_owned())),
            ]
        })
        .collect();
    let header = |name: &str, value: &str| (name.to_owned(), TypedValue::Text(value.to_owned()));
    CallReply::Result(TypedResult {
        outputs: vec![
            ("FIELD_INFO".to_owned(), TypedValue::Table(rows)),
            (
                "RETURN".to_owned(),
                TypedValue::Structure(vec![
                    header("TYPE", "S"),
                    header("ID", ""),
                    header("NUMBER", "000"),
                    header("MESSAGE", ""),
                ]),
            ),
        ],
    })
}

fn sequence(replies: Vec<CallReply>) -> CallReply {
    CallReply::Sequence(replies.into())
}

fn text(name: &str, value: &str) -> (String, TypedValue) {
    (name.to_owned(), TypedValue::Text(value.to_owned()))
}

fn ok_return() -> (String, TypedValue) {
    (
        "RETURN".to_owned(),
        TypedValue::Structure(vec![
            text("TYPE", "S"),
            text("ID", ""),
            text("NUMBER", "000"),
            text("MESSAGE", ""),
        ]),
    )
}

fn typed_outputs(outputs: Vec<(String, TypedValue)>) -> CallReply {
    CallReply::Result(TypedResult { outputs })
}

fn pass_reply() -> CallReply {
    typed_outputs(vec![ok_return()])
}

fn job_open_reply() -> CallReply {
    typed_outputs(vec![text("JOBCOUNT", "12345678"), ok_return()])
}

fn job_add_step_reply(params: bool) -> CallReply {
    let mut outputs = vec![text("STEP_NUMBER", "1")];
    if params {
        outputs.push(text("TEMP_VARIANT", "TMPVAR1"));
    }
    outputs.push(ok_return());
    typed_outputs(outputs)
}

fn job_head_reply(owner: &str) -> CallReply {
    typed_outputs(vec![
        (
            "JOB_HEAD".to_owned(),
            TypedValue::Structure(vec![text("SDLUNAME", owner)]),
        ),
        ok_return(),
    ])
}

fn spool_reply(lines: &[&str]) -> CallReply {
    let rows = lines.iter().map(|line| vec![text("LINE", line)]).collect();
    typed_outputs(vec![
        ("SPOOL_LIST_PLAIN".to_owned(), TypedValue::Table(rows)),
        ok_return(),
    ])
}

fn spool_error_reply(kind: &str, id: &str, number: &str, message: &str) -> CallReply {
    typed_outputs(vec![(
        "RETURN".to_owned(),
        TypedValue::Structure(vec![
            text("TYPE", kind),
            text("ID", id),
            text("NUMBER", number),
            text("MESSAGE", message),
        ]),
    )])
}

fn spool_setup(spool: CallReply) -> (FakeApi, Fake) {
    let api = FakeApi::with_call(
        Ok(None),
        sequence(vec![
            pass_reply(),
            job_head_reply("USER"),
            spool,
            pass_reply(),
        ]),
    );
    let fake = Fake::new(Some(vec![client("C")]), Some(api.clone()));
    (api, fake)
}

fn run_spool(args: &[&str], fake: &mut Fake) -> Exit {
    let mut all = vec!["job", "spool", "ZJOB", "12345678"];
    all.extend_from_slice(args);
    all.extend_from_slice(&["--conn", "DEV_100"]);
    run_args(&all, fake)
}

fn sent_functions(api: &FakeApi) -> String {
    api.0
        .borrow()
        .sent
        .iter()
        .map(|call| call.function.as_str())
        .collect::<Vec<_>>()
        .join(",")
}

fn call_texts(call: &TypedCall) -> Vec<(&str, &str)> {
    call.inputs
        .iter()
        .map(|(name, value)| {
            let text = match value {
                TypedValue::Text(text) => text.as_str(),
                _ => "",
            };
            (name.as_str(), text)
        })
        .collect()
}

fn job_plan(conn: &str, params: &[(&str, &str)]) -> JobPlan {
    JobPlan {
        version: 1,
        conn: conn.to_owned(),
        client: "100".to_owned(),
        backend: "rfc".to_owned(),
        name: "ZTEST".to_owned(),
        hash: SOURCE_HASH.to_owned(),
        jobname: "ZTEST".to_owned(),
        variant: None,
        params: params
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect(),
    }
}

fn call_input<'a>(call: &'a TypedCall, name: &str) -> Option<&'a TypedValue> {
    call.inputs
        .iter()
        .find_map(|(field, value)| (field == name).then_some(value))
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
            cancel: CancelFlag::new(),
            interrupts: 0,
            seen_interrupts: Vec::new(),
            seen_leftovers: Vec::new(),
        })))
    }

    fn with_interrupts(self, interrupts: usize) -> Self {
        self.0.borrow_mut().interrupts = interrupts;

        self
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
        let leftover = state.cancel.run_leftover();
        state.seen_leftovers.push(leftover);
        for _ in 0..state.interrupts {
            let action = state.cancel.on_interrupt();
            state.seen_interrupts.push(action);
        }
        match state.call_reply.next() {
            CallReply::Result(result) => Ok(result),
            CallReply::Error(error) => Err(error),
            CallReply::Unexpected => panic!("unexpected typed call"),
            CallReply::Sequence(_) => unreachable!("a sequence yields its own replies"),
        }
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
    counts: [usize; 4],
    rfc_sessions: Vec<Rc<RefCell<ScriptedTransport>>>,
    open_failure: Option<TransportError>,
    close_failure: Option<TransportError>,
    close_failures: VecDeque<TransportError>,
    function_failure: Option<TransportError>,
    cancel: CancelFlag,
}

impl Fake {
    fn new(replies: Option<Vec<Reply>>, api: Option<FakeApi>) -> Self {
        let rfc_replies = replies.into_iter().collect();
        let logon = api.into_iter().collect();

        Self::with_sessions(rfc_replies, logon)
    }

    fn with_sessions(rfc_replies: Vec<Vec<Reply>>, logon: Vec<FakeApi>) -> Self {
        let identity = RfcLibraryIdentity {
            path: "/opt/sap/nwrfcsdk/lib/libsapnwrfc.so".to_owned(),
            version: "7.6.2".to_owned(),
            architecture: "x86-64".to_owned(),
            family: "NW RFC SDK".to_owned(),
            source: "discovered".to_owned(),
            chars: "UTF-16".to_owned(),
        };

        let cancel = CancelFlag::new();
        for api in &logon {
            api.0.borrow_mut().cancel = cancel.clone();
        }

        Self {
            rfc_replies: rfc_replies.into(),
            library: Ok(RfcLibraryInfo {
                identity,
                notes: Vec::new(),
            }),
            logon: logon.into(),
            counts: [0; 4],
            rfc_sessions: Vec::new(),
            open_failure: None,
            close_failure: None,
            close_failures: VecDeque::new(),
            function_failure: None,
            cancel,
        }
    }
}

impl Factories for Fake {
    fn adt(&mut self, _: &Connection) -> Opened {
        panic!("call never opens ADT")
    }

    fn rfc(&mut self, _: &Connection) -> Opened {
        self.counts[1] += 1;
        if let Some(error) = self.open_failure.clone() {
            return Err(error);
        }
        let replies = self.rfc_replies.pop_front().expect("unexpected RFC open");
        let script = Rc::new(RefCell::new(ScriptedTransport::replies(replies)));
        self.rfc_sessions.push(Rc::clone(&script));
        let close_failure = if self.close_failures.is_empty() {
            self.close_failure.clone()
        } else {
            self.close_failures.pop_front()
        };

        Ok(Box::new(Shared {
            session: script,
            close_failure,
        }))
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
        if let Some(error) = self.function_failure.clone() {
            return Err(error);
        }
        let api = self
            .logon
            .pop_front()
            .expect("unexpected function_api call");

        Ok(Box::new(api))
    }

    fn cancel(&self) -> CancelFlag {
        self.cancel.clone()
    }
}

struct FakeConfirmer {
    interactive: bool,
    answer: bool,
    prompts: RefCell<Vec<String>>,
    action: Option<Box<dyn Fn()>>,
}

impl FakeConfirmer {
    fn new(interactive: bool, answer: bool) -> Self {
        Self {
            interactive,
            answer,
            prompts: RefCell::new(Vec::new()),
            action: None,
        }
    }

    fn with_action(mut self, action: impl Fn() + 'static) -> Self {
        self.action = Some(Box::new(action));

        self
    }

    fn prompts(&self) -> Vec<String> {
        self.prompts.borrow().clone()
    }
}

impl Confirmer for FakeConfirmer {
    fn interactive(&self) -> bool {
        self.interactive
    }

    fn confirm(&self, prompt: &str) -> bool {
        self.prompts.borrow_mut().push(prompt.to_owned());
        if let Some(action) = &self.action {
            action();
        }

        self.answer
    }
}

fn run_args(args: &[&str], fake: &mut Fake) -> Exit {
    let confirmer = FakeConfirmer::new(true, false);

    run_args_with_confirmer(args, fake, &confirmer)
}

fn run_args_with_password(args: &[&str], fake: &mut Fake, password: &str) -> Exit {
    let confirmer = FakeConfirmer::new(true, false);

    run_args_with_confirmer_and_password(args, fake, password, &confirmer)
}

fn run_args_with_confirmer(args: &[&str], fake: &mut Fake, confirmer: &FakeConfirmer) -> Exit {
    run_args_with_confirmer_and_password(args, fake, "secret-pw", confirmer)
}

fn run_args_with_confirmer_and_password(
    args: &[&str],
    fake: &mut Fake,
    password: &str,
    confirmer: &FakeConfirmer,
) -> Exit {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("connections.json");
    fs::write(&path, CONFIG).unwrap();
    let mut env = BTreeMap::from([("ABAP_CONNECTIONS".to_owned(), path.display().to_string())]);
    for prefix in [
        "DEV",
        "NORFC",
        "OFF",
        "OFFNORFC",
        "WRITEOFF",
        "WRITEPLAN",
        "INSECURE",
        "DIRECT",
    ] {
        env.insert(format!("{prefix}_100_USER"), "user".to_owned());
        env.insert(format!("{prefix}_100_PASS"), password.to_owned());
    }
    let mut all = vec!["abapreach".to_owned()];
    all.extend(args.iter().map(|arg| (*arg).to_owned()));

    run_with_confirmer(all, env, fake, confirmer)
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
fn job_submit_is_refused_before_any_connection_without_rfc_or_with_run_off() {
    let directory = tempfile::tempdir().unwrap();
    let plan = directory.path().join("plan.json");
    let plan_arg = plan.to_str().unwrap();
    let cases: Vec<(Vec<&str>, bool, String)> = vec![
        (
            vec![
                "job",
                "submit",
                "PROG",
                "ZTEST",
                "--variant",
                "V",
                "--param",
                "A=1",
                "--conn",
                "OFF_100",
            ],
            false,
            "STOP: --variant and --param cannot be combined".to_owned(),
        ),
        (
            vec!["job", "submit", "PROG", "ZTEST", "--conn", "OFFNORFC_100"],
            true,
            "STOP: run is off for OFFNORFC_100 (policy run)".to_owned(),
        ),
        (
            vec!["job", "submit", "PROG", "ZTEST", "--conn", "NORFC_100"],
            true,
            "STOP: job needs an RFC connection; connection NORFC_100 has none".to_owned(),
        ),
        (
            vec!["job", "submit", "PROG", "ZTEST", "--conn", "DEV_100"],
            true,
            "STOP: job needs the SAP RFC library: libsapnwrfc.so not found".to_owned(),
        ),
        (
            vec!["job", "submit", "PROG", "ZTEST", "--conn", "DEV_100"],
            false,
            "STOP: job submit needs --plan <FILE> from job submit --simulate for DEV_100 \
             (policy run is plan)"
                .to_owned(),
        ),
        (
            vec![
                "job",
                "submit",
                "PROG",
                "ZTEST",
                "--simulate",
                "--conn",
                "DEV_100",
            ],
            false,
            "STOP: --simulate needs --plan <FILE> to write the plan for DEV_100 \
             (policy run is plan)"
                .to_owned(),
        ),
        (
            vec!["job", "submit", "PROG", "ZTEST", "--conn", "WRITEOFF_100"],
            false,
            "STOP: job submit on WRITEOFF_100 asks before it sends and needs a terminal \
             (policy write: off)"
                .to_owned(),
        ),
        (
            vec![
                "job",
                "submit",
                "PROG",
                "ZTEST",
                "--plan",
                plan_arg,
                "--conn",
                "WRITEPLAN_100",
            ],
            false,
            "STOP: job submit on WRITEPLAN_100 asks before it sends and needs a terminal \
             (policy write: off)"
                .to_owned(),
        ),
        (
            vec!["job", "submit", "PROG", "ZTEST", "--conn", "WRITEPLAN_100"],
            false,
            "STOP: job submit needs --plan <FILE> from job submit --simulate for WRITEPLAN_100 \
             (policy run is plan)"
                .to_owned(),
        ),
        (
            vec!["job", "submit", "PROG", "ZTEST", "--conn", "INSECURE_100"],
            true,
            "WARNING: connection INSECURE_100 uses insecure TLS or HTTP.\n\
             STOP: job needs the SAP RFC library: libsapnwrfc.so not found"
                .to_owned(),
        ),
    ];

    for (args, library_error, stderr) in cases {
        let mut fake = Fake::new(None, None);
        if library_error {
            fake.library = Err("libsapnwrfc.so not found".to_owned());
        }
        let confirmer = FakeConfirmer::new(false, false);
        let exit = run_args_with_confirmer(&args, &mut fake, &confirmer);

        assert_eq!((exit.code, exit.stdout.as_str()), (2, ""), "{args:?}");
        assert_eq!(exit.stderr, stderr, "{args:?}");
        assert_eq!(fake.counts[1], 0, "{args:?}");
        assert_eq!(fake.counts[3], 0, "{args:?}");
        assert!(confirmer.prompts().is_empty(), "{args:?}");
    }
    assert!(!plan.exists());
}

#[test]
fn job_status_and_log_read_over_one_logon_without_plan_or_question() {
    let api = FakeApi::with_call(
        Ok(None),
        sequence(vec![
            pass_reply(),
            typed_outputs(vec![
                (
                    "JOB_HEAD".to_owned(),
                    TypedValue::Structure(vec![text("SDLUNAME", "USER")]),
                ),
                ok_return(),
            ]),
            typed_outputs(vec![text("STATUS", "F"), ok_return()]),
            pass_reply(),
        ]),
    );
    let mut fake = Fake::new(Some(vec![client("C")]), Some(api.clone()));
    let confirmer = FakeConfirmer::new(false, false);
    let exit = run_args_with_confirmer(
        &["job", "status", "ZJOB", "12345678", "--conn", "DEV_100"],
        &mut fake,
        &confirmer,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stdout, "STATUS ZJOB 12345678 F finished");
    assert_eq!(exit.stderr, "");
    assert_eq!(fake.counts, [0, 1, 1, 1]);
    let state = api.0.borrow();
    let functions: Vec<&str> = state
        .sent
        .iter()
        .map(|call| call.function.as_str())
        .collect();
    assert_eq!(
        functions,
        [
            "BAPI_XMI_LOGON",
            "BAPI_XBP_JOB_DEFINITION_GET",
            "BAPI_XBP_JOB_STATUS_GET",
            "BAPI_XMI_LOGOFF",
        ]
    );
    assert_eq!(
        call_input(&state.sent[1], "EXTERNAL_USER_NAME"),
        Some(&TypedValue::Text("USER".to_owned()))
    );
    drop(state);
    assert!(confirmer.prompts().is_empty());

    let api = FakeApi::with_call(
        Ok(None),
        sequence(vec![
            pass_reply(),
            typed_outputs(vec![
                (
                    "JOB_HEAD".to_owned(),
                    TypedValue::Structure(vec![text("SDLUNAME", "USER")]),
                ),
                ok_return(),
            ]),
            typed_outputs(vec![
                (
                    "JOB_PROTOCOL".to_owned(),
                    TypedValue::Table(vec![vec![
                        text("ENTERDATE", "20261228"),
                        text("ENTERTIME", "101501"),
                        text("MSGID", "00"),
                        text("MSGNO", "516"),
                        text("TEXT", "Job started secret-pw"),
                    ]]),
                ),
                ok_return(),
            ]),
            pass_reply(),
        ]),
    );
    let mut fake = Fake::new(Some(vec![client("C")]), Some(api.clone()));
    fake.close_failure = Some(TransportError::Protocol("gone".to_owned()));
    let confirmer = FakeConfirmer::new(false, false);
    let exit = run_args_with_confirmer(
        &["job", "log", "ZJOB", "12345678", "--conn", "WRITEOFF_100"],
        &mut fake,
        &confirmer,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stdout, "20261228 101501 00 516 Job started ***");
    assert_eq!(exit.stderr, CLOSE_NOTE);
    assert_eq!(fake.counts, [0, 1, 1, 1]);
    assert!(confirmer.prompts().is_empty());
}

#[test]
fn job_reads_are_refused_with_run_off_or_on_a_productive_client() {
    for action in ["status", "log"] {
        for (count, conn, library_error, stderr) in [
            (
                "1234567",
                "OFF_100",
                false,
                "STOP: job count must be 8 digits",
            ),
            (
                "12345678",
                "OFFNORFC_100",
                false,
                "STOP: run is off for OFFNORFC_100 (policy run)",
            ),
            (
                "12345678",
                "NORFC_100",
                false,
                "STOP: job needs an RFC connection; connection NORFC_100 has none",
            ),
            (
                "12345678",
                "DEV_100",
                true,
                "STOP: job needs the SAP RFC library: libsapnwrfc.so not found",
            ),
        ] {
            let mut fake = Fake::new(None, None);
            if library_error {
                fake.library = Err("libsapnwrfc.so not found".to_owned());
            }
            let exit = run_args(&["job", action, "ZJOB", count, "--conn", conn], &mut fake);

            assert_eq!(
                (exit.code, exit.stdout.as_str()),
                (2, ""),
                "{action} {conn}"
            );
            assert_eq!(exit.stderr, stderr, "{action} {conn}");
            assert_eq!(fake.counts[1], 0, "{action} {conn}");
            assert_eq!(fake.counts[3], 0, "{action} {conn}");
        }

        let mut fake = Fake::new(Some(vec![client("P")]), None);
        fake.close_failure = Some(TransportError::Protocol("gone".to_owned()));
        let exit = run_args(
            &["job", action, "ZJOB", "12345678", "--conn", "DEV_100"],
            &mut fake,
        );

        assert_eq!(exit.code, 1, "{action}: {}", exit.stderr);
        assert_eq!(exit.stdout, "", "{action}");
        assert_eq!(
            exit.stderr,
            format!(
                "REJECTED: client 100 is productive (T000 CCCATEGORY P); nothing was sent\n{CLOSE_NOTE}"
            ),
            "{action}"
        );
        assert_eq!(fake.counts, [0, 1, 1, 0], "{action}");

        let mut fake = Fake::new(None, None);
        fake.open_failure = Some(TransportError::PreSendConnectivity("no route".to_owned()));
        let exit = run_args(
            &["job", action, "ZJOB", "12345678", "--conn", "DEV_100"],
            &mut fake,
        );

        assert_eq!(exit.code, 1, "{action}: {}", exit.stderr);
        assert_eq!(exit.stdout, "", "{action}");
        assert_eq!(
            exit.stderr, "ERROR: pre-send connectivity failure: no route",
            "{action}"
        );
        assert_eq!(fake.counts, [0, 1, 1, 0], "{action}");

        let mut fake = Fake::new(Some(vec![Ok(Response::text(500, ""))]), None);
        let exit = run_args(
            &["job", action, "ZJOB", "12345678", "--conn", "DEV_100"],
            &mut fake,
        );

        assert_eq!(exit.code, 1, "{action}: {}", exit.stderr);
        assert_eq!(exit.stdout, "", "{action}");
        assert_eq!(
            exit.stderr,
            "REJECTED: cannot read the client role of 100 from T000 (HTTP 500); nothing was sent",
            "{action}"
        );
        assert_eq!(fake.counts, [0, 1, 1, 0], "{action}");

        let mut fake = Fake::new(Some(vec![client("C")]), None);
        fake.function_failure = Some(TransportError::PreSendConnectivity("no route".to_owned()));
        let exit = run_args(
            &["job", action, "ZJOB", "12345678", "--conn", "DEV_100"],
            &mut fake,
        );

        assert_eq!(exit.code, 1, "{action}: {}", exit.stderr);
        assert_eq!(exit.stdout, "", "{action}");
        assert_eq!(
            exit.stderr, "ERROR: pre-send connectivity failure: no route",
            "{action}"
        );
        assert_eq!(fake.counts, [0, 1, 1, 1], "{action}");
    }
}

#[test]
fn job_spool_reads_the_step_with_plain_x_and_prints_each_line() {
    let (api, mut fake) = spool_setup(spool_reply(&["Report title", "", "a\tb"]));
    let exit = run_spool(&[], &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stdout, "Report title\n\na?b");
    assert_eq!(exit.stderr, "");
    assert_eq!(fake.counts, [0, 1, 1, 1]);
    assert_eq!(
        sent_functions(&api),
        "BAPI_XMI_LOGON,BAPI_XBP_JOB_DEFINITION_GET,BAPI_XBP_JOB_SPOOLLIST_READ_20,BAPI_XMI_LOGOFF"
    );
    let state = api.0.borrow();
    let call = &state.sent[2];
    assert_eq!(
        call_texts(call),
        [
            ("JOBNAME", "ZJOB"),
            ("JOBCOUNT", "12345678"),
            ("EXTERNAL_USER_NAME", "USER"),
            ("STEP_NUMBER", "1"),
            ("PLAIN", "X"),
        ]
    );
    assert_eq!(call.outputs.join(","), "SPOOL_LIST_PLAIN,RETURN");
    drop(state);

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("spool.txt");
    let path_text = path.to_string_lossy().into_owned();
    let (api, mut fake) = spool_setup(spool_reply(&[]));
    let exit = run_spool(&["--step", "2", "--out", &path_text], &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stdout, "NO SPOOL");
    assert_eq!(exit.stderr, "");
    assert!(!path.exists());
    assert_eq!(fake.counts, [0, 1, 1, 1]);
    let state = api.0.borrow();
    assert_eq!(call_texts(&state.sent[2])[3], ("STEP_NUMBER", "2"));
    drop(state);

    let mut fake = Fake::new(None, None);
    let exit = run_spool(&["--step", "0"], &mut fake);
    assert_eq!((exit.code, exit.stdout.as_str()), (2, ""));
    assert_eq!(fake.counts, [0, 0, 0, 0]);
}

#[test]
fn job_spool_writes_every_line_to_the_out_file() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("spool.txt");
    fs::write(&path, "old").unwrap();
    let line = "a".repeat(1024);
    let lines: Vec<&str> = (0..1025).map(|_| line.as_str()).collect();
    let (_api, mut fake) = spool_setup(spool_reply(&lines));
    let path_text = path.to_string_lossy().into_owned();
    let exit = run_spool(&["--out", &path_text, "--force"], &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(
        exit.stdout,
        format!("SPOOL 1025 lines -> {}", path.display())
    );
    assert_eq!(exit.stderr, "");
    assert_eq!(fake.counts, [0, 1, 1, 1]);
    let written = fs::read(&path).unwrap();
    assert_eq!(written.len(), 1_050_625);
    assert_eq!(written.last(), Some(&b'\n'));

    let missing = directory.path().join("missing").join("spool.txt");
    let missing_text = missing.to_string_lossy().into_owned();
    let (api, mut fake) = spool_setup(spool_reply(&["line"]));
    let exit = run_spool(&["--out", &missing_text], &mut fake);

    assert_eq!(exit.code, 1);
    assert_eq!(exit.stdout, "");
    assert!(
        exit.stderr
            .starts_with(&format!("ERROR: cannot write {}: ", missing.display()))
    );
    assert_eq!(fake.counts, [0, 1, 1, 1]);
    assert_eq!(
        sent_functions(&api).split(',').next_back(),
        Some("BAPI_XMI_LOGOFF")
    );
    assert!(!missing.exists());

    let kept = directory.path().join("kept.txt");
    fs::write(&kept, "keep").unwrap();
    let kept_text = kept.to_string_lossy().into_owned();
    let mut fake = Fake::new(None, None);
    let exit = run_spool(&["--out", &kept_text], &mut fake);

    assert_eq!((exit.code, exit.stdout.as_str()), (2, ""));
    assert_eq!(
        exit.stderr,
        format!(
            "STOP: {} already exists; use --force to overwrite",
            kept.display()
        )
    );
    assert_eq!(fake.counts, [0, 0, 0, 0]);
    assert_eq!(fs::read_to_string(&kept).unwrap(), "keep");
}

#[test]
fn a_spool_over_the_limit_or_with_a_secret_prints_no_text() {
    let line = "a".repeat(MAX_OUTPUT_BYTES);
    let (_api, mut fake) = spool_setup(spool_reply(&[line.as_str()]));
    let exit = run_spool(&[], &mut fake);
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stdout, line);
    assert_eq!(exit.stderr, "");
    assert_eq!(fake.counts, [0, 1, 1, 1]);

    let over = "a".repeat(MAX_OUTPUT_BYTES + 1);
    let (_api, mut fake) = spool_setup(spool_reply(&[over.as_str()]));
    let exit = run_spool(&[], &mut fake);
    assert_eq!(exit.code, 1);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        format!(
            "ERROR: the spool is {} bytes, over the limit of {MAX_OUTPUT_BYTES} bytes; use --out <FILE>",
            MAX_OUTPUT_BYTES + 1
        )
    );
    assert_eq!(fake.counts, [0, 1, 1, 1]);

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("spool.txt");
    let path_text = path.to_string_lossy().into_owned();
    for args in [vec![], vec!["--out", path_text.as_str()]] {
        let (_api, mut fake) = spool_setup(spool_reply(&["x secret-pw y"]));
        let exit = run_spool(&args, &mut fake);
        assert_eq!(exit.code, 1, "{args:?}");
        assert_eq!(exit.stdout, "", "{args:?}");
        assert_eq!(exit.stderr, SECRET_REJECTED, "{args:?}");
        assert_eq!(fake.counts, [0, 1, 1, 1], "{args:?}");
        assert!(!path.exists(), "{args:?}");
    }
}

#[test]
fn a_refused_or_incomplete_spool_reply_prints_its_own_text() {
    let (api, mut fake) = spool_setup(spool_error_reply("E", "XM", "001", "no spool"));
    let exit = run_spool(&[], &mut fake);
    assert_eq!(exit.code, 1);
    assert_eq!(exit.stdout, "");
    assert_eq!(exit.stderr, "REJECTED: job ZJOB 12345678: XM 001 no spool");
    assert_eq!(fake.counts, [0, 1, 1, 1]);
    assert_eq!(
        sent_functions(&api).split(',').next_back(),
        Some("BAPI_XMI_LOGOFF")
    );

    let (_api, mut fake) = spool_setup(pass_reply());
    let exit = run_spool(&[], &mut fake);
    assert_eq!(exit.code, 1);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        "ERROR: BAPI_XBP_JOB_SPOOLLIST_READ_20: no SPOOL_LIST_PLAIN"
    );
    assert_eq!(fake.counts, [0, 1, 1, 1]);

    let api = FakeApi::with_call(
        Ok(None),
        sequence(vec![pass_reply(), job_head_reply("OTHER"), pass_reply()]),
    );
    let mut fake = Fake::new(Some(vec![client("C")]), Some(api.clone()));
    let exit = run_spool(&[], &mut fake);
    assert_eq!(exit.code, 1);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        "REJECTED: job ZJOB 12345678 was not scheduled by USER"
    );
    assert_eq!(fake.counts, [0, 1, 1, 1]);
    assert_eq!(
        sent_functions(&api),
        "BAPI_XMI_LOGON,BAPI_XBP_JOB_DEFINITION_GET,BAPI_XMI_LOGOFF"
    );
}

fn save_job_plan(directory: &tempfile::TempDir, file: &str, plan: &JobPlan) -> std::path::PathBuf {
    let path = directory.path().join(file);
    plan.save(&path).unwrap();

    path
}

#[test]
fn a_job_plan_of_other_arguments_or_a_changed_source_sends_nothing() {
    let directory = tempfile::tempdir().unwrap();
    let close_note = "W: session close failed: protocol error: gone";
    let good = JobPlan {
        version: 1,
        conn: "DEV_100".to_owned(),
        client: "100".to_owned(),
        backend: "rfc".to_owned(),
        name: "ZTEST".to_owned(),
        hash: SOURCE_HASH.to_owned(),
        jobname: "ZTEST".to_owned(),
        variant: None,
        params: vec![("P_A".to_owned(), "1".to_owned())],
    };
    let old = JobPlan {
        hash: "0".repeat(64),
        ..good.clone()
    };

    let other = save_job_plan(
        &directory,
        "other.json",
        &JobPlan {
            name: "ZOTHER".to_owned(),
            ..old.clone()
        },
    );
    let mut fake = Fake::new(None, None);
    let exit = run_args(
        &[
            "job",
            "submit",
            "PROG",
            "ZTEST",
            "--param",
            "p_a=1",
            "--plan",
            other.to_str().unwrap(),
            "--conn",
            "DEV_100",
        ],
        &mut fake,
    );
    assert_eq!(exit.code, 2, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        "STOP: plan does not match the arguments (name); simulate again"
    );
    assert_eq!(fake.counts, [0, 0, 1, 0]);

    let missing = directory.path().join("missing.json");
    let error = fs::read_to_string(&missing).unwrap_err();
    let mut fake = Fake::new(None, None);
    let exit = run_args(
        &[
            "job",
            "submit",
            "PROG",
            "ZTEST",
            "--param",
            "p_a=1",
            "--plan",
            missing.to_str().unwrap(),
            "--conn",
            "DEV_100",
        ],
        &mut fake,
    );
    assert_eq!(exit.code, 2, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        format!(
            "STOP: plan file cannot be read: {}: {error}",
            missing.display()
        )
    );
    assert_eq!(fake.counts, [0, 0, 1, 0]);

    let old_path = save_job_plan(&directory, "old.json", &old);
    let mut fake = Fake::new(Some(vec![client("P")]), None);
    fake.close_failure = Some(TransportError::Protocol("gone".to_owned()));
    let exit = run_args(
        &[
            "job",
            "submit",
            "PROG",
            "ZTEST",
            "--param",
            "p_a=1",
            "--plan",
            old_path.to_str().unwrap(),
            "--conn",
            "DEV_100",
        ],
        &mut fake,
    );
    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        format!(
            "REJECTED: client 100 is productive (T000 CCCATEGORY P); nothing was sent\n{close_note}"
        )
    );
    assert_eq!(fake.counts, [0, 1, 1, 0]);

    let mut fake = Fake::new(
        Some(vec![
            client("C"),
            reply(SOURCE.to_owned()),
            trdir(Some("1")),
        ]),
        None,
    );
    fake.close_failure = Some(TransportError::Protocol("gone".to_owned()));
    fake.function_failure = Some(TransportError::PreSendConnectivity("no route".to_owned()));
    let exit = run_args(
        &[
            "job",
            "submit",
            "PROG",
            "ZTEST",
            "--param",
            "p_a=1",
            "--plan",
            old_path.to_str().unwrap(),
            "--conn",
            "DEV_100",
        ],
        &mut fake,
    );
    assert_eq!(exit.code, 2, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        format!("STOP: plan changed since simulate (source hash); simulate again\n{close_note}")
    );
    assert_eq!(fake.counts, [0, 1, 1, 0]);
}

#[test]
fn job_submit_sends_the_job_once_and_prints_name_and_count() {
    let directory = tempfile::tempdir().unwrap();
    let good = save_job_plan(
        &directory,
        "good.json",
        &job_plan("DEV_100", &[("P_A", "1")]),
    );
    let api = FakeApi::with_call(
        Ok(None),
        sequence(vec![
            screen_result(&[("P_A", "P")]),
            pass_reply(),
            job_open_reply(),
            job_add_step_reply(true),
            pass_reply(),
            pass_reply(),
            pass_reply(),
        ]),
    );
    let mut fake = Fake::new(
        Some(vec![
            client("C"),
            reply(SOURCE.to_owned()),
            trdir(Some("1")),
        ]),
        Some(api.clone()),
    );
    let exit = run_args(
        &[
            "job",
            "submit",
            "PROG",
            "ZTEST",
            "--param",
            "p_a=1",
            "--plan",
            good.to_str().unwrap(),
            "--conn",
            "DEV_100",
        ],
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stdout, "SUBMITTED job ZTEST 12345678");
    assert_eq!(
        exit.stderr,
        format!("{DONE}\nW: temporary variant TMPVAR1 stays in SAP")
    );
    assert_eq!(fake.counts, [0, 1, 1, 1]);
    assert_eq!(fake.rfc_sessions.len(), 1);
    assert_eq!(fake.rfc_sessions[0].borrow().closes, 1);
    let state = api.0.borrow();
    let functions: Vec<&str> = state
        .sent
        .iter()
        .map(|call| call.function.as_str())
        .collect();
    assert_eq!(
        functions,
        [
            "RS_SELECTIONS_DESCRIPTION_RFC",
            "BAPI_XMI_LOGON",
            "BAPI_XBP_JOB_OPEN",
            "BAPI_XBP_JOB_ADD_ABAP_STEP",
            "BAPI_XBP_JOB_CLOSE",
            "BAPI_XBP_JOB_START_ASAP",
            "BAPI_XMI_LOGOFF",
        ]
    );
    assert_eq!(
        call_input(&state.sent[2], "EXTERNAL_USER_NAME"),
        Some(&TypedValue::Text("USER".to_owned()))
    );
    assert_eq!(
        call_input(&state.sent[3], "ABAP_PROGRAM_NAME"),
        Some(&TypedValue::Text("ZTEST".to_owned()))
    );
    drop(state);

    let api = FakeApi::with_call(
        Ok(None),
        sequence(vec![
            pass_reply(),
            job_open_reply(),
            job_add_step_reply(false),
            pass_reply(),
            pass_reply(),
            pass_reply(),
        ]),
    );
    let mut fake = Fake::new(
        Some(vec![
            client("C"),
            reply(SOURCE.to_owned()),
            trdir(Some("1")),
        ]),
        Some(api.clone()),
    );
    fake.close_failure = Some(TransportError::Protocol("gone".to_owned()));
    let exit = run_args(
        &["job", "submit", "PROG", "ZTEST", "--conn", "DIRECT_100"],
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stdout, "SUBMITTED job ZTEST 12345678");
    assert_eq!(exit.stderr, format!("{DONE}\n{CLOSE_NOTE}"));
    assert_eq!(fake.counts, [0, 1, 1, 1]);
    assert_eq!(api.0.borrow().sent.len(), 6);
}

#[test]
fn a_refused_screen_name_or_a_failed_open_sends_no_job() {
    let directory = tempfile::tempdir().unwrap();
    let good = save_job_plan(
        &directory,
        "good.json",
        &job_plan("DEV_100", &[("P_A", "1")]),
    );
    let mut fake = Fake::new(
        Some(vec![
            client("C"),
            reply(SOURCE.to_owned()),
            trdir(Some("1")),
        ]),
        None,
    );
    fake.close_failure = Some(TransportError::Protocol("gone".to_owned()));
    fake.function_failure = Some(TransportError::PreSendConnectivity("no route".to_owned()));
    let exit = run_args(
        &[
            "job",
            "submit",
            "PROG",
            "ZTEST",
            "--param",
            "p_a=1",
            "--plan",
            good.to_str().unwrap(),
            "--conn",
            "DEV_100",
        ],
        &mut fake,
    );

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        format!("ERROR: pre-send connectivity failure: no route\n{CLOSE_NOTE}")
    );
    assert_eq!(fake.counts, [0, 1, 1, 1]);

    let api = FakeApi::with_call(Ok(None), sequence(vec![screen_result(&[("P_A", "P")])]));
    let mut fake = Fake::new(
        Some(vec![
            client("C"),
            reply(SOURCE.to_owned()),
            trdir(Some("1")),
        ]),
        Some(api.clone()),
    );
    fake.close_failure = Some(TransportError::Protocol("gone".to_owned()));
    let exit = run_args(
        &[
            "job",
            "submit",
            "PROG",
            "ZTEST",
            "--param",
            "p_b=1",
            "--conn",
            "DIRECT_100",
        ],
        &mut fake,
    );

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        format!(
            "REJECTED: parameter P_B is not on the selection screen of report ZTEST\n{CLOSE_NOTE}"
        )
    );
    assert_eq!(fake.counts, [0, 1, 1, 1]);
    assert_eq!(api.0.borrow().sent.len(), 1);
    assert_eq!(
        api.0.borrow().sent[0].function,
        "RS_SELECTIONS_DESCRIPTION_RFC"
    );
}

#[test]
fn a_ctrl_c_during_a_job_submit_prints_the_interrupted_line_and_exits_130() {
    let api = FakeApi::with_call(
        Ok(None),
        sequence(vec![
            pass_reply(),
            job_open_reply(),
            job_add_step_reply(false),
            pass_reply(),
            pass_reply(),
            pass_reply(),
        ]),
    )
    .with_interrupts(1);
    let mut fake = Fake::new(
        Some(vec![
            client("C"),
            reply(SOURCE.to_owned()),
            trdir(Some("1")),
        ]),
        Some(api.clone()),
    );
    fake.close_failure = Some(TransportError::Protocol("gone".to_owned()));
    let exit = run_args(
        &["job", "submit", "PROG", "ZTEST", "--conn", "DIRECT_100"],
        &mut fake,
    );

    assert_eq!(exit.code, 130, "{}", exit.stderr);
    assert_eq!(exit.stdout, "SUBMITTED job ZTEST 12345678");
    assert_eq!(exit.stderr, format!("{DONE}\n{INTERRUPTED}\n{CLOSE_NOTE}"));
    assert_eq!(fake.counts, [0, 1, 1, 1]);
    let state = api.0.borrow();
    assert_eq!(state.sent.len(), 6);
    assert_eq!(
        state.seen_interrupts.first(),
        Some(&InterruptAction::Waiting(WAIT_TEXT))
    );
    let leftover = "W: job ZTEST may have been opened or started; check SM37";
    assert_eq!(state.seen_leftovers, vec![Some(leftover.to_owned()); 6]);
    drop(state);

    let api = FakeApi::with_call(
        Ok(None),
        sequence(vec![
            pass_reply(),
            job_open_reply(),
            job_add_step_reply(false),
            pass_reply(),
            CallReply::Error(TransportError::PostSendUncertain("lost".to_owned())),
        ]),
    )
    .with_interrupts(1);
    let mut fake = Fake::new(
        Some(vec![
            client("C"),
            reply(SOURCE.to_owned()),
            trdir(Some("1")),
        ]),
        Some(api.clone()),
    );
    let exit = run_args(
        &["job", "submit", "PROG", "ZTEST", "--conn", "DIRECT_100"],
        &mut fake,
    );

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(
        exit.stdout,
        "PARTIAL: job ZTEST 12345678 stays in SAP; whether it started is unknown"
    );
    assert_eq!(
        exit.stderr,
        "RUN_UNKNOWN: the reply was lost; the code may have run"
    );
    assert_eq!(fake.counts, [0, 1, 1, 1]);
    assert_eq!(api.0.borrow().sent.len(), 5);

    let api = FakeApi::with_call(
        Ok(None),
        sequence(vec![
            pass_reply(),
            job_open_reply(),
            job_add_step_reply(false),
            pass_reply(),
            pass_reply(),
            pass_reply(),
        ]),
    );
    let mut fake = Fake::new(
        Some(vec![
            client("C"),
            reply(SOURCE.to_owned()),
            trdir(Some("1")),
        ]),
        Some(api.clone()),
    );
    let exit = run_args(
        &[
            "job",
            "submit",
            "PROG",
            "ZTEST",
            "--jobname",
            "secret-pw",
            "--conn",
            "DIRECT_100",
        ],
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(api.0.borrow().sent.len(), 6);
    let leftover = "W: job *** may have been opened or started; check SM37";
    assert_eq!(
        api.0.borrow().seen_leftovers,
        vec![Some(leftover.to_owned()); 6]
    );
}

fn run_write_off_job(
    conn: &str,
    extra: &[&str],
    api: Option<FakeApi>,
    confirmer: &FakeConfirmer,
    close_failure: bool,
    function_failure: Option<TransportError>,
) -> (Exit, Fake) {
    let mut fake = Fake::new(
        Some(vec![
            client("C"),
            reply(SOURCE.to_owned()),
            trdir(Some("1")),
        ]),
        api,
    );
    if close_failure {
        fake.close_failure = Some(TransportError::Protocol("gone".to_owned()));
    }
    fake.function_failure = function_failure;
    let mut command = vec!["job", "submit", "PROG", "ZTEST"];
    command.extend_from_slice(extra);
    command.extend(["--conn", conn]);
    let exit = run_args_with_confirmer(&command, &mut fake, confirmer);

    (exit, fake)
}

#[test]
fn a_write_off_job_submit_shows_the_job_and_a_no_sends_nothing() {
    let directory = tempfile::tempdir().unwrap();
    let plan = save_job_plan(
        &directory,
        "plan.json",
        &JobPlan {
            variant: Some("V".to_owned()),
            jobname: "Nightly job".to_owned(),
            ..job_plan("WRITEPLAN_100", &[])
        },
    );
    let confirmer = FakeConfirmer::new(true, false);
    let extra = [
        "--variant",
        "v",
        "--jobname",
        "Nightly job",
        "--plan",
        plan.to_str().unwrap(),
    ];
    let (exit, fake) = run_write_off_job("WRITEPLAN_100", &extra, None, &confirmer, false, None);

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        only_prompt(&confirmer),
        format!(
            "Connection: WRITEPLAN_100\nSAP system: WRITEPLAN client 100\nBackend: rfc\n\
             Logon user: user\nReport: ZTEST\nJob name: Nightly job\nSource hash: {SOURCE_HASH}\n\
             Variant: V\nthe report can change the system, also with write: off\nSubmit? [y/N] "
        )
    );
    assert_eq!(
        exit.stderr,
        "REJECTED: job submit declined at the prompt; nothing was sent"
    );
    assert_eq!(fake.counts, [0, 1, 1, 0]);

    let api = FakeApi::with_call(Ok(None), screen_result(&[("P_A", "P"), ("P_B", "P")]));
    let confirmer = FakeConfirmer::new(true, false);
    let extra = ["--param", "p_b=2", "--param", "p_a=1"];
    let (exit, fake) = run_write_off_job(
        "WRITEOFF_100",
        &extra,
        Some(api.clone()),
        &confirmer,
        true,
        None,
    );

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    let prompt = only_prompt(&confirmer);
    assert!(
        prompt.contains("\nParameter: P_A=1\nParameter: P_B=2\n"),
        "{prompt}"
    );
    assert_eq!(
        exit.stderr,
        format!("REJECTED: job submit declined at the prompt; nothing was sent\n{CLOSE_NOTE}")
    );
    assert_eq!(fake.counts, [0, 1, 1, 1]);
    let state = api.0.borrow();
    assert_eq!(state.sent.len(), 1);
    assert_eq!(state.sent[0].function, "RS_SELECTIONS_DESCRIPTION_RFC");
    drop(state);

    let confirmer = FakeConfirmer::new(true, false);
    let (exit, fake) = run_write_off_job("WRITEOFF_100", &[], None, &confirmer, false, None);

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert!(
        only_prompt(&confirmer).contains("\nArguments: no arguments\n"),
        "{}",
        only_prompt(&confirmer)
    );
    assert_eq!(fake.counts, [0, 1, 1, 0]);
}

#[test]
fn the_screen_and_the_source_are_checked_before_the_job_question() {
    let api = FakeApi::with_call(Ok(None), screen_result(&[("P_A", "P")]));
    let confirmer = FakeConfirmer::new(true, true);
    let (exit, fake) = run_write_off_job(
        "WRITEOFF_100",
        &["--param", "p_b=1"],
        Some(api.clone()),
        &confirmer,
        true,
        None,
    );

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        format!(
            "REJECTED: parameter P_B is not on the selection screen of report ZTEST\n{CLOSE_NOTE}"
        )
    );
    assert_eq!(fake.counts, [0, 1, 1, 1]);
    assert_eq!(api.0.borrow().sent.len(), 1);
    assert!(confirmer.prompts().is_empty());

    let confirmer = FakeConfirmer::new(true, true);
    let (exit, fake) = run_write_off_job(
        "WRITEOFF_100",
        &["--param", "p_a=1"],
        None,
        &confirmer,
        true,
        Some(TransportError::PreSendConnectivity("no route".to_owned())),
    );

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        format!("ERROR: pre-send connectivity failure: no route\n{CLOSE_NOTE}")
    );
    assert_eq!(fake.counts, [0, 1, 1, 1]);
    assert!(confirmer.prompts().is_empty());

    let api = FakeApi::with_call(
        Ok(None),
        CallReply::Error(TransportError::Protocol("boom".to_owned())),
    );
    let confirmer = FakeConfirmer::new(true, true);
    let (exit, fake) = run_write_off_job(
        "WRITEOFF_100",
        &["--param", "p_a=1"],
        Some(api.clone()),
        &confirmer,
        true,
        None,
    );

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        format!("REJECTED: the selection screen of report ZTEST cannot be read\n{CLOSE_NOTE}")
    );
    assert_eq!(fake.counts, [0, 1, 1, 1]);
    let state = api.0.borrow();
    assert_eq!(state.sent.len(), 1);
    assert_eq!(state.sent[0].function, "RS_SELECTIONS_DESCRIPTION_RFC");
    drop(state);
    assert!(confirmer.prompts().is_empty());

    let directory = tempfile::tempdir().unwrap();
    let plan = save_job_plan(
        &directory,
        "plan.json",
        &JobPlan {
            hash: "0".repeat(64),
            ..job_plan("WRITEPLAN_100", &[("P_B", "1")])
        },
    );
    let confirmer = FakeConfirmer::new(true, true);
    let (exit, fake) = run_write_off_job(
        "WRITEPLAN_100",
        &["--param", "p_b=1", "--plan", plan.to_str().unwrap()],
        None,
        &confirmer,
        true,
        None,
    );

    assert_eq!(exit.code, 2, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        format!("STOP: plan changed since simulate (source hash); simulate again\n{CLOSE_NOTE}")
    );
    assert_eq!(fake.counts, [0, 1, 1, 0]);
    assert!(confirmer.prompts().is_empty());
}

#[test]
fn a_yes_reads_the_plan_and_the_facts_again_and_submits_the_job_once() {
    let directory = tempfile::tempdir().unwrap();
    let good = save_job_plan(
        &directory,
        "good.json",
        &job_plan("WRITEPLAN_100", &[("P_A", "1")]),
    );
    let first_api = FakeApi::with_call(Ok(None), screen_result(&[("P_A", "P")]));
    let second_api = FakeApi::with_call(
        Ok(None),
        sequence(vec![
            screen_result(&[("P_A", "P")]),
            pass_reply(),
            job_open_reply(),
            job_add_step_reply(true),
            pass_reply(),
            pass_reply(),
            pass_reply(),
        ]),
    );
    let facts = || vec![client("C"), reply(SOURCE.to_owned()), trdir(Some("1"))];
    let mut fake = Fake::with_sessions(
        vec![facts(), facts()],
        vec![first_api.clone(), second_api.clone()],
    );
    fake.close_failures = VecDeque::from([
        TransportError::Protocol("first".to_owned()),
        TransportError::Protocol("second".to_owned()),
    ]);
    let confirmer = FakeConfirmer::new(true, true);
    let exit = run_args_with_confirmer(
        &[
            "job",
            "submit",
            "PROG",
            "ZTEST",
            "--param",
            "p_a=1",
            "--plan",
            good.to_str().unwrap(),
            "--conn",
            "WRITEPLAN_100",
        ],
        &mut fake,
        &confirmer,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stdout, "SUBMITTED job ZTEST 12345678");
    assert_eq!(
        exit.stderr,
        format!("{DONE}\nW: temporary variant TMPVAR1 stays in SAP\n{CLOSE_FIRST}\n{CLOSE_SECOND}")
    );
    assert!(
        only_prompt(&confirmer).contains(&format!("Source hash: {SOURCE_HASH}")),
        "{SOURCE_HASH}"
    );
    assert_eq!(fake.counts, [0, 2, 1, 2]);
    assert_eq!(fake.rfc_sessions.len(), 2);
    for session in &fake.rfc_sessions {
        assert_eq!(session.borrow().closes, 1);
    }
    let first = first_api.0.borrow();
    assert_eq!(first.calls, 1);
    assert_eq!(first.sent[0].function, "RS_SELECTIONS_DESCRIPTION_RFC");
    drop(first);
    let second = second_api.0.borrow();
    let functions: Vec<&str> = second
        .sent
        .iter()
        .map(|call| call.function.as_str())
        .collect();
    assert_eq!(
        functions,
        [
            "RS_SELECTIONS_DESCRIPTION_RFC",
            "BAPI_XMI_LOGON",
            "BAPI_XBP_JOB_OPEN",
            "BAPI_XBP_JOB_ADD_ABAP_STEP",
            "BAPI_XBP_JOB_CLOSE",
            "BAPI_XBP_JOB_START_ASAP",
            "BAPI_XMI_LOGOFF",
        ]
    );
    assert_eq!(second.calls, 7);
}

#[test]
fn a_change_after_the_yes_sends_no_job() {
    let facts = || vec![client("C"), reply(SOURCE.to_owned()), trdir(Some("1"))];
    let changed = "FUNCTION ztest.\n* changed\nENDFUNCTION.\n";

    let mut fake = Fake::with_sessions(
        vec![
            facts(),
            vec![client("C"), reply(changed.to_owned()), trdir(Some("1"))],
        ],
        Vec::new(),
    );
    fake.close_failures = VecDeque::from([
        TransportError::Protocol("first".to_owned()),
        TransportError::Protocol("second".to_owned()),
    ]);
    let confirmer = FakeConfirmer::new(true, true);
    let exit = run_args_with_confirmer(
        &["job", "submit", "PROG", "ZTEST", "--conn", "WRITEOFF_100"],
        &mut fake,
        &confirmer,
    );
    assert_eq!(exit.code, 2, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        format!(
            "STOP: plan changed since simulate (source hash); simulate again\n\
             {CLOSE_FIRST}\n{CLOSE_SECOND}"
        )
    );
    assert!(
        only_prompt(&confirmer).contains(&format!("Source hash: {SOURCE_HASH}")),
        "{SOURCE_HASH}"
    );
    assert_eq!(fake.counts, [0, 2, 1, 0]);

    let directory = tempfile::tempdir().unwrap();
    let good = save_job_plan(&directory, "good.json", &job_plan("WRITEPLAN_100", &[]));
    let action_path = good.clone();
    let confirmer = FakeConfirmer::new(true, true).with_action(move || {
        JobPlan {
            jobname: "OTHER".to_owned(),
            ..job_plan("WRITEPLAN_100", &[])
        }
        .save(&action_path)
        .unwrap();
    });
    let mut fake = Fake::with_sessions(vec![facts()], Vec::new());
    fake.close_failures = VecDeque::from([
        TransportError::Protocol("first".to_owned()),
        TransportError::Protocol("second".to_owned()),
    ]);
    let exit = run_args_with_confirmer(
        &[
            "job",
            "submit",
            "PROG",
            "ZTEST",
            "--plan",
            good.to_str().unwrap(),
            "--conn",
            "WRITEPLAN_100",
        ],
        &mut fake,
        &confirmer,
    );
    assert_eq!(exit.code, 2, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        format!("STOP: plan does not match the arguments (jobname); simulate again\n{CLOSE_FIRST}")
    );
    assert!(
        only_prompt(&confirmer).contains(&format!("Source hash: {SOURCE_HASH}")),
        "{SOURCE_HASH}"
    );
    assert_eq!(fake.counts, [0, 1, 1, 0]);

    let directory = tempfile::tempdir().unwrap();
    let good = save_job_plan(&directory, "good.json", &job_plan("WRITEPLAN_100", &[]));
    let zeroed = JobPlan {
        hash: "0".repeat(64),
        ..job_plan("WRITEPLAN_100", &[])
    };
    let action_path = good.clone();
    let confirmer = FakeConfirmer::new(true, true).with_action(move || {
        zeroed.save(&action_path).unwrap();
    });
    let mut fake = Fake::with_sessions(vec![facts(), facts()], Vec::new());
    fake.close_failures = VecDeque::from([
        TransportError::Protocol("first".to_owned()),
        TransportError::Protocol("second".to_owned()),
    ]);
    let exit = run_args_with_confirmer(
        &[
            "job",
            "submit",
            "PROG",
            "ZTEST",
            "--plan",
            good.to_str().unwrap(),
            "--conn",
            "WRITEPLAN_100",
        ],
        &mut fake,
        &confirmer,
    );
    assert_eq!(exit.code, 2, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        format!(
            "STOP: plan changed since simulate (source hash); simulate again\n\
             {CLOSE_FIRST}\n{CLOSE_SECOND}"
        )
    );
    assert!(
        only_prompt(&confirmer).contains(&format!("Source hash: {SOURCE_HASH}")),
        "{SOURCE_HASH}"
    );
    assert_eq!(fake.counts, [0, 2, 1, 0]);

    let mut fake = Fake::with_sessions(vec![facts(), vec![client("P")]], Vec::new());
    fake.close_failures = VecDeque::from([
        TransportError::Protocol("first".to_owned()),
        TransportError::Protocol("second".to_owned()),
    ]);
    let confirmer = FakeConfirmer::new(true, true);
    let exit = run_args_with_confirmer(
        &["job", "submit", "PROG", "ZTEST", "--conn", "WRITEOFF_100"],
        &mut fake,
        &confirmer,
    );
    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        format!(
            "REJECTED: client 100 is productive (T000 CCCATEGORY P); nothing was sent\n\
             {CLOSE_SECOND}\n{CLOSE_FIRST}"
        )
    );
    assert!(
        only_prompt(&confirmer).contains(&format!("Source hash: {SOURCE_HASH}")),
        "{SOURCE_HASH}"
    );
    assert_eq!(fake.counts, [0, 2, 1, 0]);
}

#[test]
fn the_job_prompt_holds_no_secret_and_shows_hidden_characters_as_escapes() {
    let api = FakeApi::with_call(Ok(None), screen_result(&[("P_A", "P")]));
    let confirmer = FakeConfirmer::new(true, false);
    let value = "p_a=secret-pw\u{202e}\u{2028}";
    let (exit, fake) = run_write_off_job(
        "WRITEOFF_100",
        &["--param", value],
        Some(api),
        &confirmer,
        false,
        None,
    );

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    let prompt = only_prompt(&confirmer);
    assert!(
        prompt.contains("Parameter: P_A=***\\u{202e}\\u{2028}"),
        "{prompt}"
    );
    assert!(!prompt.contains("secret-pw"), "{prompt}");
    for hidden in ['\u{202e}', '\u{2028}'] {
        assert!(!prompt.contains(hidden), "{hidden:?}: {prompt}");
    }
    assert_eq!(
        exit.stderr,
        "REJECTED: job submit declined at the prompt; nothing was sent"
    );
    assert_eq!(fake.counts, [0, 1, 1, 1]);
}

#[test]
fn job_submit_simulate_writes_the_plan_file() {
    let directory = tempfile::tempdir().unwrap();
    let plan = directory.path().join("plan.json");
    let plan_arg = plan.to_str().unwrap();
    let api = FakeApi::with_call(Ok(None), screen_result(&[("P_A", "P")]));
    let mut fake = Fake::new(
        Some(vec![
            client("C"),
            reply(SOURCE.to_owned()),
            trdir(Some("1")),
        ]),
        Some(api.clone()),
    );
    let exit = run_args(
        &[
            "job",
            "submit",
            "PROG",
            "ZTEST",
            "--param",
            "p_a=1",
            "--plan",
            plan_arg,
            "--simulate",
            "--conn",
            "WRITEPLAN_100",
        ],
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(
        exit.stdout,
        format!(
            "SIMULATED_OK job submit PROG ZTEST\nJOBNAME ZTEST\nHASH {SOURCE_HASH}\n\
             CLIENT 100 (not productive)\nplan -> {}",
            plan.display()
        )
    );
    assert_eq!(
        exit.stderr,
        "W: a submit leaves the job, its spool request and an XMI log entry in SAP\n\
         W: --param leaves a temporary variant in SAP"
    );
    assert_eq!(
        JobPlan::load(&plan).unwrap(),
        JobPlan {
            version: 1,
            conn: "WRITEPLAN_100".to_owned(),
            client: "100".to_owned(),
            backend: "rfc".to_owned(),
            name: "ZTEST".to_owned(),
            hash: SOURCE_HASH.to_owned(),
            jobname: "ZTEST".to_owned(),
            variant: None,
            params: vec![("P_A".to_owned(), "1".to_owned())],
        }
    );
    assert_eq!(fake.counts[3], 1);
    assert_eq!(api.0.borrow().sent.len(), 1);
    let session = fake.rfc_sessions[0].borrow();
    assert_eq!(session.closes, 1);
    assert_eq!(session.calls.len(), 3);
    assert_eq!(
        String::from_utf8(session.calls[0].body.clone()).unwrap(),
        "SELECT CCCATEGORY FROM T000 WHERE MANDT = '100'"
    );
    assert_eq!(session.calls[1].method, "GET");
    assert_eq!(
        session.calls[1].uri,
        "/sap/bc/adt/programs/programs/ztest/source/main?version=active"
    );
    assert_eq!(
        String::from_utf8(session.calls[2].body.clone()).unwrap(),
        "SELECT SUBC FROM TRDIR WHERE NAME = 'ZTEST'"
    );

    let mut fake = Fake::new(
        Some(vec![
            client("C"),
            reply(SOURCE.to_owned()),
            trdir(Some("1")),
        ]),
        None,
    );
    fake.close_failure = Some(TransportError::Protocol("gone".to_owned()));
    let exit = run_args(
        &[
            "job",
            "submit",
            "PROG",
            "ZTEST",
            "--simulate",
            "--conn",
            "DIRECT_100",
        ],
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(
        exit.stdout,
        format!(
            "SIMULATED_OK job submit PROG ZTEST\nJOBNAME ZTEST\nHASH {SOURCE_HASH}\n\
             CLIENT 100 (not productive)"
        )
    );
    assert!(!exit.stdout.contains("plan ->"));
    assert_eq!(
        exit.stderr,
        "W: a submit leaves the job, its spool request and an XMI log entry in SAP\n\
         W: session close failed: protocol error: gone"
    );
    assert_eq!(fake.counts[3], 0);
    assert_eq!(fake.rfc_sessions[0].borrow().closes, 1);

    let missing = directory.path().join("missing");
    let plan_path = missing.join("plan.json");
    let mut fake = Fake::new(
        Some(vec![
            client("C"),
            reply(SOURCE.to_owned()),
            trdir(Some("1")),
        ]),
        None,
    );
    let exit = run_args(
        &[
            "job",
            "submit",
            "PROG",
            "ZTEST",
            "--plan",
            plan_path.to_str().unwrap(),
            "--simulate",
            "--conn",
            "DEV_100",
        ],
        &mut fake,
    );

    assert_eq!(exit.code, 1);
    assert_eq!(exit.stdout, "");
    assert!(
        exit.stderr
            .starts_with("ERROR: plan file cannot be written"),
        "{}",
        exit.stderr
    );
    assert_eq!(fake.counts[3], 0);
    assert_eq!(fake.rfc_sessions[0].borrow().closes, 1);
}

#[test]
fn job_submit_simulate_reads_the_screen_only_with_params_and_a_refused_name_writes_no_plan() {
    let directory = tempfile::tempdir().unwrap();
    let close_note = "W: session close failed: protocol error: gone";
    let rejected = "REJECTED: parameter P_B is not on the selection screen of report ZTEST";

    let plan = directory.path().join("plan-1.json");
    let mut fake = Fake::new(
        Some(vec![
            client("C"),
            reply(SOURCE.to_owned()),
            trdir(Some("1")),
        ]),
        None,
    );
    let exit = run_args(
        &[
            "job",
            "submit",
            "PROG",
            "ZTEST",
            "--plan",
            plan.to_str().unwrap(),
            "--simulate",
            "--conn",
            "WRITEPLAN_100",
        ],
        &mut fake,
    );
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(
        exit.stderr,
        "W: a submit leaves the job, its spool request and an XMI log entry in SAP"
    );
    assert!(plan.exists());
    assert_eq!(fake.counts[3], 0);

    let api = FakeApi::with_call(Ok(None), screen_result(&[("P_A", "P")]));
    let plan = directory.path().join("plan-2.json");
    let mut fake = Fake::new(
        Some(vec![
            client("C"),
            reply(SOURCE.to_owned()),
            trdir(Some("1")),
        ]),
        Some(api.clone()),
    );
    let exit = run_args(
        &[
            "job",
            "submit",
            "PROG",
            "ZTEST",
            "--param",
            "p_b=1",
            "--plan",
            plan.to_str().unwrap(),
            "--simulate",
            "--conn",
            "WRITEPLAN_100",
        ],
        &mut fake,
    );
    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert_eq!(exit.stderr, rejected);
    assert_eq!(fake.counts[3], 1);
    assert_eq!(api.0.borrow().sent.len(), 1);
    assert!(!plan.exists());

    let api = FakeApi::with_call(Ok(None), screen_result(&[("P_A", "P")]));
    let plan = directory.path().join("plan-3.json");
    let mut fake = Fake::new(
        Some(vec![
            client("C"),
            reply(SOURCE.to_owned()),
            trdir(Some("1")),
        ]),
        Some(api.clone()),
    );
    fake.close_failure = Some(TransportError::Protocol("gone".to_owned()));
    let exit = run_args(
        &[
            "job",
            "submit",
            "PROG",
            "ZTEST",
            "--param",
            "p_b=1",
            "--plan",
            plan.to_str().unwrap(),
            "--simulate",
            "--conn",
            "WRITEPLAN_100",
        ],
        &mut fake,
    );
    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert_eq!(exit.stderr, format!("{rejected}\n{close_note}"));
    assert_eq!(fake.counts[3], 1);
    assert_eq!(api.0.borrow().sent.len(), 1);
    assert!(!plan.exists());

    let plan = directory.path().join("plan-4.json");
    let mut fake = Fake::new(
        Some(vec![
            client("C"),
            reply(SOURCE.to_owned()),
            trdir(Some("1")),
        ]),
        None,
    );
    fake.function_failure = Some(TransportError::PreSendConnectivity("no route".to_owned()));
    let exit = run_args(
        &[
            "job",
            "submit",
            "PROG",
            "ZTEST",
            "--param",
            "p_b=1",
            "--plan",
            plan.to_str().unwrap(),
            "--simulate",
            "--conn",
            "WRITEPLAN_100",
        ],
        &mut fake,
    );
    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        "ERROR: pre-send connectivity failure: no route"
    );
    assert_eq!(fake.counts[3], 1);
    assert!(!plan.exists());

    let plan = directory.path().join("plan-5.json");
    let mut fake = Fake::new(
        Some(vec![
            client("C"),
            reply(SOURCE.to_owned()),
            trdir(Some("I")),
        ]),
        None,
    );
    let exit = run_args(
        &[
            "job",
            "submit",
            "PROG",
            "ZTEST",
            "--param",
            "p_b=1",
            "--plan",
            plan.to_str().unwrap(),
            "--simulate",
            "--conn",
            "WRITEPLAN_100",
        ],
        &mut fake,
    );
    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        "REJECTED: report ZTEST is not an executable program (SUBC=I); only type 1 runs"
    );
    assert_eq!(fake.counts[3], 0);
    assert!(!plan.exists());
}

#[test]
fn a_productive_client_or_a_report_that_cannot_run_writes_no_plan() {
    let directory = tempfile::tempdir().unwrap();
    let plan = directory.path().join("plan.json");
    let plan_arg = plan.to_str().unwrap();
    let args = [
        "job",
        "submit",
        "PROG",
        "ZTEST",
        "--simulate",
        "--plan",
        plan_arg,
        "--conn",
        "DEV_100",
    ];
    let close_note = "W: session close failed: protocol error: gone";
    type Case = (
        Vec<Reply>,
        Option<TransportError>,
        Option<TransportError>,
        String,
    );
    let cases: Vec<Case> = vec![
        (
            vec![client("P")],
            None,
            Some(TransportError::Protocol("gone".to_owned())),
            format!(
                "REJECTED: client 100 is productive (T000 CCCATEGORY P); nothing was sent\n\
                 {close_note}"
            ),
        ),
        (
            vec![],
            Some(TransportError::PreSendConnectivity("no route".to_owned())),
            None,
            "ERROR: pre-send connectivity failure: no route".to_owned(),
        ),
        (
            vec![Ok(Response::text(500, ""))],
            None,
            None,
            "REJECTED: cannot read the client role of 100 from T000 (HTTP 500); nothing was sent"
                .to_owned(),
        ),
        (
            vec![client("C"), Ok(Response::text(404, ""))],
            None,
            None,
            "REJECTED: report ZTEST has no active version; activate it first".to_owned(),
        ),
        (
            vec![client("C"), Ok(Response::text(500, ""))],
            None,
            None,
            "REJECTED: the active source of report ZTEST cannot be read: HTTP 500".to_owned(),
        ),
        (
            vec![client("C"), reply(SOURCE.to_owned()), trdir(None)],
            None,
            None,
            "REJECTED: report ZTEST has no row in TRDIR".to_owned(),
        ),
        (
            vec![client("C"), reply(SOURCE.to_owned()), trdir(Some("I"))],
            None,
            None,
            "REJECTED: report ZTEST is not an executable program (SUBC=I); only type 1 runs"
                .to_owned(),
        ),
        (
            vec![
                client("C"),
                Err(TransportError::Protocol("bad reply".to_owned())),
            ],
            None,
            None,
            "ERROR: protocol error: bad reply".to_owned(),
        ),
    ];

    for (replies, open_failure, close_failure, stderr) in cases {
        let expects_session = open_failure.is_none();
        let mut fake = Fake::new(Some(replies), None);
        fake.open_failure = open_failure;
        fake.close_failure = close_failure;
        let exit = run_args(&args, &mut fake);

        assert_eq!(exit.code, 1, "{stderr}");
        assert_eq!(exit.stdout, "", "{stderr}");
        assert_eq!(exit.stderr, stderr, "{stderr}");
        assert!(!plan.exists(), "{stderr}");
        assert_eq!(fake.counts[3], 0, "{stderr}");
        assert_eq!(
            fake.rfc_sessions.len(),
            usize::from(expects_session),
            "{stderr}"
        );
        for session in &fake.rfc_sessions {
            assert_eq!(session.borrow().closes, 1, "{stderr}");
        }
    }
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
    plan_for(directory, "DIRECT_100", hash, args_sha256)
}

fn plan_for(
    directory: &tempfile::TempDir,
    conn: &str,
    hash: &str,
    args_sha256: Option<&str>,
) -> std::path::PathBuf {
    let path = directory.path().join("plan.json");
    CallPlan {
        version: 1,
        conn: conn.to_owned(),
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

fn only_prompt(confirmer: &FakeConfirmer) -> String {
    let prompts = confirmer.prompts();
    assert_eq!(prompts.len(), 1);
    prompts.into_iter().next().unwrap()
}

fn assert_declined(exit: &Exit) {
    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        "REJECTED: call declined at the prompt; nothing was sent"
    );
}

fn write_off_argument_call(
    name: &str,
    args: &str,
    function: TypedFunction,
    confirmer: &FakeConfirmer,
) -> (Exit, Fake, FakeApi) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("args.json");
    fs::write(&path, args).unwrap();
    let api = FakeApi::new(Ok(Some(function)));
    let mut fake = Fake::new(Some(simulate_replies()), Some(api.clone()));
    let args_path = path.to_str().unwrap();
    let command = [
        "call",
        "FUNC",
        name,
        "--args",
        args_path,
        "--conn",
        "WRITEOFF_100",
    ];
    let exit = run_args_with_confirmer(&command, &mut fake, confirmer);
    (exit, fake, api)
}

#[test]
fn write_off_without_a_terminal_stops_before_any_request() {
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("missing.json");
    let confirmer = FakeConfirmer::new(false, false);
    let mut fake = Fake::new(None, None);
    let missing = missing.to_str().unwrap();
    let command = [
        "call",
        "FUNC",
        "ZTEST",
        "--args",
        missing,
        "--conn",
        "WRITEOFF_100",
    ];
    let exit = run_args_with_confirmer(&command, &mut fake, &confirmer);
    assert_eq!((exit.code, exit.stdout.as_str()), (2, ""));
    assert_eq!(
        exit.stderr,
        "STOP: call on WRITEOFF_100 asks before it calls and needs a terminal (policy write: off)"
    );
    assert_eq!(fake.counts, [0, 0, 1, 0]);
    assert!(confirmer.prompts().is_empty());
    let mut fake = Fake::new(None, None);
    let exit = run_args_with_confirmer(&call_args("ZTEST", "OFF_100"), &mut fake, &confirmer);
    assert_eq!((exit.code, exit.stdout.as_str()), (2, ""));
    assert_eq!(exit.stderr, "STOP: run is off for OFF_100 (policy run)");
    assert_eq!(fake.counts, [0, 0, 0, 0]);
    assert!(confirmer.prompts().is_empty());
}

#[test]
fn write_off_asks_with_run_plan_and_direct_and_write_on_does_not() {
    let confirmer = FakeConfirmer::new(true, false);
    let mut fake = Fake::with_sessions(
        vec![simulate_replies()],
        vec![FakeApi::new(Ok(Some(output_only_function())))],
    );
    let exit = run_args_with_confirmer(&call_args("ZTEST", "WRITEOFF_100"), &mut fake, &confirmer);
    assert_declined(&exit);
    assert!(only_prompt(&confirmer).contains("Arguments: no arguments"));
    let directory = tempfile::tempdir().unwrap();
    let plan = plan_for(&directory, "WRITEPLAN_100", SOURCE_HASH, None);
    let plan_arg = plan.to_str().unwrap();
    let confirmer = FakeConfirmer::new(true, false);
    let mut fake = Fake::with_sessions(
        vec![simulate_replies()],
        vec![FakeApi::new(Ok(Some(output_only_function())))],
    );
    let command = [
        "call",
        "FUNC",
        "ZTEST",
        "--plan",
        plan_arg,
        "--conn",
        "WRITEPLAN_100",
    ];
    let exit = run_args_with_confirmer(&command, &mut fake, &confirmer);
    assert_declined(&exit);
    let api = FakeApi::with_call(Ok(Some(output_only_function())), seven());
    let mut fake = Fake::new(Some(simulate_replies()), Some(api.clone()));
    let confirmer = FakeConfirmer::new(true, false);
    let exit = run_args_with_confirmer(&call_args("ZTEST", "DIRECT_100"), &mut fake, &confirmer);
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stdout, r#"{"EXPORTING":{"EV_COUNT":"7"}}"#);
    assert!(confirmer.prompts().is_empty());
    let no_terminal = FakeConfirmer::new(false, false);
    let api = FakeApi::new(Ok(Some(example_function())));
    let mut fake = Fake::new(Some(ok_replies()), Some(api));
    let exit = run_args_with_confirmer(
        &describe_args("ZTEST", "WRITEOFF_100"),
        &mut fake,
        &no_terminal,
    );
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    let plan = plan_for(&directory, "WRITEOFF_100", SOURCE_HASH, None);
    let api = FakeApi::new(Ok(Some(output_only_function())));
    let mut fake = Fake::new(Some(simulate_replies()), Some(api));
    let exit = run_args_with_confirmer(
        &simulate_command("ZTEST", "WRITEOFF_100", None, Some(plan.to_str().unwrap())),
        &mut fake,
        &no_terminal,
    );
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert!(no_terminal.prompts().is_empty());
}

#[test]
fn the_prompt_shows_the_system_the_user_the_module_and_every_argument() {
    let long = "A".repeat(240);
    let args = format!("{{\n  \"IMPORTING\": {{\n    \"IV_TEXT\": \"{long}\"\n  }}\n}}");
    let function = TypedFunction {
        name: "ZTEST".to_owned(),
        parameters: vec![parameter(
            "IV_TEXT",
            Direction::Import,
            AbapType::Char,
            300,
            false,
        )],
    };
    let confirmer = FakeConfirmer::new(true, false);
    let (exit, _, _) = write_off_argument_call("ztest", &args, function, &confirmer);
    assert_eq!(exit.code, 1, "{}", exit.stderr);
    let prompt = only_prompt(&confirmer);
    assert_eq!(
        prompt,
        format!(
            "Connection: WRITEOFF_100\nSAP system: WRITEOFF client 100\nBackend: rfc\n\
             Logon user: user\nModule: ZTEST\nSource hash: {SOURCE_HASH}\nArguments:\n{args}\n\
             the module can change the system, also with write: off\nCall? [y/N] "
        )
    );
}

#[test]
fn the_prompt_holds_no_secret_and_shows_hidden_characters_as_escapes() {
    let args = "{\r\n  \"IMPORTING\": {\r\n    \"IV_TEXT\": \
                \"secret-pw\u{202e}A\u{2028}B\u{2029}C\u{200b}D\"\r\n  }\r\n}";
    let function = TypedFunction {
        name: "ZTEST".to_owned(),
        parameters: vec![parameter(
            "IV_TEXT",
            Direction::Import,
            AbapType::String,
            0,
            false,
        )],
    };
    let confirmer = FakeConfirmer::new(true, false);
    let (exit, _, _) = write_off_argument_call("ZTEST", args, function, &confirmer);
    assert_eq!(exit.code, 1, "{}", exit.stderr);
    let prompt = only_prompt(&confirmer);
    assert!(!prompt.contains("secret-pw"), "{prompt}");
    assert!(prompt.contains("***"), "{prompt}");
    for escaped in ["\\u{202e}", "\\u{2028}", "\\u{2029}", "\\u{200b}", "\\u{d}"] {
        assert!(prompt.contains(escaped), "{escaped}: {prompt}");
    }
    for hidden in ['\u{202e}', '\u{2028}', '\u{2029}', '\u{200b}'] {
        assert!(!prompt.contains(hidden), "{hidden:?}: {prompt}");
    }
}

#[test]
fn a_no_calls_nothing() {
    let confirmer = FakeConfirmer::new(true, false);
    let (exit, fake, api) =
        write_off_argument_call("ZTEST", ARGUMENTS, example_function(), &confirmer);
    assert_declined(&exit);
    assert_eq!(fake.rfc_sessions[0].borrow().closes, 1);
    let state = api.0.borrow();
    assert_eq!(state.calls, 0);
}

#[test]
fn a_yes_reads_the_facts_again_and_calls_once() {
    let directory = tempfile::tempdir().unwrap();
    let args_path = directory.path().join("args.json");
    fs::write(&args_path, ARGUMENTS).unwrap();
    let pre_api = FakeApi::new(Ok(Some(example_function())));
    let post_api = FakeApi::with_call(Ok(Some(example_function())), seven());
    let mut fake = Fake::with_sessions(
        vec![simulate_replies(), simulate_replies()],
        vec![pre_api.clone(), post_api.clone()],
    );
    let confirmer = FakeConfirmer::new(true, true);
    let args_arg = args_path.to_str().unwrap();
    let command = [
        "call",
        "FUNC",
        "ztest",
        "--args",
        args_arg,
        "--conn",
        "WRITEOFF_100",
    ];
    let exit = run_args_with_confirmer(&command, &mut fake, &confirmer);
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stdout, r#"{"EXPORTING":{"EV_COUNT":"7"}}"#);
    assert_eq!(
        exit.stderr,
        "W: call is not a dry run: what the module writes stays written"
    );
    assert_eq!(fake.counts, [0, 2, 1, 2]);
    for session in &fake.rfc_sessions {
        assert_eq!(session.borrow().closes, 1);
    }
    let state = post_api.0.borrow();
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
fn a_change_after_the_yes_stops_without_a_call() {
    let mut changed = simulate_replies();
    changed[3] = reply("FUNCTION ztest.\n* changed\nENDFUNCTION.\n".to_owned());
    let api = FakeApi::new(Ok(Some(output_only_function())));
    let mut fake = Fake::with_sessions(vec![simulate_replies(), changed], vec![api.clone()]);
    let confirmer = FakeConfirmer::new(true, true);
    let exit = run_args_with_confirmer(&call_args("ZTEST", "WRITEOFF_100"), &mut fake, &confirmer);
    assert_eq!((exit.code, exit.stdout.as_str()), (2, ""));
    assert_eq!(
        exit.stderr,
        "STOP: plan changed since simulate (source hash); simulate again"
    );
    assert_eq!(fake.counts, [0, 2, 1, 1]);
    for session in &fake.rfc_sessions {
        assert_eq!(session.borrow().closes, 1);
    }
    let state = api.0.borrow();
    assert_eq!(state.calls, 0);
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

fn table_rows(count: usize) -> CallReply {
    CallReply::Result(TypedResult {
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
    })
}

fn seven() -> CallReply {
    CallReply::Result(TypedResult {
        outputs: vec![("EV_COUNT".to_owned(), TypedValue::Text("7".to_owned()))],
    })
}

#[test]
fn more_rows_than_the_default_are_cut_with_a_warning() {
    let api = FakeApi::with_call(Ok(Some(table_function())), table_rows(101));
    let mut fake = Fake::new(Some(simulate_replies()), Some(api));
    let exit = run_args(&call_args("ZTEST", "DIRECT_100"), &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    let value: serde_json::Value = serde_json::from_str(&exit.stdout).unwrap();
    assert_eq!(value["TABLES"]["ET_ROWS"].as_array().unwrap().len(), 100);
    assert!(
        exit.stderr
            .contains("W: table ET_ROWS: 1 rows left out by the row limit"),
        "{}",
        exit.stderr
    );

    let api = FakeApi::with_call(Ok(Some(table_function())), table_rows(5));
    let mut fake = Fake::new(Some(simulate_replies()), Some(api));
    let exit = run_args(
        &[
            "call",
            "FUNC",
            "ZTEST",
            "--rows",
            "2",
            "--conn",
            "DIRECT_100",
        ],
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    let value: serde_json::Value = serde_json::from_str(&exit.stdout).unwrap();
    assert_eq!(value["TABLES"]["ET_ROWS"].as_array().unwrap().len(), 2);
    assert!(
        exit.stderr
            .contains("W: table ET_ROWS: 3 rows left out by the row limit"),
        "{}",
        exit.stderr
    );
}

#[test]
fn a_result_with_a_secret_or_over_the_byte_limit_prints_nothing_of_it() {
    let secret = "secret-pw";
    let api = FakeApi::with_call(
        Ok(Some(output_only_function())),
        CallReply::Result(TypedResult {
            outputs: vec![("EV_COUNT".to_owned(), TypedValue::Text(secret.to_owned()))],
        }),
    );
    let mut fake = Fake::new(Some(simulate_replies()), Some(api));
    let exit = run_args(&call_args("ZTEST", "DIRECT_100"), &mut fake);

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        format!("{SECRET_REJECTED}; the module has run")
    );
    assert!(!exit.stderr.contains(secret), "{}", exit.stderr);

    let raw_secret = "sec\"ret-pw";
    let function = output_only_function();
    let result = TypedResult {
        outputs: vec![(
            "EV_COUNT".to_owned(),
            TypedValue::Text(raw_secret.to_owned()),
        )],
    };
    let escaped = call_result(&function, &result, 100, MAX_OUTPUT_BYTES).unwrap();
    assert!(!escaped.json.contains(raw_secret), "{}", escaped.json);
    let api = FakeApi::with_call(Ok(Some(function)), CallReply::Result(result));
    let mut fake = Fake::new(Some(simulate_replies()), Some(api));
    let exit = run_args_with_password(&call_args("ZTEST", "DIRECT_100"), &mut fake, raw_secret);

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        format!("{SECRET_REJECTED}; the module has run")
    );
    assert!(!exit.stderr.contains(raw_secret), "{}", exit.stderr);

    let function = table_function();
    let result = TypedResult {
        outputs: vec![
            (
                "EV_COUNT".to_owned(),
                TypedValue::Text("a".repeat(MAX_OUTPUT_BYTES + 1)),
            ),
            (
                "ET_ROWS".to_owned(),
                TypedValue::Table(vec![vec![(
                    "LINE".to_owned(),
                    TypedValue::Text("R0".to_owned()),
                )]]),
            ),
        ],
    };
    let cut = call_result(&function, &result, 100, MAX_OUTPUT_BYTES).unwrap();
    assert_eq!(
        cut.warnings.join("|"),
        "W: table ET_ROWS: 1 rows left out by the byte limit"
    );
    assert!(cut.json.len() > MAX_OUTPUT_BYTES);
    let api = FakeApi::with_call(Ok(Some(function)), CallReply::Result(result));
    let mut fake = Fake::new(Some(simulate_replies()), Some(api));
    let exit = run_args(&call_args("ZTEST", "DIRECT_100"), &mut fake);

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        format!(
            "ERROR: the result is {} bytes, over the limit of {MAX_OUTPUT_BYTES} bytes; the \
             module has run",
            cut.json.len()
        )
    );
}

#[test]
fn the_tls_warning_of_a_call_goes_to_stderr_and_stdout_is_only_the_json() {
    let warning = "WARNING: connection INSECURE_100 uses insecure TLS or HTTP.";
    let api = FakeApi::with_call(Ok(Some(output_only_function())), seven());
    let mut fake = Fake::new(Some(simulate_replies()), Some(api));
    let exit = run_args(&call_args("ZTEST", "INSECURE_100"), &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stdout, r#"{"EXPORTING":{"EV_COUNT":"7"}}"#);
    assert_eq!(
        exit.stderr,
        format!("{warning}\nW: call is not a dry run: what the module writes stays written")
    );

    let api = FakeApi::new(Ok(Some(example_function())));
    let mut fake = Fake::new(Some(ok_replies()), Some(api));
    let exit = run_args(&describe_args("ZTEST", "INSECURE_100"), &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stdout, format!("{warning}\n{DESCRIPTION}"));
    assert_eq!(exit.stderr, "");

    let directory = tempfile::tempdir().unwrap();
    let plan_path = directory.path().join("plan.json");
    let api = FakeApi::new(Ok(Some(output_only_function())));
    let mut fake = Fake::new(Some(simulate_replies()), Some(api));
    let command = simulate_command(
        "ZTEST",
        "INSECURE_100",
        None,
        Some(plan_path.to_str().unwrap()),
    );
    let exit = run_args(&command, &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(
        exit.stdout,
        format!(
            "{warning}\nSIMULATED_OK call FUNC ZTEST\nHASH {SOURCE_HASH}\nCLIENT 100 (not \
             productive)\nplan -> {}",
            plan_path.display()
        )
    );
    assert_eq!(exit.stderr, "");
}

#[test]
fn a_ctrl_c_during_the_call_waits_for_the_reply_and_exits_130() {
    let api = FakeApi::with_call(Ok(Some(output_only_function())), seven()).with_interrupts(1);
    let mut fake = Fake::new(Some(simulate_replies()), Some(api.clone()));
    let exit = run_args(&call_args("ZTEST", "DIRECT_100"), &mut fake);

    assert_eq!(exit.code, 130, "{}", exit.stderr);
    assert_eq!(exit.stdout, r#"{"EXPORTING":{"EV_COUNT":"7"}}"#);
    assert_eq!(
        exit.stderr,
        "W: call is not a dry run: what the module writes stays written\n\
         I: interrupted; the call had finished before the reply was read"
    );
    assert_eq!(
        api.0.borrow().seen_interrupts,
        [InterruptAction::Waiting(WAIT_TEXT)]
    );
    assert_eq!(api.0.borrow().calls, 1);

    let api = FakeApi::with_call(Ok(Some(output_only_function())), seven()).with_interrupts(2);
    let mut fake = Fake::new(Some(simulate_replies()), Some(api.clone()));
    let exit = run_args(&call_args("ZTEST", "DIRECT_100"), &mut fake);

    assert_eq!(
        api.0.borrow().seen_interrupts.last(),
        Some(&InterruptAction::ExitNow)
    );
    assert_eq!(exit.code, 130);
}

#[test]
fn a_secret_in_a_cut_row_is_refused() {
    let secret = "secret-pw";
    let rows = || {
        vec![
            vec![("LINE".to_owned(), TypedValue::Text("R0".to_owned()))],
            vec![("LINE".to_owned(), TypedValue::Text(secret.to_owned()))],
        ]
    };
    let result = TypedResult {
        outputs: vec![
            ("EV_COUNT".to_owned(), TypedValue::Text("7".to_owned())),
            ("ET_ROWS".to_owned(), TypedValue::Table(rows())),
        ],
    };
    let api = FakeApi::with_call(Ok(Some(table_function())), CallReply::Result(result));
    let mut fake = Fake::new(Some(simulate_replies()), Some(api));
    let exit = run_args(
        &[
            "call",
            "FUNC",
            "ZTEST",
            "--rows",
            "1",
            "--conn",
            "DIRECT_100",
        ],
        &mut fake,
    );

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        format!("{SECRET_REJECTED}; the module has run")
    );
    assert!(!exit.stderr.contains(secret), "{}", exit.stderr);

    let result = TypedResult {
        outputs: vec![
            (
                "EV_COUNT".to_owned(),
                TypedValue::Text("a".repeat(MAX_OUTPUT_BYTES + 1)),
            ),
            ("ET_ROWS".to_owned(), TypedValue::Table(rows())),
        ],
    };
    let api = FakeApi::with_call(Ok(Some(table_function())), CallReply::Result(result));
    let mut fake = Fake::new(Some(simulate_replies()), Some(api));
    let exit = run_args(&call_args("ZTEST", "DIRECT_100"), &mut fake);

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        format!("{SECRET_REJECTED}; the module has run")
    );
}

#[test]
fn an_interrupted_call_keeps_its_error_exit_and_adds_the_interrupted_line() {
    let api = FakeApi::with_call(
        Ok(Some(output_only_function())),
        CallReply::Error(TransportError::Protocol("boom".to_owned())),
    )
    .with_interrupts(1);
    let mut fake = Fake::new(Some(simulate_replies()), Some(api));
    let exit = run_args(&call_args("ZTEST", "DIRECT_100"), &mut fake);

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        format!("ERROR: protocol error: boom\n{INTERRUPTED}")
    );

    let api = FakeApi::with_call(
        Ok(Some(output_only_function())),
        CallReply::Result(TypedResult {
            outputs: vec![(
                "EV_COUNT".to_owned(),
                TypedValue::Text("secret-pw".to_owned()),
            )],
        }),
    )
    .with_interrupts(1);
    let mut fake = Fake::new(Some(simulate_replies()), Some(api));
    let exit = run_args(&call_args("ZTEST", "DIRECT_100"), &mut fake);

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        format!("{SECRET_REJECTED}; the module has run\n{INTERRUPTED}")
    );

    let function = table_function();
    let result = TypedResult {
        outputs: vec![
            (
                "EV_COUNT".to_owned(),
                TypedValue::Text("a".repeat(MAX_OUTPUT_BYTES + 1)),
            ),
            (
                "ET_ROWS".to_owned(),
                TypedValue::Table(vec![vec![(
                    "LINE".to_owned(),
                    TypedValue::Text("R0".to_owned()),
                )]]),
            ),
        ],
    };
    let cut = call_result(&function, &result, 100, MAX_OUTPUT_BYTES).unwrap();
    let api = FakeApi::with_call(Ok(Some(function)), CallReply::Result(result)).with_interrupts(1);
    let mut fake = Fake::new(Some(simulate_replies()), Some(api));
    let exit = run_args(&call_args("ZTEST", "DIRECT_100"), &mut fake);

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        format!(
            "ERROR: the result is {} bytes, over the limit of {MAX_OUTPUT_BYTES} bytes; the \
             module has run\n{INTERRUPTED}",
            cut.json.len()
        )
    );

    let api = FakeApi::with_call(
        Ok(Some(output_only_function())),
        CallReply::Error(TransportError::PostSendUncertain("lost".to_owned())),
    )
    .with_interrupts(1);
    let mut fake = Fake::new(Some(simulate_replies()), Some(api));
    let exit = run_args(&call_args("ZTEST", "DIRECT_100"), &mut fake);

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        "RUN_UNKNOWN: the reply was lost; the code may have run\nW: post-send outcome uncertain: \
         lost"
    );
}
