//! `delete TR:<TRKORR> --simulate`: guards, output, plan and the command-line rules.
mod common;
use abapreach::cli::DeleteTarget;
use abapreach::config::Connection;
use abapreach::operation::delete::Plan;
use abapreach::operation::delete_tr::{self, SimulateInput, check_command};
use abapreach::transport::{Response, SadtTransport, TransportError};
use abapreach::{Exit, Factories, RfcLibraryInfo, run};
use common::{ScriptedTransport, preview};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
const TR: &str = "DEVK900001";
const TASK: &str = "DEVK900002";
const TASK2: &str = "DEVK900003";
const USER: &str = "DEVUSER";
const OTHER: &str = "OTHER_USER";
const CTS: &str = "/sap/bc/adt/cts/transportrequests";
type Reply = Result<Response, TransportError>;
fn ok(body: impl Into<String>) -> Reply {
    Ok(Response::text(200, body.into()))
}
fn row(n: &str, s: Option<&str>, f: &str, st: &str, u: &str, t: &str) -> Reply {
    ok(preview(&[
        ("TRKORR", &[Some(n)]),
        ("STRKORR", &[s]),
        ("TRFUNCTION", &[Some(f)]),
        ("TRSTATUS", &[Some(st)]),
        ("AS4USER", &[Some(u)]),
        ("TARSYSTEM", &[Some(t)]),
    ]))
}
fn good() -> Reply {
    row(TR, None, "K", "D", USER, "DEV")
}
fn tasks(rows: &[(&str, &str, &str)]) -> Reply {
    let n: Vec<_> = rows.iter().map(|r| Some(r.0)).collect();
    let s: Vec<_> = rows.iter().map(|r| Some(r.1)).collect();
    let u: Vec<_> = rows.iter().map(|r| Some(r.2)).collect();
    ok(preview(&[
        ("TRKORR", &n),
        ("TRSTATUS", &s),
        ("AS4USER", &u),
    ]))
}
fn entries(n: Option<&str>) -> Reply {
    let rows: Vec<Option<&str>> = n.into_iter().map(Some).collect();
    ok(preview(&[("TRKORR", &rows)]))
}
fn discovery(hrefs: &[&str]) -> Reply {
    let cs: String = hrefs
        .iter()
        .map(|h| format!(r#"<app:collection href="{h}"/>"#))
        .collect();
    ok(format!(
        "<app:service xmlns:app=\"http://www.w3.org/2007/app\">{cs}</app:service>"
    ))
}
type Outcome = Result<abapreach::domain::Outcome, String>;
fn simulate(replies: Vec<Reply>, plan: &Path) -> (Outcome, ScriptedTransport) {
    let mut transport = ScriptedTransport::replies(replies);
    let input = SimulateInput {
        conn: "DEV_100",
        user: USER,
        tr: TR,
        plan,
    };
    let result = delete_tr::simulate(&mut transport, &input);
    (result, transport)
}
fn refused(replies: Vec<Reply>, expected: &str) -> ScriptedTransport {
    let dir = tempfile::tempdir().unwrap();
    let plan = dir.path().join("plan.json");
    let (result, transport) = simulate(replies, &plan);
    let error = result.expect_err("the simulate must be refused");
    assert!(error.contains(expected), "{error:?} lacks {expected:?}");
    assert!(!plan.exists(), "a refused simulate writes no plan");
    transport
}
fn numbers(count: usize) -> Vec<String> {
    (1..=count).map(|i| format!("DEVK8{i:05}")).collect()
}
fn task_rows(nums: &[String]) -> Vec<(&str, &str, &str)> {
    nums.iter().map(|n| (n.as_str(), "D", USER)).collect()
}
fn hex(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
#[test]
fn delete_tr_simulate_prints_the_request_and_its_tasks_and_writes_the_plan() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("plan.json");
    let replies = vec![
        good(),
        tasks(&[(TASK, "D", USER), (TASK2, "D", USER)]),
        entries(None),
        discovery(&["/x", CTS]),
    ];
    let (result, transport) = simulate(replies, &path);
    let out = result.expect("the simulate succeeds").stdout;
    let head = format!("DELETE TR {TR} type workbench owner {USER} target DEV objects 0");
    assert!(out.starts_with(&format!("{head}\n")));
    for task in [TASK, TASK2] {
        assert!(out.contains(&format!("TASK {task} owner {USER} status D objects 0\n")));
    }
    assert!(out.ends_with(&format!("plan -> {}\n", path.display())));
    // Every sent request is the discovery GET or a data preview.
    assert_eq!(transport.calls.len(), 4);
    for call in &transport.calls {
        let read = call.method == "POST" && call.uri.starts_with("/sap/bc/adt/datapreview/ddic?");
        assert!(call.method == "GET" && call.uri == "/sap/bc/adt/discovery" || read);
    }
    let plan: Plan = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    let hash = hex(&format!(
        "DELETE TR {TR} type workbench owner {USER} target DEV \
        status D objects 0\nTASK {TASK} owner {USER} status D objects 0\n\
        TASK {TASK2} owner {USER} status D objects 0\nOBJECTS 0 TASKS 2"
    ));
    assert_eq!((plan.conn.as_str(), plan.tr), ("DEV_100", None));
    assert_eq!(plan.objects, vec![("TR".to_owned(), TR.to_owned(), hash)]);
    assert!(plan.backends.is_empty());
}
#[test]
fn delete_tr_simulate_refuses_a_request_that_is_not_empty_own_and_unreleased() {
    let now = |r: Reply, e: &str| {
        refused(vec![r], e);
    };
    now(row(OTHER, None, "K", "D", USER, "DEV"), "does not exist");
    now(row(TR, Some(TASK), "K", "D", USER, "DEV"), "is a task");
    now(row(TR, None, "T", "D", USER, "DEV"), "not a workbench");
    now(row(TR, None, "K", "R", USER, "DEV"), "not modifiable");
    now(row(TR, None, "K", "D", OTHER, "DEV"), "not owned");
    let bad = |r: Reply, e: &str| {
        refused(vec![good(), r], e);
    };
    bad(tasks(&[(TASK, "R", USER)]), "is not modifiable");
    bad(tasks(&[(TASK, "D", OTHER)]), "is not owned");
    // E071 covers the request and its tasks in one query.
    let t = refused(
        vec![good(), tasks(&[(TASK, "D", USER)]), entries(Some(TASK))],
        "is not empty",
    );
    let body = String::from_utf8_lossy(&t.calls[2].body).into_owned();
    assert!(body.contains("'DEVK900001'") && body.contains("'DEVK900002'"));
}
#[test]
fn delete_tr_simulate_stops_on_an_unusable_read_or_a_system_without_the_resource() {
    let missing = ok(preview(&[
        ("TRKORR", &[Some(TASK)]),
        ("TRSTATUS", &[Some("D")]),
    ]));
    let last = |r: Reply, e: &str| {
        refused(vec![good(), tasks(&[]), entries(None), r], e);
    };
    refused(vec![Ok(Response::text(500, ""))], "cannot read the request");
    refused(vec![good(), missing], "lacks column AS4USER");
    let no_adt = "this system cannot delete a request over ADT";
    last(Ok(Response::text(404, "")), no_adt);
    last(discovery(&["/x"]), no_adt);
    last(ok("<unreadable"), "cannot read the ADT discovery");
    // 100 tasks pass in one E071 query; 101 stop before the E071 read or the discovery.
    let all = numbers(100);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("plan.json");
    let replies = vec![
        good(),
        tasks(&task_rows(&all)),
        entries(None),
        discovery(&[CTS]),
    ];
    let (result, transport) = simulate(replies, &path);
    let out = result.expect("100 tasks pass").stdout;
    assert_eq!(out.lines().filter(|l| l.starts_with("TASK ")).count(), 100);
    assert!(transport.calls[1].uri.contains("rowNumber=101&"));
    let e071 = transport
        .calls
        .iter()
        .filter(|c| c.uri.contains("E071"))
        .count();
    assert_eq!(e071, 1);
    let body = String::from_utf8_lossy(&transport.calls[2].body).into_owned();
    assert!(body.len() < 2000 && body.contains(&format!("'{}'", all[99])));
    let many = numbers(101);
    let t = refused(
        vec![good(), tasks(&task_rows(&many))],
        "has more than 100 tasks",
    );
    assert_eq!(t.calls.len(), 2);
}
struct NoTransport;
impl Factories for NoTransport {
    fn adt(&mut self, _: &Connection) -> Result<Box<dyn SadtTransport>, TransportError> {
        panic!("no connection")
    }
    fn rfc(&mut self, _: &Connection) -> Result<Box<dyn SadtTransport>, TransportError> {
        panic!("no connection")
    }
    fn rfc_library(&mut self, _: &Connection) -> Result<RfcLibraryInfo, String> {
        panic!("no probe")
    }
    fn rfc_ping(&mut self, _: &Connection) -> Result<(), TransportError> {
        panic!("no ping")
    }
}
fn assert_stop(line: &str, expected: &str) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("connections.json");
    let cfg =
        r#"{"servers":[{"systemId":"DEV","host":"example.com","port":443,"clients":["100"]}]}"#;
    fs::write(&path, cfg).unwrap();
    let env: BTreeMap<String, String> = BTreeMap::from([
        ("ABAP_CONNECTIONS".to_owned(), path.display().to_string()),
        ("DEV_100_USER".to_owned(), "user".to_owned()),
        ("DEV_100_PASS".to_owned(), "secret-pw".to_owned()),
    ]);
    let mut args = vec!["abapreach".to_owned(), "delete".to_owned()];
    args.extend(line.split_whitespace().map(str::to_owned));
    args.extend(["--conn".to_owned(), "DEV_100".to_owned()]);
    let exit: Exit = run(args, env, &mut NoTransport);
    assert_eq!((exit.code, exit.stdout.as_str()), (2, ""), "{line}");
    assert_eq!(exit.stderr, format!("STOP: {expected}"), "{line}");
}
#[test]
fn delete_tr_is_the_only_target_takes_no_tr_owner_or_remains_and_cannot_run_yet() {
    let one = "delete TR takes exactly one TR target";
    let tr = "--tr does not apply to TR";
    let owner = "--owner does not apply to TR";
    let remains = "--remains does not apply to TR";
    let only = "delete TR:DEVK900001 can only be simulated so far";
    let n1 = "TR number must be 10 characters of A-Z and 0-9: DEVK90001";
    let n2 = "TR number must be 10 characters of A-Z and 0-9: DEVK9-0001";
    let cases = [
        ("TR:DEVK900001 PROG:ZP --simulate --plan p", one),
        ("TR:DEVK900001 TR:DEVK900002 --simulate --plan p", one),
        ("PROG:ZP TR:DEVK900001 --remains --simulate --plan p", one),
        ("TR:DEVK900001 --tr DEVK900001 --simulate --plan p", tr),
        ("TR:DEVK900001 --owner PROG --simulate --plan p", owner),
        ("TR:DEVK900001 --remains --simulate --plan p", remains),
        ("TR:DEVK900001 --plan p", only),
        ("TR:DEVK90001 --simulate --plan p", n1),
        ("TR:DEVK9-0001 --simulate --plan p", n2),
    ];
    for (line, expected) in cases {
        assert_stop(line, expected);
    }
    let target = DeleteTarget::parse_cli("TR:devk900001", &[]).expect("TR is a CLI target");
    assert_eq!(
        check_command(&[target], None, None, false, true).expect("valid"),
        "DEVK900001"
    );
    let error = DeleteTarget::parse_mcp("TR:DEVK900001", &[]).expect_err("MCP refuses TR");
    assert_eq!(
        error,
        "delete target must be TYPE:NAME \
        (PROG|FUGR|FUNC|CLAS|INTF|DTEL|DOMA|TABL|TTYP|TRAN): \"TR:DEVK900001\""
    );
}
