//! `transport-log <TRKORR>`: request line, step lines, no log, STOPs, failed output and RFC fallback.
mod common;
use abapreach::config::{Config, ConfigPaths, Connection};
use abapreach::mcp::{
    Answer, Form, READ_TOOLS, Session, ToolHandler, ToolResult, holds_slot, tool_list,
};
use abapreach::mcp_read::ReadTools;
use abapreach::mcp_write::{McpTools, TokenGate};
use abapreach::operation::deploy::CancelFlag;
use abapreach::transport::{Request, Response, SadtTransport, TransportError};
use abapreach::{Exit, Factories, Opened, RfcLibraryInfo, run};
use common::preview;
use common::runner_fake::{PostReply, Shared, World, http_session, new_sap, session};
use serde_json::{Map, Value, json};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;
fn e070(row: Option<(&str, &str, &str, &str, &str)>) -> String {
    let Some((tr, strk, status, target, owner)) = row else {
        let none: &[Option<&str>] = &[];
        return preview(&[
            ("TRKORR", none),
            ("STRKORR", none),
            ("TRSTATUS", none),
            ("TARSYSTEM", none),
            ("AS4USER", none),
        ]);
    };
    preview(&[
        ("TRKORR", &[Some(tr)]),
        ("STRKORR", &[Some(strk)]),
        ("TRSTATUS", &[Some(status)]),
        ("TARSYSTEM", &[Some(target)]),
        ("AS4USER", &[Some(owner)]),
    ])
}
fn row(req: &str) -> String {
    e070(Some((req, "", "D", "QAS", "USER")))
}
fn hex(text: &str) -> String {
    text.bytes().map(|b| format!("{b:02X}")).collect()
}
fn frame(nonce: &str, lines: &[String]) -> String {
    let mut out: Vec<String> = lines.iter().map(|l| format!("LINE:{}", hex(l))).collect();
    out.insert(0, "BEGIN:RUN_SNIPPET".to_owned());
    out.push("STATUS:RAN".to_owned());
    let count = out.len();
    out.push(format!("END:{count}"));
    out.iter()
        .map(|l| format!("ABAPREACH:{nonce}:{l}\n\n"))
        .collect()
}
fn nonce_of(source: &str) -> String {
    const P: &str = "    lv_b64 = lv_b64 && '";
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let encoded: String = source
        .lines()
        .filter_map(|l| l.strip_prefix(P)?.strip_suffix("'."))
        .collect();
    let (mut bytes, mut buffer, mut bits) = (Vec::new(), 0u32, 0);
    for ch in encoded.bytes().filter(|b| *b != b'=') {
        buffer = (buffer << 6) | A.iter().position(|k| *k == ch).unwrap() as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    let decoded = String::from_utf8(bytes).unwrap();
    decoded
        .lines()
        .find_map(|l| l.strip_prefix("NONCE=").map(str::to_owned))
        .expect("nonce")
}
struct LogTransport(Box<dyn SadtTransport>, String, bool);
impl SadtTransport for LogTransport {
    fn request(&mut self, r: Request) -> Result<Response, TransportError> {
        if std::mem::take(&mut self.2) {
            return Err(TransportError::PreSendConnectivity("no route".into()));
        }
        let body = String::from_utf8_lossy(&r.body);
        if r.uri.starts_with("/sap/bc/adt/datapreview/ddic") && body.contains("FROM E070") {
            return Ok(Response::text(200, self.1.clone()));
        }
        self.0.request(r)
    }
    fn close(&mut self) -> Result<(), TransportError> {
        self.0.close()
    }
    fn stateful_supported(&self) -> Option<bool> {
        self.0.stateful_supported()
    }
}
struct Fake(Shared, String, bool, usize, usize);
impl Factories for Fake {
    fn adt(&mut self, _: &Connection) -> Opened {
        self.3 += 1;
        let stateful = self.0.borrow().stateful;
        let session: Box<dyn SadtTransport> = if stateful {
            Box::new(session(&self.0, false))
        } else {
            http_session(&self.0)?
        };
        Ok(Box::new(LogTransport(session, self.1.clone(), self.2)))
    }
    fn rfc(&mut self, _: &Connection) -> Opened {
        self.4 += 1;
        Ok(Box::new(LogTransport(
            Box::new(session(&self.0, true)),
            self.1.clone(),
            false,
        )))
    }
    fn rfc_library(&mut self, _: &Connection) -> Result<RfcLibraryInfo, String> {
        panic!()
    }
    fn rfc_ping(&mut self, _: &Connection) -> Result<(), TransportError> {
        panic!()
    }
}
fn env_in(dir: &Path, with_rfc: bool) -> BTreeMap<String, String> {
    let path = dir.join("connections.json");
    let rfc = if with_rfc {
        r#","rfc":{"ashost":"example.com","sysnr":"00"}"#
    } else {
        ""
    };
    let config = format!(
        r#"{{"servers":[{{"systemId":"DEV","host":"example.com","port":443,"clients":["100"]{rfc},"runner_prefix":"YTEST_ABAPREACH_RUN_"}}]}}"#
    );
    fs::write(&path, config).unwrap();
    BTreeMap::from([
        ("ABAP_CONNECTIONS".into(), path.display().to_string()),
        ("DEV_100_USER".into(), "user".into()),
        ("DEV_100_PASS".into(), "secret-pw".into()),
    ])
}
struct Done(Exit, Shared, usize, usize);
fn run_log(row: String, reply: &str, fail: bool, failing: usize, req: &str) -> Done {
    let dir = tempfile::tempdir().unwrap();
    let now = Rc::new(Cell::new(Duration::ZERO));
    let sap = new_sap(true, &now, Box::new(|_| World::default()));
    let lines: Vec<String> = reply.lines().map(str::to_owned).collect();
    sap.borrow_mut().failing_deletes = failing;
    sap.borrow_mut().reply_with = Some(Box::new(move |s| frame(&nonce_of(s), &lines)));
    let mut fake = Fake(sap.clone(), row, fail, 0, 0);
    let mut args = vec!["abapreach".to_owned(), "transport-log".to_owned()];
    args.extend([req, "--conn", "DEV_100"].map(str::to_owned));
    let exit = run(args, env_in(dir.path(), true), &mut fake);
    Done(exit, sap, fake.3, fake.4)
}
fn plain(req: &str, reply: &str) -> Done {
    run_log(row(req), reply, false, 0, req)
}
fn run_log_lost(req: &str) -> Done {
    let dir = tempfile::tempdir().unwrap();
    let now = Rc::new(Cell::new(Duration::ZERO));
    let sap = new_sap(true, &now, Box::new(|_| World::default()));

    sap.borrow_mut().post_replies.push_back(PostReply::Lost);

    let mut fake = Fake(sap.clone(), row(req), false, 0, 0);
    let mut args = vec!["abapreach".to_owned(), "transport-log".to_owned()];

    args.extend([req, "--conn", "DEV_100"].map(str::to_owned));

    let exit = run(args, env_in(dir.path(), true), &mut fake);

    Done(exit, sap, fake.3, fake.4)
}
fn run_stateless(req: &str, reply: &str, extra: &[&str], with_rfc: bool) -> Done {
    let dir = tempfile::tempdir().unwrap();
    let now = Rc::new(Cell::new(Duration::ZERO));
    let sap = new_sap(false, &now, Box::new(|_| World::default()));
    let lines: Vec<String> = reply.lines().map(str::to_owned).collect();

    sap.borrow_mut().reply_with = Some(Box::new(move |s| frame(&nonce_of(s), &lines)));

    let mut fake = Fake(sap.clone(), row(req), false, 0, 0);
    let mut args = vec!["abapreach".to_owned(), "transport-log".to_owned()];

    args.extend([req, "--conn", "DEV_100"].map(str::to_owned));
    args.extend(extra.iter().map(|arg| (*arg).to_owned()));

    let exit = run(args, env_in(dir.path(), with_rfc), &mut fake);

    Done(exit, sap, fake.3, fake.4)
}

#[test]
fn transport_log_with_a_lost_run_reply_prints_no_run_hint() {
    let d = run_log_lost("DEVK000001");

    assert_eq!(d.0.code, 1, "{}", d.0.stderr);
    assert!(
        d.0.stderr
            .contains("RUN_UNKNOWN: the reply was lost; the code may have run"),
        "{}",
        d.0.stderr
    );
    assert!(
        !d.0.stderr
            .lines()
            .any(|line| line.starts_with("I: check with abapreach")),
        "{}",
        d.0.stderr
    );
    assert_eq!(d.1.borrow().posts, 1);
    assert!(d.1.borrow().classes.is_empty());
    assert_eq!(d.3, 0, "{}", d.0.stderr);
}

#[test]
fn transport_log_prints_the_request_line_and_one_line_per_step() {
    let reply = "L|0|2024-01-15|10:20:30|DEV|100|E\nL|8|2024-01-16|09:15:00|QAS|100|H\nL|-1|2024-01-15|10:20:32|QAS|100|I\nL|4|2024-01-16|09:15:01|QAS|100||\nL|8998|2024-01-16|10:00:00|PRD|100|I\nEND|5";
    let d = plain("DEVK000001", reply);
    assert_eq!(d.0.code, 0, "{}", d.0.stderr);
    let expected = "REQUEST DEVK000001 status D target QAS owner USER\nDEV E Export 2024-01-15 10:20:30 rc=0\nQAS H Import of Dictionary Objects 2024-01-16 09:15:00 rc=8\nQAS I Import NOT DONE\nQAS | Import not Approved 2024-01-16 09:15:01 rc=4\nPRD I Import 2024-01-16 10:00:00 RUNNING\nSUMMARY: DEV EXPORTED rc=0\nSUMMARY: QAS FAILED rc=8\nSUMMARY: PRD RUNNING rc=-";
    assert_eq!(d.0.stdout, expected);
    assert!(!d.0.stderr.contains("ERROR:"), "{}", d.0.stderr);
    assert_eq!(d.1.borrow().posts, 1);
    assert!(d.1.borrow().classes.is_empty());
    let b = d.1.borrow();
    let p = &b.posted[0];
    assert!(p.contains("TR_READ_GLOBAL_INFO_OF_REQUEST"), "{p}");
    assert!(p.contains("point_to_missing_steps = 'X'."), "{p}");
    assert!(p.contains("detailed_depiction = 'X'."), "{p}");
    assert!(p.contains("iv_trkorr = 'DEVK000001'"), "{p}");
    assert!(p.contains("print( |L\\|"), "{p}");
    assert!(p.contains("ls_step-clientid"), "{p}");
    assert!(p.contains("print( |END\\|"), "{p}");
}
#[test]
fn transport_log_without_a_cofile_prints_no_log() {
    let r = e070(Some(("DEVK000002", "", "D", "", "USER")));
    let d = run_log(r, "END|0", false, 0, "DEVK000002");
    assert_eq!(d.0.code, 0, "{}", d.0.stderr);
    let expected = "REQUEST DEVK000002 status D target - owner USER\nNO LOG";
    assert_eq!(d.0.stdout, expected);
}
#[test]
fn transport_log_stops_before_any_class_for_a_bad_missing_or_task_request() {
    for bad in ["DEVK00001", "DEVX000001", "DEVK00000A", "DEVK000001X"] {
        let d = run_log(e070(None), "END|0", false, 0, bad);
        assert_eq!(d.0.code, 2, "{bad}: {}", d.0.stderr);
        assert_eq!((d.1.borrow().log.len(), d.2, d.3), (0, 0, 0));
    }
    let d = run_log(e070(None), "END|0", false, 0, "DEVK000003");
    assert_eq!(d.0.code, 2, "{}", d.0.stderr);
    let e = &d.0.stderr;
    assert!(e.contains("DEVK000003 does not exist"), "{e}");
    assert!(d.1.borrow().classes.is_empty());
    assert_eq!(d.1.borrow().posts, 0);
    let r = e070(Some(("DEVK000004", "DEVK000003", "D", "QAS", "USER")));
    let d = run_log(r, "END|0", false, 0, "DEVK000004");
    assert_eq!(d.0.code, 2, "{}", d.0.stderr);
    let e = &d.0.stderr;
    assert!(e.contains("is a task, not a request"), "{e}");
    assert!(d.1.borrow().classes.is_empty());
    assert_eq!(d.1.borrow().posts, 0);
}
#[test]
fn transport_log_fails_on_cut_or_malformed_output() {
    let cases = [
        ("cut", "L|0|2024-01-15|10:20:30|DEV|100|E", 0),
        (
            "malformed",
            "L|notanrc|2024-01-15|10:20:30|DEV|100|E\nEND|1",
            0,
        ),
        ("leftover", "L|0|2024-01-15|10:20:30|DEV|100|E", 100),
    ];
    for (name, reply, failing) in cases {
        let d = run_log(row("DEVK000005"), reply, false, failing, "DEVK000005");
        assert_eq!(d.0.code, 1, "{name}: {}", d.0.stderr);
        assert_eq!(
            d.0.stdout, "REQUEST DEVK000005 status D target QAS owner USER",
            "{name}"
        );
        let e = &d.0.stderr;
        if name == "leftover" {
            assert!(e.contains("RUNNER_LEFTOVER"), "{name}: {e}");
            assert!(e.contains("W: "), "{name}: {e}");
        } else {
            assert!(e.contains("ERROR:"), "{name}: {e}");
        }
    }
}
#[test]
fn transport_log_falls_back_to_rfc_when_adt_cannot_be_reached() {
    let r = row("DEVK000006");
    let reply = "L|0|2024-01-15|10:20:30|DEV|100|E\nEND|1";
    let d = run_log(r, reply, true, 0, "DEVK000006");
    assert_eq!(d.0.code, 0, "{}", d.0.stderr);
    let expected = "REQUEST DEVK000006 status D target QAS owner USER\nDEV E Export 2024-01-15 10:20:30 rc=0\nSUMMARY: DEV EXPORTED rc=0";
    assert_eq!(d.0.stdout, expected);
    let note = "NOTE: ADT HTTP failed before anything was written; falling back to RFC SADT";
    assert!(d.0.stderr.contains(note), "{}", d.0.stderr);
    assert_eq!((d.2, d.1.borrow().posts), (1, 1));
    assert!(d.3 >= 1);
    assert!(d.1.borrow().classes.is_empty());
}

#[test]
fn transport_log_falls_back_to_rfc_on_a_stateless_session() {
    let reply = "L|0|2024-01-15|10:20:30|DEV|100|E\nEND|1";
    let d = run_stateless("DEVK000006", reply, &[], true);

    assert_eq!(d.0.code, 0, "{}", d.0.stderr);
    assert_eq!(
        d.0.stdout
            .lines()
            .filter(|line| line.starts_with("REQUEST "))
            .count(),
        1,
        "{}",
        d.0.stdout
    );
    assert_eq!(d.1.borrow().posts, 1);
    assert!(d.3 >= 1);
    assert!(
        d.0.stderr
            .contains("NOTE: ADT HTTP session is stateless on this release"),
        "{}",
        d.0.stderr
    );
}

#[test]
fn transport_log_with_backend_adt_stays_on_a_stateless_session() {
    let reply = "L|0|2024-01-15|10:20:30|DEV|100|E\nEND|1";
    let d = run_stateless("DEVK000007", reply, &["--backend", "adt"], true);

    assert_eq!(d.0.code, 1, "{}", d.0.stderr);
    assert_eq!(
        d.0.stdout,
        "REQUEST DEVK000007 status D target QAS owner USER"
    );
    assert!(
        d.0.stderr
            .contains("ERROR: ADT HTTP session is stateless on this release"),
        "{}",
        d.0.stderr
    );
    assert!(!d.0.stderr.contains("NOTE:"), "{}", d.0.stderr);
    assert_eq!(d.3, 0);
}

#[test]
fn transport_log_without_rfc_stays_on_a_stateless_session() {
    let reply = "L|0|2024-01-15|10:20:30|DEV|100|E\nEND|1";
    let d = run_stateless("DEVK000008", reply, &[], false);

    assert_eq!(d.0.code, 2, "{}", d.0.stderr);
    assert_eq!(
        d.0.stdout,
        "REQUEST DEVK000008 status D target QAS owner USER"
    );
    assert!(
        d.0.stderr
            .contains("STOP: run SNIPPET needs a stateful ADT session or the RFC path"),
        "{}",
        d.0.stderr
    );
    assert!(!d.0.stderr.contains("NOTE:"), "{}", d.0.stderr);
    assert_eq!(d.3, 0);
}

#[test]
fn transport_log_summarises_each_system_with_its_status() {
    let reply = "L|0|2024-01-15|10:00:00|DEV|100|E\n\
L|4|2024-01-15|10:01:00|IMP|100|I\n\
L|5|2024-01-15|10:02:00|BAD|100|I\n\
L|-1|2024-01-15|10:03:00|NEX|100|E\n\
L|0|2024-01-15|10:04:00|SEL|100|<\n\
L|8|2024-01-15|10:05:00|RUN|100|I\n\
L|8998|2024-01-15|10:06:00|RUN|100|H\nEND|7";
    let d = plain("DEVK000007", reply);
    assert_eq!(d.0.code, 0, "{}", d.0.stderr);
    let summaries: Vec<&str> =
        d.0.stdout
            .lines()
            .filter(|line| line.starts_with("SUMMARY:"))
            .collect();
    assert_eq!(
        summaries,
        [
            "SUMMARY: DEV EXPORTED rc=0",
            "SUMMARY: IMP IMPORTED rc=4",
            "SUMMARY: BAD FAILED rc=5",
            "SUMMARY: NEX NOT EXPORTED rc=-",
            "SUMMARY: SEL NOT IMPORTED rc=-",
            "SUMMARY: RUN RUNNING rc=8",
        ]
    );
}
#[test]
fn transport_log_summary_takes_the_last_action_per_step_and_client() {
    let reply = "L|8|2024-01-15|10:00:00|ONE|100|I\n\
L|0|2024-01-15|10:01:00|ONE|100|I\n\
L|8|2024-01-15|10:02:00|TWO|100|I\n\
L|0|2024-01-15|10:03:00|TWO|200|I\nEND|4";
    let d = plain("DEVK000008", reply);
    assert_eq!(d.0.code, 0, "{}", d.0.stderr);
    let summaries: Vec<&str> =
        d.0.stdout
            .lines()
            .filter(|line| line.starts_with("SUMMARY:"))
            .collect();
    assert_eq!(
        summaries,
        ["SUMMARY: ONE IMPORTED rc=0", "SUMMARY: TWO FAILED rc=8",]
    );
}
#[test]
fn transport_log_summary_leaves_out_states_and_uncounted_steps() {
    let reply = "L|8|2024-01-15|10:00:00|SEL|100|<\n\
L|8|2024-01-15|10:01:00|TST|100|P\n\
L|0|2024-01-15|10:02:00|TST|100|I\n\
L|-1|2024-01-15|10:03:00|TST|100|H\nEND|4";
    let d = plain("DEVK000009", reply);
    assert_eq!(d.0.code, 0, "{}", d.0.stderr);
    let summaries: Vec<&str> =
        d.0.stdout
            .lines()
            .filter(|line| line.starts_with("SUMMARY:"))
            .collect();
    assert_eq!(
        summaries,
        [
            "SUMMARY: SEL NOT IMPORTED rc=-",
            "SUMMARY: TST IMPORTED rc=0",
        ]
    );
}
#[test]
fn transport_log_fails_when_the_end_count_differs_from_the_action_lines() {
    let reply = "L|0|2024-01-15|10:20:30|DEV|100|E\nEND|2";
    let d = plain("DEVK000010", reply);
    assert_eq!(d.0.code, 1, "{}", d.0.stderr);
    assert_eq!(
        d.0.stdout,
        "REQUEST DEVK000010 status D target QAS owner USER",
    );
    assert!(d.0.stderr.contains("ERROR:"), "{}", d.0.stderr);
}
#[test]
fn transport_log_prints_not_done_for_the_unfinished_return_codes() {
    let reply = "L|9997|2024-01-15|10:00:00|DEV|100|I\n\
L|9999|2024-01-15|10:01:00|QAS|100|I\n\
L|9996|2024-01-15|10:02:00|PRD|100|I\nEND|3";
    let d = plain("DEVK000011", reply);
    assert_eq!(d.0.code, 0, "{}", d.0.stderr);
    let expected = "REQUEST DEVK000011 status D target QAS owner USER\n\
DEV I Import NOT DONE\n\
QAS I Import NOT DONE\n\
PRD I Import 2024-01-15 10:02:00 rc=9996\n\
SUMMARY: DEV NOT IMPORTED rc=-\n\
SUMMARY: QAS NOT IMPORTED rc=-\n\
SUMMARY: PRD FAILED rc=9996";
    assert_eq!(d.0.stdout, expected);
}
#[test]
fn transport_log_names_the_less_common_steps_and_an_unknown_one() {
    let reply = "L|0|2024-01-15|10:00:00|DEV|100|f\n\
L|0|2024-01-15|10:01:00|DEV|100|(\n\
L|0|2024-01-15|10:02:00|DEV|100|!\n\
L|0|2024-01-15|10:03:00|DEV|100|z\nEND|4";
    let d = plain("DEVK000012", reply);
    assert_eq!(d.0.code, 0, "{}", d.0.stderr);
    let expected = "REQUEST DEVK000012 status D target QAS owner USER\n\
DEV f Checks at Operating System Level 2024-01-15 10:00:00 rc=0\n\
DEV ( Continued in another Transport Group 2024-01-15 10:01:00 rc=0\n\
DEV ! Import Finished 2024-01-15 10:02:00 rc=0\n\
DEV z unknown step 2024-01-15 10:03:00 rc=0\n\
SUMMARY: DEV NOT IMPORTED rc=0";
    assert_eq!(d.0.stdout, expected);
}

// ---- MCP tool ------------------------------------------------------------------------------------

const OFF: &str = r#"{"mcp_write":"off"}"#;
const CONFIRM: &str = r#"{"mcp_write":"confirm"}"#;
const TOKEN: &str = r#"{"mcp_write":"token"}"#;

struct RecordingSession {
    can: bool,
    forms: usize,
}

impl RecordingSession {
    fn new() -> Self {
        Self {
            can: true,
            forms: 0,
        }
    }
}

impl Session for RecordingSession {
    fn can_elicit(&self) -> bool {
        self.can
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
        self.forms += 1;
        Answer::Declined
    }

    fn log(&mut self, _: &str) {}
}

fn mcp_env(dir: &Path, policies: &str) -> BTreeMap<String, String> {
    let path = dir.join("connections.json");
    let config = format!(
        r#"{{"policies":{policies},"servers":[{{"systemId":"DEV","host":"example.com","port":443,"clients":["100"],"rfc":{{"ashost":"example.com","sysnr":"00"}},"runner_prefix":"YTEST_ABAPREACH_RUN_"}}]}}"#
    );
    fs::write(&path, config).unwrap();
    BTreeMap::from([
        ("ABAP_CONNECTIONS".into(), path.display().to_string()),
        ("DEV_100_USER".into(), "user".into()),
        ("DEV_100_PASS".into(), "secret-pw".into()),
    ])
}

struct McpDone {
    result: ToolResult,
    sap: Shared,
    adt_opened: usize,
    rfc_opened: usize,
    asked: usize,
}

fn mcp_log(
    row: String,
    reply: &str,
    fail: bool,
    failing: usize,
    req: &str,
    policies: &str,
) -> McpDone {
    let dir = tempfile::tempdir().unwrap();
    let now = Rc::new(Cell::new(Duration::ZERO));
    let sap = new_sap(true, &now, Box::new(|_| World::default()));
    let lines: Vec<String> = reply.lines().map(str::to_owned).collect();
    sap.borrow_mut().failing_deletes = failing;
    sap.borrow_mut().reply_with = Some(Box::new(move |s| frame(&nonce_of(s), &lines)));
    let env = mcp_env(dir.path(), policies);
    let config = Config::load(ConfigPaths::from_env(&env).unwrap(), &env).unwrap();
    let mut fake = Fake(sap.clone(), row, fail, 0, 0);
    let mut session = RecordingSession::new();
    let arguments = json!({"conn": "DEV_100", "tr": req});
    let result = {
        let mut tools = McpTools::new(
            ReadTools::new(config, env.clone(), &mut fake),
            TokenGate::new(),
        );

        tools.call_in(
            "abap_transport_log",
            arguments.as_object().unwrap(),
            &mut session,
        )
    };
    let (adt_opened, rfc_opened) = (fake.3, fake.4);

    McpDone {
        result,
        sap,
        adt_opened,
        rfc_opened,
        asked: session.forms,
    }
}

#[test]
fn abap_transport_log_returns_the_cli_lines_without_question_or_token() {
    let reply = "L|0|2024-01-15|10:20:30|DEV|100|E\nL|8|2024-01-16|09:15:00|QAS|100|H\nEND|2";
    let cli = plain("DEVK000101", reply);
    assert_eq!(cli.0.code, 0, "{}", cli.0.stderr);

    for policies in [CONFIRM, TOKEN, r#"{"mcp_write":"token","run":"off"}"#] {
        let done = mcp_log(row("DEVK000101"), reply, false, 0, "DEVK000101", policies);
        let result = &done.result;

        assert!(!result.is_error, "{policies}: {}", result.text);
        assert_eq!(result.structured["output"], cli.0.stdout, "{policies}");
        assert_eq!(
            result
                .structured
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["exit", "notes", "output", "status"],
            "{policies}: no parsed fields"
        );
        assert_eq!(result.structured["status"], Value::Null, "{policies}");
        assert!(result.structured.get("plan_token").is_none(), "{policies}");
        assert_eq!(result.structured["exit"], 0, "{policies}");
        assert_eq!(done.asked, 0, "{policies}");
        let sap = done.sap.borrow();

        assert_eq!(sap.posts, 1, "{policies}");
        assert!(sap.classes.is_empty(), "{policies}");
        assert_eq!(
            sap.log
                .iter()
                .filter(|(_, line)| line == "POST /sap/bc/adt/oo/classes")
                .count(),
            1,
            "{policies}: one class created"
        );
        assert_eq!(
            sap.log
                .iter()
                .filter(|(_, line)| line.starts_with("DELETE /sap/bc/adt/oo/classes/"))
                .count(),
            1,
            "{policies}: one class removed"
        );
        assert!(done.rfc_opened == 0, "{policies}");
        assert!(done.adt_opened > 0, "{policies}");
    }
}

#[test]
fn abap_transport_log_with_mcp_write_off_is_refused_and_opens_nothing() {
    let done = mcp_log(row("DEVK000102"), "END|0", false, 0, "DEVK000102", OFF);
    let result = &done.result;

    assert!(result.is_error);
    assert_eq!(
        result.text,
        "STOP: reading a transport log needs a temporary class; mcp_write is off for DEV_100"
    );
    assert_eq!((done.adt_opened, done.rfc_opened), (0, 0));
    assert_eq!(done.sap.borrow().posts, 0);
    assert!(done.sap.borrow().classes.is_empty());
}

#[test]
fn abap_transport_log_stops_before_any_class_for_a_malformed_or_task_number() {
    let bad = mcp_log(e070(None), "END|0", false, 0, "DEVK001", CONFIRM);
    assert!(bad.result.is_error);
    assert!(
        bad.result
            .text
            .contains("request number must be [A-Z0-9]{3}K[0-9]{6}"),
        "{}",
        bad.result.text
    );
    assert_eq!((bad.adt_opened, bad.rfc_opened), (0, 0));
    assert_eq!(bad.sap.borrow().posts, 0);

    let task = e070(Some(("DEVK000104", "DEVK000103", "D", "QAS", "USER")));
    let done = mcp_log(task, "END|0", false, 0, "DEVK000104", CONFIRM);
    assert!(done.result.is_error);
    assert!(
        done.result.text.contains("is a task, not a request"),
        "{}",
        done.result.text
    );
    assert_eq!(done.sap.borrow().posts, 0);
    assert!(done.sap.borrow().classes.is_empty());
    assert_eq!(done.asked, 0);
}

#[test]
fn abap_transport_log_cut_output_is_an_error_without_a_summary() {
    let done = mcp_log(
        row("DEVK000105"),
        "L|0|2024-01-15|10:20:30|DEV|100|E",
        false,
        0,
        "DEVK000105",
        CONFIRM,
    );
    let result = &done.result;

    assert!(result.is_error);
    assert_eq!(result.structured["status"], Value::Null);
    assert_eq!(result.structured["exit"], 1);
    assert_eq!(
        result.structured["output"],
        "REQUEST DEVK000105 status D target QAS owner USER"
    );
    assert!(!result.text.contains("SUMMARY"), "{}", result.text);
    assert!(result.text.contains("ERROR:"), "{}", result.text);
}

#[test]
fn abap_transport_log_names_a_class_that_stays_in_runner_leftovers() {
    let reply = "L|0|2024-01-15|10:20:30|DEV|100|E\nEND|1";
    let done = mcp_log(row("DEVK000106"), reply, false, 100, "DEVK000106", CONFIRM);
    let result = &done.result;
    let leftover = result.structured["runner_leftover"]
        .as_str()
        .unwrap_or_default();
    let stays: Vec<String> = done.sap.borrow().classes.keys().cloned().collect();

    assert!(result.is_error, "{}", result.text);
    assert!(
        leftover.starts_with("YTEST_ABAPREACH_RUN_"),
        "{}",
        result.structured
    );
    assert_eq!(
        result.structured["runner_leftovers"],
        json!([leftover]),
        "{}",
        result.structured
    );
    assert!(stays.contains(&leftover.to_owned()), "{stays:?} {leftover}");
    assert!(result.text.contains("RUNNER_LEFTOVER:"), "{}", result.text);
}

#[test]
fn abap_transport_log_holds_the_slot_and_is_not_read_only() {
    assert!(READ_TOOLS.contains(&"abap_transport_log"));
    assert!(holds_slot("abap_transport_log", None));
    assert!(holds_slot("abap_transport_log", Some(&Map::new())));

    for tools in [tool_list(false), tool_list(true)] {
        let tool = tools
            .iter()
            .find(|tool| tool["name"] == "abap_transport_log")
            .unwrap();

        assert_eq!(tool["annotations"]["readOnlyHint"], false);
        assert_eq!(tool["annotations"]["destructiveHint"], false);
        assert!(
            tool["description"]
                .as_str()
                .unwrap()
                .contains("creates and removes a temporary class in $TMP"),
            "{tool}"
        );
    }
}

#[test]
fn abap_transport_log_refuses_a_payload_that_holds_a_secret() {
    let reply = "L|0|2024-01-15|10:20:30|secret-pw|100|E\nEND|1";
    let done = mcp_log(row("DEVK000108"), reply, false, 0, "DEVK000108", CONFIRM);
    let result = &done.result;

    assert!(result.is_error);
    assert_eq!(
        result.structured["output"],
        "REJECTED: payload contains a configured secret"
    );
    assert!(
        result
            .text
            .starts_with("REJECTED: payload contains a configured secret"),
        "{}",
        result.text
    );
    assert!(!result.text.contains("secret-pw"), "{}", result.text);
    assert!(!result.structured.to_string().contains("secret-pw"));
    assert_eq!(result.structured["status"], Value::Null);
}
