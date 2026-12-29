//! `gate <TRKORR>`: the CLI command, its verdict exits, its skip flags, the request check, the
//! ATC and ABAP Unit run on a second session, RFC fallback, final failed reads and session
//! renewal.

mod common;

use abapreach::config::Connection;
use abapreach::operation::deploy::CancelFlag;
use abapreach::transport::{Request, Response, SadtTransport, TransportError};
use abapreach::{Exit, Factories, RfcLibraryInfo, run};
use common::{ScriptedTransport, preview};
use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::rc::Rc;

type Reply = Result<Response, TransportError>;
type Script = Rc<RefCell<ScriptedTransport>>;

const INCOMPLETE: &str = "GATE: FAIL transport=incomplete atc=skipped aunit=skipped";
const TR: &str = "DEVK900001";
const E070: &str = "TRKORR STRKORR TRFUNCTION TRSTATUS AS4USER AS4DATE";
const E07T: &str = "LANGU AS4TEXT";
const E071: &str = "TRKORR PGMID OBJECT OBJ_NAME";
const K6: &str = "TRKORR OBJECT OBJNAME MASTERTYPE MASTERNAME TABKEY";
const L5: &str = "TRKORR OBJECT OBJNAME MASTERTYPE MASTERNAME";
const O6: &str = "TRKORR OBJNAME TABKEY AS4USER TRSTATUS STRKORR";
const O5: &str = "TRKORR OBJ_NAME AS4USER TRSTATUS STRKORR";
const G5: &str = "TRKORR OBJNAME AS4USER TRSTATUS STRKORR";
const JOIN: &str = "TRKORR PGMID OBJECT OBJ_NAME AS4USER TRSTATUS STRKORR";
const CONFIG_OFF: &str = r#"{"policies":{"mcp_write":"off"},"servers":[{"systemId":"DEV","host":"example.com","port":443,"clients":["100"],"rfc":{"ashost":"example.com","sysnr":"00"}}]}"#;
const CONFIG_ADT_ONLY: &str =
    r#"{"servers":[{"systemId":"DEV","host":"example.com","port":443,"clients":["100"]}]}"#;
const CONFIG_RUN_OFF: &str = r#"{"policies":{"run":"off"},"servers":[{"systemId":"DEV","host":"example.com","port":443,"clients":["100"],"rfc":{"ashost":"example.com","sysnr":"00"}}]}"#;

struct Shared {
    script: Script,
    stateful: Option<bool>,
}

impl Shared {
    fn new(script: Script) -> Self {
        Self {
            script,
            stateful: None,
        }
    }
}

impl SadtTransport for Shared {
    fn request(&mut self, request: Request) -> Reply {
        self.script.borrow_mut().request(request)
    }

    fn close(&mut self) -> Result<(), TransportError> {
        self.script.borrow_mut().close()
    }

    fn stateful_supported(&self) -> Option<bool> {
        self.stateful
    }
}

/// Each open pops one scripted session or refusal; `shared_adt` serves every ADT open from one
/// script.
struct Fake {
    adt: VecDeque<Result<Vec<Reply>, TransportError>>,
    rfc: VecDeque<Result<Vec<Reply>, TransportError>>,
    shared_adt: Option<Script>,
    adt_stateful: Option<bool>,
    adt_opened: usize,
    rfc_opened: usize,
    adt_sessions: Vec<Script>,
}

impl Fake {
    fn shared_adt(replies: Vec<Reply>) -> Self {
        Self {
            adt: VecDeque::new(),
            rfc: VecDeque::new(),
            shared_adt: Some(Rc::new(RefCell::new(ScriptedTransport::replies(replies)))),
            adt_stateful: None,
            adt_opened: 0,
            rfc_opened: 0,
            adt_sessions: Vec::new(),
        }
    }

    fn scripts(adt: Vec<Result<Vec<Reply>, TransportError>>) -> Self {
        Self {
            adt: adt.into(),
            rfc: VecDeque::new(),
            shared_adt: None,
            adt_stateful: None,
            adt_opened: 0,
            rfc_opened: 0,
            adt_sessions: Vec::new(),
        }
    }
}

impl Factories for Fake {
    fn adt(&mut self, _: &Connection) -> abapreach::Opened {
        self.adt_opened += 1;
        let stateful = self.adt_stateful;

        if let Some(script) = &self.shared_adt {
            self.adt_sessions.push(Rc::clone(script));

            return Ok(Box::new(Shared {
                script: Rc::clone(script),
                stateful,
            }));
        }

        match self.adt.pop_front() {
            Some(Ok(replies)) => {
                let script = Rc::new(RefCell::new(ScriptedTransport::replies(replies)));
                self.adt_sessions.push(Rc::clone(&script));

                Ok(Box::new(Shared { script, stateful }))
            }
            Some(Err(error)) => Err(error),
            None => panic!("unexpected ADT open"),
        }
    }

    fn rfc(&mut self, _: &Connection) -> abapreach::Opened {
        self.rfc_opened += 1;

        match self.rfc.pop_front() {
            Some(Ok(replies)) => Ok(Box::new(Shared::new(Rc::new(RefCell::new(
                ScriptedTransport::replies(replies),
            ))))),
            Some(Err(error)) => Err(error),
            None => panic!("unexpected RFC open"),
        }
    }

    fn rfc_library(&mut self, _: &Connection) -> Result<RfcLibraryInfo, String> {
        panic!("unexpected RFC library probe")
    }

    fn rfc_ping(&mut self, _: &Connection) -> Result<(), TransportError> {
        panic!("unexpected RFC ping")
    }

    fn cancel(&self) -> CancelFlag {
        CancelFlag::default()
    }
}
fn ok(body: impl AsRef<str>) -> Reply {
    Ok(Response::text(200, body.as_ref()))
}
fn dd02l(table: &str) -> Reply {
    ok(preview(&[
        ("TABNAME", &[Some(table)]),
        ("TABCLASS", &[Some("TRANSP")]),
        ("VIEWCLASS", &[None]),
    ]))
}

/// Columns separated by spaces; `|` separates the cells of a row.
fn sheet(columns: &str, data: &[&str]) -> Reply {
    let names: Vec<&str> = columns.split(' ').collect();
    let rows: Vec<Vec<&str>> = data.iter().map(|row| row.split('|').collect()).collect();
    let cells: Vec<(&str, Vec<Option<&str>>)> = names
        .iter()
        .enumerate()
        .map(|(at, name)| {
            let values: Vec<Option<&str>> = rows.iter().map(|row| Some(row[at])).collect();
            (*name, values)
        })
        .collect();

    ok(preview(
        &cells
            .iter()
            .map(|(name, values)| (*name, values.as_slice()))
            .collect::<Vec<_>>(),
    ))
}
fn query(table: &str, columns: &str, data: &[&str]) -> Vec<Reply> {
    vec![dd02l(table), sheet(columns, data)]
}
fn join(data: &[&str]) -> Vec<Reply> {
    vec![dd02l("E071"), dd02l("E070"), sheet(JOIN, data)]
}
fn key_join(table: &str, columns: &str, data: &[&str]) -> Vec<Reply> {
    vec![dd02l(table), dd02l("E070"), sheet(columns, data)]
}
fn request_rows(data: &[&str]) -> Vec<Reply> {
    let mut replies = Vec::new();
    replies.extend(query("E070", E070, &["DEVK900001||K|D|USER|20240115"]));
    replies.extend(query("E07T", E07T, &["E|Request text"]));
    replies.extend(query("E071", E071, data));
    replies
}

/// The pass fixture of `tests/gate_test.rs`: 25 preview requests, so a session renews once.
fn pass_replies() -> Vec<Reply> {
    let mut replies = request_rows(&["DEVK900001|R3TR|TABU|ZTABLE", "DEVK900001|R3TR|PROG|ZNOT"]);
    replies.extend(query("TADIR", "OBJ_NAME", &[]));
    replies.extend(query("TADIR", "OBJ_NAME", &[]));
    replies.extend(query(
        "E071K",
        K6,
        &["DEVK900001|TABU|ZTABLE|TABU|ZTABLE|K1"],
    ));
    replies.extend(query("E071", "TRKORR OBJ_NAME", &[]));
    replies.extend(query("E071K_STR", L5, &[]));
    replies.extend(key_join("E071K", O6, &[]));
    replies.extend(key_join("E071", O5, &[]));
    replies.extend(key_join("E071K_STR", G5, &[]));
    replies
}

const ATC_CUSTOMIZING: &str = include_str!("fixtures/m7/atc-customizing.xml");
const ATC_ID: &str = "00000000000000000000000000000001";

const ONE_METHOD: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<aunit:runResult xmlns:aunit="http://www.sap.com/adt/aunit" xmlns:adtcore="http://www.sap.com/adt/core">
  <program adtcore:name="ZGATE_A">
    <testClasses>
      <testClass adtcore:name="LTCL_ONE">
        <testMethods>
          <testMethod adtcore:name="FIRST" executionTime="0" unit="s"/>
        </testMethods>
      </testClass>
    </testClasses>
  </program>
</aunit:runResult>"#;

fn client(category: &str) -> Reply {
    ok(preview(&[("CCCATEGORY", &[Some(category)])]))
}

fn atc_run_reply(id: &str, stats: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?><atcworklist:worklistRun xmlns:atcworklist="http://www.sap.com/adt/atc/worklist"><atcworklist:worklistId>{id}</atcworklist:worklistId><atcworklist:infos><atcinfo:info xmlns:atcinfo="http://www.sap.com/adt/atc/info"><atcinfo:type>FINDING_STATS</atcinfo:type><atcinfo:description>{stats}</atcinfo:description></atcinfo:info></atcworklist:infos></atcworklist:worklistRun>"#
    )
}

fn atc_worklist(id: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?><atcworklist:worklist atcworklist:id="{id}" atcworklist:objectSetIsComplete="true" xmlns:atcworklist="http://www.sap.com/adt/atc/worklist"><atcworklist:objects/></atcworklist:worklist>"#
    )
}

/// The pass fixture with one key conflict against another open request.
fn fail_replies() -> Vec<Reply> {
    let mut replies = request_rows(&["DEVK900001|R3TR|TABU|ZTABLE"]);
    replies.extend(query("TADIR", "OBJ_NAME", &["ZTABLE"]));
    replies.extend(join(&[]));
    replies.extend(join(&[]));
    replies.extend(query(
        "E071K",
        K6,
        &["DEVK900001|TABU|ZTABLE|TABU|ZTABLE|K1"],
    ));
    replies.extend(query("E071", "TRKORR OBJ_NAME", &[]));
    replies.extend(query("E071K_STR", L5, &[]));
    replies.extend(key_join("E071K", O6, &["DEVK900010|ZTABLE|K1|OTHER|D|"]));
    replies.extend(key_join("E071", O5, &[]));
    replies.extend(key_join("E071K_STR", G5, &[]));
    replies.extend(query("DWINACTIV", "OBJECT OBJ_NAME UNAME", &[]));
    replies
}

const PASS_REPORT: &str = "\
== TRANSPORT ==
TRANSPORT DEVK900001 K status=D owner=USER date=20240115 Request text
OBJECT R3TR PROG ZNOT task=DEVK900001
OBJECT R3TR TABU ZTABLE task=DEVK900001
NOT-CHECKED R3TR PROG ZNOT
SUMMARY: 2 objects, 0 conflicts, 0 key conflicts, 0 inactive
GATE: PASS transport=ok atc=skipped aunit=skipped notchecked=1";

fn go(rest: &[&str], config: &str, fake: &mut Fake) -> Exit {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("connections.json");

    fs::write(&path, config).unwrap();
    let env = BTreeMap::from([
        ("ABAP_CONNECTIONS".to_owned(), path.display().to_string()),
        ("DEV_100_USER".to_owned(), "user".to_owned()),
        ("DEV_100_PASS".to_owned(), "secret-pw".to_owned()),
    ]);
    let mut args: Vec<String> = ["abapreach", "gate"]
        .iter()
        .map(|a| (*a).to_owned())
        .collect();
    args.extend(rest.iter().map(|a| (*a).to_owned()));
    args.extend(["--conn".to_owned(), "dev_100".to_owned()]);

    run(args, env, fake)
}

#[test]
fn gate_command_prints_the_report_and_exits_by_its_verdict() {
    let mut fake = Fake::shared_adt(pass_replies());
    let exit = go(&[TR, "--no-atc", "--no-aunit"], CONFIG_OFF, &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stdout, PASS_REPORT);
    assert_eq!(
        exit.stdout.lines().last(),
        Some("GATE: PASS transport=ok atc=skipped aunit=skipped notchecked=1")
    );
    assert_eq!(exit.stderr, "");
    assert_eq!(fake.rfc_opened, 0);

    let mut fake = Fake::shared_adt(fail_replies());
    let exit = go(&[TR, "--no-atc", "--no-aunit"], CONFIG_OFF, &mut fake);

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(
        exit.stdout.lines().last(),
        Some("GATE: FAIL transport=fail atc=skipped aunit=skipped notchecked=0")
    );
    assert!(
        exit.stdout.contains(
            "CONFLICT-KEY TABU ZTABLE key=K1 in=DEVK900010 request=DEVK900010 owner=OTHER status=D"
        ),
        "{}",
        exit.stdout
    );
    assert_eq!(exit.stderr, "");
    assert_eq!(fake.rfc_opened, 0);
}

#[test]
fn gate_reads_on_one_session_runs_on_a_second_and_prints_every_section() {
    let mut replies = vec![client("C")];
    replies.extend(request_rows(&["DEVK900001|R3TR|PROG|ZGATE_A"]));
    replies.extend(query("TADIR", "OBJ_NAME", &["ZGATE_A"]));
    replies.extend(join(&[]));
    replies.extend(join(&[]));
    replies.extend(query("E071K", K6, &[]));
    replies.extend(query("E071", "TRKORR OBJ_NAME", &[]));
    replies.extend(query("E071K_STR", L5, &[]));
    replies.extend(query("DWINACTIV", "OBJECT OBJ_NAME UNAME", &[]));
    replies.extend([
        sheet("TRKORR", &["DEVK900001"]),
        sheet("PGMID OBJECT OBJ_NAME", &["R3TR|PROG|ZGATE_A"]),
        sheet("NAME SUBC", &["ZGATE_A|1"]),
    ]);
    replies.push(ok(ATC_CUSTOMIZING));
    replies.push(ok(preview(&[
        ("CHECKVNAME", &[Some("DEFAULT")]),
        ("CIUSER", &[None]),
    ])));
    assert_eq!(replies.len(), 28);
    let first: Vec<Reply> = replies[..16].to_vec();
    let second: Vec<Reply> = replies[16..].to_vec();
    let run_replies = vec![
        ok(""),
        ok(ATC_ID),
        ok(atc_run_reply(ATC_ID, "0,0,0")),
        ok(atc_worklist(ATC_ID)),
        ok(ONE_METHOD),
    ];
    let mut fake = Fake::scripts(vec![Ok(first), Ok(second), Ok(run_replies)]);
    let exit = go(&[TR], CONFIG_OFF, &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stderr, "");
    assert!(exit.stdout.contains("== TRANSPORT =="), "{}", exit.stdout);
    assert!(exit.stdout.contains("== ATC =="), "{}", exit.stdout);
    assert!(exit.stdout.contains("== AUNIT =="), "{}", exit.stdout);
    assert_eq!(
        exit.stdout.lines().last(),
        Some("GATE: PASS transport=ok atc=1ok/0failed aunit=1ok/0failed notchecked=0")
    );
    assert_eq!(fake.adt_opened, 3);
    assert_eq!(fake.rfc_opened, 0);

    let last = fake.adt_sessions.len() - 1;
    for session in &fake.adt_sessions[..last] {
        let session = session.borrow();
        assert!(
            session
                .calls
                .iter()
                .any(|call| call.uri.contains("/datapreview/")),
            "a session before the run has no preview"
        );
        session.assert_finished();
    }
    let run_session = fake.adt_sessions[last].borrow();
    assert!(
        run_session
            .calls
            .iter()
            .all(|call| !call.uri.contains("/datapreview/")),
        "the run session sent a data preview"
    );
    assert!(
        run_session
            .calls
            .iter()
            .any(|call| call.uri.starts_with("/sap/bc/adt/atc/runs")),
        "the run session sent no ATC run"
    );
    assert!(
        run_session
            .calls
            .iter()
            .any(|call| call.uri == "/sap/bc/adt/abapunit/testruns"),
        "the run session sent no ABAP Unit run"
    );
    run_session.assert_finished();

    let first_call = &fake.adt_sessions[0].borrow().calls[0];
    assert!(
        first_call.uri.contains("ddicEntityName=T000"),
        "the client check is not first: {}",
        first_call.uri
    );
    assert_eq!(
        String::from_utf8_lossy(&first_call.body),
        "SELECT CCCATEGORY FROM T000 WHERE MANDT = '100'"
    );
}

#[test]
fn gate_opens_no_run_session_when_the_request_has_no_object_to_run() {
    let mut replies = vec![client("C")];
    replies.extend(request_rows(&["DEVK900001|R3TR|INTF|ZIF_GATE"]));
    replies.extend(query("TADIR", "OBJ_NAME", &["ZIF_GATE"]));
    replies.extend(join(&[]));
    replies.extend(join(&[]));
    replies.extend(query("E071K", K6, &[]));
    replies.extend(query("E071", "TRKORR OBJ_NAME", &[]));
    replies.extend(query("E071K_STR", L5, &[]));
    replies.extend(query("DWINACTIV", "OBJECT OBJ_NAME UNAME", &[]));
    replies.push(sheet("TRKORR", &["DEVK900001"]));
    replies.push(sheet("PGMID OBJECT OBJ_NAME", &["R3TR|INTF|ZIF_GATE"]));
    assert_eq!(replies.len(), 25);
    let first: Vec<Reply> = replies[..16].to_vec();
    let second: Vec<Reply> = replies[16..].to_vec();
    let mut fake = Fake::scripts(vec![Ok(first), Ok(second)]);
    let exit = go(&[TR], CONFIG_OFF, &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert!(
        exit.stdout
            .lines()
            .last()
            .unwrap_or_default()
            .starts_with("GATE: PASS transport=ok atc=skipped aunit=skipped"),
        "{}",
        exit.stdout
    );
    assert!(
        exit.stdout
            .contains("W: no PROG, CLAS or FUGR object (Z/Y) to check"),
        "{}",
        exit.stdout
    );
    assert!(
        exit.stdout
            .contains("W: no PROG, CLAS or FUGR object (Z/Y) to test"),
        "{}",
        exit.stdout
    );
    assert_eq!(fake.adt_opened, 2);
    assert_eq!(fake.rfc_opened, 0);
    for session in &fake.adt_sessions {
        session.borrow().assert_finished();
    }
}

#[test]
fn gate_with_a_run_wanted_stops_under_run_off_before_any_logon() {
    for rest in [vec![TR], vec![TR, "--no-atc"], vec![TR, "--no-aunit"]] {
        let mut fake = Fake::scripts(Vec::new());
        let exit = go(&rest, CONFIG_RUN_OFF, &mut fake);

        assert_eq!(exit.code, 2, "{rest:?}");
        assert_eq!(exit.stdout, "", "{rest:?}");
        assert_eq!(
            exit.stderr,
            "STOP: gate cannot run ATC or ABAP Unit: run is off for DEV_100 (policy run); use --no-atc --no-aunit",
            "{rest:?}"
        );
        assert_eq!((fake.adt_opened, fake.rfc_opened), (0, 0), "{rest:?}");
    }
}

#[test]
fn gate_with_a_run_wanted_refuses_a_productive_client_before_the_transport_reads() {
    let mut fake = Fake::shared_adt(vec![client("P")]);
    let exit = go(&[TR], CONFIG_OFF, &mut fake);

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(exit.stdout, INCOMPLETE);
    assert_eq!(fake.adt_opened, 1);
    assert_eq!(fake.rfc_opened, 0);
    assert!(
        exit.stderr
            .contains("REJECTED: client 100 is productive (T000 CCCATEGORY P); nothing was sent"),
        "{}",
        exit.stderr
    );
    let session = fake.adt_sessions[0].borrow();
    assert_eq!(session.calls.len(), 1);
    assert!(
        session.calls[0].uri.contains("ddicEntityName=T000"),
        "{}",
        session.calls[0].uri
    );
}

#[test]
fn gate_refuses_a_variant_together_with_no_atc_before_any_logon() {
    for rest in [
        vec![TR, "--variant", "ZVAR", "--no-atc"],
        vec![TR, "--variant", "ZVAR", "--no-atc", "--no-aunit"],
    ] {
        let mut fake = Fake::scripts(Vec::new());
        let exit = go(&rest, CONFIG_OFF, &mut fake);

        assert_eq!(exit.code, 2, "{rest:?}");
        assert_eq!(exit.stdout, "", "{rest:?}");
        assert!(
            exit.stderr.contains("cannot be used with"),
            "{}",
            exit.stderr
        );
        assert_eq!((fake.adt_opened, fake.rfc_opened), (0, 0), "{rest:?}");
    }
}

#[test]
fn gate_stops_without_a_gate_line_for_a_bad_or_unknown_request() {
    let mut fake = Fake::shared_adt(Vec::new());
    let exit = go(
        &["DEVK90000", "--no-atc", "--no-aunit"],
        CONFIG_OFF,
        &mut fake,
    );

    assert_eq!(exit.code, 2, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert!(
        exit.stderr.contains("TR number must be 10"),
        "{}",
        exit.stderr
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (0, 0), "opens nothing");

    let mut fake = Fake::shared_adt(query("E070", E070, &[]));
    let exit = go(
        &["DEVK900003", "--no-atc", "--no-aunit"],
        CONFIG_OFF,
        &mut fake,
    );

    assert_eq!(exit.code, 2, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert!(
        exit.stderr
            .contains("transport request DEVK900003 does not exist"),
        "{}",
        exit.stderr
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 0));
}

#[test]
fn gate_falls_back_to_rfc_only_when_no_backend_is_pinned() {
    // No --backend: the failed ADT open lets the router try RFC, which answers the report.
    let replies = pass_replies();
    let first: Vec<Reply> = replies[..16].to_vec();
    let second: Vec<Reply> = replies[16..].to_vec();
    let mut fake = Fake::scripts(vec![Err(TransportError::PreSendConnectivity(
        "no route".to_owned(),
    ))]);
    fake.rfc = VecDeque::from([Ok(first), Ok(second)]);
    let exit = go(&[TR, "--no-atc", "--no-aunit"], CONFIG_OFF, &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stdout, PASS_REPORT);
    assert!(
        exit.stderr.contains("falling back to RFC SADT"),
        "{}",
        exit.stderr
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 2));

    // --backend adt pins the failed backend: exit 1 with the incomplete line.
    let mut fake = Fake::scripts(vec![Err(TransportError::PreSendConnectivity(
        "no route".to_owned(),
    ))]);
    let exit = go(
        &[TR, "--no-atc", "--no-aunit", "--backend", "adt"],
        CONFIG_OFF,
        &mut fake,
    );

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(exit.stdout, INCOMPLETE);
    assert!(exit.stderr.contains("ERROR:"), "{}", exit.stderr);
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 0));
}

#[test]
fn gate_ends_a_final_failed_read_with_the_incomplete_line() {
    // Refused logon: authorization does not fall back, and only one open is made.
    let mut fake = Fake::scripts(vec![Err(TransportError::Authorization(
        "logon refused".to_owned(),
    ))]);
    let exit = go(&[TR, "--no-atc", "--no-aunit"], CONFIG_OFF, &mut fake);

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(exit.stdout, INCOMPLETE);
    assert!(exit.stderr.contains("logon refused"), "{}", exit.stderr);
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 0));

    // No backend left: ADT fails pre-send and the connection has no RFC endpoint.
    let mut fake = Fake::scripts(vec![Err(TransportError::PreSendConnectivity(
        "no route".to_owned(),
    ))]);
    let exit = go(&[TR, "--no-atc", "--no-aunit"], CONFIG_ADT_ONLY, &mut fake);

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(exit.stdout, INCOMPLETE);
    assert!(exit.stderr.contains("ERROR:"), "{}", exit.stderr);
    assert!(exit.stderr.contains("NOTE:"), "{}", exit.stderr);
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 0));

    // Unusable reply: the request row has no TRKORR column.
    let mut fake = Fake::shared_adt(vec![
        dd02l("E070"),
        ok(preview(&[("PGMID", &[Some("R3TR")])])),
    ]);
    let exit = go(&[TR, "--no-atc", "--no-aunit"], CONFIG_OFF, &mut fake);

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(exit.stdout, INCOMPLETE);
    assert!(
        exit.stderr.contains("the reply has no TRKORR column"),
        "{}",
        exit.stderr
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 0));
}

#[test]
fn gate_renews_the_session_after_16_previews_and_never_retries_a_refused_logon() {
    // PASS: 25 preview requests, so the 17th opens a second session and the report is whole.
    let replies = pass_replies();
    assert_eq!(replies.len(), 25);
    let first: Vec<Reply> = replies[..16].to_vec();
    let second: Vec<Reply> = replies[16..].to_vec();
    let mut fake = Fake::scripts(vec![Ok(first), Ok(second)]);
    let exit = go(&[TR, "--no-atc", "--no-aunit"], CONFIG_OFF, &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stdout, PASS_REPORT);
    assert_eq!(fake.adt_opened, 2);
    assert_eq!(fake.adt_sessions.len(), 2);
    assert_eq!(fake.adt_sessions[0].borrow().calls.len(), 16);
    assert_eq!(fake.adt_sessions[0].borrow().closes, 1);
    assert_eq!(fake.adt_sessions[1].borrow().calls.len(), 9);
    assert_eq!(fake.adt_sessions[1].borrow().closes, 1);
    fake.adt_sessions[0].borrow().assert_finished();
    fake.adt_sessions[1].borrow().assert_finished();

    // A refused second open is a failed read: the incomplete line, and no third open.
    let replies = pass_replies();
    let first: Vec<Reply> = replies[..16].to_vec();
    let mut fake = Fake::scripts(vec![
        Ok(first),
        Err(TransportError::Authorization("logon refused".to_owned())),
    ]);
    let exit = go(&[TR, "--no-atc", "--no-aunit"], CONFIG_OFF, &mut fake);

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(exit.stdout, INCOMPLETE);
    assert!(exit.stderr.contains("logon refused"), "{}", exit.stderr);
    assert_eq!(fake.adt_opened, 2, "a refused renewal is not tried again");
    assert_eq!(fake.adt_sessions[0].borrow().calls.len(), 16);
    assert_eq!(fake.adt_sessions[0].borrow().closes, 1);
    fake.adt_sessions[0].borrow().assert_finished();
}

fn one_program_replies(with_atc: bool) -> Vec<Reply> {
    let mut replies = vec![client("C")];
    replies.extend(request_rows(&["DEVK900001|R3TR|PROG|ZGATE_A"]));
    replies.extend(query("TADIR", "OBJ_NAME", &["ZGATE_A"]));
    replies.extend(join(&[]));
    replies.extend(join(&[]));
    replies.extend(query("E071K", K6, &[]));
    replies.extend(query("E071", "TRKORR OBJ_NAME", &[]));
    replies.extend(query("E071K_STR", L5, &[]));
    replies.extend(query("DWINACTIV", "OBJECT OBJ_NAME UNAME", &[]));
    replies.extend([
        sheet("TRKORR", &["DEVK900001"]),
        sheet("PGMID OBJECT OBJ_NAME", &["R3TR|PROG|ZGATE_A"]),
        sheet("NAME SUBC", &["ZGATE_A|1"]),
    ]);
    if with_atc {
        replies.push(ok(ATC_CUSTOMIZING));
        replies.push(ok(preview(&[
            ("CHECKVNAME", &[Some("DEFAULT")]),
            ("CIUSER", &[None]),
        ])));
    }
    replies
}

#[test]
fn gate_with_a_run_wanted_leaves_a_stateless_http_session_for_rfc() {
    let replies = one_program_replies(true);
    assert_eq!(replies.len(), 28);
    let first: Vec<Reply> = replies[..16].to_vec();
    let second: Vec<Reply> = replies[16..].to_vec();
    let run_replies = vec![
        ok(""),
        ok(ATC_ID),
        ok(atc_run_reply(ATC_ID, "0,0,0")),
        ok(atc_worklist(ATC_ID)),
        ok(ONE_METHOD),
    ];
    let mut fake = Fake::scripts(vec![Ok(vec![client("C")])]);
    fake.adt_stateful = Some(false);
    fake.rfc = VecDeque::from([Ok(first), Ok(second), Ok(run_replies)]);
    let exit = go(&[TR], CONFIG_OFF, &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    let mut lines = exit.stdout.lines();
    assert_eq!(lines.next(), Some("backend: rfc"));
    assert_eq!(
        lines.next(),
        Some("reason: fallback to RFC: ADT HTTP session is stateless on this release")
    );
    assert_eq!(
        exit.stdout.lines().last(),
        Some("GATE: PASS transport=ok atc=1ok/0failed aunit=1ok/0failed notchecked=0")
    );
    assert_eq!(fake.adt_opened, 1);
    assert_eq!(fake.rfc_opened, 3);
    let adt = fake.adt_sessions[0].borrow();
    assert_eq!(adt.calls.len(), 1);
    assert!(adt.calls[0].uri.contains("ddicEntityName=T000"));
    assert!(
        adt.calls
            .iter()
            .all(|call| !call.uri.contains("/atc/") && !call.uri.contains("/abapunit/")),
        "ADT got a run request"
    );
    adt.assert_finished();
}

#[test]
fn gate_does_not_repeat_on_rfc_after_a_failed_run_request() {
    let replies = one_program_replies(false);
    assert_eq!(replies.len(), 26);
    let first: Vec<Reply> = replies[..16].to_vec();
    let second: Vec<Reply> = replies[16..].to_vec();
    let run_replies = vec![
        ok(""),
        Err(TransportError::PreSendConnectivity("no route".to_owned())),
    ];
    let mut fake = Fake::scripts(vec![Ok(first), Ok(second), Ok(run_replies)]);
    let exit = go(&[TR, "--no-atc"], CONFIG_OFF, &mut fake);

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(fake.rfc_opened, 0);
    assert_eq!(fake.adt_opened, 3);
    assert!(
        exit.stdout
            .contains("FAILED PROG ZGATE_A: pre-send connectivity failure: no route"),
        "{}",
        exit.stdout
    );
    assert_eq!(
        exit.stdout.lines().last(),
        Some("GATE: FAIL transport=ok atc=skipped aunit=0ok/1failed notchecked=0")
    );
}

#[test]
fn gate_with_a_run_wanted_over_rfc_ends_a_refused_productive_client_with_the_incomplete_line() {
    let mut fake = Fake::scripts(Vec::new());
    fake.rfc = VecDeque::from([Ok(vec![client("P")])]);
    let exit = go(&[TR, "--backend", "rfc"], CONFIG_OFF, &mut fake);

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(
        exit.stdout,
        "backend: rfc\nreason: explicit --backend\nGATE: FAIL transport=incomplete atc=skipped aunit=skipped"
    );
    assert!(
        exit.stderr
            .contains("REJECTED: client 100 is productive (T000 CCCATEGORY P); nothing was sent"),
        "{}",
        exit.stderr
    );
    assert_eq!(fake.adt_opened, 0);
    assert_eq!(fake.rfc_opened, 1);
}

#[test]
fn gate_prints_the_transport_section_when_the_run_session_cannot_open() {
    let replies = one_program_replies(true);
    let first: Vec<Reply> = replies[..16].to_vec();
    let second: Vec<Reply> = replies[16..].to_vec();
    let mut fake = Fake::scripts(vec![
        Ok(first),
        Ok(second),
        Err(TransportError::Authorization("logon refused".to_owned())),
    ]);
    let exit = go(&[TR], CONFIG_OFF, &mut fake);

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert!(exit.stdout.contains("== TRANSPORT =="), "{}", exit.stdout);
    let rejected = "REJECTED: authorization failed: logon refused";
    let atc_at = exit.stdout.find("== ATC ==").unwrap_or_default();
    let aunit_at = exit.stdout.find("== AUNIT ==").unwrap_or_default();
    assert!(atc_at < aunit_at, "{}", exit.stdout);
    assert!(
        exit.stdout[atc_at..aunit_at].contains(rejected),
        "{}",
        exit.stdout
    );
    assert!(
        exit.stdout[aunit_at..].contains(rejected),
        "{}",
        exit.stdout
    );
    assert_eq!(
        exit.stdout.lines().last(),
        Some("GATE: FAIL transport=ok atc=failed aunit=failed notchecked=0")
    );
    assert_eq!(fake.adt_opened, 3);
    assert_eq!(fake.rfc_opened, 0);
    assert_eq!(fake.adt_sessions.len(), 2);
    for session in &fake.adt_sessions {
        session.borrow().assert_finished();
    }
}
