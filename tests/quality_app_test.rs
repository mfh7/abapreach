//! `inactive`, `activate` and `aunit` through the application: argument parsing, the policy `run`,
//! the local stops before any connection, and the routed outcome. A scripted ADT answers.

mod common;

use abapreach::config::Connection;
use abapreach::transport::{Response, SadtTransport, TransportError};
use abapreach::{Exit, Factories, RfcLibraryInfo, run};
use common::{ScriptedTransport, preview};
use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::path::Path;
use std::rc::Rc;

const INACTIVE: &str = include_str!("fixtures/m7/inactive-objects-assumed.xml");
const CLEAN: &str = include_str!("fixtures/m7/aunit-result-clean-assumed.xml");
const FAILED: &str = include_str!("fixtures/m7/aunit-result-failed-assumed.xml");
const ATC_CUSTOMIZING: &str = include_str!("fixtures/m7/atc-customizing.xml");
const ATC_RUN: &str = include_str!("fixtures/m7/atc-run.xml");
const ATC_WORKLIST: &str = include_str!("fixtures/m7/atc-worklist.xml");
const ATC_WORKLIST_ID: &str = "00000000000000000000000000000001";

type Opened = Result<Box<dyn SadtTransport>, TransportError>;
type Reply = Result<Response, TransportError>;

struct Shared(Rc<RefCell<ScriptedTransport>>);

impl SadtTransport for Shared {
    fn request(
        &mut self,
        request: abapreach::transport::Request,
    ) -> Result<Response, TransportError> {
        self.0.borrow_mut().request(request)
    }

    fn close(&mut self) -> Result<(), TransportError> {
        self.0.borrow_mut().close()
    }
}

/// A session whose first reply sets no context cookie: the stateless ADT HTTP of a 7.40 system.
struct Stateless(Rc<RefCell<ScriptedTransport>>);

impl SadtTransport for Stateless {
    fn request(
        &mut self,
        request: abapreach::transport::Request,
    ) -> Result<Response, TransportError> {
        self.0.borrow_mut().request(request)
    }

    fn close(&mut self) -> Result<(), TransportError> {
        self.0.borrow_mut().close()
    }

    fn stateful_supported(&self) -> Option<bool> {
        Some(false)
    }
}

#[derive(Default)]
struct Fake {
    adt: VecDeque<Opened>,
    rfc: VecDeque<Opened>,
    adt_opened: usize,
    rfc_opened: usize,
}

impl Factories for Fake {
    fn adt(&mut self, _: &Connection) -> Opened {
        self.adt_opened += 1;
        self.adt.pop_front().expect("unexpected ADT connect")
    }

    fn rfc(&mut self, _: &Connection) -> Opened {
        self.rfc_opened += 1;
        self.rfc.pop_front().expect("unexpected RFC connect")
    }

    fn rfc_library(&mut self, _: &Connection) -> Result<RfcLibraryInfo, String> {
        unreachable!("no library probe")
    }

    fn rfc_ping(&mut self, _: &Connection) -> Result<(), TransportError> {
        unreachable!("no ping")
    }
}

fn env(directory: &Path, policies: &str) -> BTreeMap<String, String> {
    let config = format!(
        r#"{{"servers":[{{"systemId":"DEV","host":"example.com","port":443,"clients":["100"],"rfc":{{"ashost":"example.com","sysnr":"00"}},"policies":{policies}}}]}}"#
    );

    fs::write(directory.join("connections.json"), config).unwrap();

    BTreeMap::from([
        (
            "ABAP_CONNECTIONS".to_owned(),
            directory.join("connections.json").display().to_string(),
        ),
        ("DEV_100_USER".to_owned(), "devuser".to_owned()),
        ("DEV_100_PASS".to_owned(), "secret-pw".to_owned()),
    ])
}

fn go(args: &[&str], policies: &str, fake: &mut Fake) -> Exit {
    let directory = tempfile::tempdir().unwrap();
    let mut all = vec!["abapreach".to_owned()];

    all.extend(args.iter().map(|arg| (*arg).to_owned()));
    run(all, env(directory.path(), policies), fake)
}

fn adt(replies: Vec<Reply>) -> (Rc<RefCell<ScriptedTransport>>, Opened) {
    let cell = Rc::new(RefCell::new(ScriptedTransport::replies(replies)));

    (cell.clone(), Ok(Box::new(Shared(cell))))
}

fn stateless(replies: Vec<Reply>) -> (Rc<RefCell<ScriptedTransport>>, Opened) {
    let cell = Rc::new(RefCell::new(ScriptedTransport::replies(replies)));

    (cell.clone(), Ok(Box::new(Stateless(cell))))
}

fn client(category: &str) -> Reply {
    Ok(Response::text(
        200,
        preview(&[("CCCATEGORY", &[Some(category)])]),
    ))
}

fn ok(body: &str) -> Reply {
    Ok(Response::text(200, body))
}

fn atc_global_row(name: &str) -> Reply {
    Ok(Response::text(
        200,
        preview(&[("CHECKVNAME", &[Some(name)]), ("CIUSER", &[None])]),
    ))
}

#[track_caller]
fn assert_stops_before_connecting(args: &[&str], policies: &str, needle: &str) {
    let mut fake = Fake::default();
    let exit = go(args, policies, &mut fake);

    assert_eq!(exit.code, 2, "{args:?}: {}", exit.stderr);
    assert!(exit.stderr.starts_with("STOP: "), "{}", exit.stderr);
    assert!(exit.stderr.contains(needle), "{}", exit.stderr);
    assert_eq!((fake.adt_opened, fake.rfc_opened), (0, 0), "{args:?}");
}

#[test]
fn inactive_lists_the_own_entries_through_the_router() {
    let (sap, opened) = adt(vec![ok(INACTIVE)]);
    let mut fake = Fake::default();

    fake.adt.push_back(opened);

    let exit = go(&["inactive", "--conn", "dev_100"], "{}", &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert!(exit.stdout.contains("PROG/P ZTEST_MAIN DEVUSER"));
    assert!(!exit.stdout.contains("ZOTHER"));
    assert_eq!(sap.borrow().calls.len(), 1);
    assert_eq!(sap.borrow().closes, 1);
}

#[test]
fn inactive_all_asks_for_every_user() {
    let (sap, opened) = adt(vec![ok(INACTIVE)]);
    let mut fake = Fake::default();

    fake.adt.push_back(opened);

    let exit = go(&["inactive", "--all", "--conn", "dev_100"], "{}", &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert!(exit.stdout.contains("PROG/P ZOTHER OTHERUSER"));
    assert!(sap.borrow().calls[0].uri.ends_with("?USERNAME=*"));
}

#[test]
fn activate_stops_locally_on_a_bad_argument() {
    for (args, needle) in [
        (
            vec!["activate", "FUGR/F:ZFG", "--conn", "dev_100"],
            "FUGR/F is refused",
        ),
        (
            vec!["activate", "TABL/DT:ZTAB", "--conn", "dev_100"],
            "DDIC",
        ),
        (
            vec!["activate", "PROG/P:SAPMSYST", "--conn", "dev_100"],
            "Z and Y",
        ),
        (
            vec!["activate", "PROG/P:ZA", "PROG/P:za", "--conn", "dev_100"],
            "named twice",
        ),
    ] {
        assert_stops_before_connecting(&args, "{}", needle);
    }

    let mut fake = Fake::default();
    let exit = go(&["activate", "--conn", "dev_100"], "{}", &mut fake);

    assert_eq!(exit.code, 2);
    assert_eq!(fake.adt_opened, 0);
}

#[test]
fn activate_simulate_runs_the_checks_and_activates_nothing() {
    let (sap, opened) = adt(vec![client("T"), ok(INACTIVE)]);
    let mut fake = Fake::default();

    fake.adt.push_back(opened);

    let exit = go(
        &[
            "activate",
            "PROG/P:ztest_main",
            "--simulate",
            "--conn",
            "dev_100",
        ],
        "{}",
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert!(
        exit.stdout
            .starts_with("SIMULATED_OK PROG/P:ZTEST_MAIN user DEVUSER")
    );
    assert!(
        sap.borrow()
            .calls
            .iter()
            .all(|call| !call.uri.contains("activation?"))
    );
}

#[test]
fn activate_refuses_a_productive_client_with_exit_1_and_sends_nothing_else() {
    let (sap, opened) = adt(vec![client("P")]);
    let mut fake = Fake::default();

    fake.adt.push_back(opened);

    let exit = go(
        &["activate", "PROG/P:ZTEST_MAIN", "--conn", "dev_100"],
        "{}",
        &mut fake,
    );

    assert_eq!(exit.code, 1);
    assert!(
        exit.stderr
            .starts_with("REJECTED: client 100 is productive")
    );
    assert_eq!(sap.borrow().calls.len(), 1);
}

#[test]
fn activate_runs_and_proves_through_the_application() {
    let without = INACTIVE
        .split("<ioc:entry>")
        .filter(|chunk| !chunk.contains("name=\"ZTEST_MAIN\""))
        .collect::<Vec<_>>()
        .join("<ioc:entry>");
    let (_, opened) = adt(vec![
        client("T"),
        ok(INACTIVE),
        Ok(Response::empty(200)),
        ok(&without),
    ]);
    let mut fake = Fake::default();

    fake.adt.push_back(opened);

    let exit = go(
        &["activate", "PROG/P:ZTEST_MAIN", "--conn", "dev_100"],
        "{}",
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(
        exit.stdout,
        "ACTIVE PROG/P:ZTEST_MAIN\nSUMMARY: 1 ACTIVE, 0 INACTIVE"
    );
}

#[test]
fn aunit_stops_locally_on_a_bad_scope() {
    for args in [
        vec!["aunit", "--conn", "dev_100"],
        vec!["aunit", "PROG", "SAPMSYST", "--conn", "dev_100"],
        vec![
            "aunit",
            "PROG",
            "ZP",
            "--package",
            "ZPKG",
            "--conn",
            "dev_100",
        ],
        vec![
            "aunit",
            "--package",
            "ZPKG",
            "--tr",
            "DEVK900001",
            "--conn",
            "dev_100",
        ],
        vec!["aunit", "--package", "Z PKG", "--conn", "dev_100"],
        vec!["aunit", "PROG", "--conn", "dev_100"],
        vec!["aunit", "TABL", "ZT", "--conn", "dev_100"],
    ] {
        assert_stops_before_connecting(&args, "{}", "");
    }
}

#[test]
fn the_policy_run_off_refuses_aunit_before_any_connection() {
    assert_stops_before_connecting(
        &["aunit", "CLAS", "ZCL_TEST", "--conn", "dev_100"],
        r#"{"run":"off"}"#,
        "policy run",
    );
}

#[test]
fn the_policy_run_plan_and_direct_both_allow_aunit_without_a_plan_file() {
    for policy in [r#"{"run":"plan"}"#, r#"{"run":"direct"}"#, "{}"] {
        let (_, opened) = adt(vec![client("T"), ok("<class/>"), ok(CLEAN)]);
        let mut fake = Fake::default();

        fake.adt.push_back(opened);

        let exit = go(
            &["aunit", "CLAS", "ZCL_TEST", "--conn", "dev_100"],
            policy,
            &mut fake,
        );

        assert_eq!(exit.code, 0, "{policy}: {}", exit.stderr);
        assert_eq!(exit.stdout, "TESTS: 2 methods, 0 alerts\nAUNIT: ACTIVE");
    }
}

#[test]
fn failed_tests_exit_1_and_a_productive_client_runs_nothing() {
    let (_, opened) = adt(vec![client("T"), ok("<class/>"), ok(FAILED)]);
    let mut fake = Fake::default();

    fake.adt.push_back(opened);

    let exit = go(
        &["aunit", "CLAS", "ZCL_TEST", "--conn", "dev_100"],
        "{}",
        &mut fake,
    );

    assert_eq!(exit.code, 1);
    assert!(exit.stdout.ends_with("AUNIT: REJECTED"));

    let (sap, opened) = adt(vec![client("P")]);
    let mut fake = Fake::default();

    fake.adt.push_back(opened);

    let exit = go(
        &["aunit", "CLAS", "ZCL_TEST", "--conn", "dev_100"],
        "{}",
        &mut fake,
    );

    assert_eq!(exit.code, 1);
    assert!(exit.stderr.contains("productive"));
    assert_eq!(sap.borrow().calls.len(), 1);
}

#[test]
fn a_connection_that_never_opens_falls_back_to_rfc_before_anything_is_sent() {
    let mut fake = Fake::default();

    fake.adt.push_back(Err(TransportError::PreSendConnectivity(
        "no route".to_owned(),
    )));

    let (_, rfc) = adt(vec![ok(INACTIVE)]);

    fake.rfc.push_back(rfc);

    let exit = go(&["inactive", "--conn", "dev_100"], "{}", &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 1));
}

#[test]
fn the_policy_keys_are_known_and_a_bad_value_stops_the_load() {
    let mut fake = Fake::default();
    let exit = go(
        &["inactive", "--conn", "dev_100"],
        r#"{"run":"sometimes"}"#,
        &mut fake,
    );

    assert_eq!(exit.code, 2);
    assert_eq!(fake.adt_opened, 0);

    let exit = go(
        &["inactive", "--conn", "dev_100"],
        r#"{"mcp_run":"token"}"#,
        &mut fake,
    );

    assert_eq!(exit.code, 2);
}

// ---- a stateless ADT HTTP session ------------------------------------------------------------------

#[track_caller]
fn assert_left_for_rfc(exit: &Exit, fake: &Fake, adt: &Rc<RefCell<ScriptedTransport>>) {
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert!(
        exit.stdout.starts_with("backend: rfc\nreason: "),
        "{}",
        exit.stdout
    );
    assert!(
        exit.stderr
            .contains("NOTE: ADT HTTP session is stateless on this release"),
        "{}",
        exit.stderr
    );
    assert!(
        exit.stderr.contains(
            "NOTE: ADT HTTP failed before anything was written; falling back to RFC SADT"
        ),
        "{}",
        exit.stderr
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 1));
    // Only the first read reached the stateless session; nothing was written there.
    assert_eq!(adt.borrow().calls.len(), 1);
    assert!(
        adt.borrow()
            .calls
            .iter()
            .all(|call| call.method == "POST" || call.method == "GET")
    );
}

#[test]
fn aunit_leaves_a_stateless_http_session_for_rfc_before_reading_the_object() {
    // The stateless session would answer 404 for an object that exists.
    let (adt, opened) = stateless(vec![client("T"), Ok(Response::text(404, ""))]);
    let (_, rfc) = self::adt(vec![client("T"), ok("<class/>"), ok(CLEAN)]);
    let mut fake = Fake::default();

    fake.adt.push_back(opened);
    fake.rfc.push_back(rfc);

    let exit = go(
        &["aunit", "CLAS", "ZCL_TEST", "--conn", "dev_100"],
        "{}",
        &mut fake,
    );

    assert_left_for_rfc(&exit, &fake, &adt);
    assert!(exit.stdout.ends_with("AUNIT: ACTIVE"), "{}", exit.stdout);
    assert!(!exit.stdout.contains("does not exist"));
}

#[test]
fn activate_and_inactive_leave_a_stateless_http_session_for_rfc() {
    let (adt, opened) = stateless(vec![client("T")]);
    let (_, rfc) = self::adt(vec![client("T"), ok(INACTIVE)]);
    let mut fake = Fake::default();

    fake.adt.push_back(opened);
    fake.rfc.push_back(rfc);

    let exit = go(
        &[
            "activate",
            "PROG/P:ztest_main",
            "--simulate",
            "--conn",
            "dev_100",
        ],
        "{}",
        &mut fake,
    );

    assert_left_for_rfc(&exit, &fake, &adt);
    assert!(
        exit.stdout
            .contains("SIMULATED_OK PROG/P:ZTEST_MAIN user DEVUSER")
    );

    let (adt, opened) = stateless(vec![ok("<empty/>")]);
    let (_, rfc) = self::adt(vec![ok(INACTIVE)]);
    let mut fake = Fake::default();

    fake.adt.push_back(opened);
    fake.rfc.push_back(rfc);

    let exit = go(&["inactive", "--conn", "dev_100"], "{}", &mut fake);

    assert_left_for_rfc(&exit, &fake, &adt);
    assert!(
        exit.stdout.contains("PROG/P ZTEST_MAIN DEVUSER"),
        "{}",
        exit.stdout
    );
}

#[test]
fn backend_pins_aunit_activate_and_inactive() {
    for args in [
        vec!["inactive", "--backend", "rfc", "--conn", "dev_100"],
        vec![
            "aunit",
            "CLAS",
            "ZCL_TEST",
            "--backend",
            "rfc",
            "--conn",
            "dev_100",
        ],
    ] {
        let (_, rfc) = adt(vec![client("T"), ok(INACTIVE), ok("<class/>"), ok(CLEAN)]);
        let mut fake = Fake::default();

        fake.rfc.push_back(rfc);

        let exit = go(&args, "{}", &mut fake);

        assert_eq!(exit.code, 0, "{args:?}: {}", exit.stderr);
        assert_eq!((fake.adt_opened, fake.rfc_opened), (0, 1), "{args:?}");
        assert!(
            exit.stdout
                .starts_with("backend: rfc\nreason: explicit --backend")
        );
    }

    // A pinned ADT session is never left, and its 404 is not taken for a missing object.
    let (_, opened) = stateless(vec![client("T"), Ok(Response::text(404, ""))]);
    let mut fake = Fake::default();

    fake.adt.push_back(opened);

    let exit = go(
        &[
            "aunit",
            "CLAS",
            "ZCL_TEST",
            "--backend",
            "adt",
            "--conn",
            "dev_100",
        ],
        "{}",
        &mut fake,
    );

    assert_eq!(exit.code, 1, "{}", exit.stdout);
    assert!(exit.stderr.contains("stateless"), "{}", exit.stderr);
    assert!(!exit.stdout.contains("does not exist"), "{}", exit.stdout);
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 0));
}

// ---- atc -------------------------------------------------------------------------------------------

#[test]
fn atc_runs_one_object_through_the_router_and_prints_the_report() {
    let expected = concat!(
        "2 CLAS YTEST_ABAPREACH_ATC PROBE:3 Extended Program Check (SLIN): ",
        "The line contains a BREAK-POINT statement.\n",
        "ATC: 1 findings (0 priority 1, 1 priority 2, 0 priority 3)",
    );

    for (policy, variant, expected_variant) in [
        ("{}", None, "DEFAULT"),
        (r#"{"write":"off"}"#, Some("zvar"), "ZVAR"),
    ] {
        let mut replies = vec![client("T"), ok("<class/>")];

        if variant.is_none() {
            replies.push(ok(ATC_CUSTOMIZING));
        }

        replies.extend([
            atc_global_row(expected_variant),
            ok(ATC_WORKLIST_ID),
            ok(ATC_RUN),
            ok(ATC_WORKLIST),
        ]);

        let (sap, opened) = adt(replies);
        let mut fake = Fake::default();

        fake.adt.push_back(opened);

        let mut args = vec!["atc", "CLAS", "YTEST_ABAPREACH_ATC"];
        if let Some(variant) = variant {
            args.extend(["--variant", variant]);
        }
        args.extend(["--conn", "dev_100"]);

        let exit = go(&args, policy, &mut fake);

        assert_eq!(exit.code, 0, "{variant:?}: {}", exit.stderr);
        assert_eq!(exit.stdout, expected, "{variant:?}");
        assert_eq!(exit.stderr, "", "{variant:?}");
        assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 0), "{variant:?}");

        let sap = sap.borrow();
        let customizing_reads = sap
            .calls
            .iter()
            .filter(|call| call.uri == "/sap/bc/adt/atc/customizing")
            .count();
        let expected_reads = if variant.is_none() { 1 } else { 0 };

        assert_eq!(customizing_reads, expected_reads, "{variant:?}");
        assert!(
            sap.calls.iter().any(|call| call.uri
                == format!("/sap/bc/adt/atc/worklists?checkVariant={expected_variant}")),
            "{variant:?}"
        );
        assert_eq!(sap.closes, 1, "{variant:?}");
    }
}

#[test]
fn atc_checks_the_objects_of_a_package_or_a_request_in_one_run() {
    let (sap, opened) = adt(vec![
        client("T"),
        ok(&preview(&[
            ("OBJECT", &[Some("CLAS"), Some("CLAS")]),
            ("OBJ_NAME", &[Some("ZCL_ONE"), Some("ZCL_TWO")]),
        ])),
        ok("<class/>"),
        ok("<class/>"),
        atc_global_row("ZVAR"),
        ok(ATC_WORKLIST_ID),
        ok(ATC_RUN),
        ok(ATC_WORKLIST),
    ]);
    let mut fake = Fake::default();

    fake.adt.push_back(opened);

    let exit = go(
        &[
            "atc",
            "--package",
            "ZPKG",
            "--variant",
            "ZVAR",
            "--conn",
            "dev_100",
        ],
        "{}",
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);

    let sap = sap.borrow();
    let runs: Vec<_> = sap
        .calls
        .iter()
        .filter(|call| call.uri.starts_with("/sap/bc/adt/atc/runs"))
        .collect();

    assert_eq!(runs.len(), 1);

    let body = String::from_utf8_lossy(&runs[0].body);

    assert!(body.contains("/sap/bc/adt/oo/classes/zcl_one"), "{body}");
    assert!(body.contains("/sap/bc/adt/oo/classes/zcl_two"), "{body}");

    let (sap, opened) = adt(vec![
        client("T"),
        ok(&preview(&[("TRKORR", &[Some("DEVK900001")])])),
        ok(&preview(&[
            ("PGMID", &[Some("R3TR")]),
            ("OBJECT", &[Some("CLAS")]),
            ("OBJ_NAME", &[Some("ZCL_ASSIGN")]),
        ])),
        ok("<class/>"),
        atc_global_row("ZVAR"),
        ok(ATC_WORKLIST_ID),
        ok(ATC_RUN),
        ok(ATC_WORKLIST),
    ]);
    let mut fake = Fake::default();

    fake.adt.push_back(opened);

    let exit = go(
        &[
            "atc",
            "--tr",
            "DEVK900001",
            "--variant",
            "ZVAR",
            "--conn",
            "dev_100",
        ],
        "{}",
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);

    let sap = sap.borrow();
    let runs: Vec<_> = sap
        .calls
        .iter()
        .filter(|call| call.uri.starts_with("/sap/bc/adt/atc/runs"))
        .collect();

    assert_eq!(runs.len(), 1);

    let body = String::from_utf8_lossy(&runs[0].body);

    assert!(body.contains("/sap/bc/adt/oo/classes/zcl_assign"), "{body}");
}

#[test]
fn atc_stops_locally_on_a_bad_scope() {
    for args in [
        vec!["atc", "--conn", "dev_100"],
        vec!["atc", "--package", "Z PKG", "--conn", "dev_100"],
        vec![
            "atc",
            "--package",
            "ZPKG",
            "--tr",
            "DEVK900001",
            "--conn",
            "dev_100",
        ],
    ] {
        assert_stops_before_connecting(&args, "{}", "");
    }
}

#[test]
fn atc_is_refused_before_any_connection_when_run_is_off_or_the_name_is_bad() {
    assert_stops_before_connecting(
        &["atc", "PROG", "SAPMSYST", "--conn", "dev_100"],
        r#"{"run":"off"}"#,
        "atc is off for DEV_100 (policy run)",
    );
    assert_stops_before_connecting(
        &["atc", "PROG", "SAPMSYST", "--conn", "dev_100"],
        "{}",
        "only plain Z and Y objects are tested: SAPMSYST",
    );
    assert_stops_before_connecting(
        &["atc", "--package", "Z PKG", "--conn", "dev_100"],
        r#"{"run":"off"}"#,
        "atc is off for DEV_100 (policy run)",
    );
}

#[test]
fn atc_leaves_a_stateless_http_session_for_rfc() {
    let (adt, opened) = stateless(vec![client("T")]);
    let (_, rfc) = self::adt(vec![
        client("T"),
        ok("<class/>"),
        ok(ATC_CUSTOMIZING),
        atc_global_row("DEFAULT"),
        ok(ATC_WORKLIST_ID),
        ok(ATC_RUN),
        ok(ATC_WORKLIST),
    ]);
    let mut fake = Fake::default();

    fake.adt.push_back(opened);
    fake.rfc.push_back(rfc);

    let exit = go(
        &["atc", "CLAS", "YTEST_ABAPREACH_ATC", "--conn", "dev_100"],
        "{}",
        &mut fake,
    );

    assert_left_for_rfc(&exit, &fake, &adt);
    assert!(
        exit.stdout.ends_with(concat!(
            "2 CLAS YTEST_ABAPREACH_ATC PROBE:3 Extended Program Check (SLIN): ",
            "The line contains a BREAK-POINT statement.\n",
            "ATC: 1 findings (0 priority 1, 1 priority 2, 0 priority 3)",
        )),
        "{}",
        exit.stdout
    );
}
