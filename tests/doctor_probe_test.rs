mod common;

use abapreach::config::Connection;
use abapreach::operation::deploy::CancelFlag;
use abapreach::transport::http::HttpTransport;
use abapreach::transport::rfc::{SystemInfo, TraceTarget};
use abapreach::transport::{Request, Response, SadtTransport, TransportError};
use abapreach::{Exit, Factories, Opened, RfcLibraryIdentity, RfcLibraryInfo, run};
use common::ScriptedTransport;
use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::path::Path;
use std::rc::Rc;

const DISCOVERY_URI: &str = "/sap/bc/adt/discovery";
const WARNING: &str = "WARNING: connection DEV_100 uses insecure TLS or HTTP.";
const DENIED_LINE: &str = "policy read_table_denied: USR02, USH02, USH02_ARC_TMP, USRPWDHISTORY, RFCDES, RSECTAB, RSECACTB, SSF_PSE_D";
const PREFLIGHT_LINE: &str = "RUNNER preflight: T000 CCCATEGORY=C CCCORACTIV=1 CCNOCLIIND=- \
    TRNSPACE /0CUST/ EDITFLAG=X";
const LIBRARY_PATH: &str = "/opt/sap/nwrfcsdk/lib/libsapnwrfc.so";

fn library() -> Result<RfcLibraryInfo, String> {
    Ok(RfcLibraryInfo {
        identity: RfcLibraryIdentity {
            path: LIBRARY_PATH.to_owned(),
            version: "7.6.2".to_owned(),
            architecture: "x86-64".to_owned(),
            family: "NW RFC SDK".to_owned(),
            source: "discovered".to_owned(),
            chars: "UTF-16".to_owned(),
        },
        notes: Vec::new(),
    })
}

struct Shared<T>(Rc<RefCell<T>>);

impl<T: SadtTransport> SadtTransport for Shared<T> {
    fn request(&mut self, request: Request) -> Result<Response, TransportError> {
        self.0.borrow_mut().request(request)
    }

    fn close(&mut self) -> Result<(), TransportError> {
        self.0.borrow_mut().close()
    }

    fn stateful_supported(&self) -> Option<bool> {
        self.0.borrow().stateful_supported()
    }

    fn system_info(&mut self) -> Result<SystemInfo, TransportError> {
        self.0.borrow_mut().system_info()
    }
}

fn shared<T: SadtTransport + 'static>(transport: T) -> (Rc<RefCell<T>>, Opened) {
    let cell = Rc::new(RefCell::new(transport));

    (cell.clone(), Ok(Box::new(Shared(cell))))
}

fn discovery() -> Opened {
    shared(ScriptedTransport::replies(discovery_with(runner_replies(
        classrun_found(),
        search_reply(&[]),
        Vec::new(),
    ))))
    .1
}

/// The discovery reply, the replies of the runner reads and the reply of the instance read.
fn discovery_with(
    runner: Vec<Result<Response, TransportError>>,
) -> Vec<Result<Response, TransportError>> {
    let mut replies = vec![Ok(Response::text(200, "<app:service/>"))];

    replies.extend(runner);
    replies.push(common::sysinfo_reply("sysinfo-750.xml"));

    replies
}

/// A SADT session whose runner reads find nothing to report.
fn sadt_runner() -> Opened {
    shared(
        ScriptedTransport::replies(runner_replies(
            classrun_found(),
            search_reply(&[]),
            Vec::new(),
        ))
        .with_system_info(Ok(common::system_info())),
    )
    .1
}

fn rows(columns: &[(&str, &[Option<&str>])]) -> Result<Response, TransportError> {
    Ok(Response::text(200, common::preview(columns)))
}

fn classrun_found() -> Result<Response, TransportError> {
    rows(&[("CLSNAME", &[Some("IF_OO_ADT_CLASSRUN")])])
}

fn classrun_missing() -> Result<Response, TransportError> {
    let none: &[Option<&str>] = &[];

    rows(&[("CLSNAME", none)])
}

fn search_reply(names: &[&str]) -> Result<Response, TransportError> {
    let mut xml = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?><adtcore:objectReferences xmlns:adtcore="http://www.sap.com/adt/core">"#,
    );

    for name in names {
        xml.push_str(&format!(
            r#"<adtcore:objectReference adtcore:uri="/sap/bc/adt/oo/classes/{}" adtcore:type="CLAS/OC" adtcore:name="{name}" adtcore:packageName="$TMP"/>"#,
            name.to_ascii_lowercase()
        ));
    }

    xml.push_str("</adtcore:objectReferences>");

    Ok(Response::text(200, xml))
}

/// The metadata of a runner class; `None` leaves out the time stamps.
fn class_meta(created_at: Option<&str>) -> Result<Response, TransportError> {
    class_times(created_at, None)
}

/// The metadata of a runner class with the creation and change time stamps; `None` leaves one out.
fn class_times(
    created_at: Option<&str>,
    changed_at: Option<&str>,
) -> Result<Response, TransportError> {
    let stamp = |name: &str, value: Option<&str>| {
        value
            .map(|value| format!(r#" adtcore:{name}="{value}""#))
            .unwrap_or_default()
    };
    let stamps = format!(
        "{}{}",
        stamp("createdAt", created_at),
        stamp("changedAt", changed_at)
    );

    Ok(Response::text(
        200,
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><class:abapClass xmlns:class="http://www.sap.com/adt/oo/classes" xmlns:adtcore="http://www.sap.com/adt/core" adtcore:name="X"{stamps}/>"#
        ),
    ))
}

fn preflight_replies(editflag: &str) -> Vec<Result<Response, TransportError>> {
    vec![
        rows(&[
            ("CCCATEGORY", &[Some("C")]),
            ("CCCORACTIV", &[Some("1")]),
            ("CCNOCLIIND", &[None]),
        ]),
        rows(&[("EDITFLAG", &[Some(editflag)])]),
    ]
}

fn out_type_reply(found: &str) -> Result<Response, TransportError> {
    rows(&[
        ("CLSNAME", &[Some("IF_OO_ADT_CLASSRUN")]),
        ("CMPNAME", &[Some("MAIN")]),
        ("SCONAME", &[Some("OUT")]),
        ("TYPE", &[Some(found)]),
    ])
}

fn directory_reply(names: &[&str]) -> Result<Response, TransportError> {
    let pgmid: Vec<Option<&str>> = names.iter().map(|_| Some("R3TR")).collect();
    let object: Vec<Option<&str>> = names.iter().map(|_| Some("CLAS")).collect();
    let name: Vec<Option<&str>> = names.iter().map(|name| Some(*name)).collect();

    rows(&[
        ("PGMID", &pgmid[..]),
        ("OBJECT", &object[..]),
        ("OBJ_NAME", &name[..]),
    ])
}

fn class_rows_reply(names: &[&str]) -> Result<Response, TransportError> {
    let name: Vec<Option<&str>> = names.iter().map(|name| Some(*name)).collect();

    rows(&[("CLSNAME", &name[..])])
}

/// The replies of the runner reads after the discovery: the interface preview, the leftover
/// search, one metadata read per listed class, the two preflight previews, and the preview of the
/// type of the classrun `OUT` parameter.
fn runner_replies(
    classrun: Result<Response, TransportError>,
    search: Result<Response, TransportError>,
    metadata: Vec<Result<Response, TransportError>>,
) -> Vec<Result<Response, TransportError>> {
    let mut replies = vec![classrun, search];

    replies.extend(metadata);
    replies.extend(preflight_replies("X"));
    replies.push(out_type_reply("IF_OO_ADT_INTRNL_CLASSRUN"));
    // The directory rows of the runner prefix, then its class rows.
    replies.push(directory_reply(&[]));
    replies.push(class_rows_reply(&[]));

    replies
}

/// An ISO time stamp this many seconds before now, in UTC.
fn seconds_ago(seconds: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        - seconds;
    let (days, rest) = ((now / 86_400) as i64, now % 86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);

    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3_600,
        rest % 3_600 / 60,
        rest % 60
    )
}

fn adt_only_env(directory: &Path) -> BTreeMap<String, String> {
    let config = concat!(
        r#"{"servers":[{"systemId":"HD1","id":"DEV","host":"example.com","port":443,"clients":["100"],"#,
        r#""adt":{"insecure":true}}]}"#,
    );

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

/// Doctor opens a SADT session only when no ADT session answered (the runner facts need one
/// transport); a ping is the only other RFC logon it may make.
#[derive(Default)]
struct Fake {
    adt: VecDeque<Opened>,
    sadt: VecDeque<Opened>,
    library: VecDeque<Result<RfcLibraryInfo, String>>,
    ping: VecDeque<Result<(), TransportError>>,
    adt_calls: usize,
    library_calls: usize,
    ping_calls: usize,
    sadt_calls: usize,
}

impl Factories for Fake {
    fn adt(&mut self, _: &Connection) -> Opened {
        self.adt_calls += 1;
        self.adt.pop_front().expect("unexpected ADT connect")
    }

    fn rfc(&mut self, _: &Connection) -> Opened {
        self.sadt_calls += 1;
        self.sadt.pop_front().expect("unexpected SADT RFC session")
    }

    fn rfc_library(&mut self, _: &Connection) -> Result<RfcLibraryInfo, String> {
        self.library_calls += 1;
        self.library
            .pop_front()
            .expect("unexpected RFC library probe")
    }

    fn rfc_ping(&mut self, _: &Connection) -> Result<(), TransportError> {
        self.ping_calls += 1;
        self.ping.pop_front().expect("unexpected RFC ping")
    }

    fn cancel(&self) -> CancelFlag {
        CancelFlag::new()
    }
}

fn env(directory: &Path) -> BTreeMap<String, String> {
    env_with_sid(directory, "HD1", "secret-pw", None)
}

/// The `env` of `doctor` on `DEV_100`, configured as `system_id`, `password` and a SAProuter `route`.
fn env_with_sid(
    directory: &Path,
    system_id: &str,
    password: &str,
    route: Option<&str>,
) -> BTreeMap<String, String> {
    let route = route.map_or(String::new(), |route| format!(r#","saprouter":"{route}""#));
    let config = format!(
        r#"{{"servers":[{{"systemId":"{system_id}","id":"DEV","host":"example.com","port":443,"clients":["100"],"rfc":{{"ashost":"example.com","sysnr":"00"{route}}},"adt":{{"insecure":true}}}}]}}"#
    );

    fs::write(directory.join("connections.json"), config).unwrap();

    BTreeMap::from([
        (
            "ABAP_CONNECTIONS".to_owned(),
            directory.join("connections.json").display().to_string(),
        ),
        ("DEV_100_USER".to_owned(), "user".to_owned()),
        ("DEV_100_PASS".to_owned(), password.to_owned()),
    ])
}

fn rfc_only_env(directory: &Path) -> BTreeMap<String, String> {
    let config = concat!(
        r#"{"servers":[{"systemId":"HD1","id":"QAS","clients":["100"],"#,
        r#""rfc":{"ashost":"example.com","sysnr":"02"}}]}"#,
    );

    fs::write(directory.join("connections.json"), config).unwrap();

    BTreeMap::from([
        (
            "ABAP_CONNECTIONS".to_owned(),
            directory.join("connections.json").display().to_string(),
        ),
        ("QAS_100_USER".to_owned(), "user".to_owned()),
        ("QAS_100_PASS".to_owned(), "secret-pw".to_owned()),
    ])
}

fn doctor(directory: &Path, fake: &mut Fake) -> Exit {
    run(
        ["abapreach", "doctor", "--conn", "dev_100"]
            .map(str::to_owned)
            .to_vec(),
        env(directory),
        fake,
    )
}

#[test]
fn doctor_probes_both_backends_with_one_logon_each() {
    let directory = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();
    let (cell, opened) = shared(ScriptedTransport::replies(discovery_with(runner_replies(
        classrun_found(),
        search_reply(&[]),
        Vec::new(),
    ))));

    fake.adt.push_back(opened);
    fake.library.push_back(library());
    fake.ping.push_back(Ok(()));

    let exit = doctor(directory.path(), &mut fake);

    assert_eq!(exit.code, 0);
    assert_eq!(exit.stderr, "");
    assert_eq!(
        exit.stdout,
        [
            "connection DEV_100: configuration available",
            "credential available",
            "local credentials: not present",
            "policy foreign inactive: reject",
            DENIED_LINE,
            "policy mcp_write: off",
            "policy write: on",
            "ADT HTTP configured: https://***:443",
            "RFC SADT configured: *** system 00",
            "ADT HTTP probe: ok (HTTP 200)",
            &format!(
                "RFC library: {LIBRARY_PATH} version 7.6.2 architecture x86-64 family NW RFC SDK \
                 source discovered chars UTF-16"
            ),
            "RFC SADT probe: ok",
            "RUNNER classrun: available",
            "RUNNER prefix: YCL_ABAPREACH_RUN_",
            "RUNNER post transport: http",
            "RUNNER leftovers: none",
            PREFLIGHT_LINE,
            "RUNNER out type: IF_OO_ADT_INTRNL_CLASSRUN",
            "RUNNER authorization: not probed",
            "capability read PROG: ADT HTTP, RFC SADT",
            "capability deploy PROG: ADT HTTP, RFC SADT",
            "capability doctor: ADT HTTP, RFC SADT",
            "capability call and job: RFC",
            "capability locks: RFC",
            "capability unlock --simulate: RFC",
            "capability DDIC and text pool reads without a temporary class: unknown (release not read)",
            "instance ***_HD1_00",
            WARNING,
        ]
        .join("\n")
    );
    assert!(!exit.stdout.contains("secret-pw"));
    assert_eq!(
        (
            fake.adt_calls,
            fake.library_calls,
            fake.ping_calls,
            fake.sadt_calls
        ),
        (1, 1, 1, 0)
    );

    let transport = cell.borrow();

    // The discovery, then the interface preview, the leftover search, two preflight previews, the
    // `OUT` type preview, the two orphan previews and the system information on the same session.
    assert_eq!(transport.calls.len(), 9);
    assert_eq!(transport.calls[0].method, "GET");
    assert_eq!(transport.calls[0].uri, DISCOVERY_URI);
    assert_eq!(transport.closes, 1);
    transport.assert_finished();
}

#[test]
fn doctor_reports_why_a_discovered_library_was_skipped() {
    let directory = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();
    let reason = concat!(
        "RFC SAP GUI 32-bit: skipped C:\\Program Files (x86)\\SAP\\FrontEnd\\SAPGUI\\",
        "sapnwrfccm.dll (a 32-bit library cannot load into the 64-bit process)",
    );

    fake.adt.push_back(discovery());
    fake.library.push_back(Ok(RfcLibraryInfo {
        identity: RfcLibraryIdentity {
            path: LIBRARY_PATH.to_owned(),
            version: "7.6.2".to_owned(),
            architecture: "x86-64".to_owned(),
            family: "NW RFC SDK".to_owned(),
            source: "discovered".to_owned(),
            chars: "UTF-16".to_owned(),
        },
        notes: vec![reason.to_owned()],
    }));
    fake.ping.push_back(Ok(()));

    let exit = doctor(directory.path(), &mut fake);

    assert_eq!(exit.code, 0);
    assert!(
        exit.stdout.contains(reason),
        "missing reason in: {}",
        exit.stdout
    );
}

#[test]
fn an_rfc_only_connection_skips_the_adt_probe_and_reports_it() {
    let directory = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();

    fake.library.push_back(library());
    fake.ping.push_back(Ok(()));
    fake.sadt.push_back(sadt_runner());

    let exit = run(
        ["abapreach", "doctor", "--conn", "qas_100"]
            .map(str::to_owned)
            .to_vec(),
        rfc_only_env(directory.path()),
        &mut fake,
    );

    assert_eq!(exit.code, 0);
    assert_eq!(exit.stderr, "");
    assert_eq!(
        exit.stdout,
        [
            "connection QAS_100: configuration available",
            "credential available",
            "local credentials: not present",
            "policy foreign inactive: reject",
            DENIED_LINE,
            "policy mcp_write: off",
            "policy write: on",
            "ADT HTTP: not configured",
            "RFC SADT configured: *** system 02",
            "ADT HTTP probe: not run (ADT not configured)",
            &format!(
                "RFC library: {LIBRARY_PATH} version 7.6.2 architecture x86-64 family NW RFC SDK \
                 source discovered chars UTF-16"
            ),
            "RFC SADT probe: ok",
            "RUNNER classrun: available",
            "RUNNER prefix: YCL_ABAPREACH_RUN_",
            "RUNNER post transport: sadt",
            "RUNNER leftovers: none",
            PREFLIGHT_LINE,
            "RUNNER out type: IF_OO_ADT_INTRNL_CLASSRUN",
            "RUNNER authorization: not probed",
            "capability read PROG: RFC SADT",
            "capability deploy PROG: RFC SADT",
            "capability doctor: RFC SADT",
            "capability call and job: RFC",
            "capability locks: RFC",
            "capability unlock --simulate: RFC",
            "capability DDIC and text pool reads without a temporary class: none (release)",
            "instance ***_HD1_00",
        ]
        .join("\n")
    );
    assert!(!exit.stdout.contains("WARNING"));
    assert_eq!(
        (fake.adt_calls, fake.library_calls, fake.ping_calls),
        (0, 1, 1)
    );
}

#[test]
fn a_failed_adt_probe_does_not_stop_the_rfc_probes() {
    let directory = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();

    fake.adt.push_back(Err(TransportError::PreSendConnectivity(
        "no route".to_owned(),
    )));
    fake.library.push_back(library());
    fake.ping.push_back(Ok(()));
    fake.sadt.push_back(sadt_runner());

    let exit = doctor(directory.path(), &mut fake);

    assert_eq!(exit.code, 1);
    assert!(
        exit.stdout
            .contains("ADT HTTP probe: failed: pre-send connectivity failure: no route"),
        "{}",
        exit.stdout
    );
    assert!(
        exit.stdout.contains("RFC SADT probe: ok"),
        "{}",
        exit.stdout
    );
    assert_capability_lines(
        &exit,
        [
            "capability read PROG: RFC SADT",
            "capability deploy PROG: RFC SADT",
            "capability doctor: RFC SADT",
        ],
    );
    assert_eq!(
        (fake.adt_calls, fake.library_calls, fake.ping_calls),
        (1, 1, 1)
    );
}

#[test]
fn a_failed_rfc_ping_leaves_every_capability_line_with_adt() {
    let directory = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();

    fake.adt.push_back(discovery());
    fake.library.push_back(library());
    fake.ping.push_back(Err(TransportError::PreSendConnectivity(
        "no route".to_owned(),
    )));

    let exit = doctor(directory.path(), &mut fake);

    assert_eq!(exit.code, 1);
    assert!(
        exit.stdout
            .contains("RFC SADT probe: failed: pre-send connectivity failure: no route"),
        "{}",
        exit.stdout
    );
    assert_capability_lines(
        &exit,
        [
            "capability read PROG: ADT HTTP",
            "capability deploy PROG: ADT HTTP",
            "capability doctor: ADT HTTP",
        ],
    );
    assert_eq!(
        (fake.adt_calls, fake.library_calls, fake.ping_calls),
        (1, 1, 1)
    );
}

#[test]
fn a_missing_rfc_library_leaves_every_capability_line_with_adt() {
    let directory = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();
    let mut kept = Response::text(200, "<app:service/>");
    kept.headers
        .insert("Set-Cookie".to_owned(), "sap-contextid=ctx".to_owned());

    fake.adt.push_back(Ok(Box::new(HttpTransport::for_test(vec![
        Ok(kept),
        Ok(Response::empty(200)),
    ]))));
    fake.library.push_back(Err(
        "RFC library not found; set ABAPREACH_RFC_LIBRARY".to_owned()
    ));

    let exit = doctor(directory.path(), &mut fake);

    assert_eq!(exit.code, 1);
    assert!(
        exit.stdout
            .contains("RFC SADT probe: not run (RFC library not found)"),
        "{}",
        exit.stdout
    );
    assert_capability_lines(
        &exit,
        [
            "capability read PROG: ADT HTTP",
            "capability deploy PROG: ADT HTTP",
            "capability doctor: ADT HTTP",
        ],
    );
    assert_eq!(
        (fake.adt_calls, fake.library_calls, fake.ping_calls),
        (1, 1, 0)
    );
}

#[test]
fn both_probes_failing_leaves_no_capability_backend() {
    let directory = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();

    fake.adt.push_back(Err(TransportError::PreSendConnectivity(
        "no route".to_owned(),
    )));
    fake.library.push_back(Err(
        "RFC library not found; set ABAPREACH_RFC_LIBRARY".to_owned()
    ));

    let exit = doctor(directory.path(), &mut fake);

    assert_eq!(exit.code, 1);
    assert_capability_lines(
        &exit,
        [
            "capability read PROG: none",
            "capability deploy PROG: none",
            "capability doctor: none",
        ],
    );
    assert_eq!(
        (fake.adt_calls, fake.library_calls, fake.ping_calls),
        (1, 1, 0)
    );
}

fn assert_capability_lines(exit: &Exit, expected: [&str; 3]) {
    let lines: Vec<&str> = exit.stdout.lines().collect();

    for line in expected {
        assert!(lines.contains(&line), "missing {line:?} in {}", exit.stdout);
    }
}

fn assert_doctor_gap_capability_lines(exit: &Exit, expected: [&str; 4]) {
    let lines: Vec<&str> = exit.stdout.lines().collect();
    let doctor = lines
        .iter()
        .position(|line| line.starts_with("capability doctor:"))
        .expect("capability doctor line");

    assert_eq!(lines[doctor + 1..doctor + 5], expected, "{}", exit.stdout);
}

/// An RFC-only doctor whose connection carries `policies` and whose `RFC_SYSTEM_INFO` reports
/// `release`.
fn rfc_doctor_with_policies(policies: &str, release: &str) -> Exit {
    let directory = tempfile::tempdir().unwrap();
    let config = format!(
        concat!(
            r#"{{"policies":{policies},"servers":[{{"systemId":"HD1","id":"QAS","clients":["100"],"#,
            r#""rfc":{{"ashost":"example.com","sysnr":"02"}}}}]}}"#,
        ),
        policies = policies
    );

    fs::write(directory.path().join("connections.json"), config).unwrap();
    let env = BTreeMap::from([
        (
            "ABAP_CONNECTIONS".to_owned(),
            directory
                .path()
                .join("connections.json")
                .display()
                .to_string(),
        ),
        ("QAS_100_USER".to_owned(), "user".to_owned()),
        ("QAS_100_PASS".to_owned(), "secret-pw".to_owned()),
    ]);
    let mut fake = Fake::default();

    fake.library.push_back(library());
    fake.ping.push_back(Ok(()));
    fake.sadt.push_back(
        shared(
            ScriptedTransport::replies(runner_replies(
                classrun_found(),
                search_reply(&[]),
                Vec::new(),
            ))
            .with_system_info(Ok(SystemInfo {
                release: release.to_owned(),
                ..common::system_info()
            })),
        )
        .1,
    );

    run(
        ["abapreach", "doctor", "--conn", "qas_100"]
            .map(str::to_owned)
            .to_vec(),
        env,
        &mut fake,
    )
}

#[test]
fn doctor_capabilities_name_rfc_on_release_758() {
    let exit = rfc_doctor_with_policies("{}", "758");

    assert_eq!(exit.code, 0, "{}", exit.stdout);
    assert_doctor_gap_capability_lines(
        &exit,
        [
            "capability call and job: RFC",
            "capability locks: RFC",
            "capability unlock --simulate: RFC",
            "capability DDIC and text pool reads without a temporary class: RFC",
        ],
    );
}

#[test]
fn doctor_capabilities_name_run_off() {
    let exit = rfc_doctor_with_policies(r#"{"run":"off","write":"off"}"#, "758");

    assert_eq!(exit.code, 0, "{}", exit.stdout);
    assert_doctor_gap_capability_lines(
        &exit,
        [
            "capability call and job: none (run: off)",
            "capability locks: RFC",
            "capability unlock --simulate: none (run: off)",
            "capability DDIC and text pool reads without a temporary class: RFC",
        ],
    );
}

#[test]
fn doctor_capabilities_under_write_off_refuse_only_unlock() {
    let exit = rfc_doctor_with_policies(r#"{"write":"off"}"#, "758");

    assert_eq!(exit.code, 0, "{}", exit.stdout);
    assert_doctor_gap_capability_lines(
        &exit,
        [
            "capability call and job: RFC",
            "capability locks: RFC",
            "capability unlock --simulate: none (write: off)",
            "capability DDIC and text pool reads without a temporary class: RFC",
        ],
    );
}

#[test]
fn doctor_capabilities_without_a_passed_ping_say_no_rfc_path() {
    let directory = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();

    fake.adt.push_back(discovery());
    fake.library.push_back(library());
    fake.ping.push_back(Err(TransportError::PreSendConnectivity(
        "no route".to_owned(),
    )));

    let exit = doctor(directory.path(), &mut fake);

    assert_eq!(exit.code, 1);
    assert_doctor_gap_capability_lines(
        &exit,
        [
            "capability call and job: none (no RFC path)",
            "capability locks: none (no RFC path)",
            "capability unlock --simulate: none (no RFC path)",
            "capability DDIC and text pool reads without a temporary class: none (no RFC path)",
        ],
    );
    assert_eq!(
        (
            fake.adt_calls,
            fake.library_calls,
            fake.ping_calls,
            fake.sadt_calls
        ),
        (1, 1, 1, 0)
    );
}

#[test]
fn doctor_reports_the_stateful_session_and_leaves_the_deploy_capability_with_rfc_when_absent() {
    let mut kept = Response::text(200, "<app:service/>");
    kept.headers
        .insert("Set-Cookie".to_owned(), "sap-contextid=ctx".to_owned());

    let cases = [
        (
            kept,
            "ADT HTTP stateful session: ok",
            "capability deploy PROG: ADT HTTP, RFC SADT",
        ),
        (
            Response::text(200, "<app:service/>"),
            "ADT HTTP stateful session: unavailable (no sap-contextid)",
            "capability deploy PROG: RFC SADT",
        ),
    ];

    for (discovery, stateful, deploy) in cases {
        let directory = tempfile::tempdir().unwrap();
        let mut fake = Fake::default();

        fake.adt.push_back(Ok(Box::new(HttpTransport::for_test(vec![
            Ok(discovery),
            Ok(Response::empty(200)),
        ]))));
        fake.library.push_back(library());
        fake.ping.push_back(Ok(()));

        let exit = doctor(directory.path(), &mut fake);

        assert_eq!(exit.code, 0, "{stateful}");
        assert!(
            exit.stdout.contains("ADT HTTP probe: ok (HTTP 200)"),
            "{}",
            exit.stdout
        );
        assert!(exit.stdout.contains(stateful), "{}", exit.stdout);
        assert!(exit.stdout.contains(deploy), "{}", exit.stdout);
        assert!(
            exit.stdout
                .contains("capability read PROG: ADT HTTP, RFC SADT"),
            "{}",
            exit.stdout
        );
        assert_eq!(
            (fake.adt_calls, fake.library_calls, fake.ping_calls),
            (1, 1, 1),
            "{stateful}"
        );
    }
}

/// A stateless ADT session with an RFC route runs the runner commands over RFC, so the POST
/// travels over SADT; with a stateful session it travels over HTTP.
#[test]
fn doctor_reports_the_transport_a_runner_would_really_use() {
    let mut kept = Response::text(200, "<app:service/>");
    kept.headers
        .insert("Set-Cookie".to_owned(), "sap-contextid=ctx".to_owned());

    for (discovery, expected) in [
        (kept, "RUNNER post transport: http"),
        (
            Response::text(200, "<app:service/>"),
            "RUNNER post transport: sadt",
        ),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let mut fake = Fake::default();

        fake.adt.push_back(Ok(Box::new(HttpTransport::for_test(vec![
            Ok(discovery),
            Ok(Response::empty(200)),
        ]))));
        fake.library.push_back(library());
        fake.ping.push_back(Ok(()));

        let exit = doctor(directory.path(), &mut fake);

        assert_eq!(runner_line(&exit, "RUNNER post transport"), expected);
    }
}

#[test]
fn a_missing_rfc_library_skips_the_ping_and_fails_the_doctor() {
    let directory = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();
    fake.adt.push_back(discovery());
    fake.library.push_back(Err(
        "RFC library not found; set ABAPREACH_RFC_LIBRARY".to_owned()
    ));

    let exit = doctor(directory.path(), &mut fake);

    assert_eq!(exit.code, 1);
    assert!(
        exit.stdout
            .contains("RFC library: not found: RFC library not found; set ABAPREACH_RFC_LIBRARY"),
        "{}",
        exit.stdout
    );
    assert!(
        exit.stdout
            .contains("RFC SADT probe: not run (RFC library not found)"),
        "{}",
        exit.stdout
    );
    assert!(exit.stdout.contains("ADT HTTP probe: ok (HTTP 200)"));
    assert_eq!(
        (fake.adt_calls, fake.library_calls, fake.ping_calls),
        (1, 1, 0)
    );
}

/// A route with a route password lives in the environment, never in the shared config file.
#[test]
fn doctor_names_the_route_source_and_never_prints_the_route() {
    let directory = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();
    let route = "/H/router.example.com/S/3299/W/route-secret";

    fake.adt.push_back(discovery());
    fake.library.push_back(library());
    fake.ping.push_back(Ok(()));

    let mut env = env(directory.path());
    env.insert("DEV_SAPROUTER".to_owned(), route.to_owned());

    let exit = run(
        ["abapreach", "doctor", "--conn", "dev_100"]
            .map(str::to_owned)
            .to_vec(),
        env,
        &mut fake,
    );

    assert_eq!(exit.code, 0);
    assert!(
        exit.stdout
            .lines()
            .any(|line| line == "SAProuter: configured (from environment)"),
        "{}",
        exit.stdout
    );
    assert!(
        !exit.stdout.contains("router.example.com"),
        "{}",
        exit.stdout
    );
    assert!(!exit.stdout.contains("route-secret"), "{}", exit.stdout);
}

#[test]
fn doctor_without_a_configured_route_prints_no_saprouter_line() {
    let directory = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();

    fake.adt.push_back(discovery());
    fake.library.push_back(library());
    fake.ping.push_back(Ok(()));

    let exit = doctor(directory.path(), &mut fake);

    assert!(!exit.stdout.contains("SAProuter"), "{}", exit.stdout);
}

/// The local file holds the credentials here, so the doctor output proves the command read it and
/// still never printed the secret.
#[test]
fn doctor_never_prints_the_local_credentials_secret() {
    let directory = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();

    fs::write(
        directory.path().join("connections.local.json"),
        r#"{"DEV_100_USER":"local-user","DEV_100_PASS":"local-secret-pw"}"#,
    )
    .unwrap();
    fake.adt.push_back(discovery());
    fake.library.push_back(library());
    fake.ping.push_back(Ok(()));

    let mut env = env(directory.path());
    env.remove("DEV_100_USER");
    env.remove("DEV_100_PASS");

    let exit = run(
        ["abapreach", "doctor", "--conn", "dev_100"]
            .map(str::to_owned)
            .to_vec(),
        env,
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{}", exit.stdout);
    assert!(
        exit.stdout.contains("credential available"),
        "{}",
        exit.stdout
    );
    assert!(!exit.stdout.contains("local-secret-pw"), "{}", exit.stdout);
}

/// A file that only the owner may touch needs no warning, and doctor exits 0 either way.
#[cfg(unix)]
#[test]
fn doctor_reports_a_user_only_local_credentials_file() {
    use std::os::unix::fs::PermissionsExt;

    let directory = tempfile::tempdir().unwrap();
    let still_local = directory.path().join("connections.local.json");
    let mut fake = Fake::default();

    fs::write(&still_local, r#"{"DEV_100_USER":"local-user"}"#).unwrap();
    fs::set_permissions(&still_local, fs::Permissions::from_mode(0o600)).unwrap();
    fake.adt.push_back(discovery());
    fake.library.push_back(library());
    fake.ping.push_back(Ok(()));

    let exit = doctor(directory.path(), &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stdout);
    assert!(
        exit.stdout
            .lines()
            .any(|line| line == "local credentials: user-only permission"),
        "{}",
        exit.stdout
    );
    assert!(
        !exit.stdout.contains("readable by group"),
        "{}",
        exit.stdout
    );
}

#[cfg(unix)]
#[test]
fn doctor_warns_when_the_local_credentials_are_readable_by_group_or_other() {
    use std::os::unix::fs::PermissionsExt;

    let directory = tempfile::tempdir().unwrap();
    let exposed = directory.path().join("connections.local.json");
    let mut fake = Fake::default();

    fs::write(
        &exposed,
        r#"{"DEV_100_USER":"local-user","DEV_100_PASS":"local-secret-pw"}"#,
    )
    .unwrap();
    fs::set_permissions(&exposed, fs::Permissions::from_mode(0o644)).unwrap();
    fake.adt.push_back(discovery());
    fake.library.push_back(library());
    fake.ping.push_back(Ok(()));

    let exit = doctor(directory.path(), &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stdout);
    assert!(
        exit.stdout.lines().any(|line| line
            .starts_with("WARNING: local credentials are readable by group or other (mode 0644)")
            && line.contains("docs/getting-started.md")),
        "{}",
        exit.stdout
    );
    assert!(!exit.stdout.contains("local-secret-pw"), "{}", exit.stdout);
}

/// Windows reports the mode bits as unavailable and sends the user to the documented ACL
/// requirement instead of claiming a check it cannot make.
#[cfg(windows)]
#[test]
fn doctor_reports_that_windows_permission_was_not_checked() {
    let directory = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();

    fs::write(
        directory.path().join("connections.local.json"),
        r#"{"DEV_100_USER":"local-user"}"#,
    )
    .unwrap();
    fake.adt.push_back(discovery());
    fake.library.push_back(library());
    fake.ping.push_back(Ok(()));

    let exit = doctor(directory.path(), &mut fake);

    assert_eq!(exit.code, 0, "{}", exit.stdout);
    assert!(
        exit.stdout.lines().any(|line| line
            == "local credentials: permission not checked; restrict the file to a user-only ACL \
                (see docs/getting-started.md)"),
        "{}",
        exit.stdout
    );
}

// --- Task 3b: doctor library identity ---

/// The identity the doctor prints: path, version, architecture, family, and source.
fn sdk_identity() -> RfcLibraryIdentity {
    RfcLibraryIdentity {
        path: LIBRARY_PATH.to_owned(),
        version: "7.53.1629".to_owned(),
        architecture: "x86-64".to_owned(),
        family: "NW RFC SDK".to_owned(),
        source: "discovered".to_owned(),
        chars: "UTF-16".to_owned(),
    }
}

fn identified(path: &str, family: &str, source: &str) -> Result<RfcLibraryInfo, String> {
    Ok(RfcLibraryInfo {
        identity: RfcLibraryIdentity {
            path: path.to_owned(),
            version: "7.6.2".to_owned(),
            architecture: "x86-64".to_owned(),
            family: family.to_owned(),
            source: source.to_owned(),
            chars: "UTF-16".to_owned(),
        },
        notes: Vec::new(),
    })
}

#[test]
fn doctor_library_line_names_path_version_architecture_family_and_source() {
    let directory = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();

    fake.adt.push_back(discovery());
    fake.library.push_back(Ok(RfcLibraryInfo {
        identity: sdk_identity(),
        notes: Vec::new(),
    }));
    fake.ping.push_back(Ok(()));

    let exit = doctor(directory.path(), &mut fake);
    let expected = concat!(
        "RFC library: /opt/sap/nwrfcsdk/lib/libsapnwrfc.so version 7.53.1629 ",
        "architecture x86-64 family NW RFC SDK source discovered chars UTF-16"
    );

    assert_eq!(exit.code, 0, "{}", exit.stdout);
    assert!(
        exit.stdout.lines().any(|line| line == expected),
        "missing {expected:?} in {}",
        exit.stdout
    );
}

#[test]
fn doctor_prints_the_trace_directory_line_right_after_the_library_line() {
    let directory = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();
    let label = TraceTarget::Rejected(20).label();

    fake.adt.push_back(discovery());
    fake.library.push_back(Ok(RfcLibraryInfo {
        identity: sdk_identity(),
        notes: vec![label.clone()],
    }));
    fake.ping.push_back(Ok(()));

    let exit = doctor(directory.path(), &mut fake);
    let lines: Vec<&str> = exit.stdout.lines().collect();
    let at = lines
        .iter()
        .position(|line| line.starts_with("RFC library: "))
        .unwrap();

    assert_eq!(lines[at + 1], label, "{}", exit.stdout);
}

#[test]
fn doctor_reports_a_sap_gui_family_library_named_by_the_override() {
    let directory = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();
    let path = "/opt/sapgui/bin/libsapnwrfccm.so";

    fake.library.push_back(identified(
        path,
        "SAP GUI",
        "explicit ABAPREACH_RFC_LIBRARY",
    ));
    fake.ping.push_back(Ok(()));
    fake.sadt.push_back(sadt_runner());

    let exit = run(
        ["abapreach", "doctor", "--conn", "qas_100"]
            .map(str::to_owned)
            .to_vec(),
        rfc_only_env(directory.path()),
        &mut fake,
    );

    // Without an ADT configuration the ping needs no ADT transport, so only the library line is
    // asserted here; the family must name the library that was actually loaded.
    assert!(
        exit.stdout
            .contains("family SAP GUI source explicit ABAPREACH_RFC_LIBRARY chars UTF-16"),
        "{}",
        exit.stdout
    );
    assert!(exit.stdout.contains(path), "{}", exit.stdout);
    assert!(
        !exit.stdout.contains("family NW RFC SDK"),
        "{}",
        exit.stdout
    );
}

/// A connection whose ADT host and application server host are both unique strings.
fn env_with_two_hosts(directory: &Path) -> BTreeMap<String, String> {
    let config = r#"{"servers":[{"systemId":"HD1","id":"DEV","host":"adt-host.example.net","port":8443,"clients":["100"],"rfc":{"ashost":"10.20.30.40","sysnr":"00"},"adt":{}}]}"#;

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

fn assert_no_host(exit: &Exit) {
    for text in [&exit.stdout, &exit.stderr] {
        assert!(!text.contains("10.20.30.40"), "{text}");
        assert!(!text.contains("adt-host.example.net"), "{text}");
    }
}

#[test]
fn doctor_masks_the_application_server_host_and_the_adt_host_in_the_configured_lines() {
    let directory = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();

    fake.adt.push_back(discovery());
    fake.library.push_back(library());
    fake.ping.push_back(Ok(()));

    let exit = run(
        ["abapreach", "doctor", "--conn", "dev_100"]
            .map(str::to_owned)
            .to_vec(),
        env_with_two_hosts(directory.path()),
        &mut fake,
    );
    let lines = exit.stdout.lines().collect::<Vec<_>>();

    assert_eq!(exit.code, 0, "{}", exit.stdout);
    assert!(
        lines.contains(&"ADT HTTP configured: https://***:8443"),
        "{lines:?}"
    );
    assert!(
        lines.contains(&"RFC SADT configured: *** system 00"),
        "{lines:?}"
    );
    assert_no_host(&exit);
}

#[test]
fn doctor_masks_both_hosts_in_the_failed_probe_lines() {
    let directory = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();

    fake.adt.push_back(Err(TransportError::PreSendConnectivity(
        "connect to adt-host.example.net:8443 (10.20.30.40) refused".to_owned(),
    )));
    fake.library.push_back(library());
    fake.ping.push_back(Err(TransportError::PreSendConnectivity(
        "RfcOpenConnection: partner 10.20.30.40:3300 not reached (adt-host.example.net)".to_owned(),
    )));

    let exit = run(
        ["abapreach", "doctor", "--conn", "dev_100"]
            .map(str::to_owned)
            .to_vec(),
        env_with_two_hosts(directory.path()),
        &mut fake,
    );

    assert_eq!(exit.code, 1, "{}", exit.stdout);
    assert!(
        exit.stdout
            .lines()
            .any(|line| line.starts_with("ADT HTTP probe: failed: ") && line.contains("***")),
        "{}",
        exit.stdout
    );
    assert!(
        exit.stdout
            .lines()
            .any(|line| line.starts_with("RFC SADT probe: failed: ") && line.contains("***")),
        "{}",
        exit.stdout
    );
    assert_no_host(&exit);
}

/// A one-server config with `policies`, doctor run on it with the probes answered.
fn doctor_with_policies(policies: &str) -> Exit {
    let directory = tempfile::tempdir().unwrap();
    let config = format!(
        concat!(
            r#"{{"policies":{policies},"servers":[{{"systemId":"HD1","id":"QAS","clients":["100"],"#,
            r#""rfc":{{"ashost":"example.com","sysnr":"02"}}}}]}}"#,
        ),
        policies = policies
    );
    fs::write(directory.path().join("connections.json"), config).unwrap();
    let env = BTreeMap::from([
        (
            "ABAP_CONNECTIONS".to_owned(),
            directory
                .path()
                .join("connections.json")
                .display()
                .to_string(),
        ),
        ("QAS_100_USER".to_owned(), "user".to_owned()),
        ("QAS_100_PASS".to_owned(), "secret-pw".to_owned()),
    ]);
    let mut fake = Fake::default();

    fake.library.push_back(library());
    fake.ping.push_back(Ok(()));
    fake.sadt.push_back(sadt_runner());

    run(
        ["abapreach", "doctor", "--conn", "qas_100"]
            .map(str::to_owned)
            .to_vec(),
        env,
        &mut fake,
    )
}

#[test]
fn doctor_prints_the_effective_policy_lines() {
    let exit = doctor_with_policies(
        r#"{"read_table_denied":["usr02","Custom_T"],"mcp_write":"token","write":"off"}"#,
    );
    let lines = exit.stdout.lines().collect::<Vec<_>>();

    assert!(
        lines.contains(&"policy read_table_denied: USR02, CUSTOM_T"),
        "{}",
        exit.stdout
    );
    assert!(
        lines.contains(&"policy mcp_write: token"),
        "{}",
        exit.stdout
    );
    assert!(lines.contains(&"policy write: off"), "{}", exit.stdout);
    assert!(!exit.stdout.contains("secret-pw"));
}

#[test]
fn doctor_offers_no_deploy_for_a_write_off_connection() {
    let directory = tempfile::tempdir().unwrap();
    let config = concat!(
        r#"{"servers":[{"systemId":"HD1","id":"DEV","host":"example.com","port":443,"#,
        r#""clients":["100"],"rfc":{"ashost":"example.com","sysnr":"00"},"#,
        r#""adt":{"insecure":true},"policies":{"write":"off"}}]}"#,
    );
    fs::write(directory.path().join("connections.json"), config).unwrap();
    let env = BTreeMap::from([
        (
            "ABAP_CONNECTIONS".to_owned(),
            directory
                .path()
                .join("connections.json")
                .display()
                .to_string(),
        ),
        ("DEV_100_USER".to_owned(), "user".to_owned()),
        ("DEV_100_PASS".to_owned(), "secret-pw".to_owned()),
    ]);
    let mut fake = Fake::default();

    fake.adt.push_back(discovery());
    fake.library.push_back(library());
    fake.ping.push_back(Ok(()));

    let exit = run(
        ["abapreach", "doctor", "--conn", "dev_100"]
            .map(str::to_owned)
            .to_vec(),
        env,
        &mut fake,
    );
    let lines = exit.stdout.lines().collect::<Vec<_>>();

    assert_eq!(exit.code, 0, "{}", exit.stdout);
    assert!(
        lines.contains(&"capability deploy PROG: none (write: off)"),
        "{}",
        exit.stdout
    );
    assert!(
        lines.contains(&"capability read PROG: ADT HTTP, RFC SADT"),
        "{}",
        exit.stdout
    );
    assert!(
        lines.contains(&"capability doctor: ADT HTTP, RFC SADT"),
        "{}",
        exit.stdout
    );
}

#[test]
fn doctor_warns_about_the_default_entries_a_deny_list_lacks() {
    let exit = doctor_with_policies(r#"{"read_table_denied":["usr02","rfcdes"]}"#);

    assert!(
        exit.stdout.lines().any(|line| line
            == "WARNING: policy read_table_denied lacks default entries: USH02, USH02_ARC_TMP, USRPWDHISTORY, RSECTAB, RSECACTB, SSF_PSE_D"),
        "{}",
        exit.stdout
    );
}

#[test]
fn doctor_warns_for_an_empty_deny_list_and_not_for_the_default() {
    let empty = doctor_with_policies(r#"{"read_table_denied":[]}"#);

    assert!(
        empty.stdout.contains("policy read_table_denied: (none)"),
        "{}",
        empty.stdout
    );
    assert!(
        empty
            .stdout
            .contains("WARNING: policy read_table_denied lacks default entries: USR02,")
    );
    assert!(
        !doctor_with_policies("{}")
            .stdout
            .contains("lacks default entries")
    );
    // Case does not matter, and extra entries do not trigger the warning.
    assert!(
        !doctor_with_policies(
            r#"{"read_table_denied":["usr02","ush02","ush02_arc_tmp","usrpwdhistory","rfcdes","rsectab","rsecactb","ssf_pse_d","extra"]}"#
        )
        .stdout
        .contains("lacks default entries")
    );
}

#[test]
fn an_adt_only_connection_reports_ext_as_not_applicable() {
    let directory = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();

    fake.adt.push_back(discovery());

    let exit = run(
        ["abapreach", "doctor", "--conn", "dev_100"]
            .map(str::to_owned)
            .to_vec(),
        adt_only_env(directory.path()),
        &mut fake,
    );

    assert_eq!(exit.code, 0);
    assert!(
        exit.stdout.contains("RFC library: not run (no RFC)"),
        "{}",
        exit.stdout
    );
    assert!(!exit.stdout.contains("EXT"), "{}", exit.stdout);
    assert_eq!(
        (fake.adt_calls, fake.library_calls, fake.ping_calls),
        (1, 0, 0)
    );
}

const RUN_A: &str = "YCL_ABAPREACH_RUN_AB12CD34";
const RUN_B: &str = "YCL_ABAPREACH_RUN_ZZ000000";
const SEARCH_URI: &str = "/sap/bc/adt/repository/informationsystem/search?operation=quickSearch\
                          &query=YCL_ABAPREACH_RUN_*&maxResults=20&objectType=CLAS%2FOC";

/// A doctor run on the dual connection whose ADT session follows `runner`; returns the exit and
/// the session for call assertions.
fn adt_doctor(
    runner: Vec<Result<Response, TransportError>>,
) -> (Exit, Rc<RefCell<ScriptedTransport>>) {
    let directory = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();
    let (cell, opened) = shared(ScriptedTransport::replies(discovery_with(runner)));

    fake.adt.push_back(opened);
    fake.library.push_back(library());
    fake.ping.push_back(Ok(()));

    let exit = doctor(directory.path(), &mut fake);

    (exit, cell)
}

fn runner_line<'a>(exit: &'a Exit, label: &str) -> &'a str {
    exit.stdout
        .lines()
        .find(|line| line.starts_with(label))
        .unwrap_or_else(|| panic!("no {label} line in {}", exit.stdout))
}

#[test]
fn doctor_lists_leftovers_with_their_age_and_marks_the_stale_one() {
    let (exit, cell) = adt_doctor(runner_replies(
        classrun_found(),
        search_reply(&[RUN_A, RUN_B]),
        vec![
            class_meta(Some(&seconds_ago(120))),
            class_meta(Some(&seconds_ago(3 * 3_600))),
        ],
    ));

    assert_eq!(exit.code, 0, "{}", exit.stdout);
    assert_eq!(
        runner_line(&exit, "RUNNER leftovers"),
        format!(
            "RUNNER leftovers: 2 ({RUN_A} 2m, {RUN_B} 3h stale; remove with abapreach delete \
             --simulate CLAS:<name> --plan <FILE> --conn DEV_100, then without --simulate)"
        )
    );

    let transport = cell.borrow();

    assert_eq!(transport.calls[2].method, "GET");
    assert_eq!(transport.calls[2].uri, SEARCH_URI);
    assert_eq!(
        transport.calls[3].uri,
        format!("/sap/bc/adt/oo/classes/{}", RUN_A.to_ascii_lowercase())
    );
    assert_eq!(
        transport.calls[4].uri,
        format!("/sap/bc/adt/oo/classes/{}", RUN_B.to_ascii_lowercase())
    );
    transport.assert_finished();
}

#[test]
fn a_class_without_a_time_stamp_has_an_unknown_age_and_no_stale_mark() {
    let (exit, _) = adt_doctor(runner_replies(
        classrun_found(),
        search_reply(&[RUN_A]),
        vec![class_meta(None)],
    ));
    let line = runner_line(&exit, "RUNNER leftovers");

    assert!(
        line.starts_with(&format!("RUNNER leftovers: 1 ({RUN_A} age unknown;")),
        "{line}"
    );
    assert!(!line.contains("stale"), "{line}");
}

/// The leftovers line of one runner class whose metadata carries the given time stamps.
fn age_line(created_at: Option<&str>, changed_at: Option<&str>) -> String {
    let (exit, _) = adt_doctor(runner_replies(
        classrun_found(),
        search_reply(&[RUN_A]),
        vec![class_times(created_at, changed_at)],
    ));

    runner_line(&exit, "RUNNER leftovers").to_owned()
}

/// A creation stamp as the system writes it: the date only, at midnight.
fn midnight_of(stamp: &str) -> String {
    format!("{}T00:00:00Z", &stamp[..10])
}

#[test]
fn the_age_counts_from_the_change_time_when_the_creation_time_is_a_bare_date() {
    // A date two days back keeps the case independent of the time of day of the run.
    let line = age_line(
        Some(&midnight_of(&seconds_ago(2 * 86_400))),
        Some(&seconds_ago(300)),
    );

    assert!(
        line.starts_with(&format!("RUNNER leftovers: 1 ({RUN_A} 5m;")),
        "{line}"
    );
    assert!(!line.contains("stale"), "{line}");
}

#[test]
fn the_age_counts_from_the_creation_time_when_there_is_no_change_time() {
    let line = age_line(Some(&seconds_ago(300)), None);

    assert!(
        line.starts_with(&format!("RUNNER leftovers: 1 ({RUN_A} 5m;")),
        "{line}"
    );
}

#[test]
fn the_age_counts_from_the_change_time_when_there_is_no_creation_time() {
    let line = age_line(None, Some(&seconds_ago(300)));

    assert!(
        line.starts_with(&format!("RUNNER leftovers: 1 ({RUN_A} 5m;")),
        "{line}"
    );
}

#[test]
fn the_age_counts_from_the_later_time_when_the_change_time_is_older() {
    let line = age_line(Some(&seconds_ago(300)), Some(&seconds_ago(3 * 3_600)));

    assert!(
        line.starts_with(&format!("RUNNER leftovers: 1 ({RUN_A} 5m;")),
        "{line}"
    );
}

#[test]
fn the_age_uses_the_time_stamp_that_parses_when_the_other_does_not() {
    let line = age_line(Some("not a time"), Some(&seconds_ago(300)));

    assert!(
        line.starts_with(&format!("RUNNER leftovers: 1 ({RUN_A} 5m;")),
        "{line}"
    );
}

#[test]
fn a_search_that_fills_its_limit_prints_a_truncated_count() {
    let names: Vec<String> = (0..20)
        .map(|index| format!("YCL_ABAPREACH_RUN_AB12CD{index:02}"))
        .collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let metadata = (0..20)
        .map(|_| class_meta(Some(&seconds_ago(30))))
        .collect();
    let (exit, _) = adt_doctor(runner_replies(
        classrun_found(),
        search_reply(&refs),
        metadata,
    ));
    let line = runner_line(&exit, "RUNNER leftovers");

    assert!(line.starts_with("RUNNER leftovers: 20+ ("), "{line}");
    assert!(line.contains("YCL_ABAPREACH_RUN_AB12CD19 0m"), "{line}");
}

#[test]
fn an_unavailable_classrun_handler_is_reported_with_its_reason() {
    let (exit, _) = adt_doctor(runner_replies(
        classrun_missing(),
        search_reply(&[]),
        Vec::new(),
    ));

    assert_eq!(exit.code, 0);
    assert_eq!(
        runner_line(&exit, "RUNNER classrun"),
        "RUNNER classrun: unavailable (interface IF_OO_ADT_CLASSRUN not found)"
    );
}

#[test]
fn the_doctor_reports_the_type_of_the_classrun_out_parameter() {
    for found in ["IF_OO_ADT_INTRNL_CLASSRUN", "IF_OO_ADT_CLASSRUN_OUT"] {
        let mut replies = runner_replies(classrun_found(), search_reply(&[]), Vec::new());

        replies[2 + 2] = out_type_reply(found);

        let (exit, _) = adt_doctor(replies);

        assert_eq!(
            runner_line(&exit, "RUNNER out type"),
            format!("RUNNER out type: {found}")
        );
    }
}

#[test]
fn a_directory_row_without_a_class_is_an_orphan_and_a_row_with_a_class_is_not() {
    let (live, orphan_a, orphan_b) = (
        "YCL_ABAPREACH_RUN_AB12CD34",
        "YCL_ABAPREACH_RUN_PJO2GANH",
        "YCL_ABAPREACH_RUN_ZZ99YY88",
    );
    let mut replies = runner_replies(classrun_found(), search_reply(&[]), Vec::new());
    let last = replies.len();

    replies[last - 2] = directory_reply(&[live, orphan_a, orphan_b]);
    replies[last - 1] = class_rows_reply(&[live]);

    let (exit, cell) = adt_doctor(replies);
    let orphans: Vec<&str> = exit
        .stdout
        .lines()
        .filter(|line| line.starts_with("RUNNER orphan: "))
        .collect();

    assert_eq!(
        orphans,
        [
            format!("RUNNER orphan: {orphan_a}"),
            format!("RUNNER orphan: {orphan_b}")
        ]
    );
    assert_eq!(exit.code, 0);

    let transport = cell.borrow();
    let bodies: Vec<String> = transport
        .calls
        .iter()
        .filter(|call| call.uri.contains("datapreview"))
        .map(|call| String::from_utf8_lossy(&call.body).into_owned())
        .collect();

    assert!(
        bodies.iter().any(|body| body
            == "SELECT PGMID, OBJECT, OBJ_NAME FROM TADIR WHERE OBJ_NAME LIKE 'YCL_ABAPREACH_RUN_%'"),
        "{bodies:?}"
    );
    assert!(
        bodies
            .iter()
            .any(|body| body
                == "SELECT CLSNAME FROM SEOCLASS WHERE CLSNAME LIKE 'YCL_ABAPREACH_RUN_%'"),
        "{bodies:?}"
    );
}

#[test]
fn a_preview_that_returns_the_row_limit_makes_the_orphan_list_incomplete() {
    let names: Vec<String> = (0..50)
        .map(|n| format!("YCL_ABAPREACH_RUN_{n:08}"))
        .collect();
    let borrowed: Vec<&str> = names.iter().map(String::as_str).collect();

    // Either preview at the limit: a truncated class list would report live classes as orphans,
    // a truncated directory list would hide orphans.
    for (directory, classes) in [
        (directory_reply(&borrowed), class_rows_reply(&[])),
        (directory_reply(&[]), class_rows_reply(&borrowed)),
    ] {
        let mut replies = runner_replies(classrun_found(), search_reply(&[]), Vec::new());
        let last = replies.len();

        replies[last - 2] = directory;
        replies[last - 1] = classes;

        let (exit, _) = adt_doctor(replies);

        assert_eq!(
            runner_line(&exit, "RUNNER orphans"),
            "RUNNER orphans: more than 50 rows, list incomplete"
        );
        assert!(!exit.stdout.contains("RUNNER orphan:"), "{}", exit.stdout);
        assert_eq!(exit.code, 0);
    }
}

#[test]
fn no_orphan_gives_no_orphan_line_and_an_unreadable_directory_is_unknown() {
    let (exit, _) = adt_doctor(runner_replies(
        classrun_found(),
        search_reply(&[]),
        Vec::new(),
    ));

    assert!(!exit.stdout.contains("RUNNER orphan"), "{}", exit.stdout);

    let mut replies = runner_replies(classrun_found(), search_reply(&[]), Vec::new());
    let last = replies.len();

    replies[last - 2] = Ok(Response::text(500, ""));

    let (exit, _) = adt_doctor(replies);
    let line = runner_line(&exit, "RUNNER orphans");

    assert!(line.starts_with("RUNNER orphans: unknown ("), "{line}");
    assert_eq!(exit.code, 0);
}

#[test]
fn an_unknown_out_type_is_reported_and_does_not_fail_the_doctor() {
    let mut replies = runner_replies(classrun_found(), search_reply(&[]), Vec::new());

    replies[2 + 2] = out_type_reply("IF_SOMETHING_ELSE");

    let (exit, _) = adt_doctor(replies);
    let line = runner_line(&exit, "RUNNER out type");

    assert!(
        line.starts_with("RUNNER out type: unknown (") && line.contains("\"IF_SOMETHING_ELSE\""),
        "{line}"
    );
    assert_eq!(exit.code, 0);
}

#[test]
fn an_empty_discovery_document_still_detects_the_classrun_interface_by_preview() {
    // A 7.40 system answers the discovery with an empty service document, so the interface is
    // read from the repository table instead.
    let (exit, cell) = adt_doctor(runner_replies(
        classrun_found(),
        search_reply(&[]),
        Vec::new(),
    ));

    assert_eq!(
        runner_line(&exit, "RUNNER classrun"),
        "RUNNER classrun: available"
    );

    let transport = cell.borrow();
    let request = &transport.calls[1];

    assert_eq!(request.method, "POST");
    assert!(
        request.uri.contains("ddicEntityName=SEOCLASS"),
        "{}",
        request.uri
    );
    assert_eq!(
        String::from_utf8_lossy(&request.body),
        "SELECT CLSNAME FROM SEOCLASS WHERE CLSNAME = 'IF_OO_ADT_CLASSRUN'"
    );
}

#[test]
fn a_preview_that_cannot_answer_leaves_the_classrun_state_unknown() {
    let (exit, _) = adt_doctor(runner_replies(
        Ok(Response::text(500, "")),
        search_reply(&[]),
        Vec::new(),
    ));

    assert_eq!(exit.code, 0);
    assert_eq!(
        runner_line(&exit, "RUNNER classrun"),
        "RUNNER classrun: unknown (not detectable: SEOCLASS: HTTP 500)"
    );
}

#[test]
fn a_failed_leftover_search_is_unknown_and_does_not_fail_the_doctor() {
    let (exit, _) = adt_doctor(runner_replies(
        classrun_found(),
        Ok(Response::text(500, "")),
        Vec::new(),
    ));

    assert_eq!(exit.code, 0);
    assert_eq!(
        runner_line(&exit, "RUNNER leftovers"),
        "RUNNER leftovers: unknown (search failed: HTTP 500)"
    );
}

#[test]
fn a_refusing_preflight_is_printed_with_its_reason() {
    let mut replies = runner_replies(classrun_found(), search_reply(&[]), Vec::new());

    replies.truncate(2);
    replies.extend(preflight_replies(""));
    replies.push(out_type_reply("IF_OO_ADT_INTRNL_CLASSRUN"));
    replies.push(directory_reply(&[]));
    replies.push(class_rows_reply(&[]));

    let (exit, _) = adt_doctor(replies);

    assert_eq!(exit.code, 0);
    assert_eq!(
        runner_line(&exit, "RUNNER preflight"),
        "RUNNER preflight: T000 CCCATEGORY=C CCCORACTIV=1 CCNOCLIIND=- TRNSPACE /0CUST/ \
         EDITFLAG=-; repository changes are not allowed (customer namespace /0CUST/ is not \
         modifiable; TRNSPACE EDITFLAG -)"
    );
}

#[test]
fn doctor_reads_the_runner_facts_over_sadt_when_no_adt_session_answered() {
    let directory = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();
    let (cell, opened) = shared(ScriptedTransport::replies(runner_replies(
        classrun_found(),
        search_reply(&[RUN_A]),
        vec![class_meta(Some(&seconds_ago(900)))],
    )));

    fake.adt
        .push_back(Ok(Box::new(ScriptedTransport::replies(vec![Ok(
            Response::text(503, ""),
        )]))));
    fake.library.push_back(library());
    fake.ping.push_back(Ok(()));
    fake.sadt.push_back(opened);

    let exit = doctor(directory.path(), &mut fake);

    assert_eq!(exit.code, 1, "{}", exit.stdout);
    assert_eq!(fake.sadt_calls, 1);
    assert_eq!(
        runner_line(&exit, "RUNNER post transport"),
        "RUNNER post transport: http"
    );
    assert!(
        runner_line(&exit, "RUNNER leftovers").contains(&format!("{RUN_A} 15m stale")),
        "{}",
        exit.stdout
    );
    assert_eq!(cell.borrow().closes, 1);
    cell.borrow().assert_finished();
}

#[test]
fn unreachable_backends_leave_the_runner_facts_unknown() {
    let directory = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();

    fake.adt
        .push_back(Ok(Box::new(ScriptedTransport::replies(vec![Ok(
            Response::text(503, ""),
        )]))));
    fake.library.push_back(Err("not found".to_owned()));

    let exit = doctor(directory.path(), &mut fake);
    let reason = "no backend answered";

    assert_eq!(exit.code, 1);
    assert_eq!(fake.sadt_calls, 0);
    assert_eq!(
        runner_line(&exit, "RUNNER classrun"),
        format!("RUNNER classrun: unknown ({reason})")
    );
    assert_eq!(
        runner_line(&exit, "RUNNER leftovers"),
        format!("RUNNER leftovers: unknown ({reason})")
    );
    assert_eq!(
        runner_line(&exit, "RUNNER preflight"),
        format!("RUNNER preflight: unknown ({reason})")
    );
    assert_eq!(
        runner_line(&exit, "RUNNER out type"),
        format!("RUNNER out type: unknown ({reason})")
    );
    assert_eq!(
        runner_line(&exit, "RUNNER authorization"),
        "RUNNER authorization: not probed"
    );
}

#[test]
fn the_runner_lines_sit_between_the_sadt_probe_and_the_capability_lines() {
    let (exit, _) = adt_doctor(runner_replies(
        classrun_found(),
        search_reply(&[]),
        Vec::new(),
    ));
    let lines: Vec<&str> = exit.stdout.lines().collect();
    let sadt = lines
        .iter()
        .position(|line| line.starts_with("RFC SADT probe"))
        .unwrap();
    let capability = lines
        .iter()
        .position(|line| line.starts_with("capability"))
        .unwrap();
    let runner: Vec<usize> = (0..lines.len())
        .filter(|&at| lines[at].starts_with("RUNNER "))
        .collect();

    assert_eq!(
        runner,
        (sadt + 1..capability).collect::<Vec<_>>(),
        "{}",
        exit.stdout
    );
    assert_eq!(runner.len(), 7);
}

#[test]
fn the_runner_probes_are_read_only_and_leak_neither_host_nor_secret() {
    let (exit, cell) = adt_doctor(runner_replies(
        classrun_found(),
        search_reply(&[RUN_A]),
        vec![class_meta(Some(&seconds_ago(60)))],
    ));

    for secret in ["example.com", "secret-pw"] {
        assert!(!exit.stdout.contains(secret), "{}", exit.stdout);
        assert!(!exit.stderr.contains(secret), "{}", exit.stderr);
    }

    let transport = cell.borrow();

    for call in &transport.calls {
        assert!(
            call.method == "GET"
                || (call.method == "POST" && call.uri.contains("datapreview/ddic")),
            "{} {}",
            call.method,
            call.uri
        );
    }

    // Discovery, interface preview, search, one metadata read, two preflight previews, the `OUT`
    // type preview, the two orphan previews, the system information.
    assert_eq!(transport.calls.len(), 10);
}

// ---- the instance line (the same reading as `ping`) ----------------------------------------------

/// A doctor run on an ADT session whose last reply is the one of the instance read.
fn adt_doctor_with_instance(instance: Result<Response, TransportError>) -> Exit {
    adt_doctor_configured(instance, "HD1", "secret-pw", None)
}

/// The same, with `DEV_100` configured as `system_id`, `password` and a SAProuter `route`.
fn adt_doctor_configured(
    instance: Result<Response, TransportError>,
    system_id: &str,
    password: &str,
    route: Option<&str>,
) -> Exit {
    let directory = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();
    let mut replies = vec![Ok(Response::text(200, "<app:service/>"))];

    replies.extend(runner_replies(
        classrun_found(),
        search_reply(&[]),
        Vec::new(),
    ));
    replies.push(instance);
    fake.adt
        .push_back(shared(ScriptedTransport::replies(replies)).1);
    fake.library.push_back(library());
    fake.ping.push_back(Ok(()));

    run(
        ["abapreach", "doctor", "--conn", "dev_100"]
            .map(str::to_owned)
            .to_vec(),
        env_with_sid(directory.path(), system_id, password, route),
        &mut fake,
    )
}

fn instance_lines(exit: &Exit) -> Vec<&str> {
    exit.stdout
        .lines()
        .filter(|line| line.starts_with("instance"))
        .collect()
}

#[test]
fn the_instance_line_follows_the_capability_lines_on_each_release() {
    // DEV_100 is configured as systemId HD1: S4D fails the doctor, a 404 leaves the SID unchecked.
    for (fixture, line, sid, code) in [
        ("sysinfo-750.xml", "instance ***_HD1_00", None, 0),
        (
            "sysinfo-758.xml",
            "instance ***_S4D_11",
            Some("ERROR: systemId HD1 but the system answers S4D"),
            1,
        ),
        (
            "sysinfo-740-404.xml",
            "instance unknown (no /system/information on this release)",
            Some("W: SID not checked: no /system/information on this release"),
            0,
        ),
    ] {
        let exit = adt_doctor_with_instance(common::sysinfo_reply(fixture));
        let lines: Vec<&str> = exit.stdout.lines().collect();
        let capability = lines
            .iter()
            .rposition(|line| line.starts_with("capability "))
            .unwrap();

        assert_eq!(exit.code, code, "{fixture}: {}", exit.stdout);
        assert_eq!(lines[capability + 1], line, "{fixture}");
        let check = lines
            .iter()
            .position(|l| l.contains("SID not") || l.contains("systemId"));

        assert_eq!(
            check.map(|at| (at, lines[at])),
            sid.map(|sid| (capability + 2, sid))
        );
        assert_eq!(instance_lines(&exit), [line], "{fixture}");
    }
}

#[test]
fn a_format_character_inside_the_sid_still_fails_the_doctor_on_a_different_sid() {
    // DEV_100 is configured as systemId HD1; the zero-width space is dropped before the SID is read.
    let exit = adt_doctor_with_instance(feed("apphost_S\u{200B}4D_00"));

    assert_eq!(exit.code, 1, "{}", exit.stdout);
    assert!(
        exit.stdout
            .contains("\ninstance ***_S4D_00\nERROR: systemId HD1 but the system answers S4D\n"),
        "{}",
        exit.stdout
    );

    let exit = adt_doctor_with_instance(feed("apphost_H\u{200B}D1_00"));

    assert_eq!(exit.code, 0, "{}", exit.stdout);
    assert!(!exit.stdout.contains("SID not checked"), "{}", exit.stdout);

    // 57 h and `_HD1_00X` is no instance name, whatever its 64-character printed form: no SID, no verdict change.
    for sid in ["S4D", "HD1"] {
        let name = format!("{}_HD1_00X", "h".repeat(57));
        let exit = adt_doctor_configured(feed(&name), sid, "secret-pw", None);

        assert_eq!(exit.code, 0, "{sid}: {}", exit.stdout);
        assert!(
            exit.stdout
                .contains("\nW: SID not checked: no system id in the reply\n"),
            "{}",
            exit.stdout
        );
    }
}

#[test]
fn a_sid_that_cleans_to_or_overlaps_a_secret_is_masked_in_the_error_line() {
    // Both print `***`: HD1 (zero-width space dropped) is part of `t_HD1`, and H with `t_HD1` leaves `***D1`.
    for (sid, password, route) in [
        ("H\u{200B}D1", "t_HD1", None),
        ("HD1", "H", Some("/H/t_HD1/S/3299")),
    ] {
        let exit = adt_doctor_configured(
            common::sysinfo_reply("sysinfo-758.xml"),
            sid,
            password,
            route,
        );

        assert_eq!(exit.code, 1, "{}", exit.stdout);
        assert!(
            exit.stdout.contains(
                "\ninstance ***_S4D_11\nERROR: systemId *** but the system answers S4D\n"
            ),
            "{}",
            exit.stdout
        );
    }
}

#[test]
fn a_sid_that_a_secret_holds_in_another_case_is_masked_in_the_instance_line() {
    // The password `t_hd1` holds the SID HD1 in lower case. A masked SID is `***`, not three upper-case
    // letters or digits, so `apphost_***_00` has no shape for the doctor line and it is `instance ***`.
    let exit = adt_doctor_configured(feed("apphost_HD1_00"), "HD1", "t_hd1", None);

    assert_eq!(exit.code, 0, "{}", exit.stdout);
    assert_eq!(instance_lines(&exit), ["instance ***"], "{}", exit.stdout);
}

#[test]
fn a_406_leaves_the_instance_unknown_and_the_verdict_unchanged() {
    let exit = adt_doctor_with_instance(Ok(Response::empty(406)));

    assert_eq!(exit.code, 0, "{}", exit.stdout);
    assert_eq!(instance_lines(&exit), ["instance unknown (HTTP 406)"]);
}

#[test]
fn a_failed_instance_read_leaves_the_instance_unknown_and_the_verdict_unchanged() {
    for (reply, reason) in [
        (Ok(Response::empty(500)), "HTTP 500"),
        (
            Err(TransportError::NoResponse("lost".to_owned())),
            "no answer",
        ),
    ] {
        let exit = adt_doctor_with_instance(reply);

        assert_eq!(exit.code, 0, "{}", exit.stdout);
        assert_eq!(
            instance_lines(&exit),
            [format!("instance unknown ({reason})").as_str()]
        );
        assert!(
            exit.stdout
                .contains(&format!("\nW: SID not checked: {reason}"))
        );
    }
}

#[test]
fn the_instance_comes_from_the_adt_session_alone_when_both_backends_pass() {
    let exit = adt_doctor_with_instance(common::sysinfo_reply("sysinfo-750.xml"));

    assert_eq!(instance_lines(&exit), ["instance ***_HD1_00"]);
}

#[test]
fn without_an_adt_answer_the_instance_comes_from_the_sadt_session() {
    let directory = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();

    fake.adt.push_back(Err(TransportError::PreSendConnectivity(
        "no route".to_owned(),
    )));
    fake.library.push_back(library());
    fake.ping.push_back(Ok(()));
    fake.sadt.push_back(
        shared(
            ScriptedTransport::replies(runner_replies(
                classrun_found(),
                search_reply(&[]),
                Vec::new(),
            ))
            .with_system_info(Ok(SystemInfo {
                instance: "apphost_FED_00".to_owned(),
                ..common::system_info()
            })),
        )
        .1,
    );

    let exit = doctor(directory.path(), &mut fake);

    assert_eq!(exit.code, 1);
    assert_eq!(instance_lines(&exit), ["instance ***_FED_00"]);
    assert_eq!(fake.sadt_calls, 1);
}

#[test]
fn a_failed_rfc_system_info_leaves_the_instance_unknown_without_failing_the_doctor() {
    let directory = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();

    fake.library.push_back(library());
    fake.ping.push_back(Ok(()));
    fake.sadt.push_back(
        shared(
            ScriptedTransport::replies(runner_replies(
                classrun_found(),
                search_reply(&[]),
                Vec::new(),
            ))
            .with_system_info(Err(TransportError::Authorization(
                "no authority".to_owned(),
            ))),
        )
        .1,
    );

    let exit = run(
        ["abapreach", "doctor", "--conn", "qas_100"]
            .map(str::to_owned)
            .to_vec(),
        rfc_only_env(directory.path()),
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{}", exit.stdout);
    assert_eq!(instance_lines(&exit), ["instance unknown (not authorized)"]);
}

#[test]
fn no_answering_backend_prints_no_instance_line() {
    let directory = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();

    fake.adt.push_back(Err(TransportError::PreSendConnectivity(
        "no route".to_owned(),
    )));
    fake.library.push_back(Err("not found".to_owned()));

    let exit = doctor(directory.path(), &mut fake);

    assert_eq!(exit.code, 1);
    assert_eq!(instance_lines(&exit), Vec::<&str>::new());
}

fn feed(name: &str) -> Result<Response, TransportError> {
    Ok(Response::text(
        200,
        format!(
            r#"<atom:feed xmlns:atom="http://www.w3.org/2005/Atom"><atom:entry><atom:id>ApplicationServerName</atom:id><atom:title>{name}</atom:title></atom:entry></atom:feed>"#
        ),
    ))
}

#[test]
fn the_instance_host_is_always_masked_whatever_the_configured_host_is() {
    // The configured host is `example.com`; none of these names holds it.
    for (name, line) in [
        ("example.com_HD1_00", "instance ***_HD1_00"),
        ("apphost_HD1_00", "instance ***_HD1_00"),
        ("apphost.corp.example.net_HD1_00", "instance ***_HD1_00"),
        ("192.0.2.1_S4D_11", "instance ***_S4D_11"),
        ("my_app_host_FED_02", "instance ***_FED_02"),
    ] {
        let exit = adt_doctor_with_instance(feed(name));

        assert_eq!(instance_lines(&exit), [line], "{name}");
        assert!(!exit.stdout.contains("apphost"), "{name}: {}", exit.stdout);
        assert!(!exit.stdout.contains("192.0.2.1"), "{name}");
    }
}

#[test]
fn a_malformed_instance_name_is_instance_stars_never_the_raw_value() {
    for name in [
        "apphost",
        "apphost_HD1",
        "apphost_hd1_00",
        "apphost_HD1_0",
        "apphost_HD10_00",
        "_HD1_00",
        "secret-host.example.net",
    ] {
        let exit = adt_doctor_with_instance(feed(name));

        assert_eq!(instance_lines(&exit), ["instance ***"], "{name}");
        assert!(!exit.stdout.contains(name), "{name}: {}", exit.stdout);
        assert!(
            exit.stdout
                .contains("\nW: SID not checked: no system id in the reply")
        );
    }
}

#[test]
fn an_instance_reason_is_a_fixed_category_and_never_carries_error_or_reply_text() {
    // Hosts that are not in the config, in every shape an error or a reply can quote one.
    for (reply, reason) in [
        (
            Err(TransportError::NoResponse(
                "apphost.corp.net lost".to_owned(),
            )),
            "no answer",
        ),
        (
            Err(TransportError::PostSendUncertain(
                "apphost.corp.net".to_owned(),
            )),
            "no answer",
        ),
        (
            Err(TransportError::PreSendConnectivity(
                "apphost.corp.net refused".to_owned(),
            )),
            "request failed",
        ),
        (
            Err(TransportError::Protocol("apphost.corp.net".to_owned())),
            "request failed",
        ),
        (
            Err(TransportError::Authorization("apphost.corp.net".to_owned())),
            "not authorized",
        ),
        (
            Err(TransportError::Http {
                status: 503,
                message: "apphost.corp.net".to_owned(),
            }),
            "HTTP 503",
        ),
        // An unknown entity: the parser error quotes the entity name.
        (
            Ok(Response::text(
                200,
                r#"<atom:feed xmlns:atom="http://www.w3.org/2005/Atom"><atom:entry><atom:id>ApplicationServerName</atom:id><atom:title>&apphost.corp.net;</atom:title></atom:entry></atom:feed>"#,
            )),
            "unreadable reply",
        ),
        (
            Ok(Response::text(200, "<a></apphost.corp.net>")),
            "unreadable reply",
        ),
    ] {
        let exit = adt_doctor_with_instance(reply);

        assert_eq!(exit.code, 0, "{reason}: {}", exit.stdout);
        assert_eq!(
            instance_lines(&exit),
            [format!("instance unknown ({reason})").as_str()]
        );
        assert!(!exit.stdout.contains("apphost.corp.net"), "{}", exit.stdout);
        assert!(!exit.stderr.contains("apphost.corp.net"), "{}", exit.stderr);
    }
}

// ---- the instance line through the RFC path -------------------------------------------------------

const ROUTE: &str = "/H/router.corp.example/S/3299/W/routerpw/H/10.9.8.7/S/3200";
/// Every piece of the connection that must never reach an output.
const SECRETS: [&str; 5] = [
    "secret-pw",
    ROUTE,
    "router.corp.example",
    "routerpw",
    "10.9.8.7",
];

/// A doctor run over the SADT session alone (`qas_100` has no ADT) whose `RFC_SYSTEM_INFO` answers
/// `answer` and whose close fails with `close`, with the route of the connection set.
fn rfc_doctor(answer: Result<SystemInfo, TransportError>, close: Option<TransportError>) -> Exit {
    let directory = tempfile::tempdir().unwrap();
    let mut fake = Fake::default();
    let script = ScriptedTransport::replies(runner_replies(
        classrun_found(),
        search_reply(&[]),
        Vec::new(),
    ))
    .with_system_info(answer);
    let opened: Opened = match close {
        Some(error) => Ok(Box::new(common::CloseFails {
            inner: script,
            error,
        })),
        None => shared(script).1,
    };
    let mut env = rfc_only_env(directory.path());

    env.insert("QAS_SAPROUTER".to_owned(), ROUTE.to_owned());
    fake.library.push_back(library());
    fake.ping.push_back(Ok(()));
    fake.sadt.push_back(opened);

    run(
        ["abapreach", "doctor", "--conn", "qas_100"]
            .map(str::to_owned)
            .to_vec(),
        env,
        &mut fake,
    )
}

fn rfc_instance(instance: &str) -> Exit {
    rfc_doctor(
        Ok(SystemInfo {
            instance: instance.to_owned(),
            ..common::system_info()
        }),
        None,
    )
}

#[test]
fn the_rfc_instance_host_is_masked_in_every_shape_of_name() {
    for (name, line) in [
        ("apphost_HD1_00", "instance ***_HD1_00"),
        // The host may hold underscores, dots and colons; only the last two parts are the system.
        ("my_app_host_FED_02", "instance ***_FED_02"),
        ("_a_b_c_S4D_11", "instance ***_S4D_11"),
        ("apphost.corp.example.net_HD1_00", "instance ***_HD1_00"),
        ("APPHOST.CORP_HD1_99", "instance ***_HD1_99"),
        ("192.0.2.1_S4D_11", "instance ***_S4D_11"),
        ("2001:db8::1_HD1_00", "instance ***_HD1_00"),
        ("host-with-dash_H1D_10", "instance ***_H1D_10"),
        // A control or format character is dropped before the shape is read.
        ("app\u{202E}host_HD1_00", "instance ***_HD1_00"),
        ("app\thost\n_HD1_00", "instance ***_HD1_00"),
        ("apphost_HD1_00  ", "instance ***_HD1_00"),
    ] {
        let exit = rfc_instance(name);

        assert_eq!(exit.code, 0, "{name:?}: {}", exit.stdout);
        assert_eq!(instance_lines(&exit), [line], "{name:?}");
        assert!(
            !exit.stdout.contains("apphost"),
            "{name:?}: {}",
            exit.stdout
        );
        assert!(!exit.stdout.contains("192.0.2.1"), "{name:?}");
        assert!(!exit.stdout.contains("db8"), "{name:?}");
        assert!(!exit.stdout.contains("corp"), "{name:?}");
        assert_eq!(exit.stderr, "", "{name:?}");
    }
}

#[test]
fn a_malformed_rfc_instance_is_instance_stars_and_an_empty_one_is_unreadable() {
    for name in [
        "apphost",
        "apphost_HD1",
        "apphost_hd1_00",
        "apphost_HD1_0",
        "apphost_HD1_000",
        "apphost_HD1_0A",
        "apphost_HD10_00",
        "apphost_HD_00",
        "_HD1_00",
        "__00",
        "HD1_00",
        "secret-host.example.net",
        "apphost__HD1",
        "apphost HD1 00",
        "apphost_HD1_00_",
    ] {
        let exit = rfc_instance(name);

        assert_eq!(exit.code, 0, "{name:?}: {}", exit.stdout);
        assert_eq!(instance_lines(&exit), ["instance ***"], "{name:?}");
        assert!(
            !exit.stdout.contains("apphost"),
            "{name:?}: {}",
            exit.stdout
        );
        assert!(!exit.stdout.contains("secret-host"), "{name:?}");
    }

    for name in ["", "   ", "\u{200B}\u{202E}", "\t\n"] {
        let exit = rfc_instance(name);

        assert_eq!(exit.code, 0, "{name:?}: {}", exit.stdout);
        assert_eq!(
            instance_lines(&exit),
            ["instance unknown (unreadable reply)"],
            "{name:?}"
        );
    }
}

#[test]
fn a_long_rfc_instance_is_cut_before_the_shape_is_read() {
    // 64 characters is the longest value; the tail with the system id is gone, so the cut name is
    // malformed and prints no part of the host.
    let exit = rfc_instance(&format!("{}_HD1_00", "h".repeat(80)));

    assert_eq!(instance_lines(&exit), ["instance ***"]);
    assert!(!exit.stdout.contains("hhhh"), "{}", exit.stdout);
}

#[test]
fn an_rfc_instance_that_holds_a_secret_never_prints_it() {
    for name in [
        "secret-pw_HD1_00",
        "sec\u{200B}ret-pw_HD1_00",
        "router.corp.example_HD1_00",
        "10.9.8.7_HD1_00",
        "routerpw",
    ] {
        let exit = rfc_instance(name);

        for secret in SECRETS {
            assert!(
                !exit.stdout.contains(secret),
                "{name:?} leaks {secret}: {}",
                exit.stdout
            );
            assert!(!exit.stderr.contains(secret), "{name:?} leaks {secret}");
        }

        assert!(!exit.stdout.contains("ret-pw"), "{name:?}: {}", exit.stdout);
    }
}

#[test]
fn an_error_or_close_note_with_a_secret_or_a_route_never_reaches_the_doctor_output() {
    let leaking = format!(
        "logon secret-pw failed via {ROUTE} host router.corp.example pw routerpw gw 10.9.8.7"
    );
    let errors = [
        (
            TransportError::Authorization(leaking.clone()),
            "not authorized",
        ),
        (TransportError::Protocol(leaking.clone()), "request failed"),
        (
            TransportError::PreSendConnectivity(leaking.clone()),
            "request failed",
        ),
        (TransportError::NoResponse(leaking.clone()), "no answer"),
        (
            TransportError::PostSendUncertain(leaking.clone()),
            "no answer",
        ),
        (
            TransportError::Http {
                status: 502,
                message: leaking.clone(),
            },
            "HTTP 502",
        ),
        (
            TransportError::Protocol(leaking.clone()).after_send(),
            "request failed",
        ),
    ];

    for (error, reason) in errors {
        // The instance read fails, and the close fails with the same kind of text.
        let exit = rfc_doctor(Err(error.clone()), Some(error.clone()));
        let output = format!("{}\n{}", exit.stdout, exit.stderr);

        assert_eq!(exit.code, 0, "{reason}: {output}");
        assert_eq!(
            instance_lines(&exit),
            [format!("instance unknown ({reason})").as_str()],
            "{reason}"
        );

        for secret in SECRETS {
            assert!(
                !output.contains(secret),
                "{reason} leaks {secret}: {output}"
            );
        }
    }

    // A good reading with a failing close still masks the note.
    let exit = rfc_doctor(
        Ok(common::system_info()),
        Some(TransportError::Protocol(leaking)),
    );
    let output = format!("{}\n{}", exit.stdout, exit.stderr);

    assert_eq!(instance_lines(&exit), ["instance ***_HD1_00"]);
    // The note is there, so the masking above is tested on a line that exists.
    assert!(output.contains("session close failed"), "{output}");

    for secret in SECRETS {
        assert!(!output.contains(secret), "leaks {secret}: {output}");
    }
}
