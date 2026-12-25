//! `status <KIND> <NAME>`: the CLI command, the object read, the lock read and the report exits.

mod common;

use abapreach::config::Connection;
use abapreach::operation::deploy::CancelFlag;
use abapreach::operation::locks::ENQUEUE_READ;
use abapreach::operation::sql::FREESTYLE_URI;
use abapreach::operation::status::NONE_SEEN;
use abapreach::transport::rfc::{
    FunctionApi, FunctionCall, FunctionInfo, FunctionResult, TypedCall, TypedResult, TypedValue,
};
use abapreach::transport::{Request, Response, SadtTransport, TransportError};
use abapreach::{Exit, Factories, Opened, RfcLibraryIdentity, RfcLibraryInfo, run};
use common::{ScriptedTransport, preview};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::rc::Rc;

type Reply = Result<Response, TransportError>;
type Rows = Vec<Vec<(String, TypedValue)>>;

const IC: &str = "OBJECT OBJ_NAME UNAME";
const RC: &str = "PROGNAME R3STATE UNAM UDAT UTIME";
const TC: &str = "FUNCNAME PNAME INCLUDE";
const DC: &str = "AS4LOCAL AS4USER AS4DATE AS4TIME";
const ADT: &str = "status PROG ZPROG --backend adt --conn DEV_100";
const DEFAULT: &str = "status PROG ZPROG --conn DEV_100";
const NORFC: &str = "status PROG ZPROG --backend adt --conn NORFC_100";
const CONFIG: &str = concat!(
    r#"{"servers":[{"systemId":"DEV","host":"example.com","port":443,"clients":["100"],"#,
    r#""rfc":{"ashost":"example.com","sysnr":"00"}},"#,
    r#"{"systemId":"NORFC","host":"example.com","port":443,"clients":["100"]}]}"#,
);
const PROG_OBJECT: &str = "\
INACTIVE: listed in SAP's list of inactive objects (DWINACTIV)
INACTIVE REPS ZPROG user=USER
LAST CHANGE active: 2026-01-02 12:00:00 by ACTIVE
LAST CHANGE inactive: 2025-01-01 09:00:00 by OLD";

fn with_object(lock: &str) -> String {
    format!("{lock}\n{PROG_OBJECT}")
}

/// One table read: its dictionary check and its data preview.
fn read(table: &str, columns: &str, data: &[&str]) -> Vec<Reply> {
    let names: Vec<&str> = columns.split(' ').collect();
    let cells: Vec<Vec<Option<&str>>> = names
        .iter()
        .enumerate()
        .map(|(at, _)| data.iter().map(|row| row.split('|').nth(at)).collect())
        .collect();
    let named: Vec<(&str, &[Option<&str>])> = names
        .iter()
        .zip(&cells)
        .map(|(name, values)| (*name, values.as_slice()))
        .collect();
    let check = preview(&[
        ("TABNAME", &[Some(table)]),
        ("TABCLASS", &[Some("TRANSP")]),
        ("VIEWCLASS", &[None]),
    ]);
    [check, preview(&named)]
        .into_iter()
        .map(|body| Ok(Response::text(200, body)))
        .collect()
}

fn prog_replies() -> Vec<Reply> {
    let mut replies = read("DWINACTIV", IC, &["REPS|ZPROG|USER"]);
    replies.extend(read(
        "REPOSRC",
        RC,
        &[
            "ZPROG|A|ACTIVE|20260102|120000",
            "ZPROG|I|OLD|20250101|090000",
        ],
    ));
    replies
}

struct ApiState {
    reply: Result<Rows, TransportError>,
    calls: Vec<TypedCall>,
}

#[derive(Clone)]
struct FakeApi(Rc<RefCell<ApiState>>);

impl FakeApi {
    fn new(reply: Result<Rows, TransportError>) -> Self {
        Self(Rc::new(RefCell::new(ApiState {
            reply,
            calls: Vec::new(),
        })))
    }
}

impl FunctionApi for FakeApi {
    fn describe_function(&mut self, _: &str) -> Result<Option<FunctionInfo>, TransportError> {
        panic!("the locks operation only calls the typed function")
    }

    fn call_function(&mut self, _: &FunctionCall) -> Result<FunctionResult, TransportError> {
        panic!("the locks operation only calls the typed function")
    }

    fn call_function_typed(&mut self, call: &TypedCall) -> Result<TypedResult, TransportError> {
        let mut state = self.0.borrow_mut();
        state.calls.push(call.clone());
        let rows = state.reply.clone()?;
        Ok(TypedResult {
            outputs: vec![("ENQ".to_owned(), TypedValue::Table(rows))],
        })
    }
}

/// One `ENQUEUE_READ` row of `ZPROG` held by `user` in `client`.
fn holder(user: &str, client: &str) -> Vec<(String, TypedValue)> {
    let text = |name: &str, value: &str| (name.to_owned(), TypedValue::Text(value.to_owned()));
    vec![
        text("GNAME", "ZPROG"),
        text("GARG", "ZPROG"),
        text("GMODE", "E"),
        text("GTCODE", "SE38"),
        text("GTDATE", "20261225"),
        text("GTTIME", "123456"),
        text("GUNAME", user),
        text("GCLIENT", client),
    ]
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
    adt_replies: Result<Vec<Reply>, TransportError>,
    rfc_replies: Option<Result<Vec<Reply>, TransportError>>,
    library: Result<RfcLibraryInfo, String>,
    logon: Option<Result<FakeApi, TransportError>>,
    counts: [usize; 4],
    adt_sessions: Vec<Rc<RefCell<ScriptedTransport>>>,
}

impl Fake {
    fn new(adt: Vec<Reply>, api: Option<FakeApi>) -> Self {
        let identity = RfcLibraryIdentity {
            path: "/opt/sap/nwrfcsdk/lib/libsapnwrfc.so".to_owned(),
            version: "7.6.2".to_owned(),
            architecture: "x86-64".to_owned(),
            family: "NW RFC SDK".to_owned(),
            source: "discovered".to_owned(),
            chars: "UTF-16".to_owned(),
        };
        Self {
            adt_replies: Ok(adt),
            rfc_replies: None,
            library: Ok(RfcLibraryInfo {
                identity,
                notes: Vec::new(),
            }),
            logon: api.map(Ok),
            counts: [0; 4],
            adt_sessions: Vec::new(),
        }
    }
}

impl Factories for Fake {
    fn adt(&mut self, _: &Connection) -> Opened {
        self.counts[0] += 1;
        let script = Rc::new(RefCell::new(ScriptedTransport::replies(
            self.adt_replies.clone()?,
        )));
        self.adt_sessions.push(Rc::clone(&script));
        Ok(Box::new(Shared(script)))
    }

    fn rfc(&mut self, _: &Connection) -> Opened {
        self.counts[1] += 1;
        let replies = self.rfc_replies.clone().expect("unexpected RFC open")?;
        Ok(Box::new(Shared(Rc::new(RefCell::new(
            ScriptedTransport::replies(replies),
        )))))
    }

    fn rfc_library(&mut self, _: &Connection) -> Result<RfcLibraryInfo, String> {
        self.counts[2] += 1;
        self.library.clone()
    }

    fn rfc_ping(&mut self, _: &Connection) -> Result<(), TransportError> {
        panic!("status makes no RfcPing")
    }

    fn function_api(&mut self, _: &Connection) -> Result<Box<dyn FunctionApi>, TransportError> {
        self.counts[3] += 1;
        match &self.logon {
            Some(Ok(api)) => Ok(Box::new(api.clone())),
            Some(Err(error)) => Err(error.clone()),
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
    let env = BTreeMap::from([
        ("ABAP_CONNECTIONS".to_owned(), path.display().to_string()),
        ("DEV_100_USER".to_owned(), "user".to_owned()),
        ("DEV_100_PASS".to_owned(), "secret-pw".to_owned()),
        ("NORFC_100_USER".to_owned(), "user".to_owned()),
        ("NORFC_100_PASS".to_owned(), "secret-pw".to_owned()),
    ]);
    let mut all = vec!["abapreach"];
    all.extend_from_slice(args);
    run(all.into_iter().map(str::to_owned).collect(), env, fake)
}

fn go(line: &str, fake: &mut Fake) -> Exit {
    run_args(&line.split(' ').collect::<Vec<_>>(), fake)
}

fn assert_lock_unknown(lock: &str, args: &str, fake: &mut Fake) {
    let exit = go(args, fake);
    assert_eq!(exit.code, 1);
    assert_eq!(exit.stdout, with_object(lock));
    assert_eq!(exit.stderr, "");
}

#[test]
fn status_command_prints_each_holder_with_user_and_client_before_the_object_lines() {
    let api = FakeApi::new(Ok(vec![holder("AL\tICE", "100"), holder("BOB", "200")]));
    let mut fake = Fake::new(prog_replies(), Some(api.clone()));
    let exit = go(ADT, &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    let locks = "\
LOCK: ZPROG ZPROG mode E transaction SE38 since 2026-12-25 12:34:56 user AL?ICE client 100
LOCK: ZPROG ZPROG mode E transaction SE38 since 2026-12-25 12:34:56 user BOB client 200";
    assert_eq!(exit.stdout, with_object(locks));
    assert_eq!(exit.stderr, "");
    assert_eq!(fake.counts, [1, 0, 1, 1]);
    assert_eq!(fake.adt_sessions[0].borrow().closes, 1);
    let calls = api.0.borrow().calls.clone();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].function, ENQUEUE_READ);
}

#[test]
fn status_command_without_an_entry_says_none_seen_and_never_none() {
    let mut wrong = holder("ALICE", "100");
    wrong[1].1 = TypedValue::Text("OTHER_OBJECT".to_owned());
    let api = FakeApi::new(Ok(vec![wrong]));
    let mut fake = Fake::new(prog_replies(), Some(api));
    let exit = go(ADT, &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stdout, with_object(NONE_SEEN));
    let plain_none = |line: &str| line == "LOCK: none" || line == "none";
    assert!(!exit.stdout.lines().any(plain_none));
    assert_eq!(exit.stderr, "");
}

#[test]
fn status_command_prints_lock_unknown_and_the_object_lines_when_rfc_cannot_read() {
    let mut fake = Fake::new(prog_replies(), None);
    assert_lock_unknown(
        "LOCK: UNKNOWN: connection NORFC_100 has no RFC connection",
        NORFC,
        &mut fake,
    );
    assert_eq!(fake.counts, [1, 0, 0, 0]);

    let api = FakeApi::new(Ok(Vec::new()));
    let mut fake = Fake::new(prog_replies(), Some(api));
    fake.library = Err("libsapnwrfc.so not found".to_owned());
    assert_lock_unknown(
        "LOCK: UNKNOWN: the SAP RFC library is not available: libsapnwrfc.so not found",
        ADT,
        &mut fake,
    );
    assert_eq!(fake.counts, [1, 0, 1, 0]);

    let error = TransportError::Authorization("bad password".to_owned());
    let api = FakeApi::new(Err(error.clone()));
    let mut fake = Fake::new(prog_replies(), Some(api.clone()));
    assert_lock_unknown(&format!("LOCK: UNKNOWN: {error}"), ADT, &mut fake);
    assert_eq!(fake.counts, [1, 0, 1, 1]);
    assert_eq!(api.0.borrow().calls.len(), 1);
}

#[test]
fn status_command_never_logs_on_again_after_a_refused_logon() {
    let refused = TransportError::Authorization("logon refused".to_owned());
    let mut fake = Fake::new(vec![Err(refused)], None);
    let exit = go(ADT, &mut fake);
    assert_eq!((exit.code, exit.stdout.as_str()), (1, ""));
    assert!(exit.stderr.contains("logon refused"), "{}", exit.stderr);
    assert_eq!(fake.counts, [1, 0, 0, 0]);

    let error = TransportError::Authorization("lock logon refused".to_owned());
    let mut fake = Fake::new(prog_replies(), None);
    fake.logon = Some(Err(error.clone()));
    assert_lock_unknown(&format!("LOCK: UNKNOWN: {error}"), ADT, &mut fake);
    assert_eq!(fake.counts, [1, 0, 1, 1]);
}

#[test]
fn status_command_falls_back_to_rfc_only_when_no_backend_is_pinned() {
    let unreachable = || TransportError::PreSendConnectivity("no route".to_owned());

    let mut fake = Fake::new(Vec::new(), None);
    fake.adt_replies = Err(unreachable());
    let exit = go(ADT, &mut fake);
    assert_eq!((exit.code, exit.stdout.as_str()), (1, ""));
    assert!(exit.stderr.contains("pins the backend"), "{}", exit.stderr);
    assert_eq!(fake.counts, [1, 0, 0, 0]);

    let api = FakeApi::new(Ok(Vec::new()));
    let mut fake = Fake::new(Vec::new(), Some(api));
    fake.adt_replies = Err(unreachable());
    fake.rfc_replies = Some(Ok(prog_replies()));
    let exit = go(DEFAULT, &mut fake);
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stdout, with_object(NONE_SEEN));
    assert!(
        exit.stderr.contains("falling back to RFC SADT"),
        "{}",
        exit.stderr
    );
    assert_eq!(fake.counts, [1, 1, 1, 1]);
}

#[test]
fn status_command_rejects_a_bad_or_empty_name_before_any_lock_read() {
    for name in ["Z BAD", ""] {
        let mut fake = Fake::new(Vec::new(), None);
        let exit = run_args(&["status", "PROG", name, "--conn", "DEV_100"], &mut fake);
        assert_eq!((exit.code, exit.stdout.as_str()), (1, ""), "{name:?}");
        assert!(
            exit.stderr.starts_with("REJECTED: invalid PROG name "),
            "{name:?}: {}",
            exit.stderr
        );
        assert_eq!(fake.counts, [1, 0, 0, 0], "{name:?}");
        assert!(fake.adt_sessions[0].borrow().calls.is_empty(), "{name:?}");
    }

    let mut fake = Fake::new(Vec::new(), None);
    let exit = go("status BOGUS ZPROG --conn DEV_100", &mut fake);
    assert_eq!((exit.code, exit.stdout.as_str()), (2, ""));
    let stop = exit.stderr;
    assert!(
        stop.starts_with("STOP: error: invalid value 'BOGUS' for '<KIND>'"),
        "{stop}"
    );
    assert_eq!(fake.counts, [0, 0, 0, 0]);
}

#[test]
fn status_command_maps_the_kind_token_to_its_tables() {
    for (kind, name, table, column) in [
        ("FUNC", "Z_FUNC", "TFDIR", "FUNCNAME = 'Z_FUNC'"),
        ("DOMA", "ZDOM", "DD01L", "DOMNAME = 'ZDOM'"),
        ("TTYP", "ZTYP", "DD40L", "TYPENAME = 'ZTYP'"),
    ] {
        let mut replies = match kind {
            "FUNC" => read("TFDIR", TC, &[]),
            "DOMA" => read("DD01L", DC, &["A|ACTIVE|20260101|100000"]),
            _ => read("DD40L", DC, &["A|ACTIVE|20260101|100000"]),
        };
        if kind != "FUNC" {
            let mut all = read("DWINACTIV", IC, &[]);
            all.extend(replies);
            replies = all;
        }
        let api = FakeApi::new(Ok(Vec::new()));
        let mut fake = Fake::new(replies, Some(api));
        let line = format!("status {kind} {name} --backend adt --conn DEV_100");
        let exit = go(&line, &mut fake);
        assert_eq!(exit.code, 0, "{kind}: {}", exit.stderr);
        let bodies: Vec<String> = fake.adt_sessions[0]
            .borrow()
            .calls
            .iter()
            .filter(|call| call.uri.starts_with(FREESTYLE_URI))
            .map(|call| String::from_utf8(call.body.clone()).unwrap())
            .collect();
        let needle = format!("FROM {table} WHERE {column}");
        assert!(
            bodies.iter().any(|body| body.contains(&needle)),
            "{kind}: {bodies:?}"
        );
    }
}
