//! The `delete` command with DDIC rows through the whole application: the router, the runner
//! backend, the plan file, and the exit. A fake SAP answers the classrun POSTs. No SAP.
//! The three C-1c tests run a `--remains` batch through the same path; the last two pin the run
//! policy `off` on a delete batch, with and without `--remains`.
//! A probe pins an unsent preview failure in `--remains`: rejected, no retry, no RFC fallback.

mod common;

use abapreach::config::Connection;
use abapreach::operation::deploy::{CancelFlag, InterruptAction};
use abapreach::operation::locks::OwnLock;
use abapreach::operation::unlock::{UnlockPlan, WARNING};
use abapreach::transport::TransportError;
use abapreach::transport::{Request, Response, SadtTransport};
use abapreach::{Exit, Factories, RfcLibraryInfo, run};
use common::runner_fake::{Opened, PostReply, Shared, World, http_session, new_sap, rfc_session};
use std::cell::Cell;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

const NONCE_HEX: usize = 32;
const HASH: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

struct Sessions {
    sap: Shared,
    /// ADT sessions that open; later ones fail before anything is sent.
    adt_ok: usize,
    adt_calls: usize,
    rfc_calls: usize,
    languages: Vec<Option<String>>,
    cancel: CancelFlag,
    /// The failure of an ADT open past `adt_ok`; connectivity when unset.
    adt_error: Option<TransportError>,
}

impl Factories for Sessions {
    fn adt(&mut self, connection: &Connection) -> Opened {
        self.adt_calls += 1;
        self.languages.push(connection.http_language.clone());

        if self.adt_calls > self.adt_ok {
            return Err(self
                .adt_error
                .clone()
                .unwrap_or_else(|| TransportError::PreSendConnectivity("unreachable".to_owned())));
        }

        http_session(&self.sap)
    }

    fn rfc(&mut self, _: &Connection) -> Opened {
        self.rfc_calls += 1;

        rfc_session(&self.sap)
    }

    fn rfc_library(&mut self, _: &Connection) -> Result<RfcLibraryInfo, String> {
        panic!("a delete probes no library")
    }

    fn rfc_ping(&mut self, _: &Connection) -> Result<(), TransportError> {
        panic!("a delete pings nothing")
    }

    fn cancel(&self) -> CancelFlag {
        self.cancel.clone()
    }
}

fn hex(text: &str) -> String {
    text.bytes().map(|byte| format!("{byte:02X}")).collect()
}

/// Output for the nonce the product drew: the fake reads it from the class source at POST time,
/// so the scripted reply is built by `answer`.
fn output(nonce: &str, mode: &str, body: &[String], status: &str) -> String {
    let mut lines = vec![format!("ABAPREACH:{nonce}:BEGIN:{mode}")];

    lines.extend(body.iter().map(|rest| format!("ABAPREACH:{nonce}:{rest}")));
    lines.push(format!("ABAPREACH:{nonce}:STATUS:{status}"));

    let count = lines.len();

    lines.push(format!("ABAPREACH:{nonce}:END:{count}"));

    lines.iter().map(|line| format!("{line}\n\n")).collect()
}

fn base64_decode(text: &str) -> String {
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut bytes = Vec::new();
    let (mut buffer, mut bits) = (0u32, 0);

    for character in text.bytes().filter(|byte| *byte != b'=') {
        buffer = (buffer << 6)
            | alphabet
                .iter()
                .position(|known| *known == character)
                .unwrap() as u32;
        bits += 6;

        if bits >= 8 {
            bits -= 8;
            bytes.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }

    String::from_utf8(bytes).unwrap()
}

/// The nonce of the payload in a class source.
fn nonce_of(source: &str) -> String {
    let encoded: String = source
        .lines()
        .filter_map(|line| {
            line.strip_prefix("    lv_b64 = lv_b64 && '")?
                .strip_suffix("'.")
        })
        .collect();
    let nonce = base64_decode(&encoded)
        .lines()
        .find_map(|line| line.strip_prefix("NONCE=").map(str::to_owned))
        .expect("a nonce in the payload");

    assert_eq!(nonce.len(), NONCE_HEX);

    nonce
}

fn env(directory: &Path, rfc: bool) -> BTreeMap<String, String> {
    env_with_lang(directory, rfc, None)
}

fn env_with_lang(directory: &Path, rfc: bool, lang: Option<&str>) -> BTreeMap<String, String> {
    let path = directory.join("connections.json");
    let mut config = if rfc {
        r#"{"servers":[{"systemId":"DEV","host":"example.com","port":443,"clients":["100"],"rfc":{"ashost":"example.com","sysnr":"00"},"runner_prefix":"YTEST_ABAPREACH_RUN_"}]}"#
    } else {
        r#"{"servers":[{"systemId":"DEV","host":"example.com","port":443,"clients":["100"],"runner_prefix":"YTEST_ABAPREACH_RUN_"}]}"#
    }
    .to_owned();

    if let Some(lang) = lang {
        config = config.replacen(
            r#""systemId":"DEV""#,
            &format!(r#""systemId":"DEV","lang":"{lang}""#),
            1,
        );
    }

    fs::write(&path, config).unwrap();

    BTreeMap::from([
        ("ABAP_CONNECTIONS".to_owned(), path.display().to_string()),
        ("DEV_100_USER".to_owned(), "user".to_owned()),
        ("DEV_100_PASS".to_owned(), "secret-pw".to_owned()),
    ])
}

fn sap_with(gone_after_post: bool) -> Shared {
    let now = Rc::new(Cell::new(Duration::ZERO));
    new_sap(
        true,
        &now,
        Box::new(move |tick| {
            if gone_after_post && tick.posts > 0 {
                World::default()
            } else {
                World {
                    definition: true,
                    directory: true,
                    ..World::default()
                }
            }
        }),
    )
}

fn run_delete(sessions: &mut Sessions, directory: &Path, rfc: bool, args: &[&str]) -> Exit {
    run_delete_lang(sessions, directory, rfc, args, None)
}

fn run_delete_lang(
    sessions: &mut Sessions,
    directory: &Path,
    rfc: bool,
    args: &[&str],
    lang: Option<&str>,
) -> Exit {
    let mut full = vec!["abapreach".to_owned(), "delete".to_owned()];

    full.extend(args.iter().map(|argument| (*argument).to_owned()));
    full.extend(["--conn".to_owned(), "DEV_100".to_owned()]);

    run(full, env_with_lang(directory, rfc, lang), sessions)
}

/// A fake SAP that answers a transaction or DDIC `DELETE_SIM` and `DELETE` like the class would.
fn answering_tran(sap: &Shared) {
    sap.borrow_mut().reply_with = Some(Box::new(|source: &str| {
        let nonce = nonce_of(source);

        if payload_mode(source) == "DELETE_SIM" {
            let mut body = vec![
                format!("FACT:PACKAGE:{}", hex("$TMP")),
                format!("FACT:AUTHOR:{}", hex("DEVUSER")),
            ];

            if payload_type(source) == "TRAN" {
                body.push(format!("FACT:PROGRAM:{}", hex("ZREPORT")));
                body.push(format!("FACT:CINFO:{}", hex("80")));
            }

            body.push(format!("FACT:REQUEST:{}", hex("-")));
            body.push(format!("FACT:HASH:{}", hex(HASH)));

            output(&nonce, "DELETE_SIM", &body, "SIMULATED_OK")
        } else {
            output(&nonce, "DELETE", &[], "DELETED")
        }
    }));
}

#[test]
fn a_tran_batch_runs_through_the_router_the_plan_file_and_one_backend() {
    // An ADT route that opens, and one that cannot be reached before anything is sent (RFC then
    // runs the whole operation).
    for (adt_ok, rfc) in [(usize::MAX, false), (0, true)] {
        let directory = tempfile::tempdir().unwrap();
        let plan = directory.path().join("plan.json");
        let plan_arg = plan.display().to_string();
        let sap = sap_with(true);

        answering_tran(&sap);

        let mut sessions = Sessions {
            sap: sap.clone(),
            adt_ok,
            adt_calls: 0,
            rfc_calls: 0,
            cancel: CancelFlag::new(),
            languages: Vec::new(),
            adt_error: None,
        };
        let args = [
            "--simulate",
            "DTEL:zdtel",
            "TRAN:ztran",
            "--plan",
            &plan_arg,
        ];
        let simulated = run_delete(&mut sessions, directory.path(), rfc, &args);

        assert_eq!(
            simulated.code, 0,
            "{rfc} {} {}",
            simulated.stdout, simulated.stderr
        );

        for expected in [
            "== TRAN ZTRAN ==",
            "DELETE TRAN ZTRAN package $TMP author DEVUSER TR -",
            "PROGRAM ZREPORT",
            "CINFO 80",
            &format!("SOURCE LINES {HASH}"),
        ] {
            assert!(
                simulated.stdout.contains(expected),
                "{expected} in {}",
                simulated.stdout
            );
        }

        // TRAN runs before DTEL.
        let first = simulated.stdout.find("== TRAN ZTRAN ==").unwrap();
        let second = simulated.stdout.find("== DTEL ZDTEL ==").unwrap();

        assert!(first < second, "{}", simulated.stdout);

        // The plan file keeps its format: connection, request, and rows; no backend list.
        let text = fs::read_to_string(&plan).unwrap();

        assert!(
            text.contains("ZTRAN") && !text.contains("backends"),
            "{text}"
        );

        let real = run_delete(
            &mut sessions,
            directory.path(),
            rfc,
            &["TRAN:ztran", "DTEL:zdtel", "--plan", &plan_arg],
        );

        assert_eq!(real.code, 0, "{rfc} {} {}", real.stdout, real.stderr);
        assert!(real.stdout.contains("SUMMARY: 2 OK, 0 FAILED, 0 SKIPPED"));
        assert_eq!(sap.borrow().posts, 4);
        assert!(sap.borrow().classes.is_empty());

        // The operation stays on the backend it began with: simulate and delete, the TRAN row and
        // the DDIC row. The ADT route that cannot open is tried once per command and never again.
        if rfc {
            assert_eq!(sessions.adt_calls, 2, "one failed open per command");
            assert!(sessions.rfc_calls >= 4, "{}", sessions.rfc_calls);
        } else {
            assert!(sessions.adt_calls >= 4, "{}", sessions.adt_calls);
            assert_eq!(sessions.rfc_calls, 0);
        }
    }
}

#[test]
fn a_tran_row_outside_the_customer_scope_stops_before_a_connection() {
    let directory = tempfile::tempdir().unwrap();
    let mut sessions = Sessions {
        sap: sap_with(false),
        adt_ok: 0,
        adt_calls: 0,
        rfc_calls: 0,
        cancel: CancelFlag::new(),
        languages: Vec::new(),
        adt_error: None,
    };
    let plan = directory.path().join("plan.json");
    let exit = run_delete(
        &mut sessions,
        directory.path(),
        false,
        &["TRAN:SE38", "--plan", &plan.display().to_string()],
    );

    assert_eq!(exit.code, 2);
    assert_eq!(
        exit.stderr,
        "STOP: write and delete accept only Z and Y names: SE38"
    );
    assert_eq!(sessions.adt_calls + sessions.rfc_calls, 0);
}

#[test]
fn a_ddic_row_with_a_name_outside_the_customer_scope_stops_before_a_connection() {
    let directory = tempfile::tempdir().unwrap();
    let mut sessions = Sessions {
        sap: sap_with(false),
        adt_ok: 0,
        adt_calls: 0,
        rfc_calls: 0,
        cancel: CancelFlag::new(),
        languages: Vec::new(),
        adt_error: None,
    };
    let plan = directory.path().join("plan.json");
    let exit = run_delete(
        &mut sessions,
        directory.path(),
        false,
        &["DTEL:ADTEL", "--plan", &plan.display().to_string()],
    );

    assert_eq!(exit.code, 2);
    assert_eq!(
        exit.stderr,
        "STOP: write and delete accept only Z and Y names: ADTEL"
    );
    assert_eq!(sessions.adt_calls + sessions.rfc_calls, 0);
}

#[test]
fn a_simulate_then_a_delete_run_through_the_router_and_the_plan_file() {
    let directory = tempfile::tempdir().unwrap();
    let plan = directory.path().join("plan.json");
    let plan_arg = plan.display().to_string();
    let sap = sap_with(true);
    let hash = HASH.to_owned();

    // The fake needs the nonce of each posted class, which it only learns at POST time.
    sap.borrow_mut().reply_with = Some(Box::new(move |source: &str| {
        let nonce = nonce_of(source);
        let payload = payload_mode(source);

        if payload == "DELETE_SIM" {
            output(
                &nonce,
                "DELETE_SIM",
                &[
                    format!("FACT:PACKAGE:{}", hex("$TMP")),
                    format!("FACT:AUTHOR:{}", hex("DEVUSER")),
                    format!("FACT:REQUEST:{}", hex("-")),
                    format!("FACT:STATE:{}", hex("ACTIVE")),
                    format!("FACT:HASH:{}", hex(&hash)),
                ],
                "SIMULATED_OK",
            )
        } else {
            output(&nonce, "DELETE", &[], "DELETED")
        }
    }));

    let mut sessions = Sessions {
        sap: sap.clone(),
        adt_ok: usize::MAX,
        adt_calls: 0,
        rfc_calls: 0,
        cancel: CancelFlag::new(),
        languages: Vec::new(),
        adt_error: None,
    };
    let simulated = run_delete(
        &mut sessions,
        directory.path(),
        false,
        &["--simulate", "DTEL:zdtel", "--plan", &plan_arg],
    );

    assert_eq!(
        simulated.code, 0,
        "{} {}",
        simulated.stdout, simulated.stderr
    );
    assert!(simulated.stdout.contains("DELETE_SIM: SIMULATED_OK"));
    assert!(plan.exists());
    assert!(fs::read_to_string(&plan).unwrap().contains(HASH));

    let real = run_delete(
        &mut sessions,
        directory.path(),
        false,
        &["DTEL:zdtel", "--plan", &plan_arg],
    );

    assert_eq!(real.code, 0, "{} {}", real.stdout, real.stderr);
    assert!(real.stdout.contains("DELETE: DELETED"), "{}", real.stdout);
    assert_eq!(sap.borrow().posts, 2);
    assert!(sap.borrow().classes.is_empty());
}

#[test]
fn delete_batch_logon_language_follows_the_rows() {
    let directory = tempfile::tempdir().unwrap();
    let cases: [(&str, &[&str], bool); 4] = [
        ("ddic", &["DTEL:zdtel"], true),
        ("text", &["TEXT:zprog", "--owner", "CLAS"], true),
        ("tran", &["TRAN:ztran"], true),
        ("prog", &["PROG:ZA", "PROG:ZB"], false),
    ];

    for (label, rows, runner) in cases {
        let sap = sap_with(true);

        answering_tran(&sap);
        if !runner {
            sap.borrow_mut().programs_unreachable = true;
        }

        let mut sessions = Sessions {
            sap: sap.clone(),
            adt_ok: usize::MAX,
            adt_calls: 0,
            rfc_calls: 0,
            languages: Vec::new(),
            cancel: CancelFlag::new(),
            adt_error: None,
        };
        let plan = directory.path().join(format!("plan-{label}.json"));
        let plan_arg = plan.display().to_string();
        let mut args = vec!["--simulate"];

        args.extend(rows.iter().copied());
        args.extend(["--plan", plan_arg.as_str()]);

        let exit = run_delete_lang(&mut sessions, directory.path(), false, &args, Some("DE"));

        assert!(!sessions.languages.is_empty(), "{label}: no ADT open");
        if runner {
            assert_eq!(exit.code, 0, "{label}: {} {}", exit.stdout, exit.stderr);
        }
        if runner {
            assert!(
                sessions
                    .languages
                    .iter()
                    .all(|language| language.as_deref() == Some("DE")),
                "{label}: {:?}",
                sessions.languages
            );
        } else {
            assert!(
                sessions.languages.iter().all(Option::is_none),
                "{label}: {:?}",
                sessions.languages
            );
        }
    }
}

fn payload_type(source: &str) -> String {
    payload_value(source, "TYPE=")
}

fn payload_mode(source: &str) -> String {
    payload_value(source, "MODE=")
}

fn payload_value(source: &str, key: &str) -> String {
    payload_line(source, key).expect("a key in the payload")
}

fn payload_line(source: &str, key: &str) -> Option<String> {
    let encoded: String = source
        .lines()
        .filter_map(|line| {
            line.strip_prefix("    lv_b64 = lv_b64 && '")?
                .strip_suffix("'.")
        })
        .collect();

    base64_decode(&encoded)
        .lines()
        .find_map(|line| line.strip_prefix(key).map(str::to_owned))
}

#[test]
fn a_text_row_takes_the_owner_of_the_command_and_a_ddic_row_takes_none() {
    let directory = tempfile::tempdir().unwrap();
    let plan_arg = directory.path().join("plan.json").display().to_string();
    let sap = sap_with(true);

    answering_tran(&sap);

    let mut sessions = Sessions {
        sap: sap.clone(),
        adt_ok: usize::MAX,
        adt_calls: 0,
        rfc_calls: 0,
        cancel: CancelFlag::new(),
        languages: Vec::new(),
        adt_error: None,
    };
    let rows = [
        "TEXT:zprog",
        "DTEL:zdtel",
        "--owner",
        "CLAS",
        "--plan",
        &plan_arg,
    ];

    for simulate in [true, false] {
        let mut args = rows.to_vec();

        if simulate {
            args.insert(0, "--simulate");
        }

        let done = run_delete(&mut sessions, directory.path(), false, &args);

        assert_eq!(done.code, 0, "{} {}", done.stdout, done.stderr);
    }

    let owners: Vec<(String, String, Option<String>)> = sap
        .borrow()
        .posted
        .iter()
        .map(|source| {
            (
                payload_value(source, "MODE="),
                payload_value(source, "TYPE="),
                payload_line(source, "OWNER="),
            )
        })
        .collect();
    let clas = Some("CLAS".to_owned());

    assert_eq!(
        owners,
        [
            ("DELETE_SIM".to_owned(), "TEXT".to_owned(), clas.clone()),
            ("DELETE_SIM".to_owned(), "DTEL".to_owned(), None),
            ("DELETE".to_owned(), "TEXT".to_owned(), clas),
            ("DELETE".to_owned(), "DTEL".to_owned(), None),
        ]
    );
}

#[test]
fn a_text_delete_under_another_owner_than_its_plan_sends_that_owner_and_the_plan_hash_unchanged() {
    let directory = tempfile::tempdir().unwrap();
    let plan_arg = directory.path().join("plan.json").display().to_string();
    let sap = sap_with(true);

    // The class hashes the owner's program with the rows, so only the planned owner matches.
    sap.borrow_mut().reply_with = Some(Box::new(|source: &str| {
        let nonce = nonce_of(source);
        let facts = [format!("FACT:HASH:{}", hex(HASH))];

        if payload_mode(source) == "DELETE_SIM" {
            output(&nonce, "DELETE_SIM", &facts, "SIMULATED_OK")
        } else if payload_value(source, "OWNER=") == "CLAS" {
            output(&nonce, "DELETE", &[], "DELETED")
        } else {
            output(&nonce, "DELETE", &[], "REJECTED")
        }
    }));

    let mut sessions = Sessions {
        sap: sap.clone(),
        adt_ok: usize::MAX,
        adt_calls: 0,
        rfc_calls: 0,
        cancel: CancelFlag::new(),
        languages: Vec::new(),
        adt_error: None,
    };
    let dir = directory.path();
    let sim = [
        "--simulate",
        "TEXT:zprog",
        "--owner",
        "CLAS",
        "--plan",
        &plan_arg,
    ];
    let run = ["TEXT:zprog", "--owner", "FUGR", "--plan", &plan_arg];

    assert_eq!(run_delete(&mut sessions, dir, false, &sim).code, 0);

    let real = run_delete(&mut sessions, dir, false, &run);

    assert_eq!(real.code, 1, "{}", real.stdout);
    assert!(real.stdout.contains("DELETE: REJECTED"), "{}", real.stdout);
    assert!(!real.stdout.contains("PARTIAL"), "{}", real.stdout);

    let posted = sap.borrow().posted.clone();

    assert_eq!(payload_value(&posted[1], "OWNER="), "FUGR");
    assert_eq!(payload_value(&posted[1], "PLAN="), HASH);
}

#[test]
fn a_first_run_that_never_left_the_process_falls_back_to_rfc() {
    let directory = tempfile::tempdir().unwrap();
    let plan = directory.path().join("plan.json");
    let sap = sap_with(true);
    let hash = HASH.to_owned();

    sap.borrow_mut().reply_with = Some(Box::new(move |source: &str| {
        output(
            &nonce_of(source),
            "DELETE_SIM",
            &[format!("FACT:HASH:{}", hex(&hash))],
            "SIMULATED_OK",
        )
    }));

    // One ADT session opens (the router's), the next one (the runner cycle) cannot be reached.
    let mut sessions = Sessions {
        sap: sap.clone(),
        adt_ok: 1,
        adt_calls: 0,
        rfc_calls: 0,
        cancel: CancelFlag::new(),
        languages: Vec::new(),
        adt_error: None,
    };
    let exit = run_delete(
        &mut sessions,
        directory.path(),
        true,
        &[
            "--simulate",
            "TTYP:ZTT",
            "--plan",
            &plan.display().to_string(),
        ],
    );

    assert_eq!(exit.code, 0, "{} {}", exit.stdout, exit.stderr);
    assert!(
        exit.stderr.contains("falling back to RFC SADT"),
        "{}",
        exit.stderr
    );
    assert!(sessions.rfc_calls >= 2);
    assert_eq!(sap.borrow().posts, 1);
}

#[test]
fn an_authorization_failure_at_the_runner_start_does_not_fall_back_to_rfc() {
    let directory = tempfile::tempdir().unwrap();
    let plan = directory.path().join("plan.json");
    let sap = sap_with(true);

    answering_tran(&sap);

    // The router's ADT session opens; the runner cycle's open is refused for authorization.
    let mut sessions = Sessions {
        sap: sap.clone(),
        adt_ok: 1,
        adt_calls: 0,
        rfc_calls: 0,
        cancel: CancelFlag::new(),
        languages: Vec::new(),
        adt_error: Some(TransportError::Authorization("HTTP 401".to_owned())),
    };
    let exit = run_delete(
        &mut sessions,
        directory.path(),
        true,
        &[
            "--simulate",
            "TTYP:ZTT",
            "--plan",
            &plan.display().to_string(),
        ],
    );

    assert_ne!(exit.code, 0, "{} {}", exit.stdout, exit.stderr);
    assert!(!exit.stderr.contains("falling back"), "{}", exit.stderr);
    assert_eq!(
        sessions.rfc_calls, 0,
        "no backend switch after authorization"
    );
    assert_eq!(sap.borrow().posts, 0);
    assert!(exit.stdout.contains("authorization"), "{}", exit.stdout);
}

#[test]
fn a_stateless_adt_session_runs_the_tran_batch_over_rfc() {
    let directory = tempfile::tempdir().unwrap();
    let plan = directory.path().join("plan.json");
    let sap = sap_with(false);

    answering_tran(&sap);
    // No context cookie: the ADT session of this release keeps no state.
    sap.borrow_mut().stateful = false;

    let mut sessions = Sessions {
        sap: sap.clone(),
        adt_ok: usize::MAX,
        adt_calls: 0,
        rfc_calls: 0,
        cancel: CancelFlag::new(),
        languages: Vec::new(),
        adt_error: None,
    };
    let exit = run_delete(
        &mut sessions,
        directory.path(),
        true,
        &[
            "--simulate",
            "TRAN:ZTRAN",
            "--plan",
            &plan.display().to_string(),
        ],
    );

    assert_eq!(exit.code, 0, "{} {}", exit.stdout, exit.stderr);
    assert!(
        exit.stdout.contains("DELETE_SIM: SIMULATED_OK"),
        "{}",
        exit.stdout
    );
    assert!(
        exit.stderr.contains("falling back to RFC SADT") && !exit.stderr.contains("STOP:"),
        "{}",
        exit.stderr
    );
    assert!(sessions.rfc_calls >= 1);
    assert_eq!(sap.borrow().posts, 1);
}

#[test]
fn a_stateless_adt_session_without_rfc_keeps_the_stop() {
    let directory = tempfile::tempdir().unwrap();
    let plan = directory.path().join("plan.json");
    let sap = sap_with(false);

    answering_tran(&sap);
    sap.borrow_mut().stateful = false;

    let mut sessions = Sessions {
        sap: sap.clone(),
        adt_ok: usize::MAX,
        adt_calls: 0,
        rfc_calls: 0,
        cancel: CancelFlag::new(),
        languages: Vec::new(),
        adt_error: None,
    };
    let exit = run_delete(
        &mut sessions,
        directory.path(),
        false,
        &[
            "--simulate",
            "TRAN:ZTRAN",
            "--plan",
            &plan.display().to_string(),
        ],
    );

    assert_eq!(exit.code, 2, "{} {}", exit.stdout, exit.stderr);
    assert_eq!(sessions.rfc_calls, 0);
    assert_eq!(sap.borrow().posts, 0);
}

#[test]
fn a_mixed_batch_whose_runner_row_ran_is_never_replayed_over_rfc() {
    let directory = tempfile::tempdir().unwrap();
    let plan = directory.path().join("plan.json");
    let sap = sap_with(true);

    answering_tran(&sap);
    // The ADT reads of the two PROG rows find the route down, which leaves an unsent candidate;
    // the TRAN row then runs and its classrun POST times out.
    sap.borrow_mut().programs_unreachable = true;
    sap.borrow_mut()
        .post_replies
        .push_back(PostReply::Status(504, String::new()));

    let mut sessions = Sessions {
        sap: sap.clone(),
        adt_ok: usize::MAX,
        adt_calls: 0,
        rfc_calls: 0,
        cancel: CancelFlag::new(),
        languages: Vec::new(),
        adt_error: None,
    };
    let exit = run_delete(
        &mut sessions,
        directory.path(),
        true,
        &[
            "--simulate",
            "TRAN:ZTRAN",
            "PROG:ZA",
            "PROG:ZB",
            "DTEL:ZD",
            "--plan",
            &plan.display().to_string(),
        ],
    );

    assert_eq!(exit.code, 1, "{} {}", exit.stdout, exit.stderr);
    assert_eq!(sessions.rfc_calls, 0, "no RFC session");
    assert_eq!(sap.borrow().posts, 1, "one classrun POST");
    assert!(
        exit.stdout.contains("FAILED TRAN ZTRAN"),
        "the batch keeps its own report: {}",
        exit.stdout
    );
}

// The `--remains` batch on the same fake: the command line, the router, the plan file, the
// runner cycle and the read after the run.

fn method_include(class: &str) -> String {
    format!("{class:=<30}CM001")
}

/// A stateful fake whose `REPOSRC` and `TRDIR` previews answer the includes of `classes`, whose
/// classrun POST leaves the includes of `kept`, and whose classrun reply prints `lines` and ends
/// `RAN`.
fn remains_sap(classes: &[&str], kept: &[&str], lines: &[String]) -> (Shared, Sessions) {
    let now = Rc::new(Cell::new(Duration::ZERO));
    let sap = new_sap(true, &now, Box::new(|_| World::default()));
    let includes: Vec<String> = classes.iter().map(|class| method_include(class)).collect();
    let after: Vec<String> = kept.iter().map(|class| method_include(class)).collect();
    let body: Vec<String> = lines
        .iter()
        .map(|line| format!("LINE:{}", hex(line)))
        .collect();

    {
        let mut state = sap.borrow_mut();

        state.includes = includes;
        state.includes_after_post = Some(after);
        state.reply_with = Some(Box::new(move |source: &str| {
            output(&nonce_of(source), "RUN_SNIPPET", &body, "RAN")
        }));
    }

    let sessions = Sessions {
        sap: sap.clone(),
        adt_ok: usize::MAX,
        adt_calls: 0,
        rfc_calls: 0,
        cancel: CancelFlag::new(),
        languages: Vec::new(),
        adt_error: None,
    };

    (sap, sessions)
}

/// The lines of one row section of a delete report: its header up to the next header or summary.
fn row_output(stdout: &str, name: &str) -> String {
    let header = format!(" {name} ==");
    let mut lines = stdout
        .lines()
        .skip_while(|line| !(line.starts_with("== ") && line.ends_with(&header)));

    lines.next();

    lines
        .take_while(|line| !line.starts_with("== ") && !line.starts_with("SUMMARY:"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn a_remains_batch_runs_once_and_prints_the_run_lines_and_the_remains_of_each_row() {
    let directory = tempfile::tempdir().unwrap();
    let plan = directory.path().join("plan.json");
    let plan_arg = plan.display().to_string();
    let (inc_a, inc_b) = (method_include("ZCL_A"), method_include("ZCL_B"));
    let lines = vec![
        format!("REMOVED {inc_a}"),
        format!("NOT_REMOVED {inc_b}: RS_DELETE_PROGRAM sy-subrc 4 message SR 001"),
    ];
    let (sap, mut sessions) = remains_sap(&["ZCL_A", "ZCL_B"], &["ZCL_B"], &lines);
    let simulated = run_delete(
        &mut sessions,
        directory.path(),
        false,
        &[
            "--simulate",
            "CLAS:zcl_a",
            "CLAS:zcl_b",
            "--remains",
            "--plan",
            &plan_arg,
        ],
    );

    assert_eq!(
        simulated.code, 0,
        "{} {}",
        simulated.stdout, simulated.stderr
    );
    assert!(
        simulated.stdout.contains(&format!("WILL REMOVE {inc_a}")),
        "{}",
        simulated.stdout
    );
    assert_eq!(sap.borrow().posts, 0, "a simulate sends no POST");

    let real = run_delete(
        &mut sessions,
        directory.path(),
        false,
        &["CLAS:zcl_a", "CLAS:zcl_b", "--remains", "--plan", &plan_arg],
    );

    assert_eq!(real.code, 1, "{} {}", real.stdout, real.stderr);
    assert_eq!(sap.borrow().posts, 1, "one classrun POST");
    let row_a = row_output(&real.stdout, "ZCL_A");
    let row_b = row_output(&real.stdout, "ZCL_B");

    assert!(
        row_a.contains(&format!("REMOVED {inc_a}")) && row_a.contains("DELETE: DELETED"),
        "{row_a}"
    );
    assert!(!row_a.contains(&inc_b), "{row_a}");
    assert!(
        row_b.contains(&format!("NOT_REMOVED {inc_b}"))
            && row_b.contains(&format!(
                "CLAS ZCL_B is half-deleted: 1 class-pool includes ({inc_b})"
            )),
        "{row_b}"
    );
}

#[test]
fn a_remains_plan_with_a_changed_second_row_hash_runs_nothing() {
    let directory = tempfile::tempdir().unwrap();
    let plan = directory.path().join("plan.json");
    let plan_arg = plan.display().to_string();
    let (sap, mut sessions) = remains_sap(&["ZCL_A", "ZCL_B"], &[], &[]);
    let simulated = run_delete(
        &mut sessions,
        directory.path(),
        false,
        &[
            "--simulate",
            "CLAS:zcl_a",
            "CLAS:zcl_b",
            "--remains",
            "--plan",
            &plan_arg,
        ],
    );

    assert_eq!(
        simulated.code, 0,
        "{} {}",
        simulated.stdout, simulated.stderr
    );

    let text = fs::read_to_string(&plan).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
    let hash = parsed["objects"][0][2].as_str().unwrap().to_owned();
    let at = text.rfind(&hash).expect("the batch hash in the plan");
    let changed = format!(
        "{}{}{}",
        &text[..at],
        "b".repeat(64),
        &text[at + hash.len()..]
    );

    fs::write(&plan, changed).unwrap();

    let real = run_delete(
        &mut sessions,
        directory.path(),
        false,
        &["CLAS:zcl_a", "CLAS:zcl_b", "--remains", "--plan", &plan_arg],
    );

    assert_eq!(real.code, 1, "{} {}", real.stdout, real.stderr);
    assert_eq!(sap.borrow().posts, 0, "a changed row hash runs nothing");
    let row_a = row_output(&real.stdout, "ZCL_A");

    assert!(
        row_a.contains("Plan changed since simulate; simulate again"),
        "{row_a}"
    );
}

#[test]
fn remains_refuses_a_row_that_is_not_clas_in_the_simulate_and_the_plan_in_the_delete() {
    let directory = tempfile::tempdir().unwrap();
    let plan = directory.path().join("plan.json");
    let plan_arg = plan.display().to_string();
    let inc_a = method_include("ZCL_A");
    let (sap, mut sessions) = remains_sap(&["ZCL_A"], &[], &[]);
    let simulated = run_delete(
        &mut sessions,
        directory.path(),
        false,
        &[
            "--simulate",
            "CLAS:zcl_a",
            "INTF:zif_x",
            "--remains",
            "--plan",
            &plan_arg,
        ],
    );

    assert_eq!(
        simulated.code, 1,
        "{} {}",
        simulated.stdout, simulated.stderr
    );
    let expected = "== INTF ZIF_X ==\nERROR: cannot read INTF ZIF_X: --remains removes only \
                    the remains of a half-deleted CLAS or PROG; INTF ZIF_X is not a CLAS or PROG \
                    row\nDELETE_SIM: REJECTED\n";

    assert!(simulated.stdout.contains(expected), "{}", simulated.stdout);
    assert!(
        simulated.stdout.contains(&format!("WILL REMOVE {inc_a}")),
        "{}",
        simulated.stdout
    );
    assert_eq!(sap.borrow().posts, 0);

    // The same simulate without the non-CLAS row: the batch sends exactly the same requests.
    let baseline_dir = tempfile::tempdir().unwrap();
    let baseline_plan = baseline_dir.path().join("plan.json").display().to_string();
    let (baseline_sap, mut baseline_sessions) = remains_sap(&["ZCL_A"], &[], &[]);
    let baseline = run_delete(
        &mut baseline_sessions,
        baseline_dir.path(),
        false,
        &[
            "--simulate",
            "CLAS:zcl_a",
            "--remains",
            "--plan",
            &baseline_plan,
        ],
    );

    assert_eq!(baseline.code, 0, "{} {}", baseline.stdout, baseline.stderr);
    assert_eq!(baseline_sap.borrow().posts, 0);
    assert_eq!(
        sap.borrow().log.len(),
        baseline_sap.borrow().log.len(),
        "the non-CLAS row adds no request"
    );
    assert_eq!(
        sap.borrow().previewed,
        baseline_sap.borrow().previewed,
        "the non-CLAS row adds no preview"
    );
    assert_eq!(
        sessions.adt_calls, baseline_sessions.adt_calls,
        "the non-CLAS row opens no ADT session"
    );

    let logged = sap.borrow().log.len();
    let previews = sap.borrow().previews;
    let real = run_delete(
        &mut sessions,
        directory.path(),
        false,
        &["CLAS:zcl_a", "INTF:zif_x", "--remains", "--plan", &plan_arg],
    );

    assert_eq!(real.code, 2, "{} {}", real.stdout, real.stderr);
    assert_eq!(
        real.stderr.trim_end(),
        "STOP: plan does not match the arguments (conn/objects/--tr); simulate again"
    );
    assert_eq!(real.stdout, "");
    assert_eq!(sap.borrow().posts, 0);
    assert_eq!(
        sap.borrow().log.len(),
        logged,
        "the real delete adds no request"
    );
    assert_eq!(
        sap.borrow().previews,
        previews,
        "the real delete adds no preview"
    );

    // After both calls, no request, preview or classrun source names the non-CLAS row in any case.
    for (_, line) in &sap.borrow().log {
        assert!(
            !line.to_ascii_uppercase().contains("ZIF_X"),
            "no request names the non-CLAS row: {line}"
        );
    }
    for body in &sap.borrow().previewed {
        assert!(
            !body.to_ascii_uppercase().contains("ZIF_X"),
            "no preview names the non-CLAS row: {body}"
        );
    }
    for source in &sap.borrow().posted {
        assert!(
            !source.to_ascii_uppercase().contains("ZIF_X"),
            "no classrun source names the non-CLAS row"
        );
    }
}

/// A transport whose data previews fail before they leave the process while `down` is set, as
/// when the route is down; every other request reaches the fake.
struct UnsentPreviews {
    inner: Box<dyn SadtTransport>,
    down: Rc<Cell<bool>>,
    unsent: Rc<RefCell<Vec<String>>>,
}

impl UnsentPreviews {
    fn refuse_preview(&mut self, request: &Request) -> Option<Result<Response, TransportError>> {
        if !self.down.get() || !request.uri.starts_with("/sap/bc/adt/datapreview") {
            return None;
        }

        self.unsent
            .borrow_mut()
            .push(String::from_utf8_lossy(&request.body).into_owned());

        Some(Err(TransportError::PreSendConnectivity(
            "route down (probe)".to_owned(),
        )))
    }
}

impl SadtTransport for UnsentPreviews {
    fn request(&mut self, request: Request) -> Result<Response, TransportError> {
        if let Some(refused) = self.refuse_preview(&request) {
            return refused;
        }

        self.inner.request(request)
    }

    fn close(&mut self) -> Result<(), TransportError> {
        self.inner.close()
    }

    // The fake SAP is stateful (`new_sap(true, ...)`), but its preview replies lack the marker
    // HttpTransport reads; the test transport states the capability directly.
    fn stateful_supported(&self) -> Option<bool> {
        Some(true)
    }

    fn supports_request_timeout(&self) -> bool {
        self.inner.supports_request_timeout()
    }

    fn request_within(
        &mut self,
        request: Request,
        limit: Duration,
    ) -> Result<Response, TransportError> {
        if let Some(refused) = self.refuse_preview(&request) {
            return refused;
        }

        self.inner.request_within(request, limit)
    }
}

/// Factories that count the ADT and RFC opens and share the preview failure switch and bodies.
struct UnsentSessions {
    sap: Shared,
    down: Rc<Cell<bool>>,
    unsent: Rc<RefCell<Vec<String>>>,
    adt_calls: usize,
    rfc_calls: usize,
    cancel: CancelFlag,
}

impl Factories for UnsentSessions {
    fn adt(&mut self, _: &Connection) -> Opened {
        self.adt_calls += 1;

        Ok(Box::new(UnsentPreviews {
            inner: http_session(&self.sap)?,
            down: self.down.clone(),
            unsent: self.unsent.clone(),
        }))
    }

    fn rfc(&mut self, _: &Connection) -> Opened {
        self.rfc_calls += 1;

        rfc_session(&self.sap)
    }

    fn rfc_library(&mut self, _: &Connection) -> Result<RfcLibraryInfo, String> {
        panic!("a delete probes no library")
    }

    fn rfc_ping(&mut self, _: &Connection) -> Result<(), TransportError> {
        panic!("a delete pings nothing")
    }

    fn cancel(&self) -> CancelFlag {
        self.cancel.clone()
    }
}

/// `run_delete` on these factories, over a connection that carries ADT and RFC parameters.
fn run_unsent(sessions: &mut UnsentSessions, directory: &Path, args: &[&str]) -> Exit {
    let mut full = vec!["abapreach".to_owned(), "delete".to_owned()];

    full.extend(args.iter().map(|argument| (*argument).to_owned()));
    full.extend(["--conn".to_owned(), "DEV_100".to_owned()]);

    run(full, env(directory, true), sessions)
}

/// The four gate previews that failed before leaving the process: each one once, the TADIR read
/// first.
fn assert_unsent_previews(unsent: &[String]) {
    assert_eq!(unsent.len(), 4, "four gate previews: {unsent:?}");

    let distinct: BTreeSet<&str> = unsent.iter().map(String::as_str).collect();

    assert_eq!(distinct.len(), 4, "no preview is sent twice: {unsent:?}");
    assert!(
        unsent[0].contains(" FROM TADIR WHERE "),
        "the TADIR read comes first: {}",
        unsent[0]
    );
}

#[test]
fn a_remains_preview_that_never_left_the_process_rejects_the_row_and_never_falls_back_to_rfc() {
    let directory = tempfile::tempdir().unwrap();
    let plan = directory.path().join("plan.json");
    let plan_arg = plan.display().to_string();
    let plan2 = directory.path().join("plan2.json");
    let plan2_arg = plan2.display().to_string();
    let (sap, _) = remains_sap(&["ZCL_A"], &[], &[]);
    let down = Rc::new(Cell::new(false));
    let unsent = Rc::new(RefCell::new(Vec::new()));
    let mut sessions = UnsentSessions {
        sap: sap.clone(),
        down: down.clone(),
        unsent: unsent.clone(),
        adt_calls: 0,
        rfc_calls: 0,
        cancel: CancelFlag::new(),
    };
    let healthy = run_unsent(
        &mut sessions,
        directory.path(),
        &["--simulate", "CLAS:zcl_a", "--remains", "--plan", &plan_arg],
    );

    assert_eq!(healthy.code, 0, "{} {}", healthy.stdout, healthy.stderr);
    assert!(plan.exists(), "a valid plan file exists");

    down.set(true);

    // The real delete runs the gate again; every preview fails before it is sent.
    let adt_before = sessions.adt_calls;
    let previews_before = sap.borrow().previews;

    unsent.borrow_mut().clear();

    let real = run_unsent(
        &mut sessions,
        directory.path(),
        &["CLAS:zcl_a", "--remains", "--plan", &plan_arg],
    );

    assert_eq!(real.code, 1, "{} {}", real.stdout, real.stderr);

    let expected = "== CLAS ZCL_A ==\nERROR: the check before the run failed for CLAS ZCL_A: \
                    TADIR pre-send connectivity failure: route down (probe); nothing ran\n\
                    DELETE: REJECTED\n";

    assert!(real.stdout.contains(expected), "{}", real.stdout);
    assert_eq!(sessions.adt_calls, adt_before + 1, "one ADT session open");
    assert_eq!(sessions.rfc_calls, 0, "no RFC fallback over RFC parameters");
    assert_eq!(sap.borrow().posts, 0, "no classrun POST");
    assert_eq!(
        sap.borrow().previews,
        previews_before,
        "no preview reaches the fake"
    );
    assert!(!real.stderr.contains("NOTE:"), "{}", real.stderr);
    assert_unsent_previews(&unsent.borrow());

    // The simulate reads the gate from the start and rejects the same row.
    let adt_before = sessions.adt_calls;
    let previews_before = sap.borrow().previews;

    unsent.borrow_mut().clear();

    let simulated = run_unsent(
        &mut sessions,
        directory.path(),
        &[
            "--simulate",
            "CLAS:zcl_a",
            "--remains",
            "--plan",
            &plan2_arg,
        ],
    );

    assert_eq!(
        simulated.code, 1,
        "{} {}",
        simulated.stdout, simulated.stderr
    );

    let expected = "== CLAS ZCL_A ==\nERROR: TADIR pre-send connectivity failure: route down \
                    (probe)\nDELETE_SIM: REJECTED\n";

    assert!(simulated.stdout.contains(expected), "{}", simulated.stdout);
    assert_eq!(sessions.adt_calls, adt_before + 1, "one ADT session open");
    assert_eq!(sessions.rfc_calls, 0, "no RFC fallback over RFC parameters");
    assert_eq!(sap.borrow().posts, 0, "no classrun POST");
    assert_eq!(
        sap.borrow().previews,
        previews_before,
        "no preview reaches the fake"
    );
    assert!(!simulated.stderr.contains("NOTE:"), "{}", simulated.stderr);
    assert_unsent_previews(&unsent.borrow());
}

// The run policy of the connection: a `--remains` batch is refused before the option rules and
// before any connection, while a delete without `--remains` keeps its path.

/// The same server as `env`, with the run policy off.
fn run_delete_run_off(sessions: &mut Sessions, directory: &Path, args: &[&str]) -> Exit {
    run_delete_run_off_with(sessions, directory, args, false)
}

/// As `run_delete_run_off`, with `insecure` adding the ADT flag whose warning a command on this
/// connection prints.
fn run_delete_run_off_with(
    sessions: &mut Sessions,
    directory: &Path,
    args: &[&str],
    insecure: bool,
) -> Exit {
    let environment = env(directory, false);
    let path = directory.join("connections.json");
    let adt = if insecure {
        r#","adt":{"insecure":true}"#
    } else {
        ""
    };

    fs::write(
        &path,
        format!(
            r#"{{"servers":[{{"systemId":"DEV","host":"example.com","port":443,"clients":["100"],"runner_prefix":"YTEST_ABAPREACH_RUN_"{adt},"policies":{{"run":"off"}}}}]}}"#
        ),
    )
    .unwrap();

    let mut full = vec!["abapreach".to_owned(), "delete".to_owned()];

    full.extend(args.iter().map(|argument| (*argument).to_owned()));
    full.extend(["--conn".to_owned(), "DEV_100".to_owned()]);

    run(full, environment, sessions)
}

#[test]
fn remains_with_run_off_stops_the_simulate_and_the_delete_before_any_connection() {
    let directory = tempfile::tempdir().unwrap();
    let plan = directory.path().join("plan.json");
    let plan_arg = plan.display().to_string();
    let missing = directory.path().join("missing.json");
    let missing_arg = missing.display().to_string();
    let broken = directory.path().join("broken.json");
    let broken_arg = broken.display().to_string();
    let (sap, mut sessions) = remains_sap(&["ZCL_A"], &[], &[]);

    fs::write(&broken, "{not json").unwrap();

    let simulated = run_delete(
        &mut sessions,
        directory.path(),
        false,
        &["--simulate", "CLAS:zcl_a", "--remains", "--plan", &plan_arg],
    );

    assert_eq!(
        simulated.code, 0,
        "{} {}",
        simulated.stdout, simulated.stderr
    );
    assert!(plan.exists(), "a valid plan file exists");

    let bytes = fs::read(&plan).unwrap();
    let adt_calls = sessions.adt_calls;
    let logged = sap.borrow().log.len();
    let nine_rows: Vec<String> = (1..=9).map(|index| format!("CLAS:zcl_{index}")).collect();
    let mut nine: Vec<&str> = nine_rows.iter().map(String::as_str).collect();

    nine.extend(["--remains", "--plan", plan_arg.as_str()]);

    let cases: Vec<Vec<&str>> = vec![
        vec!["--simulate", "CLAS:zcl_a", "--remains", "--plan", &plan_arg],
        vec!["CLAS:zcl_a", "--remains", "--plan", &plan_arg],
        vec![
            "CLAS:zcl_a",
            "--remains",
            "--owner",
            "CLAS",
            "--plan",
            &plan_arg,
        ],
        nine,
        vec!["CLAS:zcl_a", "--remains", "--plan", &missing_arg],
        vec!["CLAS:zcl_a", "--remains", "--plan", &broken_arg],
    ];

    for case in &cases {
        for attempt in 1..=2 {
            let exit = run_delete_run_off(&mut sessions, directory.path(), case);

            assert_eq!(
                exit.code, 2,
                "{case:?} attempt {attempt}: {} {}",
                exit.stdout, exit.stderr
            );
            assert_eq!(
                exit.stderr.trim_end(),
                "STOP: run is off for DEV_100 (policy run)",
                "{case:?} attempt {attempt}"
            );
            assert_eq!(exit.stdout, "", "{case:?} attempt {attempt}");
        }
    }

    for case in [
        vec!["--simulate", "CLAS:zcl_a", "--remains", "--plan", &plan_arg],
        vec!["CLAS:zcl_a", "--remains", "--plan", &plan_arg],
    ] {
        let insecure = run_delete_run_off_with(&mut sessions, directory.path(), &case, true);

        assert_eq!(
            insecure.code, 2,
            "{case:?}: {} {}",
            insecure.stdout, insecure.stderr
        );
        assert_eq!(
            insecure.stderr.trim_end(),
            "STOP: run is off for DEV_100 (policy run)",
            "{case:?}"
        );
        assert_eq!(
            insecure.stdout, "",
            "{case:?}: the insecure connection warning stays off"
        );
    }

    assert_eq!(sessions.adt_calls, adt_calls, "no ADT session opened");
    assert_eq!(sessions.rfc_calls, 0, "no RFC session opened");
    assert_eq!(sap.borrow().log.len(), logged, "no SAP request sent");
    assert_eq!(sap.borrow().posts, 0, "no classrun POST");
    assert_eq!(
        fs::read(&plan).unwrap(),
        bytes,
        "the plan file is untouched"
    );
    assert!(!missing.exists(), "no plan file is written");
}

#[test]
fn a_delete_without_remains_keeps_its_path_when_run_is_off() {
    let directory = tempfile::tempdir().unwrap();
    let plan = directory.path().join("plan.json");
    let plan_arg = plan.display().to_string();
    let sap = sap_with(true);

    answering_tran(&sap);

    let mut sessions = Sessions {
        sap: sap.clone(),
        adt_ok: usize::MAX,
        adt_calls: 0,
        rfc_calls: 0,
        cancel: CancelFlag::new(),
        languages: Vec::new(),
        adt_error: None,
    };
    let simulated = run_delete_run_off(
        &mut sessions,
        directory.path(),
        &["--simulate", "DTEL:zdtel", "--plan", &plan_arg],
    );

    assert_eq!(
        simulated.code, 0,
        "{} {}",
        simulated.stdout, simulated.stderr
    );
    assert!(
        simulated.stdout.contains("DELETE_SIM: SIMULATED_OK"),
        "{}",
        simulated.stdout
    );

    let real = run_delete_run_off(
        &mut sessions,
        directory.path(),
        &["DTEL:zdtel", "--plan", &plan_arg],
    );

    assert_eq!(real.code, 0, "{} {}", real.stdout, real.stderr);
    assert!(real.stdout.contains("DELETE: DELETED"), "{}", real.stdout);
    assert_eq!(sap.borrow().posts, 2, "one classrun POST per command");
}

// The `unlock` run: the plan file is the approval, the snippet runs once through the runner of
// `--remains`, and a plan that does not fit or has no rows opens no connection.

fn unlock_row(gname: &str, garg: &str, gttime: &str) -> OwnLock {
    OwnLock {
        gname: gname.to_owned(),
        garg: garg.to_owned(),
        gmode: "X".to_owned(),
        gusr: "HOLD".to_owned(),
        gusrvb: "UPD".to_owned(),
        gobj: "OBJ".to_owned(),
        gclient: "1".to_owned(),
        guname: "OWN1".to_owned(),
        gtdate: "20261225".to_owned(),
        gttime: gttime.to_owned(),
    }
}

fn run_unlock(sessions: &mut impl Factories, directory: &Path, rfc: bool, args: &[&str]) -> Exit {
    let mut full = vec!["abapreach".to_owned(), "unlock".to_owned()];

    full.extend(args.iter().map(|argument| (*argument).to_owned()));
    full.extend(["--conn".to_owned(), "DEV_100".to_owned()]);
    run(full, env(directory, rfc), sessions)
}

#[test]
fn unlock_runs_the_planned_snippet_once_and_prints_each_row() {
    let directory = tempfile::tempdir().unwrap();
    let plan = directory.path().join("unlock.json");
    let plan_arg = plan.display().to_string();
    let plan_file = UnlockPlan {
        conn: "DEV_100".to_owned(),
        name: "ztest".to_owned(),
        rows: vec![
            unlock_row("TRDIR", "ZTEST_PROG", "000000"),
            unlock_row("MARA", "ZTEST_OTHER", "010203"),
        ],
    };

    plan_file.save(&plan).unwrap();

    let (sap, mut sessions) = remains_sap(&[], &[], &["UNLOCK 1 UNLOCKED".to_owned()]);
    let exit = run_unlock(
        &mut sessions,
        directory.path(),
        false,
        &["--name", "ztest", "--plan", &plan_arg],
    );

    assert_eq!(exit.code, 1, "{} {}", exit.stdout, exit.stderr);
    assert_eq!(sap.borrow().posts, 1, "one classrun POST");
    assert_eq!(sessions.rfc_calls, 0, "no RFC session");
    assert_eq!(
        exit.stdout,
        "UNLOCKED TRDIR ZTEST_PROG mode X since 2026-12-25 00:00:00\n\
         UNKNOWN MARA ZTEST_OTHER mode X since 2026-12-25 01:02:03"
    );
    assert!(exit.stderr.starts_with(WARNING), "{}", exit.stderr);
    let lines: Vec<&str> = exit.stderr.lines().collect();
    let warning = lines.iter().position(|line| *line == WARNING).unwrap();
    let note = "W: check with locks --name ztest";
    let note_at = lines.iter().position(|line| *line == note).unwrap();

    assert!(note_at > warning, "{}", exit.stderr);
    assert_eq!(
        lines.iter().filter(|line| **line == note).count(),
        1,
        "{}",
        exit.stderr
    );
}

#[test]
fn an_unlock_plan_that_does_not_fit_or_is_empty_opens_no_connection() {
    let directory = tempfile::tempdir().unwrap();
    let plan = directory.path().join("unlock.json");
    let plan_arg = plan.display().to_string();
    let missing = directory.path().join("missing.json");
    let missing_arg = missing.display().to_string();
    let (sap, mut sessions) = remains_sap(&[], &[], &[]);

    let other = UnlockPlan {
        conn: "DEV_100".to_owned(),
        name: "ztest".to_owned(),
        rows: vec![unlock_row("TRDIR", "ZTEST_PROG", "000000")],
    };

    other.save(&plan).unwrap();

    let exit = run_unlock(
        &mut sessions,
        directory.path(),
        true,
        &["--name", "zother", "--plan", &plan_arg],
    );

    assert_eq!(exit.code, 2, "{} {}", exit.stdout, exit.stderr);
    assert_eq!(exit.stdout, "");
    assert_eq!(exit.stderr, "STOP: plan file is for other arguments");
    assert_eq!(
        (sessions.adt_calls, sessions.rfc_calls, sap.borrow().posts),
        (0, 0, 0),
        "a plan for other arguments opens no connection"
    );

    let exit = run_unlock(
        &mut sessions,
        directory.path(),
        true,
        &["--name", "ztest", "--plan", &missing_arg],
    );

    assert_eq!(exit.code, 2, "{} {}", exit.stdout, exit.stderr);
    assert_eq!(exit.stdout, "");
    assert!(
        exit.stderr.starts_with("STOP: plan file cannot be read:"),
        "{}",
        exit.stderr
    );
    assert_eq!(
        (sessions.adt_calls, sessions.rfc_calls, sap.borrow().posts),
        (0, 0, 0),
        "a missing plan file opens no connection"
    );

    let empty = UnlockPlan {
        conn: "DEV_100".to_owned(),
        name: "ztest".to_owned(),
        rows: Vec::new(),
    };

    empty.save(&plan).unwrap();

    let exit = run_unlock(
        &mut sessions,
        directory.path(),
        true,
        &["--name", "ztest", "--plan", &plan_arg],
    );

    assert_eq!(exit.code, 0, "{} {}", exit.stdout, exit.stderr);
    assert_eq!(exit.stdout, "NO LOCKS");
    assert_eq!(exit.stderr, "");
    assert_eq!(
        (sessions.adt_calls, sessions.rfc_calls, sap.borrow().posts),
        (0, 0, 0),
        "a plan without rows opens no connection"
    );
}

#[test]
fn a_stateless_adt_session_runs_the_unlock_over_rfc() {
    let directory = tempfile::tempdir().unwrap();
    let plan = directory.path().join("unlock.json");
    let plan_arg = plan.display().to_string();
    let plan_file = UnlockPlan {
        conn: "DEV_100".to_owned(),
        name: "ztest".to_owned(),
        rows: vec![unlock_row("TRDIR", "ZTEST_PROG", "000000")],
    };

    plan_file.save(&plan).unwrap();

    let (sap, mut sessions) = remains_sap(&[], &[], &["UNLOCK 1 UNLOCKED".to_owned()]);

    sap.borrow_mut().stateful = false;

    let exit = run_unlock(
        &mut sessions,
        directory.path(),
        true,
        &["--name", "ztest", "--plan", &plan_arg],
    );

    assert_eq!(exit.code, 0, "{} {}", exit.stdout, exit.stderr);
    assert_eq!(
        exit.stdout,
        "UNLOCKED TRDIR ZTEST_PROG mode X since 2026-12-25 00:00:00"
    );
    assert!(
        exit.stderr.contains("falling back to RFC SADT"),
        "{}",
        exit.stderr
    );
    assert_eq!(
        exit.stderr.lines().filter(|line| *line == WARNING).count(),
        1,
        "{}",
        exit.stderr
    );
    assert_eq!(sap.borrow().posts, 1, "one classrun POST");
    assert!(sessions.rfc_calls > 0, "the run went over RFC");
}

/// An ADT transport whose session opens and whose first request fails before it leaves.
struct DeadAdtHost;

impl SadtTransport for DeadAdtHost {
    fn request(&mut self, _: Request) -> Result<Response, TransportError> {
        Err(TransportError::PreSendConnectivity(
            "unreachable".to_owned(),
        ))
    }

    fn close(&mut self) -> Result<(), TransportError> {
        Ok(())
    }
}

/// Factories whose ADT session opens on a dead host and whose RFC session answers from `sap`.
struct DeadHostSessions {
    sap: Shared,
    adt_calls: usize,
    rfc_calls: usize,
    cancel: CancelFlag,
}

impl Factories for DeadHostSessions {
    fn adt(&mut self, _: &Connection) -> Opened {
        self.adt_calls += 1;

        Ok(Box::new(DeadAdtHost))
    }

    fn rfc(&mut self, _: &Connection) -> Opened {
        self.rfc_calls += 1;

        rfc_session(&self.sap)
    }

    fn rfc_library(&mut self, _: &Connection) -> Result<RfcLibraryInfo, String> {
        panic!("an unlock probes no library")
    }

    fn rfc_ping(&mut self, _: &Connection) -> Result<(), TransportError> {
        panic!("an unlock pings nothing")
    }

    fn cancel(&self) -> CancelFlag {
        self.cancel.clone()
    }
}

#[test]
fn a_dead_adt_host_runs_the_unlock_over_rfc_or_ends_with_its_cause() {
    let directory = tempfile::tempdir().unwrap();
    let plan = directory.path().join("unlock.json");
    let plan_arg = plan.display().to_string();
    let plan_file = UnlockPlan {
        conn: "DEV_100".to_owned(),
        name: "ztest".to_owned(),
        rows: vec![unlock_row("TRDIR", "ZTEST_PROG", "000000")],
    };

    plan_file.save(&plan).unwrap();

    let (sap, _) = remains_sap(&[], &[], &["UNLOCK 1 UNLOCKED".to_owned()]);
    let mut sessions = DeadHostSessions {
        sap: sap.clone(),
        adt_calls: 0,
        rfc_calls: 0,
        cancel: CancelFlag::new(),
    };
    let exit = run_unlock(
        &mut sessions,
        directory.path(),
        true,
        &["--name", "ztest", "--plan", &plan_arg],
    );

    assert_eq!(exit.code, 0, "{} {}", exit.stdout, exit.stderr);
    assert_eq!(
        exit.stdout,
        "UNLOCKED TRDIR ZTEST_PROG mode X since 2026-12-25 00:00:00"
    );
    let lines: Vec<&str> = exit.stderr.lines().collect();
    assert!(
        lines.contains(&"NOTE: pre-send connectivity failure: unreachable"),
        "{}",
        exit.stderr
    );
    assert!(
        lines.contains(
            &"NOTE: ADT HTTP failed before anything was written; falling back to RFC SADT"
        ),
        "{}",
        exit.stderr
    );
    assert_eq!(sap.borrow().posts, 1, "one classrun POST");
    assert_eq!(sessions.adt_calls, 1, "one ADT session");
    assert!(sessions.rfc_calls > 0, "the run went over RFC");

    let (sap, _) = remains_sap(&[], &[], &["UNLOCK 1 UNLOCKED".to_owned()]);
    let mut sessions = DeadHostSessions {
        sap: sap.clone(),
        adt_calls: 0,
        rfc_calls: 0,
        cancel: CancelFlag::new(),
    };
    let exit = run_unlock(
        &mut sessions,
        directory.path(),
        false,
        &["--name", "ztest", "--plan", &plan_arg],
    );

    assert_eq!(exit.code, 1, "{} {}", exit.stdout, exit.stderr);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        format!(
            "{WARNING}\nERROR: pre-send connectivity failure: unreachable\n\
             NOTE: RFC SADT is not available for unlock"
        )
    );
    assert_eq!(sap.borrow().posts, 0, "no classrun POST");
    assert_eq!(sessions.rfc_calls, 0, "no RFC session");
}

// A mixed batch with one ADT row and one runner row, and a two-row runner batch, under Ctrl-C.

const PROG_URI: &str = "/sap/bc/adt/programs/programs/zdeladt";
const PROG_LOCK: &str =
    "<DATA><LOCK_HANDLE>a/b+c=</LOCK_HANDLE><CORRNR></CORRNR><IS_LOCAL>X</IS_LOCAL></DATA>";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum InterruptAt {
    Never,
    FreshGet,
    BatchClose,
}

/// A stateful ADT fake for the `PROG` row `PROG_URI`; every other request goes to the runner
/// fake. A fresh session sees the program gone, and the DELETE reply is lost.
struct ProgAdt {
    inner: Box<dyn SadtTransport>,
    batch: bool,
    at: InterruptAt,
    cancel: CancelFlag,
    actions: Rc<RefCell<Vec<InterruptAction>>>,
}

impl ProgAdt {
    fn prog_reply(&self, request: &Request) -> Option<Result<Response, TransportError>> {
        let path = request.uri.split('?').next().unwrap_or_default();
        let method = request.method.as_str();

        let reply = match (method, path) {
            ("GET", PROG_URI) if self.batch => Response::text(
                200,
                "<x xmlns:adtcore=\"http://www.sap.com/adt/core\" \
                     adtcore:responsible=\"OWNER\">\
                     <adtcore:packageRef adtcore:name=\"$TMP\"/></x>",
            ),
            ("GET", PROG_URI) => Response::text(404, ""),
            ("GET", "/sap/bc/adt/programs/programs/zdeladt/source/main") => {
                Response::text(200, "REPORT zdeladt.")
            }
            ("GET", "/sap/bc/adt/programs/programs/zdeladt/source/main/versions") => {
                Response::text(200, "<feed xmlns=\"http://www.w3.org/2005/Atom\"/>")
            }
            ("POST", "/sap/bc/adt/repository/informationsystem/usageReferences") => Response::text(
                200,
                "<usageReferences:usageReferenceResult xmlns:usageReferences=\"u\"/>",
            ),
            ("POST", PROG_URI) if request.uri.contains("_action=LOCK") => {
                Response::text(200, PROG_LOCK)
            }
            ("DELETE", PROG_URI) => {
                return Some(Err(TransportError::PostSendUncertain(
                    "reply lost".to_owned(),
                )));
            }
            _ => return None,
        };

        Some(Ok(reply))
    }
}

impl SadtTransport for ProgAdt {
    fn request(&mut self, request: Request) -> Result<Response, TransportError> {
        if self.at == InterruptAt::FreshGet
            && !self.batch
            && request.method == "GET"
            && request.uri == PROG_URI
        {
            self.actions.borrow_mut().push(self.cancel.on_interrupt());
        }

        match self.prog_reply(&request) {
            Some(reply) => reply,
            None => self.inner.request(request),
        }
    }

    fn close(&mut self) -> Result<(), TransportError> {
        if self.at == InterruptAt::BatchClose && self.batch {
            self.actions.borrow_mut().push(self.cancel.on_interrupt());
        }

        self.inner.close()
    }

    // The fake answers the intercepted stateful calls itself, so the wrapped HTTP transport
    // never sees their context cookie.
    fn stateful_supported(&self) -> Option<bool> {
        Some(true)
    }

    fn supports_request_timeout(&self) -> bool {
        self.inner.supports_request_timeout()
    }

    fn request_within(
        &mut self,
        request: Request,
        _limit: Duration,
    ) -> Result<Response, TransportError> {
        self.request(request)
    }
}

/// Factories that mark the router's first ADT session as the batch session and wrap every ADT
/// session in [`ProgAdt`].
struct InterruptSessions {
    sap: Shared,
    cancel: CancelFlag,
    at: InterruptAt,
    actions: Rc<RefCell<Vec<InterruptAction>>>,
    adt_calls: usize,
    rfc_calls: usize,
}

impl Factories for InterruptSessions {
    fn adt(&mut self, _: &Connection) -> Opened {
        self.adt_calls += 1;
        let batch = self.adt_calls == 1;

        Ok(Box::new(ProgAdt {
            inner: http_session(&self.sap)?,
            batch,
            at: self.at,
            cancel: self.cancel.clone(),
            actions: self.actions.clone(),
        }))
    }

    fn rfc(&mut self, _: &Connection) -> Opened {
        self.rfc_calls += 1;

        rfc_session(&self.sap)
    }

    fn rfc_library(&mut self, _: &Connection) -> Result<RfcLibraryInfo, String> {
        panic!("a delete probes no library")
    }

    fn rfc_ping(&mut self, _: &Connection) -> Result<(), TransportError> {
        panic!("a delete pings nothing")
    }

    fn cancel(&self) -> CancelFlag {
        self.cancel.clone()
    }
}

fn run_delete_interrupt(sessions: &mut InterruptSessions, directory: &Path, args: &[&str]) -> Exit {
    let mut full = vec!["abapreach".to_owned(), "delete".to_owned()];

    full.extend(args.iter().map(|argument| (*argument).to_owned()));
    full.extend(["--conn".to_owned(), "DEV_100".to_owned()]);
    run(full, env(directory, false), sessions)
}

fn dtel_delete_replies(sap: &Shared) {
    let hash = HASH.to_owned();

    sap.borrow_mut().reply_with = Some(Box::new(move |source: &str| {
        let nonce = nonce_of(source);

        if payload_mode(source) == "DELETE_SIM" {
            output(
                &nonce,
                "DELETE_SIM",
                &[
                    format!("FACT:PACKAGE:{}", hex("$TMP")),
                    format!("FACT:AUTHOR:{}", hex("DEVUSER")),
                    format!("FACT:REQUEST:{}", hex("-")),
                    format!("FACT:HASH:{}", hex(&hash)),
                ],
                "SIMULATED_OK",
            )
        } else {
            output(&nonce, "DELETE", &[], "DELETED")
        }
    }));
}

#[test]
fn ctrl_c_after_a_lost_adt_delete_reply_beside_one_runner_row_prints_the_status_and_exits_130() {
    for at_close in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let plan_arg = directory.path().join("plan.json").display().to_string();
        let sap = sap_with(true);

        dtel_delete_replies(&sap);

        let cancel = CancelFlag::new();
        let actions = Rc::new(RefCell::new(Vec::new()));
        let mut simulated_sessions = InterruptSessions {
            sap: sap.clone(),
            cancel: cancel.clone(),
            at: InterruptAt::Never,
            actions: actions.clone(),
            adt_calls: 0,
            rfc_calls: 0,
        };
        let simulated = run_delete_interrupt(
            &mut simulated_sessions,
            directory.path(),
            &[
                "--simulate",
                "PROG:ZDELADT",
                "DTEL:ZDELDTEL",
                "--plan",
                &plan_arg,
            ],
        );

        assert_eq!(
            simulated.code, 0,
            "at_close={at_close}: {} {}",
            simulated.stdout, simulated.stderr
        );
        assert!(actions.borrow().is_empty(), "at_close={at_close}");

        let mut sessions = InterruptSessions {
            sap: sap.clone(),
            cancel: cancel.clone(),
            at: if at_close {
                InterruptAt::BatchClose
            } else {
                InterruptAt::FreshGet
            },
            actions: actions.clone(),
            adt_calls: 0,
            rfc_calls: 0,
        };
        let exit = run_delete_interrupt(
            &mut sessions,
            directory.path(),
            &["PROG:ZDELADT", "DTEL:ZDELDTEL", "--plan", &plan_arg],
        );

        assert_eq!(
            exit.code, 130,
            "at_close={at_close}: {} {}",
            exit.stdout, exit.stderr
        );
        assert_eq!(
            *actions.borrow(),
            [InterruptAction::Deferred],
            "at_close={at_close}"
        );
        assert!(
            exit.stdout.contains("DELETED (reconciled)"),
            "at_close={at_close}: {}",
            exit.stdout
        );
        assert!(
            exit.stdout.contains("SKIPPED DTEL"),
            "at_close={at_close}: {}",
            exit.stdout
        );
        assert_eq!(sessions.rfc_calls, 0, "at_close={at_close}");
    }
}

#[test]
fn ctrl_c_at_the_logoff_of_a_two_row_runner_delete_prints_both_rows_and_exits_130() {
    let directory = tempfile::tempdir().unwrap();
    let plan_arg = directory.path().join("plan.json").display().to_string();
    let sap = sap_with(true);

    dtel_delete_replies(&sap);

    let cancel = CancelFlag::new();
    let actions = Rc::new(RefCell::new(Vec::new()));
    let mut simulated_sessions = InterruptSessions {
        sap: sap.clone(),
        cancel: cancel.clone(),
        at: InterruptAt::Never,
        actions: actions.clone(),
        adt_calls: 0,
        rfc_calls: 0,
    };
    let simulated = run_delete_interrupt(
        &mut simulated_sessions,
        directory.path(),
        &[
            "--simulate",
            "DTEL:ZDELONE",
            "DTEL:ZDELTWO",
            "--plan",
            &plan_arg,
        ],
    );

    assert_eq!(
        simulated.code, 0,
        "{} {}",
        simulated.stdout, simulated.stderr
    );
    assert!(actions.borrow().is_empty());

    let mut sessions = InterruptSessions {
        sap: sap.clone(),
        cancel: cancel.clone(),
        at: InterruptAt::BatchClose,
        actions: actions.clone(),
        adt_calls: 0,
        rfc_calls: 0,
    };
    let exit = run_delete_interrupt(
        &mut sessions,
        directory.path(),
        &["DTEL:ZDELONE", "DTEL:ZDELTWO", "--plan", &plan_arg],
    );

    assert_eq!(exit.code, 130, "{} {}", exit.stdout, exit.stderr);
    assert_eq!(*actions.borrow(), [InterruptAction::Deferred]);
    assert_eq!(
        exit.stdout.matches("DELETE: DELETED").count(),
        2,
        "{}",
        exit.stdout
    );
    assert!(
        exit.stdout.contains("== DTEL ZDELONE ==") && exit.stdout.contains("== DTEL ZDELTWO =="),
        "{}",
        exit.stdout
    );
    assert_eq!(sessions.rfc_calls, 0);
}
