mod common;
mod replay;

use abapreach::cli::{Cli, Command, DeleteKind};
use abapreach::config::Connection;
use abapreach::operation::deploy::{CancelFlag, InterruptAction};
use abapreach::transport::http::HttpTransport;
use abapreach::transport::rfc::{FakeRfcApi, RfcEndpointResponse, RfcTransport};
use abapreach::transport::{Response, SadtTransport, TableCall, TableRows, TransportError};
use abapreach::{Exit, Factories, RfcLibraryIdentity, RfcLibraryInfo, run};
use clap::Parser;
use common::ScriptedTransport;
use replay::{Step, fx, no_inactive, replay};
use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::path::Path;
use std::rc::Rc;

const WARNING: &str = "WARNING: connection DEV_100 uses insecure TLS or HTTP.";
const NO_STATEFUL_SESSION: &str = "ADT HTTP stateful session unavailable (no sap-contextid)";
const V1_HASH: &str = "63886692bf652fa419147f746d6b7760d6c991606fa9603d8ade3caf08ac7c64";
const SOURCE_URI: &str =
    "/sap/bc/adt/programs/programs/ytest_abapreach01/source/main?version=active";

struct Shared<T>(Rc<RefCell<T>>);

impl<T: SadtTransport> SadtTransport for Shared<T> {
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
        self.0.borrow().stateful_supported()
    }

    fn read_table_function(&mut self, call: &TableCall) -> Result<TableRows, TransportError> {
        self.0.borrow_mut().read_table_function(call)
    }
}

/// Raises Ctrl-C when DELETE has entered its lock scope, as the real signal handler does.
struct InterruptOnLock {
    inner: ScriptedTransport,
    cancel: CancelFlag,
    actions: Vec<InterruptAction>,
}

impl SadtTransport for InterruptOnLock {
    fn request(
        &mut self,
        request: abapreach::transport::Request,
    ) -> Result<Response, TransportError> {
        if request.uri.contains("_action=LOCK") {
            self.actions.push(self.cancel.on_interrupt());
        }

        self.inner.request(request)
    }

    fn close(&mut self) -> Result<(), TransportError> {
        self.inner.close()
    }
}

type Opened = Result<Box<dyn SadtTransport>, TransportError>;

#[derive(Default)]
struct Fake {
    adt: VecDeque<Opened>,
    rfc: VecDeque<Opened>,
    library: VecDeque<Result<RfcLibraryInfo, String>>,
    ping: VecDeque<Result<(), TransportError>>,
    adt_opened: usize,
    rfc_opened: usize,
    library_opened: usize,
    ping_opened: usize,
    cancel: CancelFlag,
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
        self.library_opened += 1;
        self.library
            .pop_front()
            .expect("unexpected RFC library probe")
    }

    fn rfc_ping(&mut self, _: &Connection) -> Result<(), TransportError> {
        self.ping_opened += 1;
        self.ping.pop_front().expect("unexpected RFC ping")
    }

    fn cancel(&self) -> CancelFlag {
        self.cancel.clone()
    }
}

fn shared<T: SadtTransport + 'static>(transport: T) -> (Rc<RefCell<T>>, Opened) {
    let cell = Rc::new(RefCell::new(transport));

    (cell.clone(), Ok(Box::new(Shared(cell))))
}

fn scripted(replies: Vec<Result<Response, TransportError>>) -> Opened {
    shared(ScriptedTransport::replies(replies)).1
}

fn source(text: &str) -> Result<Response, TransportError> {
    Ok(Response::text(200, text))
}

/// The TADIR preview reply of a source read.
fn package_reply() -> Result<Response, TransportError> {
    Ok(Response::text(
        200,
        common::preview(&[("DEVCLASS", &[Some("$TMP")])]),
    ))
}
fn pre_send() -> Result<Response, TransportError> {
    Err(TransportError::PreSendConnectivity("no route".to_owned()))
}

/// A read-only request whose reply never arrived: ADT reached, nothing written.
const LOST: &str = "no response to a read-only request: connection closed before message completed";

fn lost() -> Result<Response, TransportError> {
    Err(TransportError::NoResponse(
        "connection closed before message completed".to_owned(),
    ))
}

fn env(directory: &Path) -> BTreeMap<String, String> {
    let config = concat!(
        r#"{"servers":[{"systemId":"DEV","host":"example.com","port":443,"clients":["100"],"#,
        r#""rfc":{"ashost":"example.com","sysnr":"00"},"adt":{"insecure":true}},"#,
        r#"{"systemId":"DV2","host":"example.com","port":443,"clients":["100"],"#,
        r#""rfc":{"ashost":"example.com","sysnr":"00"}},"#,
        r#"{"systemId":"QAS","clients":["100"],"#,
        r#""rfc":{"ashost":"example.com","sysnr":"02"}}]}"#,
    );

    fs::write(directory.join("connections.json"), config).unwrap();

    BTreeMap::from([
        (
            "ABAP_CONNECTIONS".to_owned(),
            directory.join("connections.json").display().to_string(),
        ),
        ("DEV_100_USER".to_owned(), "user".to_owned()),
        ("DEV_100_PASS".to_owned(), "secret-pw".to_owned()),
        ("DV2_100_USER".to_owned(), "user".to_owned()),
        ("DV2_100_PASS".to_owned(), "secret-pw".to_owned()),
        ("QAS_100_USER".to_owned(), "user".to_owned()),
        ("QAS_100_PASS".to_owned(), "secret-pw".to_owned()),
    ])
}

/// An environment whose config file is `config`, for the tests that need a `policies` block.
fn env_with(directory: &Path, config: &str) -> BTreeMap<String, String> {
    fs::write(directory.join("connections.json"), config).unwrap();

    BTreeMap::from([
        (
            "ABAP_CONNECTIONS".to_owned(),
            directory.join("connections.json").display().to_string(),
        ),
        ("DEV_100_USER".to_owned(), "user".to_owned()),
        ("DEV_100_PASS".to_owned(), "secret-pw".to_owned()),
    ])
}

fn go(args: &[&str], directory: &Path, fake: &mut Fake) -> Exit {
    run(
        args.iter().map(|arg| (*arg).to_owned()).collect(),
        env(directory),
        fake,
    )
}

fn read_args<'a>(out: &'a str, conn: &'a str) -> Vec<&'a str> {
    vec!["abapreach", "read", "PROG", "ZTEST", out, "--conn", conn]
}

fn simulate_args<'a>(file: &'a Path, extra: &[&'a str]) -> Vec<&'a str> {
    let mut args: Vec<&'a str> = vec![
        "abapreach",
        "deploy",
        "PROG",
        "YTEST_ABAPREACH01",
        file.to_str().unwrap(),
        "--simulate",
    ];

    args.extend_from_slice(extra);
    args.extend_from_slice(&["--conn", "dev_100"]);

    args
}

fn rfc_only_simulate_args<'a>(file: &'a Path, extra: &[&'a str]) -> Vec<&'a str> {
    let mut args = simulate_args(file, extra);

    *args.last_mut().unwrap() = "qas_100";

    args
}

/// The recorded simulate of v2 over v1: live read, version list, lock, locked re-read, version
/// list again, check, unlock.
fn simulate_steps() -> Vec<Step> {
    vec![
        fx(6),
        no_inactive(),
        fx(7),
        fx(6),
        no_inactive(),
        fx(8),
        fx(9),
    ]
}

fn simulate_replay() -> Opened {
    shared(replay("dev-750-rfc.json", simulate_steps())).1
}

/// The report block plus the data it must precede.
fn assert_report(stdout: &str, backend: &str, reason: &str) {
    let report = format!(
        concat!(
            "backend: {}\n",
            "reason: {}\n",
            "guards: SAP lock/CSRF/transport/authorization, base hash, ",
            "foreign inactive (policy reject)\n",
            "not applied (FM guards): Z/Y name, productive client, system change option, SE06\n",
        ),
        backend, reason
    );
    let start = stdout
        .find(&report)
        .unwrap_or_else(|| panic!("no backend report in {stdout}"));
    let diff = stdout
        .find("--- live\n")
        .unwrap_or_else(|| panic!("no diff in {stdout}"));

    assert!(start < diff, "the report must come before the diff");
}

#[test]
fn simulate_prints_the_backend_report_before_the_diff() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("src.abap");

    fs::write(&file, "REPORT ytest_abapreach01.\n\nWRITE / 'v2'.\n").unwrap();

    let mut fake = Fake::default();

    fake.adt.push_back(simulate_replay());

    let exit = go(&simulate_args(&file, &[]), directory.path(), &mut fake);

    assert_eq!(exit.code, 0);
    assert!(exit.stdout.ends_with("SIMULATED_OK"));
    assert_report(&exit.stdout, "adt", "default ADT");
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 0));
}

#[test]
fn a_leading_bom_and_crlf_in_the_deploy_file_do_not_reach_the_source() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("src.abap");

    fs::write(
        &file,
        "\u{feff}REPORT ytest_abapreach01.\r\n\r\nWRITE / 'v2'.\r\n",
    )
    .unwrap();

    let mut fake = Fake::default();

    fake.adt.push_back(simulate_replay());

    let exit = go(&simulate_args(&file, &[]), directory.path(), &mut fake);

    assert_eq!(exit.code, 0);
    assert!(exit.stdout.ends_with("SIMULATED_OK"));
    assert!(!exit.stdout.contains('\u{feff}'));
}

#[test]
fn a_failed_session_end_is_a_warning_and_changes_neither_status_nor_exit_code() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("src.abap");

    fs::write(&file, "REPORT ytest_abapreach01.\n\nWRITE / 'v2'.\n").unwrap();

    let mut fake = Fake::default();
    let (cell, opened) = shared(
        replay("dev-750-rfc.json", simulate_steps())
            .failing_close(TransportError::PostSendUncertain("gone".to_owned())),
    );

    fake.adt.push_back(opened);

    let exit = go(&simulate_args(&file, &[]), directory.path(), &mut fake);

    assert_eq!(exit.code, 0);
    assert!(exit.stdout.ends_with("SIMULATED_OK"));
    assert_eq!(
        exit.stderr,
        "W: session close failed: post-send outcome uncertain: gone (lock was released)"
    );
    assert_eq!(cell.borrow().closes, 1);
}

#[test]
fn an_explicit_rfc_backend_is_reported_in_the_simulate_output() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("src.abap");

    fs::write(&file, "REPORT ytest_abapreach01.\n\nWRITE / 'v2'.\n").unwrap();

    let mut fake = Fake::default();

    fake.rfc.push_back(simulate_replay());

    let exit = go(
        &simulate_args(&file, &["--backend", "rfc"]),
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 0);
    assert_report(&exit.stdout, "rfc", "explicit --backend");
    assert_eq!((fake.adt_opened, fake.rfc_opened), (0, 1));
}

#[test]
fn a_pre_send_fallback_to_rfc_is_reported_with_its_cause() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("src.abap");

    fs::write(&file, "REPORT ytest_abapreach01.\n\nWRITE / 'v2'.\n").unwrap();

    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![pre_send()]));
    fake.rfc.push_back(simulate_replay());

    let exit = go(&simulate_args(&file, &[]), directory.path(), &mut fake);

    assert_eq!(exit.code, 0);
    assert!(exit.stderr.contains("falling back to RFC SADT"));
    assert_report(
        &exit.stdout,
        "rfc",
        "fallback to RFC: pre-send connectivity failure: no route",
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 1));
}

#[test]
fn a_get_that_lost_its_reply_falls_back_to_rfc_with_its_cause() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("src.abap");

    fs::write(&file, "REPORT ytest_abapreach01.\n\nWRITE / 'v2'.\n").unwrap();

    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![lost()]));
    fake.rfc.push_back(simulate_replay());

    let exit = go(&simulate_args(&file, &[]), directory.path(), &mut fake);

    assert_eq!(exit.code, 0);
    assert!(exit.stdout.ends_with("SIMULATED_OK"));
    assert_report(&exit.stdout, "rfc", &format!("fallback to RFC: {LOST}"));
    assert!(
        exit.stderr.contains(&format!("NOTE: {LOST}")),
        "{}",
        exit.stderr
    );
    assert!(
        exit.stderr.contains(
            "NOTE: ADT HTTP failed before anything was written; falling back to RFC SADT"
        )
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 1));
}

#[test]
fn a_csrf_refetch_401_after_a_put_is_final_and_unlocks_without_rfc() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("src.abap");
    fs::write(&file, "REPORT ytest_abapreach01.\n\nWRITE / 'v2'.\n").unwrap();

    let (cell, opened) = shared(replay(
        "dev-750-rfc.json",
        vec![
            fx(6),
            no_inactive(),
            fx(7),
            fx(6),
            no_inactive(),
            fx(8),
            Step::ReplyTo(
                17,
                Err(TransportError::Authorization("HTTP 401".to_owned())),
            ),
            fx(18),
        ],
    ));
    let mut fake = Fake::default();
    fake.adt.push_back(opened);

    let args = [
        "abapreach",
        "deploy",
        "PROG",
        "YTEST_ABAPREACH01",
        file.to_str().unwrap(),
        "--conn",
        "dev_100",
    ];
    let exit = go(&args, directory.path(), &mut fake);
    let transport = cell.borrow();

    assert_eq!(exit.code, 1);
    assert_eq!(exit.stderr, "ERROR: authorization failed: HTTP 401");
    assert_eq!(fake.rfc_opened, 0);
    assert_eq!(
        transport
            .calls
            .iter()
            .filter(|request| request.method == "PUT")
            .count(),
        1
    );
    assert_eq!(
        transport
            .calls
            .iter()
            .filter(|request| request.uri.contains("_action=UNLOCK"))
            .count(),
        1
    );
    transport.assert_finished();
}

#[test]
fn a_get_that_lost_its_reply_falls_back_to_rfc_for_read() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out.abap");
    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![lost()]));
    fake.rfc
        .push_back(scripted(vec![source("A"), package_reply()]));

    let exit = go(
        &read_args(out.to_str().unwrap(), "dev_100"),
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 0);
    assert!(
        exit.stderr.contains(&format!("NOTE: {LOST}")),
        "{}",
        exit.stderr
    );
    assert_eq!(fs::read_to_string(out).unwrap(), "A\n");
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 1));
}

#[test]
fn a_lost_get_never_falls_back_when_base_pins_the_backend() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("src.abap");

    fs::write(&file, "REPORT ytest_abapreach01.\n\nWRITE / 'v2'.\n").unwrap();

    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![lost()]));

    let exit = go(
        &simulate_args(&file, &["--base", "00"]),
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 1);
    assert_eq!(
        exit.stderr,
        format!(
            "ERROR: {LOST}\n\
             NOTE: deploy PROG cannot fall back after pre-send connectivity: --base pins the backend"
        )
    );
    assert_eq!(fake.rfc_opened, 0);
}

#[test]
fn an_unanswered_versions_get_before_lock_falls_back_to_rfc() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("src.abap");

    fs::write(&file, "REPORT ytest_abapreach01.\n\nWRITE / 'v2'.\n").unwrap();

    let mut fake = Fake::default();
    fake.adt.push_back(
        shared(replay(
            "dev-750-rfc.json",
            vec![fx(6), Step::Versions(lost())],
        ))
        .1,
    );
    fake.rfc.push_back(simulate_replay());

    let exit = go(&simulate_args(&file, &[]), directory.path(), &mut fake);

    assert_eq!(exit.code, 0);
    assert_report(&exit.stdout, "rfc", &format!("fallback to RFC: {LOST}"));
    assert!(exit.stderr.contains("falling back to RFC SADT"));
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 1));
}

#[test]
fn an_unanswered_versions_get_before_lock_does_not_fall_back_when_base_pins_adt() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("src.abap");

    fs::write(&file, "REPORT ytest_abapreach01.\n\nWRITE / 'v2'.\n").unwrap();

    let mut fake = Fake::default();
    fake.adt.push_back(
        shared(replay(
            "dev-750-rfc.json",
            vec![fx(6), Step::Versions(lost())],
        ))
        .1,
    );

    let exit = go(
        &simulate_args(&file, &["--base", V1_HASH]),
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 1);
    assert!(
        exit.stderr.contains(&format!("ERROR: {LOST}")),
        "{}",
        exit.stderr
    );
    assert!(
        exit.stderr.contains("--base pins the backend"),
        "{}",
        exit.stderr
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 0));
}

#[test]
fn an_unanswered_get_after_lock_does_not_fall_back_and_releases_the_lock() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("src.abap");

    fs::write(&file, "REPORT ytest_abapreach01.\n\nWRITE / 'v2'.\n").unwrap();

    let mut fake = Fake::default();
    let (adt, opened) = shared(replay(
        "dev-750-rfc.json",
        vec![fx(6), no_inactive(), fx(7), Step::ReplyTo(6, lost()), fx(9)],
    ));
    fake.adt.push_back(opened);

    let exit = go(&simulate_args(&file, &[]), directory.path(), &mut fake);

    assert_eq!(exit.code, 1);
    assert!(
        exit.stderr.contains(&format!("ERROR: {LOST}")),
        "{}",
        exit.stderr
    );
    assert_eq!(fake.rfc_opened, 0);
    assert_eq!(
        adt.borrow()
            .calls
            .iter()
            .filter(|request| request.uri.contains("_action=UNLOCK"))
            .count(),
        1
    );
}

#[test]
fn a_put_that_lost_its_reply_reconciles_and_never_falls_back() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("src.abap");

    fs::write(&file, "REPORT ytest_abapreach01.\n\nWRITE / 'v2'.\n").unwrap();

    let mut fake = Fake::default();
    let (_, opened) = shared(replay(
        "dev-750-http.json",
        vec![
            fx(6),
            no_inactive(),
            fx(7),
            fx(6),
            no_inactive(),
            fx(8),
            Step::ReplyTo(
                17,
                Err(TransportError::PostSendUncertain(
                    "connection closed before response".to_owned(),
                )),
            ),
            fx(18),
            fx(20),
            fx(26),
        ],
    ));

    fake.adt.push_back(opened);

    let exit = go(
        &[
            "abapreach",
            "deploy",
            "PROG",
            "YTEST_ABAPREACH01",
            file.to_str().unwrap(),
            "--conn",
            "dev_100",
        ],
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 1);
    assert!(
        exit.stdout.contains("ACTIVE (reconciled)"),
        "{}",
        exit.stdout
    );
    assert!(exit.stdout.ends_with("check with read before retrying"));
    assert_eq!(fake.rfc_opened, 0);
}

#[test]
fn read_runs_on_adt_first_and_warns_for_an_insecure_connection() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out.abap");
    let mut fake = Fake::default();

    fake.adt
        .push_back(scripted(vec![source("A\nB"), package_reply()]));

    let exit = go(
        &read_args(out.to_str().unwrap(), "dev_100"),
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 0);
    assert!(exit.stdout.starts_with(&format!("{WARNING}\n2 lines ->")));
    assert_eq!(exit.stderr, "");
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 0));
    assert_eq!(fs::read_to_string(out).unwrap(), "A\nB\n");
}

#[test]
fn a_source_read_with_no_write_reads_as_before() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out.abap");
    let mut fake = Fake::default();

    fake.adt
        .push_back(scripted(vec![source("A\nB"), package_reply()]));

    let mut args = read_args(out.to_str().unwrap(), "dev_100");

    args.push("--no-write");

    let exit = go(&args, directory.path(), &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert!(exit.stdout.starts_with(&format!("{WARNING}\n2 lines ->")));
    assert_eq!(exit.stderr, "");
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 0));
    assert_eq!(fs::read_to_string(out).unwrap(), "A\nB\n");
}

#[test]
fn a_stateful_session_the_server_does_not_keep_falls_back_to_rfc_for_deploy() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("src.abap");

    fs::write(&file, "REPORT ytest_abapreach01.\n\nWRITE / 'v2'.\n").unwrap();

    let mut fake = Fake::default();
    let (cell, opened) = shared(HttpTransport::for_test(vec![
        Ok(Response::text(
            200,
            "REPORT ytest_abapreach01.\n\nWRITE / 'v1'.",
        )),
        Ok(Response::empty(200)),
    ]));

    fake.adt.push_back(opened);
    fake.rfc.push_back(simulate_replay());

    let exit = go(&simulate_args(&file, &[]), directory.path(), &mut fake);

    assert_eq!(exit.code, 0);
    assert!(exit.stdout.ends_with("SIMULATED_OK"));
    assert!(exit.stderr.contains("falling back to RFC SADT"));
    assert!(
        exit.stderr
            .lines()
            .any(|line| line == format!("NOTE: {NO_STATEFUL_SESSION}")),
        "a fallback that worked reports its cause as a note: {}",
        exit.stderr
    );
    assert!(!exit.stderr.contains("ERROR: "), "{}", exit.stderr);
    assert_report(
        &exit.stdout,
        "rfc",
        &format!("fallback to RFC: {NO_STATEFUL_SESSION}"),
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 1));
    assert!(
        cell.borrow()
            .recorded()
            .iter()
            .all(|call| !call.uri.contains("_action=LOCK")),
        "the LOCK must not be sent"
    );
}

#[test]
fn a_stateful_fallback_that_then_fails_keeps_the_error_prefix() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("src.abap");

    fs::write(&file, "REPORT ytest_abapreach01.\n\nWRITE / 'v2'.\n").unwrap();

    let mut fake = Fake::default();
    let (cell, opened) = shared(HttpTransport::for_test(vec![
        Ok(Response::text(
            200,
            "REPORT ytest_abapreach01.\n\nWRITE / 'v1'.",
        )),
        Ok(Response::empty(200)),
    ]));

    fake.adt.push_back(opened);
    fake.rfc.push_back(scripted(vec![pre_send()]));

    let exit = go(&simulate_args(&file, &[]), directory.path(), &mut fake);

    assert_eq!(exit.code, 1);
    assert!(
        exit.stderr
            .lines()
            .any(|line| line == format!("ERROR: {NO_STATEFUL_SESSION}")),
        "a fallback that failed keeps the error: {}",
        exit.stderr
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 1));
    assert!(
        cell.borrow()
            .recorded()
            .iter()
            .all(|call| !call.uri.contains("_action=LOCK")),
        "the LOCK must not be sent"
    );
}

#[test]
fn no_warning_for_a_verified_https_connection() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out.abap");
    let mut fake = Fake::default();

    fake.adt
        .push_back(scripted(vec![source("A"), package_reply()]));

    let exit = go(
        &read_args(out.to_str().unwrap(), "dv2_100"),
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 0);
    assert!(!exit.stdout.contains("WARNING"));
}

#[test]
fn a_pre_send_failure_falls_back_to_rfc_for_read() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out.abap");
    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![pre_send()]));
    fake.rfc
        .push_back(scripted(vec![source("A"), package_reply()]));

    let exit = go(
        &read_args(out.to_str().unwrap(), "dev_100"),
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 0);
    assert!(exit.stderr.contains("falling back to RFC SADT"));
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 1));
}

#[test]
fn a_factory_failure_before_send_also_falls_back() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out.abap");
    let mut fake = Fake::default();

    fake.adt.push_back(Err(TransportError::PreSendConnectivity(
        "bad CA".to_owned(),
    )));
    fake.rfc
        .push_back(scripted(vec![source("A"), package_reply()]));

    let exit = go(
        &read_args(out.to_str().unwrap(), "dev_100"),
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 0);
    assert!(exit.stderr.contains("bad CA"));
}

#[test]
fn a_failing_rfc_fallback_is_final_and_keeps_both_errors() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out.abap");
    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![pre_send()]));
    fake.rfc.push_back(scripted(vec![pre_send()]));

    let exit = go(
        &read_args(out.to_str().unwrap(), "dev_100"),
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 1);
    assert_eq!(exit.stderr.matches("no route").count(), 2);
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 1));
}

#[test]
fn a_post_send_or_http_failure_never_falls_back() {
    for replies in [
        vec![Err(TransportError::PostSendUncertain("timeout".to_owned()))],
        // The name is neither a program nor an include: the source and both properties answer 404.
        vec![
            Ok(Response::empty(404)),
            Ok(Response::empty(404)),
            Ok(Response::empty(404)),
        ],
    ] {
        let directory = tempfile::tempdir().unwrap();
        let out = directory.path().join("out.abap");
        let mut fake = Fake::default();

        fake.adt.push_back(scripted(replies));

        let exit = go(
            &read_args(out.to_str().unwrap(), "dev_100"),
            directory.path(),
            &mut fake,
        );

        assert_eq!(exit.code, 1);
        assert!(exit.stderr.starts_with("ERROR: "));
        assert_eq!(fake.rfc_opened, 0);
        assert!(!out.exists());
    }
}

/// A refused logon is neither a stopped run nor a fallback, so every operation reports HTTP 401
/// the same way: one authorization failure, exit 1 and one attempt.
#[test]
fn a_refused_logon_on_the_read_get_is_a_single_authorization_failure() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out.abap");
    let mut fake = Fake::default();
    let (cell, opened) = shared(ScriptedTransport::replies(vec![Ok(Response::empty(401))]));

    fake.adt.push_back(opened);

    let exit = go(
        &read_args(out.to_str().unwrap(), "dev_100"),
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 1);
    assert_eq!(exit.stderr, "ERROR: authorization failed: HTTP 401");
    assert_eq!(cell.borrow().calls.len(), 1, "the logon is never retried");
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 0));
    assert!(!out.exists());
}

#[test]
fn a_refused_logon_on_the_deploy_get_is_a_single_authorization_failure() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("src.abap");

    fs::write(&file, "REPORT ytest_abapreach01.\n\nWRITE / 'v2'.\n").unwrap();

    let mut fake = Fake::default();
    let (cell, opened) = shared(ScriptedTransport::replies(vec![Ok(Response::empty(401))]));

    fake.adt.push_back(opened);

    let exit = go(&simulate_args(&file, &[]), directory.path(), &mut fake);

    assert_eq!(exit.code, 1);
    assert_eq!(exit.stderr, "ERROR: authorization failed: HTTP 401");
    assert_eq!(cell.borrow().calls.len(), 1, "the logon is never retried");
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 0));
}

#[test]
fn an_explicit_backend_is_used_alone_and_base_blocks_the_fallback() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("src.abap");
    let args = |extra: &[&'static str]| {
        let mut args = vec![
            "abapreach",
            "deploy",
            "PROG",
            "ZTEST",
            file.to_str().unwrap(),
        ];

        args.extend_from_slice(extra);
        args.extend_from_slice(&["--conn", "dev_100"]);
        args
    };
    fs::write(&file, "REPORT ztest.\nWRITE / 'x'.\n").unwrap();

    let mut fake = Fake::default();

    fake.rfc
        .push_back(scripted(vec![source("REPORT ztest.\nWRITE / 'x'.")]));

    let exit = go(&args(&["--backend", "rfc"]), directory.path(), &mut fake);

    assert_eq!((exit.code, exit.stdout.ends_with("no changes")), (0, true));
    assert_eq!((fake.adt_opened, fake.rfc_opened), (0, 1));

    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![pre_send()]));

    let exit = go(&args(&["--base", "00"]), directory.path(), &mut fake);

    assert_eq!(exit.code, 1);
    assert!(exit.stderr.contains("--base pins the backend"));
    assert_eq!(fake.rfc_opened, 0);
}

#[test]
fn a_deploy_pre_send_failure_before_lock_falls_back() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("src.abap");
    let args = [
        "abapreach",
        "deploy",
        "PROG",
        "ZTEST",
        file.to_str().unwrap(),
        "--conn",
        "dev_100",
    ];
    fs::write(&file, "REPORT ztest.\nWRITE / 'x'.\n").unwrap();

    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![pre_send()]));
    fake.rfc
        .push_back(scripted(vec![source("REPORT ztest.\nWRITE / 'x'.")]));

    let exit = go(&args, directory.path(), &mut fake);

    assert_eq!(exit.code, 0);
    assert!(exit.stdout.ends_with("no changes"));

    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![
        source("REPORT ztest."),
        Err(TransportError::PreSendConnectivity("lock".to_owned())),
    ]));
    fake.rfc
        .push_back(scripted(vec![source("REPORT ztest.\nWRITE / 'x'.")]));

    let exit = go(&args, directory.path(), &mut fake);

    assert_eq!(exit.code, 0);
    assert!(exit.stderr.contains("falling back to RFC SADT"));
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 1));
}

#[test]
fn local_problems_stop_with_exit_2_before_any_connection() {
    let directory = tempfile::tempdir().unwrap();
    let existing = directory.path().join("existing.abap");
    let empty = directory.path().join("empty.abap");
    fs::write(&existing, "old").unwrap();
    fs::write(&empty, "\n").unwrap();
    let missing = directory.path().join("missing.abap");
    let cases: Vec<Vec<&str>> = vec![
        read_args(existing.to_str().unwrap(), "dev_100"),
        read_args("o", "nope"),
        read_args("o", "xyz_100"),
        vec!["abapreach", "bogus"],
        vec![
            "abapreach",
            "deploy",
            "PROG",
            "Z",
            missing.to_str().unwrap(),
            "--conn",
            "dev_100",
        ],
        vec![
            "abapreach",
            "deploy",
            "PROG",
            "Z",
            empty.to_str().unwrap(),
            "--conn",
            "dev_100",
        ],
        vec![
            "abapreach",
            "deploy",
            "PROG",
            "Z?PROG",
            existing.to_str().unwrap(),
            "--conn",
            "dev_100",
        ],
    ];

    for args in cases {
        let mut fake = Fake::default();
        let exit = go(&args, directory.path(), &mut fake);

        assert_eq!(exit.code, 2, "{args:?}");
        assert!(
            exit.stderr.starts_with("STOP: "),
            "{args:?}: {}",
            exit.stderr
        );
        assert_eq!((fake.adt_opened, fake.rfc_opened), (0, 0), "{args:?}");
    }
}

#[test]
fn an_invalid_policy_stops_at_load() {
    let directory = tempfile::tempdir().unwrap();
    let config = concat!(
        r#"{"policies":{"foreign_inactive":"maybe"},"servers":[{"systemId":"DEV","#,
        r#""host":"example.com","port":443,"clients":["100"],"#,
        r#""rfc":{"ashost":"example.com","sysnr":"00"}}]}"#,
    );

    let mut fake = Fake::default();
    let exit = run(
        ["abapreach", "doctor", "--conn", "dev_100"]
            .map(str::to_owned)
            .to_vec(),
        env_with(directory.path(), config),
        &mut fake,
    );

    assert_eq!(exit.code, 2);
    assert!(
        exit.stderr.starts_with("STOP: cannot parse"),
        "{}",
        exit.stderr
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (0, 0));
}

#[test]
fn the_configured_policy_reaches_the_deploy_guard() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("src.abap");
    let config = concat!(
        r#"{"policies":{"foreign_inactive":"allow"},"servers":[{"systemId":"DEV","#,
        r#""host":"example.com","port":443,"clients":["100"],"#,
        r#""rfc":{"ashost":"example.com","sysnr":"00"}}]}"#,
    );

    fs::write(&file, "REPORT ytest_abapreach01.\n\nWRITE / 'v2'.\n").unwrap();

    let mut fake = Fake::default();

    fake.adt.push_back(
        shared(replay(
            "dev-750-rfc.json",
            vec![
                fx(6),
                replay::feed(replay::FOREIGN_INACTIVE_FEED),
                fx(7),
                fx(6),
                replay::feed(replay::FOREIGN_INACTIVE_FEED),
                fx(8),
                fx(9),
            ],
        ))
        .1,
    );

    let exit = run(
        simulate_args(&file, &[])
            .iter()
            .map(|arg| (*arg).to_owned())
            .collect(),
        env_with(directory.path(), config),
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert!(exit.stdout.ends_with("SIMULATED_OK"));
    assert!(exit.stdout.contains("foreign inactive (policy allow)"));
    assert_eq!(
        exit.stderr,
        "W: overwriting the inactive version of OTHERUSER (policy allow)"
    );
}

#[test]
fn a_name_outside_the_program_grammar_stops_the_read_before_any_connection() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out.abap");
    let mut fake = Fake::default();
    let args = vec![
        "abapreach",
        "read",
        "PROG",
        "Z?PROG",
        out.to_str().unwrap(),
        "--conn",
        "dev_100",
    ];

    let exit = go(&args, directory.path(), &mut fake);

    assert_eq!(exit.code, 2);
    assert!(exit.stderr.starts_with("STOP: "), "{}", exit.stderr);
    assert_eq!((fake.adt_opened, fake.rfc_opened), (0, 0));
    assert!(!out.exists());
}

#[test]
fn a_missing_config_file_is_a_stop() {
    let exit = run(
        ["abapreach", "doctor", "--conn", "dev_100"]
            .map(str::to_owned)
            .to_vec(),
        BTreeMap::from([(
            "ABAP_CONNECTIONS".to_owned(),
            "/nonexistent/c.json".to_owned(),
        )]),
        &mut Fake::default(),
    );

    assert_eq!(exit.code, 2);
    assert!(exit.stderr.starts_with("STOP: "));
}

#[test]
fn help_prints_to_stdout_with_exit_0() {
    let exit = run(
        ["abapreach", "--help"].map(str::to_owned).to_vec(),
        BTreeMap::new(),
        &mut Fake::default(),
    );

    assert_eq!(exit.code, 0);
    assert!(exit.stdout.contains("Usage"));
}

#[test]
fn version_prints_the_cargo_version_with_exit_0() {
    let exit = run(
        ["abapreach", "--version"].map(str::to_owned).to_vec(),
        BTreeMap::new(),
        &mut Fake::default(),
    );

    assert_eq!(exit.code, 0);
    assert_eq!(
        exit.stdout,
        format!("abapreach {}", env!("CARGO_PKG_VERSION"))
    );
    assert_eq!(exit.stderr, "");
}

#[test]
fn a_pinned_backend_failure_prints_only_the_no_fallback_note() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("src.abap");

    fs::write(&file, "REPORT ytest_abapreach01.\n\nWRITE / 'v2'.\n").unwrap();

    for (extra, pin) in [
        (vec!["--backend", "adt"], "--backend"),
        (vec!["--base", "00"], "--base"),
    ] {
        let mut fake = Fake::default();

        fake.adt.push_back(scripted(vec![pre_send()]));

        let exit = go(&simulate_args(&file, &extra), directory.path(), &mut fake);

        assert_eq!(exit.code, 1, "{extra:?}");
        assert_eq!(
            exit.stderr,
            format!(
                "ERROR: pre-send connectivity failure: no route\n\
                 NOTE: deploy PROG cannot fall back after pre-send connectivity: {pin} pins the backend"
            ),
            "{extra:?}"
        );
        assert_eq!(fake.rfc_opened, 0, "{extra:?}");
    }
}

#[test]
fn the_password_never_reaches_the_output() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out.abap");
    let mut fake = Fake::default();

    fake.adt.push_back(Err(TransportError::Protocol(
        "login failed for secret-pw".to_owned(),
    )));

    let exit = go(
        &read_args(out.to_str().unwrap(), "dev_100"),
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 1);
    assert!(exit.stderr.contains("login failed for ***"));
    assert!(!exit.stderr.contains("secret-pw"));
    assert!(exit.stdout.starts_with(WARNING));
}

#[test]
fn an_rfc_only_connection_reads_on_rfc_without_opening_adt() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out.abap");
    let mut fake = Fake::default();

    fake.rfc
        .push_back(scripted(vec![source("A\nB"), package_reply()]));

    let exit = go(
        &read_args(out.to_str().unwrap(), "qas_100"),
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 0);
    assert!(exit.stdout.starts_with("2 lines ->"), "{}", exit.stdout);
    assert!(!exit.stdout.contains("WARNING"));
    assert_eq!((fake.adt_opened, fake.rfc_opened), (0, 1));
    assert_eq!(fs::read_to_string(out).unwrap(), "A\nB\n");
}

#[test]
fn an_rfc_only_connection_simulates_on_rfc_and_names_the_reason() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("src.abap");

    fs::write(&file, "REPORT ytest_abapreach01.\n\nWRITE / 'v2'.\n").unwrap();

    let mut fake = Fake::default();

    fake.rfc.push_back(simulate_replay());

    let exit = go(
        &rfc_only_simulate_args(&file, &[]),
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 0);
    assert!(exit.stdout.ends_with("SIMULATED_OK"));
    assert_report(
        &exit.stdout,
        "rfc",
        "RFC-only connection (ADT not configured)",
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (0, 1));
}

#[test]
fn an_explicit_adt_backend_stops_on_an_rfc_only_connection() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("src.abap");

    fs::write(&file, "REPORT ytest_abapreach01.\n\nWRITE / 'v2'.\n").unwrap();

    let mut fake = Fake::default();
    let exit = go(
        &rfc_only_simulate_args(&file, &["--backend", "adt"]),
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 2);
    assert_eq!(
        exit.stderr,
        "STOP: ADT HTTP is not available for deploy PROG"
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (0, 0));
}

#[test]
fn doctor_probes_both_backends_and_warns_once() {
    let directory = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();

    let mut replies = vec![Ok(Response::text(200, "<app:service/>"))];

    replies.extend(common::doctor_runner_replies());
    // The instance read answers HD1 but this file configures DEV; a 404 leaves the SID unchecked.
    replies.pop();
    replies.push(Ok(Response::empty(404)));
    fake.adt.push_back(scripted(replies));
    fake.library.push_back(Ok(RfcLibraryInfo {
        identity: RfcLibraryIdentity {
            path: "/opt/sap/nwrfcsdk/lib/libsapnwrfc.so".to_owned(),
            version: "7.6.2".to_owned(),
            architecture: "x86-64".to_owned(),
            family: "NW RFC SDK".to_owned(),
            source: "discovered".to_owned(),
            chars: "UTF-16".to_owned(),
        },
        notes: Vec::new(),
    }));
    fake.ping.push_back(Ok(()));

    let exit = go(
        &["abapreach", "doctor", "--conn", "dev_100"],
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 0);
    assert_eq!(exit.stdout.matches(WARNING).count(), 1);
    assert!(exit.stdout.contains("ADT HTTP probe: ok (HTTP 200)"));
    assert!(exit.stdout.contains("RFC SADT probe: ok"));
    assert_eq!(
        (
            fake.adt_opened,
            fake.rfc_opened,
            fake.library_opened,
            fake.ping_opened
        ),
        (1, 0, 1, 1)
    );
}

#[test]
fn the_cancel_flag_of_the_factories_reaches_the_deploy() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("src.abap");
    fs::write(&file, "REPORT ytest_abapreach01.\n\nWRITE / 'v2'.\n").unwrap();
    let mut fake = Fake::default();
    let (cell, opened) = shared(replay(
        "dev-750-rfc.json",
        vec![fx(6), no_inactive(), fx(7), fx(9)],
    ));

    fake.adt.push_back(opened);
    fake.cancel.set();

    let args = [
        "abapreach",
        "deploy",
        "PROG",
        "YTEST_ABAPREACH01",
        file.to_str().unwrap(),
        "--conn",
        "dev_100",
    ];
    let exit = go(&args, directory.path(), &mut fake);

    assert_eq!(exit.code, 130);
    assert!(exit.stderr.starts_with("CANCELED"));
    assert_eq!(cell.borrow().closes, 1);
    assert!(
        cell.borrow()
            .calls
            .last()
            .unwrap()
            .uri
            .contains("_action=UNLOCK")
    );
    assert_eq!(cell.borrow().calls[0].uri, SOURCE_URI);
}

/// `QAS_100` is RFC-only with a route from `connections.local.json`; a route that reaches a
/// report line is scrubbed like a password.
#[test]
fn the_route_never_reaches_an_error_message() {
    const ROUTE: &str = "/H/router.example.com/S/3299/W/route-secret";
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out.abap");
    let mut fake = Fake::default();

    fs::write(
        directory.path().join("connections.local.json"),
        format!(r#"{{"QAS_SAPROUTER":"{ROUTE}"}}"#),
    )
    .unwrap();
    fake.rfc
        .push_back(Err(TransportError::PreSendConnectivity(format!(
            "cannot reach {ROUTE}: connection refused"
        ))));

    let exit = go(
        &read_args(out.to_str().unwrap(), "qas_100"),
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 1);
    assert!(
        exit.stderr.contains("connection refused"),
        "{}",
        exit.stderr
    );
    assert!(!exit.stderr.contains("route-secret"), "{}", exit.stderr);
    assert!(
        !exit.stderr.contains("router.example.com"),
        "{}",
        exit.stderr
    );
}

/// RFC libraries can report a masked route or a single hop rather than the configured route.
#[test]
fn partial_or_masked_router_routes_are_scrubbed() {
    const ROUTE: &str = "/H/edge.example.com/S/3299/W/route-secret/H/core.example.com/S/3299";
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out.abap");
    let mut fake = Fake::default();

    fs::write(
        directory.path().join("connections.local.json"),
        format!(r#"{{"QAS_SAPROUTER":"{ROUTE}"}}"#),
    )
    .unwrap();
    fake.rfc
        .push_back(Err(TransportError::PreSendConnectivity(
            "cannot reach /H/edge.example.com/S/3299/W/*** via /H/core.example.com/S/3299 (route-secret)"
                .to_owned(),
        )));

    let exit = go(
        &read_args(out.to_str().unwrap(), "qas_100"),
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 1);
    for secret in ["route-secret", "edge.example.com", "core.example.com"] {
        assert!(!exit.stderr.contains(secret), "{}", exit.stderr);
    }
}

#[test]
fn router_hosts_without_a_route_password_are_scrubbed() {
    const ROUTE: &str = "/H/edge.example.com/S/3299/H/core.example.com/S/3299";
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out.abap");
    let mut fake = Fake::default();

    fs::write(
        directory.path().join("connections.local.json"),
        format!(r#"{{"QAS_SAPROUTER":"{ROUTE}"}}"#),
    )
    .unwrap();
    fake.rfc.push_back(Err(TransportError::PreSendConnectivity(
        "cannot reach /H/core.example.com/S/3299 after /H/edge.example.com/S/3299".to_owned(),
    )));

    let exit = go(
        &read_args(out.to_str().unwrap(), "qas_100"),
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 1);
    for host in ["edge.example.com", "core.example.com"] {
        assert!(!exit.stderr.contains(host), "{}", exit.stderr);
    }
}

// ---- M3 reads through the CLI: kinds, `--lines`, and the pre-connection rules ----------

const CLAS_HASH: &str = "637bb4092dc9670f5d76a3a2c7f6426d697b31cdb39952cd69452041ff6451a3";
const CLAS_BODY: &str = concat!(
    "class YTEST_ABAPREACH_CL3 definition\r\n  public\r\n  create private .\r\n\r\n",
    "public section.\r\nprotected section.\r\nprivate section.\r\nENDCLASS.\r\n\r\n\r\n\r\n",
    "CLASS YTEST_ABAPREACH_CL3 IMPLEMENTATION.\r\nENDCLASS."
);

fn read_kind_args<'a>(kind: &'a str, name: &'a str, out: &'a str, conn: &'a str) -> Vec<&'a str> {
    vec!["abapreach", "read", kind, name, out, "--conn", conn]
}

#[test]
fn a_class_read_runs_on_adt_and_writes_the_active_source() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("clas.abap");
    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![
        Ok(Response::text(200, CLAS_BODY)),
        package_reply(),
    ]));

    let exit = go(
        &read_kind_args(
            "CLAS",
            "YTEST_ABAPREACH_CL3",
            out.to_str().unwrap(),
            "dev_100",
        ),
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(
        exit.stdout,
        format!(
            "{WARNING}\n13 lines -> {}\npackage $TMP\nhash {CLAS_HASH}",
            out.display()
        )
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 0));
    assert!(fs::read_to_string(out).unwrap().contains("ENDCLASS."));
}

#[test]
fn a_lines_read_prints_the_interval_and_writes_no_file() {
    let directory = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![
        Ok(Response::text(200, CLAS_BODY)),
        package_reply(),
    ]));

    let exit = go(
        &[
            "abapreach",
            "read",
            "CLAS",
            "YTEST_ABAPREACH_CL3",
            "-",
            "--lines",
            "1-2",
            "--conn",
            "dev_100",
        ],
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stderr, "");
    assert_eq!(
        exit.stdout,
        format!(
            "{WARNING}\nclass YTEST_ABAPREACH_CL3 definition\n  public\n\
             2 lines -> - (lines 1-2)\npackage $TMP\nhash {CLAS_HASH}"
        )
    );
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 0));
}

#[test]
fn a_lines_read_to_a_file_path_stops_before_any_transport() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("partial.abap");
    let mut fake = Fake::default();

    let exit = go(
        &[
            "abapreach",
            "read",
            "PROG",
            "ZTEST",
            out.to_str().unwrap(),
            "--lines",
            "1-2",
            "--conn",
            "dev_100",
        ],
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 2);
    assert_eq!(exit.stdout, WARNING);
    assert!(exit.stderr.starts_with("STOP: "), "{}", exit.stderr);
    assert!(exit.stderr.contains("stdout"), "{}", exit.stderr);
    assert_eq!((fake.adt_opened, fake.rfc_opened), (0, 0));
    assert!(!out.exists());
}

#[test]
fn a_supplied_group_that_does_not_match_the_resolution_stops_with_exit_2() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("fm.abap");
    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![Ok(Response::text(
        200,
        concat!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?><adtcore:objectReferences ",
            "xmlns:adtcore=\"http://www.sap.com/adt/core\"><adtcore:objectReference ",
            "adtcore:uri=\"/sap/bc/adt/functions/groups/ytest_abapreach_fg3/fmodules/",
            "ytest_abapreach_fm3\" adtcore:type=\"FUGR/FF\" ",
            "adtcore:name=\"YTEST_ABAPREACH_FM3\"/></adtcore:objectReferences>"
        ),
    ))]));

    let exit = go(
        &[
            "abapreach",
            "read",
            "FUNC",
            "YTEST_ABAPREACH_FM3",
            out.to_str().unwrap(),
            "--fugr",
            "ZOTHER",
            "--conn",
            "dev_100",
        ],
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 2, "{}", exit.stderr);
    assert_eq!(exit.stdout, WARNING, "a stop prints no result line");
    assert!(exit.stderr.starts_with("STOP: "), "{}", exit.stderr);
    assert!(exit.stderr.contains("--fugr ZOTHER"), "{}", exit.stderr);
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 0));
    assert!(!out.exists());
}

#[test]
fn a_read_of_a_fresh_class_reports_the_unreadable_state_and_exits_1() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("clas.abap");
    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![
        Ok(Response::empty(500)),
        Ok(Response::empty(200)),
    ]));

    let exit = go(
        &read_kind_args(
            "CLAS",
            "YTEST_ABAPREACH_CL4",
            out.to_str().unwrap(),
            "dev_100",
        ),
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 1, "{}", exit.stdout);
    assert!(exit.stderr.starts_with("ERROR: "), "{}", exit.stderr);
    assert!(
        exit.stderr.contains("no readable source yet"),
        "{}",
        exit.stderr
    );
    assert!(!out.exists());
}

#[test]
fn an_existing_output_stops_before_any_transport() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out.abap");

    fs::write(&out, "do not overwrite\n").unwrap();

    let mut fake = Fake::default();
    let exit = go(
        &read_args(out.to_str().unwrap(), "dev_100"),
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 2);
    assert!(exit.stderr.contains("--force"), "{}", exit.stderr);
    assert_eq!((fake.adt_opened, fake.rfc_opened), (0, 0));
    assert_eq!(fs::read_to_string(&out).unwrap(), "do not overwrite\n");
}

#[test]
fn deploy_of_the_m3_kinds_reaches_the_transport_instead_of_the_not_available_stop() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("src.abap");

    fs::write(&file, "CLASS ltc_a DEFINITION FOR TESTING.\nENDCLASS.\n").unwrap();

    // A class include that is absent while the class exists: no flag, so nothing is written.
    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![
        Ok(Response::empty(404)),
        Ok(Response::text(200, "<structure/>")),
    ]));

    let exit = go(
        &[
            "abapreach",
            "deploy",
            "CLAS",
            "YTEST_ABAPREACH_CL",
            file.to_str().unwrap(),
            "--include",
            "CCAU",
            "--conn",
            "dev_100",
        ],
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert!(
        exit.stdout
            .ends_with("INCLUDE_MISSING: CCAU (re-run with --create-include)"),
        "{}",
        exit.stdout
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 0));

    // A FUNC whose --fugr names another group than the server resolves stops after the lookup.
    let mut fake = Fake::default();
    let search = concat!(
        r#"<adtcore:objectReferences xmlns:adtcore="http://www.sap.com/adt/core">"#,
        r#"<adtcore:objectReference adtcore:uri="/sap/bc/adt/functions/groups/YTEST_FG/fmodules/YTEST_FM" "#,
        r#"adtcore:type="FUGR/FF" adtcore:name="YTEST_FM"/></adtcore:objectReferences>"#,
    );

    fake.adt
        .push_back(scripted(vec![Ok(Response::text(200, search))]));

    fs::write(&file, "FUNCTION ytest_fm.\n  WRITE 'x'.\nENDFUNCTION.\n").unwrap();

    let exit = go(
        &[
            "abapreach",
            "deploy",
            "FUNC",
            "YTEST_FM",
            file.to_str().unwrap(),
            "--fugr",
            "OTHER_FG",
            "--conn",
            "dev_100",
        ],
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 2, "{}", exit.stderr);
    assert!(
        exit.stderr
            .contains("--fugr OTHER_FG does not match function group YTEST_FG"),
        "{}",
        exit.stderr
    );
}

// ---- create ----------------------------------------------------------------------------

const CREATE_VALIDATION: &str = "<asx:abap xmlns:asx=\"http://www.sap.com/abapxml\"><asx:values><DATA><SEVERITY>OK</SEVERITY><SHORT_TEXT/></DATA></asx:values></asx:abap>";

fn create_args<'a>(extra: &[&'a str]) -> Vec<&'a str> {
    let mut args = vec![
        "abapreach",
        "create",
        "FUGR",
        "YTEST_ABAPREACH_FG",
        "--text",
        "probe",
    ];

    args.extend_from_slice(extra);
    args.extend_from_slice(&["--conn", "dev_100"]);

    args
}

#[test]
fn create_runs_on_adt_and_reports_the_backend_and_the_token() {
    let directory = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![
        source(CREATE_VALIDATION),
        Ok(Response::empty(200)),
    ]));

    let exit = go(&create_args(&[]), directory.path(), &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert!(
        exit.stdout.contains("backend: adt\nreason: default ADT"),
        "{}",
        exit.stdout
    );
    assert!(
        exit.stdout.lines().any(|line| line == "CREATE: ACTIVE"),
        "{}",
        exit.stdout
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 0));
}

#[test]
fn create_simulate_prints_its_token_and_a_pre_send_failure_falls_back_to_rfc() {
    let directory = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![pre_send()]));
    fake.rfc
        .push_back(scripted(vec![source(CREATE_VALIDATION)]));

    let exit = go(&create_args(&["--simulate"]), directory.path(), &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert!(
        exit.stdout
            .lines()
            .any(|line| line == "CREATE_SIM: SIMULATED_OK"),
        "{}",
        exit.stdout
    );
    assert!(exit.stdout.contains("backend: rfc"), "{}", exit.stdout);
    assert!(
        exit.stderr.contains("falling back to RFC SADT"),
        "{}",
        exit.stderr
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 1));
}

#[test]
fn an_uncertain_create_never_falls_back_to_the_other_backend() {
    let directory = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![
        source(CREATE_VALIDATION),
        Err(TransportError::PostSendUncertain("dropped".to_owned())),
        Ok(Response::empty(200)),
    ]));

    let exit = go(&create_args(&[]), directory.path(), &mut fake);

    assert_eq!(exit.code, 1);
    assert!(
        exit.stdout.lines().any(|line| line == "CREATE: PARTIAL"),
        "{}",
        exit.stdout
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 0));
}

#[test]
fn create_with_a_transportable_package_and_no_request_stops_before_any_connection() {
    let directory = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();
    let exit = go(
        &create_args(&["--package", "ZPKG_TEST"]),
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 2);
    assert!(exit.stderr.starts_with("STOP: "), "{}", exit.stderr);
    assert_eq!((fake.adt_opened, fake.rfc_opened), (0, 0));

    let exit = go(
        &create_args(&["--package", "ZPKG_TEST", "--tr", "DEVK9&x"]),
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 2);
    assert!(exit.stderr.contains("invalid --tr"), "{}", exit.stderr);
    assert_eq!((fake.adt_opened, fake.rfc_opened), (0, 0));
}

fn assert_stops_locally(args: &[&str]) {
    let directory = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();
    let exit = go(args, directory.path(), &mut fake);

    assert_eq!(exit.code, 2, "{args:?}: {}", exit.stderr);
    assert!(
        exit.stderr.starts_with("STOP: "),
        "{args:?}: {}",
        exit.stderr
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (0, 0), "{args:?}");
}

#[test]
fn read_table_accepts_its_grammar_and_rejects_bad_rows_locally() {
    let cli = |extra: &[&str]| {
        let mut args = vec!["abapreach", "read-table", "T001"];
        args.extend_from_slice(extra);
        args.extend_from_slice(&["--conn", "dev_100"]);

        Cli::try_parse_from(args)
    };

    match cli(&[
        "--fields",
        "BUKRS,BUTXT",
        "--where",
        "BUKRS = '1000'",
        "--rows",
        "5000",
    ])
    .unwrap()
    .command
    {
        Command::ReadTable {
            table,
            fields,
            where_clause,
            rows,
            ..
        } => {
            assert_eq!(table, "T001");
            assert_eq!(fields, ["BUKRS", "BUTXT"]);
            assert_eq!(where_clause.as_deref(), Some("BUKRS = '1000'"));
            assert_eq!(rows, 5000);
        }
        other => panic!("{other:?}"),
    }
    match cli(&[]).unwrap().command {
        Command::ReadTable {
            fields,
            where_clause,
            rows,
            ..
        } => {
            assert!(fields.is_empty() && where_clause.is_none());
            assert_eq!(rows, 100);
        }
        other => panic!("{other:?}"),
    }
    for rows in ["0", "5001", "-1", "x"] {
        assert!(cli(&["--rows", rows]).is_err(), "{rows}");
        assert_stops_locally(&[
            "abapreach",
            "read-table",
            "T001",
            "--rows",
            rows,
            "--conn",
            "dev_100",
        ]);
    }
    assert!(Cli::try_parse_from(["abapreach", "read-table", "--conn", "dev_100"]).is_err());
    assert!(Cli::try_parse_from(["abapreach", "read-table", "T001"]).is_err());
}

#[test]
fn delete_accepts_type_name_targets_and_rejects_bad_ones_locally() {
    let parse = |args: &[&str]| {
        let mut full = vec!["abapreach", "delete"];
        full.extend_from_slice(args);

        Cli::try_parse_from(full)
    };

    match parse(&[
        "--simulate",
        "FUNC:ZFM_A",
        "CLAS:ZCL_A",
        "--tr",
        "DEVK900001",
        "--plan",
        "p.txt",
        "--conn",
        "dev_100",
    ])
    .unwrap()
    .command
    {
        Command::Delete {
            targets,
            simulate,
            tr,
            plan,
            ..
        } => {
            assert!(simulate);
            assert_eq!(targets.len(), 2);
            assert_eq!(targets[0].kind, DeleteKind::Func);
            assert_eq!(targets[1].name, "ZCL_A");
            assert_eq!(tr.as_deref(), Some("DEVK900001"));
            assert_eq!(plan, std::path::PathBuf::from("p.txt"));
        }
        other => panic!("{other:?}"),
    }
    for kinds in ["PROG", "FUGR", "FUNC", "CLAS", "INTF"] {
        assert!(parse(&[&format!("{kinds}:ZX"), "--plan", "p", "--conn", "dev_100"]).is_ok());
    }
    // No target, no plan, no conn, an unknown or unsupported type, an empty name, no colon.
    for bad in [
        &["--plan", "p", "--conn", "dev_100"][..],
        &["PROG:ZX", "--conn", "dev_100"],
        &["PROG:ZX", "--plan", "p"],
        &["VIEW:ZX", "--plan", "p", "--conn", "dev_100"],
        &["PROG:", "--plan", "p", "--conn", "dev_100"],
        &["ZX", "--plan", "p", "--conn", "dev_100"],
    ] {
        assert!(parse(bad).is_err(), "{bad:?}");
        let mut args = vec!["abapreach", "delete"];
        args.extend_from_slice(bad);
        assert_stops_locally(&args);
    }
}

#[test]
fn mcp_takes_no_arguments_and_stops_on_an_invalid_policy_with_exit_2() {
    assert!(matches!(
        Cli::try_parse_from(["abapreach", "mcp"]).unwrap().command,
        Command::Mcp
    ));
    assert!(Cli::try_parse_from(["abapreach", "mcp", "--conn", "dev_100"]).is_err());

    let directory = tempfile::tempdir().unwrap();
    let config = |policies: &str| {
        format!(
            r#"{{"policies":{policies},"servers":[{{"systemId":"DEV","clients":["100"],"rfc":{{"ashost":"example.com","sysnr":"00"}}}}]}}"#
        )
    };
    let mut fake = Fake::default();
    let exit = run(
        ["abapreach", "mcp"].map(str::to_owned).to_vec(),
        env_with(directory.path(), &config(r#"{"mcp_write":"always"}"#)),
        &mut fake,
    );

    assert_eq!(exit.code, 2);
    assert!(
        exit.stderr.starts_with("STOP: cannot parse"),
        "{}",
        exit.stderr
    );
    assert!(
        exit.stderr.contains("unknown variant `always`"),
        "{}",
        exit.stderr
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (0, 0));
}

fn dd02l(name: &str, class: &str, view_class: Option<&str>) -> Result<Response, TransportError> {
    source(&common::preview(&[
        ("TABNAME", &[Some(name)]),
        ("TABCLASS", &[Some(class)]),
        ("VIEWCLASS", &[view_class]),
    ]))
}

fn t001_rows() -> Result<Response, TransportError> {
    source(&common::preview(&[
        ("BUKRS", &[Some("1000"), Some("2000")]),
        ("BUTXT", &[Some("Alpha"), Some("Beta")]),
    ]))
}

/// The stdout without the insecure-TLS warning line the DEV test server adds.
fn table_of(exit: &Exit) -> String {
    exit.stdout
        .lines()
        .filter(|line| *line != WARNING)
        .collect::<Vec<_>>()
        .join("\n")
}

fn read_table(args: &[&str], fake: &mut Fake) -> Exit {
    let directory = tempfile::tempdir().unwrap();
    let mut full = vec!["abapreach", "read-table"];

    full.extend_from_slice(args);

    go(&full, directory.path(), fake)
}

#[test]
fn read_table_stops_locally_on_a_denied_table_or_a_bad_grammar() {
    for args in [
        vec!["usr02", "--conn", "dev_100"],
        vec![
            "T001",
            "--where",
            "BUKRS IN ( SELECT BNAME FROM USR02 )",
            "--conn",
            "dev_100",
        ],
        vec!["T001", "--where", "BUKRS = 'open", "--conn", "dev_100"],
        vec!["T001", "--fields", "BUKRS,COUNT(*)", "--conn", "dev_100"],
        vec!["T001~X", "--conn", "dev_100"],
    ] {
        let mut fake = Fake::default();
        let exit = read_table(&args, &mut fake);

        assert_eq!(exit.code, 2, "{args:?}: {}", exit.stderr);
        assert!(
            exit.stderr.starts_with("STOP: "),
            "{args:?}: {}",
            exit.stderr
        );
        assert_eq!(table_of(&exit), "", "{args:?}");
        assert_eq!((fake.adt_opened, fake.rfc_opened), (0, 0), "{args:?}");
    }

    let mut fake = Fake::default();
    let exit = read_table(&["usr02", "--conn", "dev_100"], &mut fake);

    assert!(exit.stderr.contains("USR02") && exit.stderr.contains("read_table_denied"));
}

#[test]
fn read_table_prints_a_tab_separated_table_over_adt() {
    let (calls, adt) = shared(ScriptedTransport::replies(vec![
        dd02l("T001", "TRANSP", None),
        t001_rows(),
    ]));
    let mut fake = Fake::default();

    fake.adt.push_back(adt);

    let exit = read_table(
        &[
            "t001",
            "--fields",
            "bukrs,butxt",
            "--where",
            "bukrs <> '0001'",
            "--rows",
            "2",
            "--conn",
            "dev_100",
        ],
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(table_of(&exit), "BUKRS\tBUTXT\n1000\tAlpha\n2000\tBeta");
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 0));
    assert_eq!(calls.borrow().closes, 1);

    let calls = calls.borrow();

    assert_eq!(calls.calls.len(), 2);
    assert_eq!(
        calls.calls[1].uri,
        "/sap/bc/adt/datapreview/ddic?rowNumber=2&ddicEntityName=T001"
    );
    assert_eq!(
        String::from_utf8(calls.calls[1].body.clone()).unwrap(),
        "SELECT BUKRS, BUTXT FROM T001 WHERE BUKRS <> '0001'"
    );
}

#[test]
fn read_table_over_the_rfc_backend_passes_admission_with_the_fake() {
    let reply = |xml: String| RfcEndpointResponse {
        status: 200,
        headers: BTreeMap::new(),
        body: xml.into_bytes(),
    };
    let (api, rfc) = shared(RfcTransport::new(FakeRfcApi::with_responses(vec![
        reply(common::preview(&[
            ("TABNAME", &[Some("T001")]),
            ("TABCLASS", &[Some("TRANSP")]),
            ("VIEWCLASS", &[None]),
        ])),
        reply(common::preview(&[
            ("BUKRS", &[Some("1000"), Some("2000")]),
            ("BUTXT", &[Some("Alpha"), Some("Beta")]),
        ])),
    ])));
    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![pre_send()]));
    fake.rfc.push_back(rfc);

    let exit = read_table(
        &["t001", "--fields", "bukrs,butxt", "--conn", "dev_100"],
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(table_of(&exit), "BUKRS\tBUTXT\n1000\tAlpha\n2000\tBeta");
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 1));
    // Both previews (the DD02L lookup and the read) left the process.
    assert_eq!(api.borrow().api().counts().2, 2);
}

#[test]
fn an_emptied_deny_list_lets_read_table_through_the_policy() {
    let directory = tempfile::tempdir().unwrap();
    let config = concat!(
        r#"{"policies":{"read_table_denied":[]},"servers":[{"systemId":"DEV","host":"example.com","#,
        r#""port":443,"clients":["100"],"rfc":{"ashost":"example.com","sysnr":"00"},"adt":{"insecure":true}}]}"#,
    );
    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![
        dd02l("USR02", "TRANSP", None),
        source(&common::preview(&[("BNAME", &[Some("X")])])),
    ]));

    let exit = run(
        ["abapreach", "read-table", "usr02", "--conn", "dev_100"]
            .map(str::to_owned)
            .to_vec(),
        env_with(directory.path(), config),
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert!(table_of(&exit).starts_with("BNAME"));
}

#[test]
fn a_view_over_a_denied_table_is_a_stop_after_the_lookups_only() {
    let (calls, adt) = shared(ScriptedTransport::replies(vec![
        dd02l("ZV_USERS", "VIEW", Some("D")),
        source(&common::preview(&[
            ("DDLNAME", &[]),
            ("OBJECTNAME", &[]),
            ("OBJECTTYPE", &[]),
        ])),
        source(&common::preview(&[
            ("VIEWNAME", &[Some("ZV_USERS")]),
            ("TABNAME", &[Some("USR02")]),
            ("TABPOS", &[Some("0001")]),
        ])),
    ]));
    let mut fake = Fake::default();

    fake.adt.push_back(adt);

    let exit = read_table(&["zv_users", "--conn", "dev_100"], &mut fake);

    assert_eq!(exit.code, 2);
    assert!(exit.stderr.starts_with("STOP: "), "{}", exit.stderr);
    assert!(exit.stderr.contains("nothing was read"), "{}", exit.stderr);
    assert!(exit.stderr.contains("USR02"), "{}", exit.stderr);
    assert_eq!(table_of(&exit), "");
    assert_eq!(calls.borrow().calls.len(), 3);
    assert_eq!(fake.rfc_opened, 0, "a refusal never falls back");
}

#[test]
fn a_failed_data_read_is_an_error_without_fallback() {
    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![
        dd02l("T001", "TRANSP", None),
        Ok(Response::text(400, "<exc:exception><localizedMessage>Unknown column name \"NOPE\"</localizedMessage></exc:exception>")),
    ]));

    let exit = read_table(&["T001", "--conn", "dev_100"], &mut fake);

    assert_eq!(exit.code, 1);
    assert!(exit.stderr.starts_with("ERROR: "), "{}", exit.stderr);
    assert!(
        exit.stderr.contains("Unknown column name"),
        "{}",
        exit.stderr
    );
    assert_eq!(fake.rfc_opened, 0);
}

#[test]
fn read_table_falls_back_to_rfc_only_before_anything_was_read() {
    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![pre_send()]));
    fake.rfc
        .push_back(scripted(vec![dd02l("T001", "TRANSP", None), t001_rows()]));

    let exit = read_table(&["T001", "--conn", "dev_100"], &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert!(
        table_of(&exit).starts_with("BUKRS\tBUTXT\n1000\tAlpha"),
        "{}",
        exit.stdout
    );
    assert!(
        exit.stderr.contains("falling back to RFC SADT"),
        "{}",
        exit.stderr
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 1));
}

#[test]
fn an_rfc_only_connection_reads_over_a_fresh_rfc_connection() {
    let mut fake = Fake::default();

    fake.rfc
        .push_back(scripted(vec![dd02l("T001", "TRANSP", None), t001_rows()]));

    let exit = read_table(&["T001", "--conn", "qas_100"], &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!((fake.adt_opened, fake.rfc_opened), (0, 1));
}

// ---- sql -------------------------------------------------------------------------------------

const SQL_JOIN: &str = "SELECT TADIR~OBJ_NAME, TDEVC~DLVUNIT FROM TADIR INNER JOIN TDEVC ON TADIR~DEVCLASS = TDEVC~DEVCLASS WHERE TADIR~OBJECT = 'CLAS' AND TADIR~OBJ_NAME LIKE 'CL_ABAP_TYPED%'";
const FREESTYLE: &str = "/sap/bc/adt/datapreview/freestyle";
const JOIN_TABLE: &str =
    "OBJ_NAME\tDLVUNIT\nCL_ABAP_TYPEDESCR\tSAP_BASIS\nCL_ABAP_TYPED\tSAP_BASIS";

fn sql(args: &[&str], fake: &mut Fake) -> Exit {
    let directory = tempfile::tempdir().unwrap();
    let mut full = vec!["abapreach", "sql"];

    full.extend_from_slice(args);

    go(&full, directory.path(), fake)
}

fn join_rows() -> Result<Response, TransportError> {
    source(&common::preview(&[
        (
            "OBJ_NAME",
            &[Some("CL_ABAP_TYPEDESCR"), Some("CL_ABAP_TYPED")],
        ),
        ("DLVUNIT", &[Some("SAP_BASIS"), Some("SAP_BASIS")]),
    ]))
}

/// The dictionary answers of a join of `TADIR` and `TDEVC`, then the freestyle rows.
fn join_replies() -> Vec<Result<Response, TransportError>> {
    vec![
        dd02l("TADIR", "TRANSP", None),
        dd02l("TDEVC", "TRANSP", None),
        join_rows(),
    ]
}

/// The dictionary answers that end in a refusal: a view over `USR02`.
fn denied_view_replies() -> Vec<Result<Response, TransportError>> {
    vec![
        dd02l("ZV_USERS", "VIEW", Some("D")),
        source(&common::preview(&[
            ("DDLNAME", &[]),
            ("OBJECTNAME", &[]),
            ("OBJECTTYPE", &[]),
        ])),
        source(&common::preview(&[
            ("VIEWNAME", &[Some("ZV_USERS")]),
            ("TABNAME", &[Some("USR02")]),
            ("TABPOS", &[Some("0001")]),
        ])),
    ]
}

/// Replies as the RFC endpoint returns them.
fn rfc_replies(replies: &[Result<Response, TransportError>]) -> Vec<RfcEndpointResponse> {
    replies
        .iter()
        .map(|reply| {
            let response = reply.as_ref().expect("a reply");

            RfcEndpointResponse {
                status: response.status,
                headers: BTreeMap::new(),
                body: response.body.clone(),
            }
        })
        .collect()
}

#[test]
fn sql_accepts_a_statement_or_a_file_and_the_row_limits_of_read_table() {
    let cli = |args: &[&str]| {
        let mut full = vec!["abapreach", "sql"];

        full.extend_from_slice(args);

        Cli::try_parse_from(full)
    };

    match cli(&["SELECT * FROM T001", "--conn", "dev_100"])
        .unwrap()
        .command
    {
        Command::Sql {
            query, file, rows, ..
        } => {
            assert_eq!(query.as_deref(), Some("SELECT * FROM T001"));
            assert!(file.is_none());
            assert_eq!(rows, 100);
        }
        other => panic!("{other:?}"),
    }
    match cli(&["--file", "q.sql", "--rows", "5000", "--conn", "dev_100"])
        .unwrap()
        .command
    {
        Command::Sql {
            query, file, rows, ..
        } => {
            assert!(query.is_none());
            assert_eq!(file.as_deref(), Some(Path::new("q.sql")));
            assert_eq!(rows, 5000);
        }
        other => panic!("{other:?}"),
    }
    for rows in ["0", "5001", "-1", "x"] {
        assert!(
            cli(&["SELECT * FROM T001", "--rows", rows, "--conn", "dev_100"]).is_err(),
            "{rows}"
        );
        assert_stops_locally(&[
            "abapreach",
            "sql",
            "SELECT * FROM T001",
            "--rows",
            rows,
            "--conn",
            "dev_100",
        ]);
    }
    // Exactly one of the statement and `--file`, and a connection.
    assert!(cli(&["--conn", "dev_100"]).is_err());
    assert!(cli(&["SELECT * FROM T001"]).is_err());
    assert!(
        cli(&["SELECT * FROM T001", "--file", "q.sql", "--conn", "dev_100"]).is_err(),
        "a statement and --file together"
    );
}

#[test]
fn sql_stops_locally_on_a_denied_table_or_a_statement_outside_the_grammar() {
    for statement in [
        "SELECT * FROM usr02",
        "SELECT * FROM T001 AS A INNER JOIN USR02 AS B ON A~BUKRS = B~BNAME",
        "SELECT * FROM T001 WHERE BUKRS IN ( SELECT BNAME FROM USR02 )",
        "SELECT * FROM T001 UNION SELECT * FROM T000",
        "SELECT * FROM T001 INTO TABLE @DATA(LT_X)",
        "SELECT * FROM T001 UP TO 5 ROWS",
        "SELECT * FROM T001 \"comment",
        "SELECT * FROM T001 RIGHT OUTER JOIN T000 ON T001~BUKRS = T000~MANDT",
        "DELETE FROM T001",
        "",
    ] {
        let mut fake = Fake::default();
        let exit = sql(&[statement, "--conn", "dev_100"], &mut fake);

        assert_eq!(exit.code, 2, "{statement:?}: {}", exit.stderr);
        assert!(
            exit.stderr.starts_with("STOP: "),
            "{statement:?}: {}",
            exit.stderr
        );
        assert_eq!(table_of(&exit), "", "{statement:?}");
        assert_eq!((fake.adt_opened, fake.rfc_opened), (0, 0), "{statement:?}");
    }

    let mut fake = Fake::default();
    let exit = sql(&["SELECT * FROM usr02", "--conn", "dev_100"], &mut fake);

    assert!(exit.stderr.contains("USR02") && exit.stderr.contains("read_table_denied"));
}

#[test]
fn sql_prints_a_tab_separated_table_over_adt_and_sends_the_canonical_body() {
    let (calls, adt) = shared(ScriptedTransport::replies(join_replies()));
    let mut fake = Fake::default();

    fake.adt.push_back(adt);

    let exit = sql(
        &[
            "select tadir~obj_name, tdevc~dlvunit from tadir inner join tdevc on tadir~devclass = tdevc~devclass where tadir~object = 'CLAS' and tadir~obj_name like 'CL_ABAP_TYPED%'",
            "--rows",
            "2",
            "--conn",
            "dev_100",
        ],
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(table_of(&exit), JOIN_TABLE);
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 0));
    assert_eq!(calls.borrow().closes, 1);

    let calls = calls.borrow();
    let freestyle = &calls.calls[2];

    assert_eq!(calls.calls.len(), 3);
    assert_eq!(freestyle.uri, format!("{FREESTYLE}?rowNumber=2"));
    assert_eq!(String::from_utf8(freestyle.body.clone()).unwrap(), SQL_JOIN);
    assert_eq!(
        freestyle.headers.get("Content-Type").map(String::as_str),
        Some("text/plain")
    );
    assert_eq!(
        freestyle.headers.get("Accept").map(String::as_str),
        Some("application/*")
    );
}

#[test]
fn sql_reads_a_multi_line_statement_from_a_file() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("query.sql");

    fs::write(
        &file,
        "SELECT tadir~obj_name,\n       tdevc~dlvunit\n  FROM tadir\n  INNER JOIN tdevc\n    ON tadir~devclass = tdevc~devclass\n WHERE tadir~object = 'CLAS'\n   AND tadir~obj_name LIKE 'CL_ABAP_TYPED%'\n",
    )
    .unwrap();

    let (calls, adt) = shared(ScriptedTransport::replies(join_replies()));
    let mut fake = Fake::default();

    fake.adt.push_back(adt);

    let exit = go(
        &[
            "abapreach",
            "sql",
            "--file",
            file.to_str().unwrap(),
            "--rows",
            "2",
            "--conn",
            "dev_100",
        ],
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(
        String::from_utf8(calls.borrow().calls[2].body.clone()).unwrap(),
        SQL_JOIN
    );

    let mut fake = Fake::default();
    let missing = directory.path().join("missing.sql");
    let exit = go(
        &[
            "abapreach",
            "sql",
            "--file",
            missing.to_str().unwrap(),
            "--conn",
            "dev_100",
        ],
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 2);
    assert!(
        exit.stderr.starts_with("STOP: cannot read "),
        "{}",
        exit.stderr
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (0, 0));
}

#[test]
fn sql_refuses_a_file_longer_than_the_statement_limit_without_a_connection() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("big.sql");

    // 4001 bytes: the limit is 4000.
    fs::write(&file, format!("SELECT * FROM T001 {}", " ".repeat(3982))).unwrap();

    let mut fake = Fake::default();
    let exit = go(
        &[
            "abapreach",
            "sql",
            "--file",
            file.to_str().unwrap(),
            "--conn",
            "dev_100",
        ],
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 2, "{}", exit.stderr);
    assert!(
        exit.stderr.contains("is longer than 4000"),
        "{}",
        exit.stderr
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (0, 0));
}

#[test]
fn sql_refuses_a_file_that_is_not_utf_8_without_a_connection() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("latin1.sql");

    fs::write(&file, b"SELECT * FROM T001 WHERE BUKRS = '\xE4'").unwrap();

    let mut fake = Fake::default();
    let exit = go(
        &[
            "abapreach",
            "sql",
            "--file",
            file.to_str().unwrap(),
            "--conn",
            "dev_100",
        ],
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 2, "{}", exit.stderr);
    assert!(exit.stderr.starts_with("STOP: "), "{}", exit.stderr);
    assert!(exit.stderr.contains("is not UTF-8 text"), "{}", exit.stderr);
    assert_eq!((fake.adt_opened, fake.rfc_opened), (0, 0));
}

#[test]
fn sql_over_the_rfc_backend_passes_admission_with_the_fake() {
    let (api, rfc) = shared(RfcTransport::new(FakeRfcApi::with_responses(rfc_replies(
        &join_replies(),
    ))));
    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![pre_send()]));
    fake.rfc.push_back(rfc);

    let exit = sql(&[SQL_JOIN, "--rows", "2", "--conn", "dev_100"], &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(table_of(&exit), JOIN_TABLE);
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 1));
    // The two dictionary lookups and the freestyle POST left the process.
    assert_eq!(api.borrow().api().counts().2, 3);

    let api = api.borrow();
    let last = api.api().last_request();

    assert_eq!(last.uri, format!("{FREESTYLE}?rowNumber=2"));
    assert_eq!(String::from_utf8(last.body.clone()).unwrap(), SQL_JOIN);
}

#[test]
fn an_rfc_only_connection_runs_sql_over_a_fresh_rfc_connection() {
    let mut fake = Fake::default();

    fake.rfc.push_back(scripted(join_replies()));

    let exit = sql(&[SQL_JOIN, "--conn", "qas_100"], &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!((fake.adt_opened, fake.rfc_opened), (0, 1));
}

#[test]
fn sql_falls_back_to_rfc_only_before_anything_was_read() {
    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![pre_send()]));
    fake.rfc.push_back(scripted(join_replies()));

    let exit = sql(&[SQL_JOIN, "--rows", "2", "--conn", "dev_100"], &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(table_of(&exit), JOIN_TABLE);
    assert!(
        exit.stderr.contains("falling back to RFC SADT"),
        "{}",
        exit.stderr
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 1));
}

#[test]
fn a_refused_entity_stops_with_exit_2_and_sends_no_freestyle_request_on_any_backend() {
    let statements = [
        // A view over a denied table.
        ("SELECT * FROM ZV_USERS", denied_view_replies()),
        // A generated CDS SQL view.
        (
            "SELECT * FROM IFICOUNTRY",
            vec![
                dd02l("IFICOUNTRY", "VIEW", Some("D")),
                source(&common::preview(&[
                    ("DDLNAME", &[Some("I_COUNTRY")]),
                    ("OBJECTNAME", &[Some("IFICOUNTRY")]),
                    ("OBJECTTYPE", &[Some("VIEW")]),
                ])),
            ],
        ),
        // A CDS name and an unknown name: the dictionary holds no active entry.
        (
            "SELECT * FROM I_COUNTRY",
            vec![source(&common::preview(&[
                ("TABNAME", &[]),
                ("TABCLASS", &[]),
                ("VIEWCLASS", &[]),
            ]))],
        ),
    ];

    for (statement, replies) in statements {
        let lookups = replies.len();

        // ADT HTTP.
        let (calls, adt) = shared(ScriptedTransport::replies(replies.clone()));
        let mut fake = Fake::default();

        fake.adt.push_back(adt);

        let exit = sql(&[statement, "--conn", "dev_100"], &mut fake);

        assert_eq!(exit.code, 2, "{statement}: {}", exit.stderr);
        assert!(exit.stderr.starts_with("STOP: "), "{}", exit.stderr);
        assert!(
            exit.stderr.contains("no statement was sent"),
            "{}",
            exit.stderr
        );
        assert_eq!(table_of(&exit), "");
        assert_eq!(calls.borrow().calls.len(), lookups, "{statement}");
        assert!(
            calls
                .borrow()
                .calls
                .iter()
                .all(|call| !call.uri.starts_with(FREESTYLE)),
            "{statement}: freestyle sent over ADT HTTP"
        );
        assert_eq!(fake.rfc_opened, 0, "a refusal never falls back");

        // RFC SADT: the library behind it (SAP GUI or NW RFC SDK) does not change the boundary.
        let (api, rfc) = shared(RfcTransport::new(FakeRfcApi::with_responses(rfc_replies(
            &replies,
        ))));
        let mut fake = Fake::default();

        fake.rfc.push_back(rfc);

        let exit = sql(&[statement, "--conn", "qas_100"], &mut fake);

        assert_eq!(exit.code, 2, "{statement}: {}", exit.stderr);
        assert!(exit.stderr.starts_with("STOP: "), "{}", exit.stderr);
        assert_eq!(api.borrow().api().counts().2, lookups, "{statement}");
        assert!(
            !api.borrow().api().last_request().uri.starts_with(FREESTYLE),
            "{statement}: freestyle sent over RFC SADT"
        );
    }
}

#[test]
fn a_dictionary_lookup_that_cannot_answer_is_rejected_without_a_fallback() {
    let mut fake = Fake::default();

    fake.adt
        .push_back(scripted(vec![Ok(Response::text(500, "boom"))]));

    let exit = sql(&["SELECT * FROM T001", "--conn", "dev_100"], &mut fake);

    assert_eq!(exit.code, 1);
    assert!(exit.stderr.starts_with("REJECTED: "), "{}", exit.stderr);
    assert_eq!(fake.rfc_opened, 0, "a rejection never falls back");
}

#[test]
fn a_failed_freestyle_read_is_an_error_without_fallback() {
    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![
        dd02l("T001", "TRANSP", None),
        Ok(Response::text(400, "<exc:exception><localizedMessage>Unknown column name \"NOPE\"</localizedMessage></exc:exception>")),
    ]));

    let exit = sql(&["SELECT NOPE FROM T001", "--conn", "dev_100"], &mut fake);

    assert_eq!(exit.code, 1);
    assert!(exit.stderr.starts_with("ERROR: "), "{}", exit.stderr);
    assert!(
        exit.stderr.contains("Unknown column name"),
        "{}",
        exit.stderr
    );
    assert_eq!(fake.rfc_opened, 0);
}

#[test]
fn sql_output_is_cut_at_one_mebibyte_and_scrubbed_of_secrets() {
    let value = "x".repeat(4000);
    let rows: Vec<Option<&str>> = (0..400).map(|_| Some(value.as_str())).collect();
    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![
        dd02l("T001", "TRANSP", None),
        source(&common::preview(&[("BIG", &rows)])),
    ]));

    let exit = sql(
        &["SELECT BIG FROM T001", "--rows", "400", "--conn", "dev_100"],
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert!(table_of(&exit).len() <= 1 << 20);
    assert!(
        exit.stderr.contains("output cut at 1048576 bytes"),
        "{}",
        exit.stderr
    );

    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![
        dd02l("T001", "TRANSP", None),
        source(&common::preview(&[("BUTXT", &[Some("pw is secret-pw")])])),
    ]));

    let exit = sql(&["SELECT BUTXT FROM T001", "--conn", "dev_100"], &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert!(!exit.stdout.contains("secret-pw"), "{}", exit.stdout);
}

// ---- search ----------------------------------------------------------------------------------

const SEARCH_URI: &str = "/sap/bc/adt/repository/informationsystem/search";
const SEARCH_758_TABLE: &str = "TABL/DS RFC_SYSTEM_IDENTITY package=SQRFC1 System ID\n\
    TABL/DS RFC_SYSTEM_INFO package=SOAP_CONFIG Proxy Structure (Generated)\n\
    FUGR/FF RFC_SYSTEM_INFO package=SRCX Liefert versch. Informationen über das System.\n\
    SUSH RFC_SYSTEM_INFO RF package=SRCX RFC_SYSTEM_INFO\n\
    TABL/DS RFC_SYSTEM_INFO_RESPONSE package=SOAP_CONFIG Proxy Structure (generated)\n\
    SEARCH: 5 objects";

fn search(args: &[&str], fake: &mut Fake) -> Exit {
    let directory = tempfile::tempdir().unwrap();
    let mut full = vec!["abapreach", "search"];

    full.extend_from_slice(args);

    go(&full, directory.path(), fake)
}

fn search_reply(name: &str) -> Result<Response, TransportError> {
    source(&fs::read_to_string(common::fixture_path_in("m9", name)).unwrap())
}

#[test]
fn search_takes_a_pattern_an_optional_type_and_a_maximum_of_one_to_a_thousand() {
    let cli = |args: &[&str]| {
        let mut full = vec!["abapreach", "search"];

        full.extend_from_slice(args);

        Cli::try_parse_from(full)
    };

    match cli(&["ZCL_*", "--conn", "dev_100"]).unwrap().command {
        Command::Search {
            pattern,
            object_type,
            max,
            backend,
            conn,
        } => {
            assert_eq!(pattern, "ZCL_*");
            assert!(object_type.is_none());
            assert_eq!(max, 50);
            assert!(backend.is_none());
            assert_eq!(conn, "dev_100");
        }
        other => panic!("{other:?}"),
    }
    match cli(&[
        "ZCL_*", "--type", "CLAS", "--max", "1000", "--conn", "dev_100",
    ])
    .unwrap()
    .command
    {
        Command::Search {
            object_type, max, ..
        } => {
            assert_eq!(object_type.as_deref(), Some("CLAS"));
            assert_eq!(max, 1000);
        }
        other => panic!("{other:?}"),
    }
    for max in ["0", "1001", "-1", "x", ""] {
        assert!(
            cli(&["Z*", "--max", max, "--conn", "dev_100"]).is_err(),
            "{max}"
        );
        assert_stops_locally(&[
            "abapreach",
            "search",
            "Z*",
            "--max",
            max,
            "--conn",
            "dev_100",
        ]);
    }
    assert!(cli(&["--conn", "dev_100"]).is_err(), "a pattern is needed");
    assert!(cli(&["Z*"]).is_err(), "a connection is needed");
    assert!(cli(&["Z*", "A*", "--conn", "dev_100"]).is_err());
}

#[test]
fn search_stops_locally_on_a_pattern_or_type_outside_the_rules() {
    for args in [
        vec![""],
        vec!["ZCL ABAP"],
        vec!["ZCL%2A"],
        vec!["ZCL?"],
        vec!["$TMP"],
        vec!["/NS/"],
        vec!["ZCL/X"],
        vec!["Z*", "--type", "BOGUS"],
        vec!["Z*", "--type", "CLAS/OC"],
        vec!["Z*", "--type", ""],
    ] {
        let mut fake = Fake::default();
        let mut full = args.clone();

        full.extend(["--conn", "dev_100"]);

        let exit = search(&full, &mut fake);

        assert_eq!(exit.code, 2, "{args:?}: {}", exit.stderr);
        assert!(
            exit.stderr.starts_with("STOP: "),
            "{args:?}: {}",
            exit.stderr
        );
        assert_eq!(table_of(&exit), "", "{args:?}");
        assert_eq!((fake.adt_opened, fake.rfc_opened), (0, 0), "{args:?}");
    }

    let mut fake = Fake::default();
    let exit = search(&["Z*", "--type", "BOGUS", "--conn", "dev_100"], &mut fake);

    assert!(
        exit.stderr
            .contains("unknown type BOGUS (known: PROG, FUNC, FUGR, CLAS, INTF"),
        "{}",
        exit.stderr
    );
}

#[test]
fn search_prints_one_line_per_object_over_adt_and_sends_the_upper_case_pattern() {
    let (calls, adt) = shared(ScriptedTransport::replies(vec![search_reply(
        "search-untyped-758.xml",
    )]));
    let mut fake = Fake::default();

    fake.adt.push_back(adt);

    let exit = search(&["rfc_system_i*", "--conn", "dev_100"], &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(table_of(&exit), SEARCH_758_TABLE);
    assert_eq!(exit.stderr, "");
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 0));
    assert_eq!(calls.borrow().closes, 1);
    assert_eq!(calls.borrow().calls.len(), 1);
    assert_eq!(
        calls.borrow().calls[0].uri,
        format!("{SEARCH_URI}?operation=quickSearch&query=RFC_SYSTEM_I*&maxResults=50")
    );
    assert_eq!(calls.borrow().calls[0].method, "GET");
}

#[test]
fn a_typed_search_sends_the_object_type_and_filters_a_reply_that_ignored_it() {
    let (calls, adt) = shared(ScriptedTransport::replies(vec![search_reply(
        "search-untyped-750.xml",
    )]));
    let mut fake = Fake::default();

    fake.adt.push_back(adt);

    let exit = search(
        &[
            "RFC_SYSTEM_I*",
            "--type",
            "func",
            "--max",
            "7",
            "--conn",
            "dev_100",
        ],
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(
        table_of(&exit),
        "FUGR/FF RFC_SYSTEM_INFO package=SRCX Function Module\n\
         FUGR/FF RFC_SYSTEM_INFO_FASTSER package=SRCX Function Module\n\
         SEARCH: 2 objects"
    );
    assert_eq!(
        exit.stderr,
        "W: the reply held objects of other types; 3 left out (the result may hold fewer than --max objects)"
    );
    assert_eq!(
        calls.borrow().calls[0].uri,
        format!(
            "{SEARCH_URI}?operation=quickSearch&query=RFC_SYSTEM_I*&maxResults=7&objectType=FUGR%2FFF"
        )
    );
}

#[test]
fn a_search_without_a_hit_is_exit_zero() {
    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![source(
        r#"<adtcore:objectReferences xmlns:adtcore="http://www.sap.com/adt/core"/>"#,
    )]));

    let exit = search(&["ZNOTHING_*", "--conn", "dev_100"], &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(table_of(&exit), "SEARCH: 0 objects");
    assert_eq!(exit.stderr, "");
}

#[test]
fn search_over_the_rfc_backend_passes_admission_with_the_fake() {
    for (args, uri, reply, count) in [
        (
            vec!["rfc_system_i*", "--conn", "dev_100"],
            format!("{SEARCH_URI}?operation=quickSearch&query=RFC_SYSTEM_I*&maxResults=50"),
            "search-untyped-758.xml",
            5,
        ),
        (
            vec![
                "cl_abap_*",
                "--type",
                "clas",
                "--max",
                "1000",
                "--conn",
                "dev_100",
            ],
            format!(
                "{SEARCH_URI}?operation=quickSearch&query=CL_ABAP_*&maxResults=1000&objectType=CLAS%2FOC"
            ),
            "search-clas-758.xml",
            1,
        ),
    ] {
        let (api, rfc) = shared(RfcTransport::new(FakeRfcApi::with_responses(rfc_replies(
            &[search_reply(reply)],
        ))));
        let mut fake = Fake::default();

        fake.adt.push_back(scripted(vec![pre_send()]));
        fake.rfc.push_back(rfc);

        let exit = search(&args, &mut fake);

        assert_eq!(exit.code, 0, "{args:?}: {}", exit.stderr);
        assert!(
            table_of(&exit).ends_with(&if count == 1 {
                "SEARCH: 1 object".to_owned()
            } else {
                format!("SEARCH: {count} objects")
            }),
            "{}",
            exit.stdout
        );
        assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 1));
        // The one search left the process: admission let the exact shape through.
        assert_eq!(api.borrow().api().counts().2, 1, "{args:?}");
        assert_eq!(api.borrow().api().last_request().uri, uri);
    }
}

#[test]
fn an_rfc_only_connection_searches_over_a_fresh_rfc_connection() {
    let mut fake = Fake::default();

    fake.rfc
        .push_back(scripted(vec![search_reply("search-untyped-740.xml")]));

    let exit = search(&["RFC_SYSTEM_I*", "--conn", "qas_100"], &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert!(
        table_of(&exit).ends_with("SEARCH: 4 objects"),
        "{}",
        exit.stdout
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (0, 1));
}

#[test]
fn search_falls_back_to_rfc_only_before_anything_was_sent() {
    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![pre_send()]));
    fake.rfc
        .push_back(scripted(vec![search_reply("search-untyped-750.xml")]));

    let exit = search(&["RFC_SYSTEM_I*", "--conn", "dev_100"], &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert!(
        table_of(&exit).ends_with("SEARCH: 5 objects"),
        "{}",
        exit.stdout
    );
    assert!(
        exit.stderr.contains("falling back to RFC SADT"),
        "{}",
        exit.stderr
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 1));
}

/// FED answers no discovery on ADT HTTP, so the search path is not served there: an error, never
/// a silent switch to the RFC path (that is the caller's pin of the route).
#[test]
fn a_search_the_system_does_not_serve_is_an_error_without_fallback() {
    let mut fake = Fake::default();

    fake.adt
        .push_back(scripted(vec![Ok(Response::text(404, "<html/>"))]));

    let exit = search(&["Z*", "--conn", "dev_100"], &mut fake);

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert!(
        exit.stderr
            .starts_with("ERROR: the object search answered HTTP 404"),
        "{}",
        exit.stderr
    );
    assert!(exit.stderr.contains("does not offer"), "{}", exit.stderr);
    assert_eq!(table_of(&exit), "");
    assert_eq!(fake.rfc_opened, 0);
}

#[test]
fn an_unreadable_search_reply_is_rejected_and_the_output_is_scrubbed_of_secrets() {
    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![source("<a><b></a>")]));

    let exit = search(&["Z*", "--conn", "dev_100"], &mut fake);

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert!(
        exit.stderr
            .starts_with("REJECTED: cannot read the search reply"),
        "{}",
        exit.stderr
    );
    assert_eq!(fake.rfc_opened, 0);

    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![source(
        r#"<adtcore:objectReferences xmlns:adtcore="http://www.sap.com/adt/core"><adtcore:objectReference adtcore:type="PROG/P" adtcore:name="ZP" adtcore:packageName="ZPACK" adtcore:description="pw is secret-pw"/></adtcore:objectReferences>"#,
    )]));

    let exit = search(&["ZP", "--conn", "dev_100"], &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert!(!exit.stdout.contains("secret-pw"), "{}", exit.stdout);
    assert!(table_of(&exit).starts_with("PROG/P ZP package=ZPACK pw is"));
}

// ---- where-used ------------------------------------------------------------------------------

const USAGE_URI: &str = "/sap/bc/adt/repository/informationsystem/usageReferences";
const WHERE_USED_758_CLAS: &str = "USED-BY CLAS ZTEST_OBJECT package=ZTEST_OBJECT via=ADT\n\
    USED-BY FUGR /SMB/ZIP_UPLOAD_DOWNLOAD package=/SMB/COMMON via=ADT\n\
    USED-BY FUGR PAOC_SBP_TOOLS package=PAOC_SBP_PYP via=ADT\n\
    USED-BY PROG ZTEST_OBJECT package=$TMP via=ADT\n\
    USED-BY PROG/I ZTEST_OBJECT package=ZTEST_OBJECT via=ADT\n\
    WHERE-USED: 5";

fn where_used(args: &[&str], fake: &mut Fake) -> Exit {
    let directory = tempfile::tempdir().unwrap();
    let mut full = vec!["abapreach", "where-used"];

    full.extend_from_slice(args);

    go(&full, directory.path(), fake)
}

fn usage_reply(name: &str) -> Result<Response, TransportError> {
    source(&fs::read_to_string(common::fixture_path_in("m9", name)).unwrap())
}

fn message_class_reply(numbers: &[&str]) -> Result<Response, TransportError> {
    let messages: String = numbers
        .iter()
        .map(|number| format!(r#"<mc:messages mc:msgno="{number}"/>"#))
        .collect();

    source(&format!(
        r#"<mc:messageClass xmlns:mc="http://www.sap.com/adt/MessageClass" xmlns:adtcore="http://www.sap.com/adt/core" adtcore:name="ZMSG" adtcore:description="Test class" adtcore:language="EN" adtcore:masterLanguage="EN">{messages}</mc:messageClass>"#
    ))
}

fn discovery_reply(hrefs: &[&str]) -> Result<Response, TransportError> {
    let collections: String = hrefs
        .iter()
        .map(|href| format!(r#"<app:collection href="{href}"/>"#))
        .collect();

    source(&format!(
        r#"<app:service xmlns:app="http://www.w3.org/2007/app">{collections}</app:service>"#
    ))
}

fn column_reply(name: &str, values: &[&str]) -> Result<Response, TransportError> {
    let values: Vec<Option<&str>> = values.iter().map(|value| Some(*value)).collect();

    source(&common::preview(&[(name, &values)]))
}

/// The replies of a data element fallback: the discovery without a DDIC collection, then the
/// dictionary check and the rows of each table in the order the command reads them. `TRDIR` is a
/// view on every release, so its check takes four lookups.
fn dtel_fallback_replies() -> Vec<Result<Response, TransportError>> {
    vec![
        discovery_reply(&["/sap/bc/adt/programs/programs"]),
        dd02l("WBCROSSGT", "TRANSP", None),
        column_reply("INCLUDE", &["ZREPORT_TOP", "LZFGU01"]),
        dd02l("TRDIR", "VIEW", Some("D")),
        source(&common::preview(&[
            ("DDLNAME", &[]),
            ("OBJECTNAME", &[]),
            ("OBJECTTYPE", &[]),
        ])),
        source(&common::preview(&[
            ("VIEWNAME", &[Some("TRDIR")]),
            ("TABNAME", &[Some("REPOSRC")]),
            ("TABPOS", &[Some("0001")]),
        ])),
        dd02l("REPOSRC", "TRANSP", None),
        column_reply("NAME", &["SAPLZFG"]),
        dd02l("WBCROSSI", "TRANSP", None),
        source(&common::preview(&[
            ("INCLUDE", &[Some("ZREPORT_TOP")]),
            ("MASTER", &[Some("ZREPORT")]),
        ])),
        dd02l("DD03L", "TRANSP", None),
        column_reply("TABNAME", &["ZSTRUCT"]),
        dd02l("TADIR", "TRANSP", None),
        source(&common::preview(&[
            ("OBJECT", &[Some("PROG"), Some("FUGR")]),
            ("OBJ_NAME", &[Some("ZREPORT"), Some("ZFG")]),
            ("DEVCLASS", &[Some("ZPACK"), Some("ZPACK_FG")]),
        ])),
    ]
}

const DTEL_FALLBACK_OUTPUT: &str = "USED-BY FUGR ZFG package=ZPACK_FG via=WBCROSSGT\n\
    USED-BY PROG ZREPORT package=ZPACK via=WBCROSSGT\n\
    USED-BY TABL ZSTRUCT package=? via=DD03L\n\
    WHERE-USED: 3";
const DTEL_FALLBACK_WARNING: &str =
    "W: no ADT where-used for DTEL on this release; using cross-reference tables";

#[test]
fn where_used_takes_a_type_a_name_and_an_optional_maximum_of_one_to_five_thousand() {
    let cli = |args: &[&str]| {
        let mut full = vec!["abapreach", "where-used"];

        full.extend_from_slice(args);

        Cli::try_parse_from(full)
    };

    match cli(&["CLAS", "CL_ABAP_ZIP", "--conn", "dev_100"])
        .unwrap()
        .command
    {
        Command::WhereUsed {
            object_type,
            name,
            max,
            message,
            backend,
            conn,
        } => {
            assert_eq!(object_type, "CLAS");
            assert_eq!(name, "CL_ABAP_ZIP");
            assert_eq!(max, 200);
            assert_eq!(message, None);
            assert!(backend.is_none());
            assert_eq!(conn, "dev_100");
        }
        other => panic!("{other:?}"),
    }
    match cli(&["dtel", "ZDE_A", "--max", "5000", "--conn", "dev_100"])
        .unwrap()
        .command
    {
        Command::WhereUsed {
            object_type, max, ..
        } => {
            assert_eq!(object_type, "dtel");
            assert_eq!(max, 5000);
        }
        other => panic!("{other:?}"),
    }
    for max in ["0", "5001", "-1", "x", ""] {
        assert!(
            cli(&["CLAS", "ZCL_A", "--max", max, "--conn", "dev_100"]).is_err(),
            "{max}"
        );
        assert_stops_locally(&[
            "abapreach",
            "where-used",
            "CLAS",
            "ZCL_A",
            "--max",
            max,
            "--conn",
            "dev_100",
        ]);
    }
    assert!(
        cli(&["CLAS", "--conn", "dev_100"]).is_err(),
        "a name is needed"
    );
    assert!(cli(&["CLAS", "ZCL_A"]).is_err(), "a connection is needed");
    assert!(cli(&["CLAS", "ZCL_A", "ZCL_B", "--conn", "dev_100"]).is_err());
}

#[test]
fn where_used_stops_locally_on_a_type_or_name_outside_the_rules() {
    for args in [
        vec!["MSAG", "ZMSG", "--message", "1"],
        vec!["MSAG", "/NS/ZMSG"],
        vec!["CLAS", "ZCL_A", "--message", "001"],
        vec!["TRAN", "SE38"],
        vec!["DDLS", "ZDDL"],
        vec!["BOGUS", "ZNAME"],
        vec!["CLAS", "ZCL A"],
        vec!["CLAS", "ZCL'A"],
        vec!["CLAS", "/NS/ZCL_A"],
        vec!["PROG", "Z$PROG"],
        vec!["PROG", "../ZPROG"],
        vec!["FUNC", ""],
        vec!["DTEL", "ZDE'A"],
        vec!["DOMA", "ZDO;A"],
        vec!["TABL", &"Z".repeat(31)],
    ] {
        let mut fake = Fake::default();
        let mut full = args.clone();

        full.extend(["--conn", "dev_100"]);

        let exit = where_used(&full, &mut fake);

        assert_eq!(exit.code, 2, "{args:?}: {}", exit.stderr);
        assert!(
            exit.stderr.starts_with("STOP: "),
            "{args:?}: {}",
            exit.stderr
        );
        assert_eq!((fake.adt_opened, fake.rfc_opened), (0, 0), "{args:?}");
    }
}

#[test]
fn where_used_over_adt_posts_the_object_query_and_prints_the_sorted_users() {
    let (calls, adt) = shared(ScriptedTransport::replies(vec![usage_reply(
        "usage-clas-758.xml",
    )]));
    let mut fake = Fake::default();

    fake.adt.push_back(adt);

    let exit = where_used(&["clas", "cl_abap_zip", "--conn", "dev_100"], &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(table_of(&exit), WHERE_USED_758_CLAS);
    assert_eq!(exit.stderr, "");
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 0));

    let calls = calls.borrow();

    assert_eq!(calls.calls.len(), 1);
    assert_eq!(calls.calls[0].method, "POST");
    assert_eq!(
        calls.calls[0].uri,
        format!("{USAGE_URI}?uri=/sap/bc/adt/oo/classes/cl_abap_zip")
    );
    assert_eq!(
        calls.calls[0].body,
        abapreach::adt::USAGE_REQUEST_XML.as_bytes()
    );
    assert_eq!(calls.closes, 1);
}

#[test]
fn the_message_flag_reaches_the_message_usage_uri() {
    let replies = vec![
        message_class_reply(&["305"]),
        usage_reply("usage-prog-750.xml"),
    ];
    let (calls, adt) = shared(ScriptedTransport::replies(replies));
    let mut fake = Fake::default();
    fake.adt.push_back(adt);

    let args = ["msag", "zmsg", "--message", "305", "--conn", "dev_100"];
    let exit = where_used(&args, &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    let expected = "USED-BY PROG RFVISL00 package=FVVI via=ADT\nWHERE-USED: 1";
    assert_eq!(table_of(&exit), expected);
    assert_eq!(exit.stderr, "");

    let calls = calls.borrow();
    assert_eq!(calls.calls.len(), 2);
    assert_eq!(calls.calls[0].method, "GET");
    assert_eq!(calls.calls[0].uri, "/sap/bc/adt/messageclass/zmsg");
    assert_eq!(calls.calls[0].headers["Accept"], "*/*");
    assert_eq!(calls.calls[1].method, "POST");
    assert_eq!(
        calls.calls[1].uri,
        format!("{USAGE_URI}?uri=/sap/bc/adt/messageclass/zmsg/messages/305")
    );
}

#[test]
fn a_where_used_without_a_user_is_exit_zero() {
    let mut fake = Fake::default();

    fake.adt
        .push_back(scripted(vec![usage_reply("usage-prog-740.xml")]));

    let exit = where_used(&["PROG", "RSPARAM", "--conn", "dev_100"], &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(table_of(&exit), "WHERE-USED: 0");
    assert_eq!(exit.stderr, "");
}

#[test]
fn where_used_cuts_the_list_at_max_with_a_warning() {
    let mut fake = Fake::default();

    fake.adt
        .push_back(scripted(vec![usage_reply("usage-clas-758.xml")]));

    let exit = where_used(
        &["CLAS", "CL_ABAP_ZIP", "--max", "1", "--conn", "dev_100"],
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(
        table_of(&exit),
        "USED-BY CLAS ZTEST_OBJECT package=ZTEST_OBJECT via=ADT\nWHERE-USED: 1"
    );
    assert_eq!(
        exit.stderr,
        "W: 5 objects found; the first 1 are shown (--max)"
    );
}

#[test]
fn a_ddic_type_the_release_does_not_list_is_read_from_the_cross_reference_tables_over_adt() {
    let (calls, adt) = shared(ScriptedTransport::replies(dtel_fallback_replies()));
    let mut fake = Fake::default();

    fake.adt.push_back(adt);

    let exit = where_used(&["DTEL", "ZDE_A", "--conn", "dev_100"], &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(table_of(&exit), DTEL_FALLBACK_OUTPUT);
    assert_eq!(exit.stderr, DTEL_FALLBACK_WARNING);
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 0));

    let calls = calls.borrow();

    assert_eq!(calls.calls[0].method, "GET");
    assert_eq!(calls.calls[0].uri, "/sap/bc/adt/discovery");
    assert!(
        calls.calls.iter().skip(1).all(|call| call
            .uri
            .starts_with("/sap/bc/adt/datapreview/ddic?rowNumber=")),
        "{:?}",
        calls.calls.iter().map(|call| &call.uri).collect::<Vec<_>>()
    );
    assert_eq!(calls.calls.len(), 14);
}

#[test]
fn a_ddic_type_the_release_lists_goes_through_the_usage_search() {
    let (calls, adt) = shared(ScriptedTransport::replies(vec![
        discovery_reply(&[
            "/sap/bc/adt/ddic/dataelements",
            "/sap/bc/adt/ddic/structures",
        ]),
        usage_reply("usage-prog-750.xml"),
    ]));
    let mut fake = Fake::default();

    fake.adt.push_back(adt);

    let exit = where_used(&["DTEL", "ZDE_A", "--conn", "dev_100"], &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(
        table_of(&exit),
        "USED-BY PROG RFVISL00 package=FVVI via=ADT\nWHERE-USED: 1"
    );
    assert_eq!(exit.stderr, "");
    assert_eq!(
        calls.borrow().calls[1].uri,
        format!("{USAGE_URI}?uri=/sap/bc/adt/ddic/dataelements/zde_a")
    );
}

#[test]
fn where_used_over_the_rfc_backend_passes_admission_with_the_fake() {
    // An ADT kind: the usage POST and the function group search are exact shapes.
    let (api, rfc) = shared(RfcTransport::new(FakeRfcApi::with_responses(rfc_replies(
        &[usage_reply("usage-clas-758.xml")],
    ))));
    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![pre_send()]));
    fake.rfc.push_back(rfc);

    let exit = where_used(&["CLAS", "CL_ABAP_ZIP", "--conn", "dev_100"], &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(table_of(&exit), WHERE_USED_758_CLAS);
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 1));
    assert_eq!(api.borrow().api().counts().2, 1);
    assert_eq!(
        api.borrow().api().last_request().uri,
        format!("{USAGE_URI}?uri=/sap/bc/adt/oo/classes/cl_abap_zip")
    );

    // The fallback: the discovery GET and every data preview leave the process.
    let replies = dtel_fallback_replies();
    let count = replies.len();
    let (api, rfc) = shared(RfcTransport::new(FakeRfcApi::with_responses(rfc_replies(
        &replies,
    ))));
    let mut fake = Fake::default();

    fake.rfc.push_back(rfc);

    let exit = where_used(&["DTEL", "ZDE_A", "--conn", "qas_100"], &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(table_of(&exit), DTEL_FALLBACK_OUTPUT);
    assert!(
        exit.stderr.contains(DTEL_FALLBACK_WARNING),
        "{}",
        exit.stderr
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (0, 1));
    assert_eq!(api.borrow().api().counts().2, count);
}

#[test]
fn where_used_falls_back_to_rfc_only_before_anything_was_sent() {
    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![pre_send()]));
    fake.rfc
        .push_back(scripted(vec![usage_reply("usage-prog-750.xml")]));

    let exit = where_used(&["PROG", "RSPARAM", "--conn", "dev_100"], &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(
        table_of(&exit),
        "USED-BY PROG RFVISL00 package=FVVI via=ADT\nWHERE-USED: 1"
    );
    assert!(
        exit.stderr.contains("falling back to RFC SADT"),
        "{}",
        exit.stderr
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 1));
}

#[test]
fn a_where_used_the_system_refuses_or_cannot_read_is_an_error_without_fallback() {
    let mut fake = Fake::default();

    fake.adt
        .push_back(scripted(vec![Ok(Response::text(404, "<html/>"))]));

    let exit = where_used(&["CLAS", "ZCL_A", "--conn", "dev_100"], &mut fake);

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert!(
        exit.stderr
            .starts_with("ERROR: the where-used search answered HTTP 404"),
        "{}",
        exit.stderr
    );
    assert_eq!(table_of(&exit), "");
    assert_eq!(fake.rfc_opened, 0);

    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![source("<a><b></a>")]));

    let exit = where_used(&["CLAS", "ZCL_A", "--conn", "dev_100"], &mut fake);

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert!(
        exit.stderr
            .starts_with("REJECTED: cannot read the where-used reply"),
        "{}",
        exit.stderr
    );
    assert_eq!(fake.rfc_opened, 0);
}

// ---- pinned --backend of the read commands ---------------------------------------------------

/// The four read commands that take `--backend`, with the command token the router prints and
/// the arguments each one needs on `dev_100`.
const PINNED_READ_COMMANDS: [(&str, &[&str]); 4] = [
    ("read-table", &["read-table", "T001"]),
    ("sql", &["sql", "SELECT * FROM T001"]),
    ("search", &["search", "ZCL_*"]),
    ("where-used", &["where-used", "CLAS", "CL_ABAP_ZIP"]),
];

/// Runs one command on `dev_100` with the backend option `extra` appended.
fn read_command(extra: &[&str], args: &[&str], fake: &mut Fake) -> Exit {
    let directory = tempfile::tempdir().unwrap();
    let mut full = vec!["abapreach"];

    full.extend_from_slice(args);
    full.extend_from_slice(extra);
    full.extend_from_slice(&["--conn", "dev_100"]);

    go(&full, directory.path(), fake)
}

#[test]
fn read_commands_pinned_to_rfc_open_only_rfc() {
    for (_, args) in PINNED_READ_COMMANDS {
        let mut fake = Fake::default();

        fake.rfc.push_back(scripted(vec![pre_send()]));

        let exit = read_command(&["--backend", "rfc"], args, &mut fake);

        assert_eq!((fake.adt_opened, fake.rfc_opened), (0, 1), "{args:?}");
        assert_eq!(exit.code, 1, "{args:?}: {}", exit.stderr);
    }
}

#[test]
fn read_commands_pinned_to_adt_do_not_fall_back_after_a_pre_send_failure() {
    for (command, args) in PINNED_READ_COMMANDS {
        let mut fake = Fake::default();

        fake.adt.push_back(scripted(vec![pre_send()]));

        let exit = read_command(&["--backend", "adt"], args, &mut fake);

        assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 0), "{command}");
        assert_eq!(exit.code, 1, "{command}: {}", exit.stderr);
        assert!(
            exit.stderr.ends_with(&format!(
                "{command} cannot fall back after pre-send connectivity: --backend pins the backend"
            )),
            "{command}: {}",
            exit.stderr
        );
    }
}

#[test]
fn read_commands_without_backend_still_fall_back_after_a_pre_send_failure() {
    for (_, args) in PINNED_READ_COMMANDS {
        let mut fake = Fake::default();

        fake.adt.push_back(scripted(vec![pre_send()]));
        fake.rfc.push_back(scripted(vec![pre_send()]));

        let exit = read_command(&[], args, &mut fake);

        assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 1), "{args:?}");
        assert!(
            exit.stderr.contains("falling back to RFC SADT"),
            "{args:?}: {}",
            exit.stderr
        );
    }
}

// ---- pinned --backend of delete ----------------------------------------------------------------

/// The five delete routes that take `--backend`, with the arguments each one needs.
const PINNED_DELETE_COMMANDS: [(&str, &[&str]); 5] = [
    ("PROG", &["delete", "PROG:ZTEST_DEL", "--simulate"]),
    ("DTEL", &["delete", "DTEL:ZTEST_DTEL", "--simulate"]),
    (
        "CLAS --remains",
        &["delete", "CLAS:ZCL_TEST", "--remains", "--simulate"],
    ),
    ("TR", &["delete", "TR:DEVK900001", "--simulate"]),
    ("MSAG", &["delete", "MSAG:ZMSG", "--simulate"]),
];

/// Runs one delete command with `extra` appended and a plan file in a fresh directory.
fn pinned_delete(extra: &[&str], args: &[&str], conn: &str, fake: &mut Fake) -> Exit {
    let directory = tempfile::tempdir().unwrap();
    let plan = directory.path().join("plan.json");
    let plan = plan.to_str().unwrap();
    let mut full = vec!["abapreach"];

    full.extend_from_slice(args);
    full.extend_from_slice(&["--plan", plan]);
    full.extend_from_slice(extra);
    full.extend_from_slice(&["--conn", conn]);
    go(&full, directory.path(), fake)
}

#[test]
fn delete_pinned_to_rfc_opens_only_rfc_on_every_route() {
    for (route, args) in PINNED_DELETE_COMMANDS {
        let mut fake = Fake::default();

        fake.rfc.push_back(Err(TransportError::PreSendConnectivity(
            "no route".to_owned(),
        )));

        let exit = pinned_delete(&["--backend", "rfc"], args, "dev_100", &mut fake);

        assert_eq!((fake.adt_opened, fake.rfc_opened), (0, 1), "{route}");
        assert_eq!(exit.code, 1, "{route}: {} {}", exit.stdout, exit.stderr);
    }
}

#[test]
fn delete_pinned_to_adt_never_falls_back_on_any_route() {
    for (route, args) in PINNED_DELETE_COMMANDS {
        let mut fake = Fake::default();

        fake.adt.push_back(Err(TransportError::PreSendConnectivity(
            "no route".to_owned(),
        )));

        let exit = pinned_delete(&["--backend", "adt"], args, "dev_100", &mut fake);
        let output = format!("{}{}", exit.stdout, exit.stderr);

        assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 0), "{route}");
        assert!(
            output.contains(
                "cannot fall back after pre-send connectivity: --backend pins the backend"
            ),
            "{route}: {output}"
        );
    }
}

#[test]
fn delete_pinned_to_a_missing_backend_stops_before_any_logon() {
    for (route, args) in [
        ("PROG", &["delete", "PROG:ZTEST_DEL", "--simulate"][..]),
        ("MSAG", &["delete", "MSAG:ZMSG", "--simulate"][..]),
    ] {
        let mut fake = Fake::default();

        let exit = pinned_delete(&["--backend", "adt"], args, "qas_100", &mut fake);

        assert_eq!(exit.code, 2, "{route}: {} {}", exit.stdout, exit.stderr);
        assert_eq!(
            exit.stderr, "STOP: ADT HTTP is not available for delete",
            "{route}"
        );
        assert_eq!((fake.adt_opened, fake.rfc_opened), (0, 0), "{route}");
    }
}

// ---- delete ----------------------------------------------------------------------------------

const DELETE_PROG: &str = "/sap/bc/adt/programs/programs/ztest_del";
const DELETE_LOCK: &str = "<DATA><LOCK_HANDLE>a/b+c=</LOCK_HANDLE><CORRNR></CORRNR>\
    <IS_LOCAL>X</IS_LOCAL></DATA>";

fn delete_facts() -> Vec<Result<Response, TransportError>> {
    vec![
        source(
            "<x xmlns:adtcore=\"http://www.sap.com/adt/core\" adtcore:responsible=\"OWNER\">\
             <adtcore:packageRef adtcore:name=\"$TMP\"/></x>",
        ),
        source("REPORT ztest_del."),
        // The where-used search of a PROG, between its source and its version list.
        source("<usageReferences:usageReferenceResult xmlns:usageReferences=\"u\"/>"),
        source("<feed xmlns=\"http://www.w3.org/2005/Atom\"/>"),
    ]
}

/// The answers to the include check that runs before a batch of two or more `PROG` rows: each
/// name is a program, so one properties read each.
fn program_checks(count: usize) -> Vec<Result<Response, TransportError>> {
    (0..count).map(|_| source("<x/>")).collect()
}

fn delete_args(plan: &str, simulate: bool) -> Vec<&str> {
    let mut args = vec!["abapreach", "delete", "PROG:ZTEST_DEL", "--plan", plan];

    if simulate {
        args.push("--simulate");
    }

    args.extend_from_slice(&["--conn", "dev_100"]);

    args
}

#[test]
fn delete_simulates_then_deletes_on_adt_and_proves_it_from_a_fresh_session() {
    let directory = tempfile::tempdir().unwrap();
    let plan = directory.path().join("plan.json");
    let plan = plan.to_str().unwrap();
    let mut fake = Fake::default();

    fake.adt.push_back(scripted(delete_facts()));

    let simulated = go(&delete_args(plan, true), directory.path(), &mut fake);

    assert_eq!(simulated.code, 0, "{}", simulated.stderr);
    assert!(
        simulated.stdout.contains("SIMULATED_OK"),
        "{}",
        simulated.stdout
    );

    let mut replies = delete_facts();

    replies.push(Ok(Response::text(200, DELETE_LOCK)));
    replies.push(Ok(Response::empty(200)));
    replies.extend(common::no_remains().map(|body| Ok(Response::text(200, body))));
    fake.adt.push_back(scripted(replies));

    let (cell, session) = shared(ScriptedTransport::replies(vec![Ok(Response::text(
        404, "<exc/>",
    ))]));

    fake.adt.push_back(session);

    let deleted = go(&delete_args(plan, false), directory.path(), &mut fake);

    assert_eq!(deleted.code, 0, "{} {}", deleted.stdout, deleted.stderr);
    assert!(deleted.stdout.contains("DELETED"), "{}", deleted.stdout);
    assert_eq!(fake.adt_opened, 3);
    assert_eq!(cell.borrow().calls[0].uri, DELETE_PROG);
    assert!(!deleted.stdout.contains("a/b+c="));
    assert!(!deleted.stderr.contains("a/b+c="));
}

#[test]
fn a_delete_simulation_falls_back_to_rfc_when_adt_fails_before_sending() {
    let directory = tempfile::tempdir().unwrap();
    let plan = directory.path().join("plan.json");
    let plan_path = plan.to_str().unwrap();
    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![pre_send()]));
    fake.rfc.push_back(scripted(delete_facts()));

    let exit = go(&delete_args(plan_path, true), directory.path(), &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert!(exit.stdout.contains("SIMULATED_OK"), "{}", exit.stdout);
    assert!(
        exit.stderr.contains("falling back to RFC SADT"),
        "{}",
        exit.stderr
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 1));
    assert!(plan.exists());
}

#[test]
fn a_delete_with_a_plan_file_falls_back_to_rfc_when_adt_fails_before_sending() {
    // The plan file records no backend, so nothing pins the execution to the simulated one.
    let directory = tempfile::tempdir().unwrap();
    let plan = directory.path().join("plan.json");
    let plan_path = plan.to_str().unwrap();
    let mut fake = Fake::default();

    fake.adt.push_back(scripted(delete_facts()));

    let simulated = go(&delete_args(plan_path, true), directory.path(), &mut fake);

    assert_eq!(simulated.code, 0, "{}", simulated.stderr);

    let mut replies = delete_facts();

    replies.push(Ok(Response::text(200, DELETE_LOCK)));
    replies.push(Ok(Response::empty(200)));
    replies.extend(common::no_remains().map(|body| Ok(Response::text(200, body))));
    fake.adt.push_back(scripted(vec![pre_send()]));
    fake.rfc.push_back(scripted(replies));
    fake.rfc
        .push_back(scripted(vec![Ok(Response::text(404, "<exc/>"))]));

    let deleted = go(&delete_args(plan_path, false), directory.path(), &mut fake);

    assert_eq!(deleted.code, 0, "{} {}", deleted.stdout, deleted.stderr);
    assert!(deleted.stdout.contains("DELETED"), "{}", deleted.stdout);
    assert!(
        deleted.stderr.contains("falling back to RFC SADT"),
        "{}",
        deleted.stderr
    );
    assert_eq!(fake.rfc_opened, 2);
}

/// An ADT that answers reads but sets no context cookie: its stateless verdict comes with the
/// first reply, as on a server that keeps no stateful session.
struct NoContext {
    inner: ScriptedTransport,
    answered: bool,
}

impl SadtTransport for NoContext {
    fn request(
        &mut self,
        request: abapreach::transport::Request,
    ) -> Result<Response, TransportError> {
        self.answered = true;

        self.inner.request(request)
    }

    fn close(&mut self) -> Result<(), TransportError> {
        self.inner.close()
    }

    fn stateful_supported(&self) -> Option<bool> {
        self.answered.then_some(false)
    }
}

#[test]
fn a_delete_plan_runs_on_rfc_when_adt_keeps_no_stateful_session() {
    let directory = tempfile::tempdir().unwrap();
    let plan = directory.path().join("plan.json");
    let plan_path = plan.to_str().unwrap();
    let mut fake = Fake::default();

    // The simulation reads on RFC as well: ADT showed it cannot lock.
    fake.adt.push_back(Ok(Box::new(NoContext {
        inner: ScriptedTransport::replies(delete_facts()),
        answered: false,
    })));
    fake.rfc.push_back(scripted(delete_facts()));

    let simulated = go(&delete_args(plan_path, true), directory.path(), &mut fake);

    assert_eq!(simulated.code, 0, "{}", simulated.stderr);
    assert!(
        simulated.stderr.contains("falling back to RFC SADT"),
        "{}",
        simulated.stderr
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 1));

    let mut replies = delete_facts();

    replies.push(Ok(Response::text(200, DELETE_LOCK)));
    replies.push(Ok(Response::empty(200)));
    replies.extend(common::no_remains().map(|body| Ok(Response::text(200, body))));
    fake.adt.push_back(Ok(Box::new(NoContext {
        inner: ScriptedTransport::replies(delete_facts()),
        answered: false,
    })));
    fake.rfc.push_back(scripted(replies));
    fake.rfc
        .push_back(scripted(vec![Ok(Response::text(404, "<exc/>"))]));

    let deleted = go(&delete_args(plan_path, false), directory.path(), &mut fake);

    assert_eq!(deleted.code, 0, "{} {}", deleted.stdout, deleted.stderr);
    assert!(deleted.stdout.contains("DELETED"), "{}", deleted.stdout);
    assert!(
        deleted.stderr.contains("falling back to RFC SADT"),
        "{}",
        deleted.stderr
    );
    assert_eq!(fake.rfc_opened, 3);
}

/// Cancels the run, as Ctrl-C does, and then fails before sending.
struct CancelThenFail(CancelFlag);

impl SadtTransport for CancelThenFail {
    fn request(&mut self, _: abapreach::transport::Request) -> Result<Response, TransportError> {
        self.0.set();

        pre_send()
    }

    fn close(&mut self) -> Result<(), TransportError> {
        Ok(())
    }
}

#[test]
fn a_cancelled_delete_simulation_does_not_fall_back_to_rfc() {
    let directory = tempfile::tempdir().unwrap();
    let plan = directory.path().join("plan.json");
    let mut fake = Fake::default();

    fake.adt
        .push_back(Ok(Box::new(CancelThenFail(fake.cancel.clone()))));

    // No RFC transport is scripted: opening one would panic.
    let exit = go(
        &delete_args(plan.to_str().unwrap(), true),
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 130, "{} {}", exit.stdout, exit.stderr);
    assert!(!exit.stderr.contains("falling back"), "{}", exit.stderr);
    assert_eq!(fake.rfc_opened, 0);
}

#[test]
fn a_lock_that_fails_before_sending_never_falls_back_to_rfc() {
    let directory = tempfile::tempdir().unwrap();
    let plan = directory.path().join("plan.json");
    let plan_path = plan.to_str().unwrap();
    let mut fake = Fake::default();

    fake.adt.push_back(scripted(delete_facts()));

    let simulated = go(&delete_args(plan_path, true), directory.path(), &mut fake);

    assert_eq!(simulated.code, 0, "{}", simulated.stderr);

    // The reads pass, then the LOCK fails before it is sent: a write was about to start.
    let mut replies = delete_facts();

    replies.push(pre_send());
    fake.adt.push_back(scripted(replies));

    let exit = go(&delete_args(plan_path, false), directory.path(), &mut fake);

    assert_ne!(exit.code, 0, "{}", exit.stdout);
    assert!(exit.stdout.contains("lock not sent"), "{}", exit.stdout);
    assert!(!exit.stderr.contains("falling back"), "{}", exit.stderr);
    assert_eq!(fake.rfc_opened, 0);
}

#[test]
fn a_function_group_resolution_that_fails_before_sending_falls_back_to_rfc() {
    let directory = tempfile::tempdir().unwrap();
    let plan = directory.path().join("plan.json");
    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![pre_send()]));
    // RFC fails before sending too: the run ends, after it was tried.
    fake.rfc.push_back(scripted(vec![pre_send()]));

    let exit = go(
        &[
            "abapreach",
            "delete",
            "FUNC:ZTEST_FM",
            "--simulate",
            "--plan",
            plan.to_str().unwrap(),
            "--conn",
            "dev_100",
        ],
        directory.path(),
        &mut fake,
    );

    assert!(
        exit.stderr.contains("falling back to RFC SADT"),
        "{}",
        exit.stderr
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 1));
}

#[test]
fn a_delete_does_not_fall_back_after_a_failure_that_is_not_pre_send() {
    let failures = [
        Err(TransportError::PostSendUncertain("reset".to_owned())),
        Err(TransportError::Authorization("denied".to_owned())),
        Ok(Response::text(401, "<exc/>")),
    ];

    for failure in failures {
        let directory = tempfile::tempdir().unwrap();
        let plan = directory.path().join("plan.json");
        let mut fake = Fake::default();

        fake.adt.push_back(scripted(vec![failure]));
        fake.rfc.push_back(scripted(delete_facts()));

        let exit = go(
            &delete_args(plan.to_str().unwrap(), true),
            directory.path(),
            &mut fake,
        );

        assert_ne!(exit.code, 0, "{}", exit.stdout);
        assert!(!exit.stderr.contains("falling back"), "{}", exit.stderr);
        assert_eq!(fake.rfc_opened, 0);
    }
}

#[test]
fn a_function_group_delete_plan_carries_the_members_from_the_member_listing() {
    let directory = tempfile::tempdir().unwrap();
    let plan = directory.path().join("plan.json");
    let plan_path = plan.to_str().unwrap();
    let mut fake = Fake::default();
    let (cell, session) = shared(ScriptedTransport::replies(vec![
        source(
            "<x xmlns:adtcore=\"http://www.sap.com/adt/core\" adtcore:responsible=\"OWNER\">\
             <adtcore:packageRef adtcore:name=\"$TMP\"/></x>",
        ),
        source(
            "<asx:abap xmlns:asx=\"http://www.sap.com/abapxml\"><asx:values><DATA><TREE_CONTENT>\
             <SEU_ADT_REPOSITORY_OBJ_NODE><OBJECT_TYPE>FUGR/FF</OBJECT_TYPE>\
             <OBJECT_NAME>ZTEST_FM</OBJECT_NAME></SEU_ADT_REPOSITORY_OBJ_NODE>\
             <SEU_ADT_REPOSITORY_OBJ_NODE><OBJECT_TYPE>FUGR/I</OBJECT_TYPE>\
             <OBJECT_NAME>LZTEST_FGTOP</OBJECT_NAME></SEU_ADT_REPOSITORY_OBJ_NODE>\
             </TREE_CONTENT></DATA></asx:values></asx:abap>",
        ),
    ]));

    fake.adt.push_back(session);

    let exit = go(
        &[
            "abapreach",
            "delete",
            "FUGR:ZTEST_FG",
            "--plan",
            plan_path,
            "--simulate",
            "--conn",
            "dev_100",
        ],
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{} {}", exit.stdout, exit.stderr);
    assert!(
        exit.stdout
            .lines()
            .any(|line| line == "CONTENT FUNC ZTEST_FM"),
        "{}",
        exit.stdout
    );
    assert!(!exit.stdout.contains("LZTEST_FGTOP"), "{}", exit.stdout);
    assert_eq!(
        cell.borrow()
            .calls
            .iter()
            .map(|request| format!("{} {}", request.method, request.uri))
            .collect::<Vec<_>>(),
        [
            "GET /sap/bc/adt/functions/groups/ztest_fg",
            "POST /sap/bc/adt/repository/nodestructure?parent_type=FUGR%2FF&parent_name=ZTEST_FG&withShortDescriptions=false",
        ]
    );
    // The plan stores the hash of the object facts, members included, that the output prints.
    let hash = exit
        .stdout
        .lines()
        .find_map(|line| line.strip_prefix("plan hash "))
        .expect("plan hash line");
    let stored = std::fs::read_to_string(&plan).unwrap();

    assert_eq!(hash.len(), 64, "{hash}");
    assert!(stored.contains(hash), "{stored}");
}

#[test]
fn ctrl_c_during_a_cli_delete_lock_unlocks_and_exits_130() {
    let directory = tempfile::tempdir().unwrap();
    let plan = directory.path().join("plan.json");
    let plan = plan.to_str().unwrap();
    let mut fake = Fake::default();

    fake.adt.push_back(scripted(delete_facts()));
    assert_eq!(
        go(&delete_args(plan, true), directory.path(), &mut fake).code,
        0
    );

    let mut replies = delete_facts();
    replies.push(Ok(Response::text(200, DELETE_LOCK)));
    replies.push(Ok(Response::empty(200))); // UNLOCK after deferred interrupt
    let (cell, opened) = shared(InterruptOnLock {
        inner: ScriptedTransport::replies(replies),
        cancel: fake.cancel.clone(),
        actions: Vec::new(),
    });
    fake.adt.push_back(opened);

    let exit = go(&delete_args(plan, false), directory.path(), &mut fake);
    let transport = cell.borrow();

    assert_eq!(exit.code, 130, "{} {}", exit.stdout, exit.stderr);
    assert_eq!(transport.actions, [InterruptAction::Deferred]);
    assert!(
        transport
            .inner
            .calls
            .iter()
            .any(|request| request.uri.contains("_action=UNLOCK"))
    );
    assert!(
        transport
            .inner
            .calls
            .iter()
            .all(|request| request.method != "DELETE")
    );
}

#[test]
fn ctrl_c_in_a_cli_delete_batch_skips_the_rest_without_a_lock() {
    let directory = tempfile::tempdir().unwrap();
    let plan = directory.path().join("plan.json");
    let plan = plan.to_str().unwrap();
    let args = |simulate: bool| {
        let mut args = delete_args(plan, simulate);

        args.insert(3, "PROG:ZTEST_DEL2");

        args
    };
    let mut fake = Fake::default();
    // Two PROG rows: the include check reads each object first, then every object is inspected.
    let mut both = program_checks(2);

    both.extend(delete_facts());
    both.extend(delete_facts());
    fake.adt.push_back(scripted(both));

    let simulated = go(&args(true), directory.path(), &mut fake);

    assert_eq!(
        simulated.code, 0,
        "{} {}",
        simulated.stdout, simulated.stderr
    );

    // The second object has no replies: any request for it fails the call count below.
    let mut replies = program_checks(2);

    replies.extend(delete_facts());
    replies.push(Ok(Response::text(200, DELETE_LOCK)));
    replies.push(Ok(Response::empty(200))); // UNLOCK after the deferred interrupt
    let (cell, opened) = shared(InterruptOnLock {
        inner: ScriptedTransport::replies(replies),
        cancel: fake.cancel.clone(),
        actions: Vec::new(),
    });
    fake.adt.push_back(opened);

    let exit = go(&args(false), directory.path(), &mut fake);
    let transport = cell.borrow();
    let uris: Vec<_> = transport
        .inner
        .calls
        .iter()
        .map(|request| format!("{} {}", request.method, request.uri))
        .collect();

    assert_eq!(exit.code, 130, "{} {}", exit.stdout, exit.stderr);
    assert!(exit.stdout.contains("SKIPPED"), "{}", exit.stdout);
    assert_eq!(
        uris.iter()
            .filter(|uri| uri.contains("_action=LOCK"))
            .count(),
        1,
        "{uris:?}"
    );
    assert_eq!(
        uris.iter()
            .filter(|uri| uri.contains("_action=UNLOCK"))
            .count(),
        1,
        "{uris:?}"
    );
    assert_eq!(
        uris.len(),
        8,
        "two include checks, four reads, one lock, one unlock: {uris:?}"
    );
    assert!(
        uris.iter().all(|uri| !uri.starts_with("DELETE ")),
        "{uris:?}"
    );
}

#[test]
fn a_lost_delete_reply_is_reconciled_once_and_the_batch_exits_1() {
    let directory = tempfile::tempdir().unwrap();
    let plan = directory.path().join("plan.json");
    let plan = plan.to_str().unwrap();
    let mut fake = Fake::default();

    fake.adt.push_back(scripted(delete_facts()));
    assert_eq!(
        go(&delete_args(plan, true), directory.path(), &mut fake).code,
        0
    );

    let mut replies = delete_facts();

    replies.push(Ok(Response::text(200, DELETE_LOCK)));
    replies.push(Err(TransportError::PostSendUncertain(
        "reply lost".to_owned(),
    )));
    replies.extend(common::no_remains().map(|body| Ok(Response::text(200, body))));
    fake.adt.push_back(scripted(replies));
    fake.adt
        .push_back(scripted(vec![Ok(Response::text(404, "<exc/>"))]));

    let exit = go(&delete_args(plan, false), directory.path(), &mut fake);

    assert_eq!(exit.code, 1, "{} {}", exit.stdout, exit.stderr);
    assert!(
        exit.stdout.contains("DELETED (reconciled)"),
        "{}",
        exit.stdout
    );
    assert!(
        exit.stdout.contains("check before retrying"),
        "{}",
        exit.stdout
    );
    assert!(exit.stdout.contains("a lock may remain"), "{}", exit.stdout);
    // The DELETE was sent once; the only other session is the read-only look.
    assert_eq!((fake.adt_opened, fake.rfc_opened), (3, 0));
}

struct InterruptAt {
    inner: ScriptedTransport,
    cancel: CancelFlag,
    actions: Vec<InterruptAction>,
    get: bool,
    close: bool,
}

impl SadtTransport for InterruptAt {
    fn request(
        &mut self,
        request: abapreach::transport::Request,
    ) -> Result<Response, TransportError> {
        if self.get && request.method == "GET" {
            self.actions.push(self.cancel.on_interrupt());
        }

        self.inner.request(request)
    }

    fn close(&mut self) -> Result<(), TransportError> {
        if self.close {
            self.actions.push(self.cancel.on_interrupt());
        }

        self.inner.close()
    }
}

#[test]
fn ctrl_c_after_a_lost_cli_delete_reply_prints_the_status_and_exits_130() {
    for at_close in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let plan = directory.path().join("plan.json");
        let plan = plan.to_str().unwrap();
        let mut fake = Fake::default();

        fake.adt.push_back(scripted(delete_facts()));
        assert_eq!(
            go(&delete_args(plan, true), directory.path(), &mut fake).code,
            0
        );

        let mut replies = delete_facts();

        replies.push(Ok(Response::text(200, DELETE_LOCK)));
        replies.push(Err(TransportError::PostSendUncertain(
            "reply lost".to_owned(),
        )));
        replies.extend(common::no_remains().map(|body| Ok(Response::text(200, body))));

        let (batch_cell, batch_opened) = shared(InterruptAt {
            inner: ScriptedTransport::replies(replies),
            cancel: fake.cancel.clone(),
            actions: Vec::new(),
            get: false,
            close: at_close,
        });
        let (fresh_cell, fresh_opened) = shared(InterruptAt {
            inner: ScriptedTransport::replies(vec![Ok(Response::text(404, "<exc/>"))]),
            cancel: fake.cancel.clone(),
            actions: Vec::new(),
            get: !at_close,
            close: false,
        });

        fake.adt.push_back(batch_opened);
        fake.adt.push_back(fresh_opened);

        let exit = go(&delete_args(plan, false), directory.path(), &mut fake);
        let mut actions = batch_cell.borrow().actions.clone();

        actions.extend(fresh_cell.borrow().actions.iter().copied());

        assert_eq!(
            exit.code, 130,
            "at_close={at_close}: {} {}",
            exit.stdout, exit.stderr
        );
        assert_eq!(actions, [InterruptAction::Deferred], "at_close={at_close}");
        assert!(
            exit.stdout.contains("DELETED (reconciled)"),
            "at_close={at_close}: {}",
            exit.stdout
        );
        assert_eq!((fake.adt_opened, fake.rfc_opened), (3, 0));
    }
}

#[test]
fn delete_on_a_session_without_state_falls_back_to_rfc_before_anything_is_sent() {
    struct Stateless;

    impl SadtTransport for Stateless {
        fn request(
            &mut self,
            request: abapreach::transport::Request,
        ) -> Result<Response, TransportError> {
            panic!("nothing may be sent: {request:?}");
        }

        fn close(&mut self) -> Result<(), TransportError> {
            Ok(())
        }

        fn stateful_supported(&self) -> Option<bool> {
            Some(false)
        }
    }

    let directory = tempfile::tempdir().unwrap();
    let plan = directory.path().join("plan.json");
    let plan = plan.to_str().unwrap();
    let mut fake = Fake::default();

    fake.adt.push_back(Ok(Box::new(Stateless)));
    fake.rfc.push_back(scripted(delete_facts()));

    let exit = go(&delete_args(plan, true), directory.path(), &mut fake);

    assert_eq!(exit.code, 0, "{} {}", exit.stdout, exit.stderr);
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 1));
}

// ---- create PROG -----------------------------------------------------------------------

const PROG_VALIDATION: &str = "<asx:abap xmlns:asx=\"http://www.sap.com/abapxml\"><asx:values><DATA><CHECK_RESULT>X</CHECK_RESULT></DATA></asx:values></asx:abap>";

fn create_prog_args<'a>(extra: &[&'a str]) -> Vec<&'a str> {
    let mut args = vec![
        "abapreach",
        "create",
        "PROG",
        "YTEST_ABAPREACH_P1",
        "--text",
        "probe",
    ];

    args.extend_from_slice(extra);
    args.extend_from_slice(&["--conn", "dev_100"]);

    args
}

#[test]
fn create_prog_include_resolves_both_uris_then_posts_once_and_reports_the_token() {
    let directory = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();
    let (adt, opened) = shared(ScriptedTransport::replies(vec![
        Ok(Response::empty(404)),
        Ok(Response::empty(404)),
        source(PROG_VALIDATION),
        Ok(Response::empty(200)),
    ]));

    fake.adt.push_back(opened);

    let exit = go(
        &create_prog_args(&["--subc", "I"]),
        directory.path(),
        &mut fake,
    );
    let uris: Vec<String> = adt
        .borrow()
        .calls
        .iter()
        .map(|call| format!("{} {}", call.method, call.uri))
        .collect();

    assert_eq!(exit.code, 0, "{} {}", exit.stdout, exit.stderr);
    assert!(
        exit.stdout.lines().any(|line| line == "CREATE: ACTIVE"),
        "{}",
        exit.stdout
    );
    assert_eq!(
        (uris.first(), uris.last()),
        (
            Some(&"GET /sap/bc/adt/programs/programs/ytest_abapreach_p1".to_owned()),
            Some(&"POST /sap/bc/adt/programs/includes".to_owned())
        ),
        "{uris:?}"
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 0));
}

#[test]
fn create_prog_with_an_unreadable_file_stops_before_any_connection() {
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("missing.abap");
    let mut fake = Fake::default();
    let exit = go(
        &create_prog_args(&[missing.to_str().unwrap()]),
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 2, "{}", exit.stderr);
    assert!(
        exit.stderr.starts_with("STOP: cannot read "),
        "{}",
        exit.stderr
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (0, 0));
}

#[test]
fn create_prog_in_a_transportable_package_without_tr_stops_before_any_connection() {
    let directory = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();
    let exit = go(
        &create_prog_args(&["--package", "ZPKG"]),
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 2, "{}", exit.stderr);
    assert!(
        exit.stderr
            .contains("package ZPKG is transportable: --tr is required"),
        "{}",
        exit.stderr
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (0, 0));
}

#[test]
fn create_prog_falls_back_to_rfc_when_the_resolution_cannot_reach_adt() {
    let directory = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![pre_send()]));
    fake.rfc.push_back(scripted(vec![
        Ok(Response::empty(404)),
        Ok(Response::empty(404)),
        source(PROG_VALIDATION),
    ]));

    let exit = go(
        &create_prog_args(&["--simulate"]),
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{} {}", exit.stdout, exit.stderr);
    assert!(
        exit.stdout
            .lines()
            .any(|line| line == "CREATE_SIM: SIMULATED_OK"),
        "{}",
        exit.stdout
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 1));
}

// ---- dumps and dump ----------------------------------------------------------------------------

const OWN_DUMP: &str = "20261103/053726/apphost/USER/21";
const OTHER_DUMP: &str = "20261103/053726/apphost/TESTUSER/21";

fn dumps(args: &[&str], fake: &mut Fake) -> Exit {
    let directory = tempfile::tempdir().unwrap();
    let mut full = vec!["abapreach", "dumps"];

    full.extend_from_slice(args);

    go(&full, directory.path(), fake)
}

fn dump(args: &[&str], fake: &mut Fake) -> Exit {
    let directory = tempfile::tempdir().unwrap();
    let mut full = vec!["abapreach", "dump"];

    full.extend_from_slice(args);

    go(&full, directory.path(), fake)
}

fn snap_list(release: &str) -> Result<Response, TransportError> {
    source(
        &fs::read_to_string(common::fixture_path_in(
            "m9",
            &format!("snap-list-{release}.xml"),
        ))
        .unwrap(),
    )
}

fn snap_refused() -> Result<Response, TransportError> {
    Ok(Response::text(
        400,
        fs::read_to_string(common::fixture_path_in("m9", "snap-list-750-400.xml")).unwrap(),
    ))
}

fn rfc_endpoint(response: Result<Response, TransportError>) -> RfcEndpointResponse {
    let response = response.unwrap();

    RfcEndpointResponse {
        status: response.status,
        headers: BTreeMap::new(),
        body: response.body,
    }
}

/// The preview of one synthetic dump: `FLIST` holds the tags, the client is 110.
fn dump_preview(tags: &str) -> String {
    common::preview(&[
        ("SEQNO", &[Some("000")]),
        ("MANDT", &[Some("110")]),
        ("FLIST", &[Some(tags)]),
    ])
}

#[test]
fn dumps_and_dump_take_their_options_and_stop_locally_on_a_bad_one() {
    let cli = |args: &[&str]| {
        let mut full = vec!["abapreach"];

        full.extend_from_slice(args);

        Cli::try_parse_from(full)
    };

    match cli(&["dumps", "--conn", "dev_100"]).unwrap().command {
        Command::Dumps {
            date,
            user,
            all,
            rows,
            backend,
            conn,
        } => {
            assert!(date.is_none() && user.is_none() && !all && backend.is_none());
            assert_eq!(rows, 20);
            assert_eq!(conn, "dev_100");
        }
        other => panic!("{other:?}"),
    }
    match cli(&[
        "dumps",
        "--date",
        "20261101",
        "--user",
        "x",
        "--rows",
        "1000",
        "--backend",
        "rfc",
        "--conn",
        "dev_100",
    ])
    .unwrap()
    .command
    {
        Command::Dumps {
            date,
            user,
            rows,
            backend,
            ..
        } => {
            assert_eq!(date.as_deref(), Some("20261101"));
            assert_eq!(user.as_deref(), Some("x"));
            assert_eq!(rows, 1000);
            assert!(backend.is_some());
        }
        other => panic!("{other:?}"),
    }
    match cli(&["dump", OWN_DUMP, "--all", "--conn", "dev_100"])
        .unwrap()
        .command
    {
        Command::Dump { id, all, .. } => {
            assert_eq!(id, OWN_DUMP);
            assert!(all);
        }
        other => panic!("{other:?}"),
    }
    for rows in ["0", "1001", "-1", "x"] {
        assert!(
            cli(&["dumps", "--rows", rows, "--conn", "dev_100"]).is_err(),
            "{rows}"
        );
    }
    assert!(
        cli(&["dump", "--conn", "dev_100"]).is_err(),
        "an id is needed"
    );
    assert!(cli(&["dumps"]).is_err(), "a connection is needed");

    for args in [
        vec![
            "abapreach",
            "dumps",
            "--all",
            "--user",
            "x",
            "--conn",
            "dev_100",
        ],
        vec![
            "abapreach",
            "dumps",
            "--date",
            "2026-11-25",
            "--conn",
            "dev_100",
        ],
        vec![
            "abapreach",
            "dumps",
            "--date",
            "20261301",
            "--conn",
            "dev_100",
        ],
        vec!["abapreach", "dumps", "--user", "a'b", "--conn", "dev_100"],
        vec!["abapreach", "dumps", "--rows", "0", "--conn", "dev_100"],
        vec!["abapreach", "dump", "bogus", "--conn", "dev_100"],
        vec![
            "abapreach",
            "dump",
            "20261103/053726/apphost/US'ER/21",
            "--conn",
            "dev_100",
        ],
        // The dump of another user needs --all.
        vec!["abapreach", "dump", OTHER_DUMP, "--conn", "dev_100"],
    ] {
        assert_stops_locally(&args);
    }

    let mut fake = Fake::default();
    let exit = dumps(&["--all", "--user", "x", "--conn", "dev_100"], &mut fake);

    assert!(
        exit.stderr.contains("--all") && exit.stderr.contains("--user"),
        "{}",
        exit.stderr
    );

    let exit = dump(&[OTHER_DUMP, "--conn", "dev_100"], &mut fake);

    assert!(exit.stderr.contains("needs --all"), "{}", exit.stderr);
}

#[test]
fn dumps_prints_one_line_per_dump_of_the_logon_user_over_adt() {
    // The logon user is USER. The reply holds a row of another user: the filter of the query is
    // only a request, so the row is dropped and the stderr says so.
    let reply = common::preview(&[
        (
            "DATUM",
            &[Some("20261103"), Some("20261104"), Some("20261105")],
        ),
        ("UZEIT", &[Some("053724"), Some("053725"), Some("053726")]),
        (
            "AHOST",
            &[Some("apphost"), Some("apphost"), Some("apphost")],
        ),
        ("UNAME", &[Some("USER"), Some("TESTUSER"), Some("USER")]),
        ("MANDT", &[Some("110"), Some("110"), Some("110")]),
        ("MODNO", &[Some("21 "), Some("21 "), Some("21 ")]),
        ("SEQNO", &[Some("000"), Some("000"), Some("000")]),
        (
            "FLIST",
            &[
                Some("FC019MESSAGE_TYPE_X_TEXTAP005ZPROG"),
                Some("FC006OTHERX"),
                Some("FC019MESSAGE_TYPE_X_TEXTAP005ZPROG"),
            ],
        ),
    ]);
    let (calls, adt) = shared(ScriptedTransport::replies(vec![
        dd02l("SNAP", "TRANSP", None),
        source(&reply),
    ]));
    let mut fake = Fake::default();

    fake.adt.push_back(adt);

    let exit = dumps(&["--rows", "2", "--conn", "dev_100"], &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);

    let text = table_of(&exit);
    let lines: Vec<&str> = text.lines().collect();

    assert_eq!(lines.len(), 2, "{text}");
    assert!(
        lines[0].starts_with("20261105 053726 USER 110 error=MESSAGE_TYPE_X_TEXT program=ZPROG")
    );
    assert!(lines[0].ends_with("id=20261105/053726/apphost/USER/21"));
    assert!(lines[1].starts_with("20261103 053724 USER 110"));
    assert!(
        !text.contains("TESTUSER") && !text.contains("OTHERX"),
        "{text}"
    );
    assert!(
        exit.stderr
            .contains("W: 1 rows of other users than USER were dropped"),
        "{}",
        exit.stderr
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 0));
    assert_eq!(calls.borrow().closes, 1);

    let body = String::from_utf8(calls.borrow().calls[1].body.clone()).unwrap();

    assert!(
        body.contains("FROM SNAP WHERE SEQNO = '000' AND DATUM >= '"),
        "{body}"
    );
    assert!(
        body.ends_with("AND UNAME = 'USER'"),
        "the logon user is the default: {body}"
    );
}

#[test]
fn all_lists_every_user_and_user_names_one() {
    for (args, tail) in [
        (vec!["--all", "--conn", "dev_100"], None),
        (
            vec!["--user", "testuser", "--conn", "dev_100"],
            Some("UNAME = 'TESTUSER'"),
        ),
    ] {
        let (calls, adt) = shared(ScriptedTransport::replies(vec![
            dd02l("SNAP", "TRANSP", None),
            snap_list("740"),
        ]));
        let mut fake = Fake::default();

        fake.adt.push_back(adt);

        let exit = dumps(&args, &mut fake);

        assert_eq!(exit.code, 0, "{}", exit.stderr);

        let body = String::from_utf8(calls.borrow().calls[1].body.clone()).unwrap();

        match tail {
            Some(tail) => assert!(body.ends_with(tail), "{body}"),
            None => assert!(!body.contains("AND UNAME"), "{body}"),
        }
    }
}

/// Both commands with the refusal of `SNAP` scripted on ADT HTTP, run with `extra` arguments on the
/// connection `conn` of `config`; each stops with the hint, and only ADT HTTP is opened.
fn assert_snap_hint_stop(config: Option<&str>, extra: &[&str]) {
    for dump_command in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let mut fake = Fake::default();

        fake.adt.push_back(scripted(vec![
            dd02l("SNAP", "TRANSP", None),
            snap_refused(),
        ]));

        let mut args = vec!["abapreach", if dump_command { "dump" } else { "dumps" }];

        if dump_command {
            args.push(OWN_DUMP);
        }

        args.extend_from_slice(extra);
        args.extend_from_slice(&["--conn", "dev_100"]);

        let env = match config {
            Some(config) => env_with(directory.path(), config),
            None => env(directory.path()),
        };
        let exit = run(
            args.iter().map(|arg| (*arg).to_owned()).collect(),
            env,
            &mut fake,
        );

        assert_eq!(exit.code, 2, "{}", exit.stderr);
        assert!(exit.stderr.starts_with("STOP: "), "{}", exit.stderr);
        assert!(exit.stderr.contains("--backend rfc"), "{}", exit.stderr);
        assert!(!exit.stderr.contains("falling back"), "{}", exit.stderr);
        assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 0));
    }
}

#[test]
fn adt_stops_with_the_backend_hint_when_it_was_pinned_and_sap_refuses_snap() {
    assert_snap_hint_stop(None, &["--backend", "adt"]);
}

#[test]
fn adt_only_stops_with_the_backend_hint_when_sap_refuses_snap() {
    let config = concat!(
        r#"{"servers":[{"systemId":"DEV","host":"example.com","port":443,"clients":["100"],"#,
        r#""adt":{"insecure":true}}]}"#,
    );

    assert_snap_hint_stop(Some(config), &[]);
}

#[test]
fn both_backends_fall_back_to_rfc_read_table_when_sap_refuses_snap_over_adt() {
    let list_widths = [
        ("DATUM", 8),
        ("UZEIT", 6),
        ("AHOST", 32),
        ("UNAME", 12),
        ("MANDT", 3),
        ("MODNO", 3),
        ("SEQNO", 3),
        ("FLIST", 200),
    ];
    let row = "FC019MESSAGE_TYPE_X_TEXTAP005ZPROGAI006ZINCL AL0023 ";
    let (api, rfc) = shared(RfcTransport::new(
        FakeRfcApi::with_responses(vec![
            rfc_endpoint(dd02l("SNAP", "TRANSP", None)),
            rfc_endpoint(snap_refused()),
        ])
        .with_table_replies(vec![Ok(common::read_table_reply(
            &list_widths,
            &[vec![
                "20261103", "053724", "apphost", "USER", "110", "21", "000", row,
            ]],
        ))]),
    ));
    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![
        dd02l("SNAP", "TRANSP", None),
        snap_refused(),
    ]));
    fake.rfc.push_back(rfc);

    let exit = dumps(&["--conn", "dev_100"], &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(
        table_of(&exit),
        "20261103 053724 USER 110 error=MESSAGE_TYPE_X_TEXT program=ZPROG include=ZINCL line=3 id=20261103/053724/apphost/USER/21"
    );
    assert!(
        exit.stderr.contains("falling back to RFC SADT"),
        "{}",
        exit.stderr
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 1));
    assert_eq!(api.borrow().api().table_calls().len(), 1);

    // `dump` takes the same road.
    let widths = [("SEQNO", 3), ("MANDT", 3), ("FLIST", 200)];
    let (api, rfc) = shared(RfcTransport::new(
        FakeRfcApi::with_responses(vec![
            rfc_endpoint(dd02l("SNAP", "TRANSP", None)),
            rfc_endpoint(snap_refused()),
            rfc_endpoint(dd02l("SNAPT", "TRANSP", None)),
            rfc_endpoint(Ok(Response::empty(404))),
        ])
        .with_table_replies(
            std::iter::once(Ok(common::read_table_reply(
                &widths,
                &[vec!["000", "110", "FC007X_ERRORAP005ZPROG"]],
            )))
            .chain((0..7).map(|_| {
                Err(TransportError::PostSendUncertain(
                    "RfcInvoke [FIELD_NOT_VALID]".to_owned(),
                ))
            }))
            .collect(),
        ),
    ));
    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![
        dd02l("SNAP", "TRANSP", None),
        snap_refused(),
    ]));
    fake.rfc.push_back(rfc);

    let exit = dump(&[OWN_DUMP, "--conn", "dev_100"], &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert!(
        table_of(&exit).starts_with("error: X_ERROR\nprogram: ZPROG"),
        "{}",
        exit.stdout
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 1));
    assert_eq!(api.borrow().api().table_calls().len(), 8);
}

#[test]
fn the_rfc_backend_falls_back_to_rfc_read_table_when_sap_refuses_snap() {
    let row = "FC019MESSAGE_TYPE_X_TEXTAP005ZPROGAI006ZINCL AL0023 ";
    let widths = [
        ("DATUM", 8),
        ("UZEIT", 6),
        ("AHOST", 32),
        ("UNAME", 12),
        ("MANDT", 3),
        ("MODNO", 3),
        ("SEQNO", 3),
        ("FLIST", 200),
    ];
    let (api, rfc) = shared(RfcTransport::new(
        FakeRfcApi::with_responses(vec![
            rfc_endpoint(dd02l("SNAP", "TRANSP", None)),
            rfc_endpoint(snap_refused()),
        ])
        .with_table_replies(vec![Ok(common::read_table_reply(
            &widths,
            &[vec![
                "20261103", "053724", "apphost", "USER", "110", "21", "000", row,
            ]],
        ))]),
    ));
    let mut fake = Fake::default();

    fake.rfc.push_back(rfc);

    let exit = dumps(&["--backend", "rfc", "--conn", "dev_100"], &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(
        table_of(&exit),
        "20261103 053724 USER 110 error=MESSAGE_TYPE_X_TEXT program=ZPROG include=ZINCL line=3 id=20261103/053724/apphost/USER/21"
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (0, 1));
    assert_eq!(api.borrow().api().table_calls().len(), 1);
    assert_eq!(api.borrow().api().counts().1, 1, "the session was closed");
}

#[test]
fn an_unreachable_adt_falls_back_to_rfc_and_reads_snap_through_the_function_module() {
    let widths = [("SEQNO", 3), ("MANDT", 3), ("FLIST", 200)];
    let (api, rfc) = shared(RfcTransport::new(
        FakeRfcApi::with_responses(vec![
            rfc_endpoint(dd02l("SNAP", "TRANSP", None)),
            rfc_endpoint(snap_refused()),
            rfc_endpoint(dd02l("SNAPT", "TRANSP", None)),
            rfc_endpoint(Ok(Response::empty(404))),
        ])
        .with_table_replies(
            std::iter::once(Ok(common::read_table_reply(
                &widths,
                &[vec!["000", "110", "FC007X_ERRORAP005ZPROG"]],
            )))
            .chain((0..7).map(|_| {
                Err(TransportError::PostSendUncertain(
                    "RfcInvoke [FIELD_NOT_VALID]".to_owned(),
                ))
            }))
            .collect(),
        ),
    ));
    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![pre_send()]));
    fake.rfc.push_back(rfc);

    let exit = dump(&[OWN_DUMP, "--conn", "dev_100"], &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert!(
        table_of(&exit).starts_with(
            "error: X_ERROR\nprogram: ZPROG\ninclude: -\nline: -\nuser: USER\nclient: 110"
        ),
        "{}",
        exit.stdout
    );
    assert!(
        exit.stderr.contains("falling back to RFC SADT"),
        "{}",
        exit.stderr
    );
    assert_eq!((fake.adt_opened, fake.rfc_opened), (1, 1));
    assert_eq!(api.borrow().api().table_calls().len(), 8);
}

#[test]
fn dump_prints_the_fields_and_scrubs_a_secret_of_the_source() {
    let tags = "FC007X_ERRORAP005ZPROGAI007ZINCLUDAL0012";
    let (calls, adt) = shared(ScriptedTransport::replies(vec![
        dd02l("SNAP", "TRANSP", None),
        source(&dump_preview(tags)),
        dd02l("SNAPT", "TRANSP", None),
        source(&common::preview(&[
            ("SEQNO", &[Some("000")]),
            ("TLINE", &[Some("It failed with secret-pw inside.")]),
        ])),
        source("first line\nsecond line has secret-pw in it\nthird"),
    ]));
    let mut fake = Fake::default();

    fake.adt.push_back(adt);

    let exit = dump(&[OTHER_DUMP, "--all", "--conn", "dev_100"], &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert!(!exit.stdout.contains("secret-pw"), "{}", exit.stdout);
    assert_eq!(
        table_of(&exit),
        "error: X_ERROR\nprogram: ZPROG\ninclude: ZINCLUD\nline: 2\nuser: TESTUSER\nclient: 110\n\
         short text:\nIt failed with *** inside.\nsource ZINCLUD:\n\u{20}     1 first line\n\
         >     2 second line has *** in it\n\u{20}     3 third"
    );
    assert_eq!(calls.borrow().closes, 1);
}

#[test]
fn a_dump_that_is_not_there_is_a_rejection() {
    let mut fake = Fake::default();

    fake.adt.push_back(scripted(vec![
        dd02l("SNAP", "TRANSP", None),
        source(&common::preview(&[
            ("SEQNO", &[]),
            ("MANDT", &[]),
            ("FLIST", &[]),
        ])),
    ]));

    let exit = dump(&[OWN_DUMP, "--conn", "dev_100"], &mut fake);

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert!(
        exit.stderr.starts_with("REJECTED: dump not found"),
        "{}",
        exit.stderr
    );
}

#[test]
fn snap_on_the_deny_list_stops_dumps_and_dump_without_a_connection() {
    let directory = tempfile::tempdir().unwrap();
    let config = concat!(
        r#"{"policies":{"read_table_denied":["SNAP"]},"servers":[{"systemId":"DEV","host":"example.com","#,
        r#""port":443,"clients":["100"],"rfc":{"ashost":"example.com","sysnr":"00"},"adt":{"insecure":true}}]}"#,
    );

    for args in [
        vec!["abapreach", "dumps", "--conn", "dev_100"],
        vec!["abapreach", "dump", OWN_DUMP, "--conn", "dev_100"],
    ] {
        let mut fake = Fake::default();
        let exit = run(
            args.iter().map(|arg| (*arg).to_owned()).collect(),
            env_with(directory.path(), config),
            &mut fake,
        );

        assert_eq!(exit.code, 2, "{}", exit.stderr);
        assert!(exit.stderr.contains("read_table_denied"), "{}", exit.stderr);
        assert_eq!((fake.adt_opened, fake.rfc_opened), (0, 0));
    }
}
