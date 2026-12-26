//! `call FUNC <NAME> --describe`: the CLI command, the SADT checks and the typed description.

mod common;

use abapreach::config::Connection;
use abapreach::operation::deploy::CancelFlag;
use abapreach::transport::rfc::{
    AbapType, Direction, FunctionApi, FunctionCall, FunctionInfo, FunctionResult, TypedCall,
    TypedFunction, TypedParameter, TypedResult,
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
    r#""policies":{"write":"off","run":"direct"}}]}"#,
);
const DESCRIPTION: &str =
    "IMPORTING IV_TEXT CHAR 5 characters required\nEXPORTING EV_COUNT INT4 4 bytes";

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

struct ApiState {
    reply: Result<Option<TypedFunction>, TransportError>,
    described: Vec<String>,
    calls: usize,
}

#[derive(Clone)]
struct FakeApi(Rc<RefCell<ApiState>>);

impl FakeApi {
    fn new(reply: Result<Option<TypedFunction>, TransportError>) -> Self {
        Self(Rc::new(RefCell::new(ApiState {
            reply,
            described: Vec::new(),
            calls: 0,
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

    fn call_function_typed(&mut self, _: &TypedCall) -> Result<TypedResult, TransportError> {
        self.0.borrow_mut().calls += 1;
        panic!("describe never calls a module")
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
    for prefix in ["DEV", "NORFC", "OFF", "WRITEOFF"] {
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
