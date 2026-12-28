//! The runner fake answers an `MSAG` run: a payload from `encode_msag` travels through the runner
//! cycle, the fake frames the message lines for the nonce of the posted class source, and the
//! protocol parser reads them back. No SAP.

mod common;

use abapreach::backend::BackendKind;
use abapreach::config::Connection;
use abapreach::operation::deploy::CancelFlag;
use abapreach::operation::msag_route::Outcome;
use abapreach::operation::msag_runner::{MsagWrite, msag_result, write as msag_write};
use abapreach::operation::payload::{MsagMessage, MsagRequest, encode_msag};
use abapreach::operation::run_runner::expiry;
use abapreach::operation::runner::{
    ClassScope, CycleExtras, CycleInput, PostRoute, RunnerEnd, run_cycle_in,
};
use abapreach::operation::runner_reconcile::{Clock, settle};
use abapreach::operation::runner_template::{MSAG_TEMPLATE, OutType, generate};
use abapreach::runner_protocol::{Nonce, Parsed, RunMode, RunStatus, parse_post_reply};
use abapreach::transport::{Response, TransportError};
use abapreach::{Factories, Opened, RfcLibraryInfo};
use common::runner_fake::{
    PostReply, Shared, World, http_session, msag_reply_with, new_sap, payload_of,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

const NONCE: &str = "0123456789ABCDEF0123456789ABCDEF";
const PREFIX: &str = "YTEST_ABAPREACH_RUN_";

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn line(rest: &str) -> String {
    format!("ABAPREACH:{NONCE}:{rest}")
}

fn framed(lines: &[String]) -> String {
    lines.iter().map(|text| format!("{text}\n\n")).collect()
}

fn hex(text: &str) -> String {
    text.bytes().map(|byte| format!("{byte:02X}")).collect()
}

fn connection() -> Connection {
    let mut connection = Connection::test_insecure();

    connection.user = "DEVUSER".to_owned();
    connection.runner_prefix = PREFIX.to_owned();

    connection
}

struct RecordingFactories {
    sap: Shared,
    languages: Rc<RefCell<Vec<Option<String>>>>,
}

impl Factories for RecordingFactories {
    fn adt(&mut self, connection: &Connection) -> Opened {
        self.languages
            .borrow_mut()
            .push(connection.http_language.clone());

        http_session(&self.sap)
    }

    fn rfc(&mut self, _: &Connection) -> Opened {
        unreachable!("no RFC session in this test")
    }

    fn rfc_library(&mut self, _: &Connection) -> Result<RfcLibraryInfo, String> {
        unreachable!("no library")
    }

    fn rfc_ping(&mut self, _: &Connection) -> Result<(), TransportError> {
        unreachable!("no ping")
    }
}

fn cycle_input<'a>(build: &'a dyn Fn(&str, OutType) -> Result<String, String>) -> CycleInput<'a> {
    CycleInput {
        operation: "deploy MSAG",
        sid: "DEV",
        client: "100",
        conn: "dev",
        prefix: PREFIX,
        user: "DEVUSER",
        language: "EN",
        backend: BackendKind::AdtHttp,
        rfc_available: true,
        build,
    }
}

/// A virtual clock for the wait on the message class. The hook runs once, in the first wait.
struct FakeClock {
    now: Duration,
    waits: usize,
    hook: Option<Box<dyn FnMut()>>,
}

impl FakeClock {
    fn new() -> Self {
        Self {
            now: Duration::ZERO,
            waits: 0,
            hook: None,
        }
    }

    fn on_first_wait(mut self, hook: impl FnMut() + 'static) -> Self {
        self.hook = Some(Box::new(hook));

        self
    }
}

impl Clock for FakeClock {
    fn wait(&mut self, duration: Duration, abort: &dyn Fn() -> bool) -> bool {
        self.waits += 1;

        if self.waits == 1
            && let Some(hook) = self.hook.as_mut()
        {
            hook();
        }

        if abort() {
            return false;
        }

        self.now += duration;

        true
    }

    fn elapsed(&self) -> Duration {
        self.now
    }
}

thread_local! {
    /// The SAP of the current write. The announcer must be `Send` and `Sync`, so it cannot hold
    /// the SAP itself.
    static WATCHED: RefCell<Option<Shared>> = const { RefCell::new(None) };
    /// Each announced line, with the number of classes SAP held at that moment.
    static ANNOUNCED: RefCell<Vec<(usize, String)>> = const { RefCell::new(Vec::new()) };
}

fn note_announcement(line: &str) {
    let held = WATCHED.with(|sap| {
        sap.borrow()
            .as_ref()
            .map_or(0, |sap| sap.borrow().classes.len())
    });

    ANNOUNCED.with(|seen| seen.borrow_mut().push((held, line.to_owned())));
}

#[test]
fn msag_runner_fake_runs_an_msag_payload_through_the_cycle() {
    let now = Rc::new(Cell::new(Duration::ZERO));
    let sap = new_sap(true, &now, Box::new(|_| World::default()));
    let messages = [
        MsagMessage {
            number: "001",
            text: "First",
        },
        MsagMessage {
            number: "002",
            text: "Second",
        },
    ];
    let request = MsagRequest {
        nonce: NONCE,
        user: "DEVUSER",
        expires: "20261120103045",
        name: "ZMSG",
        language: "E",
        package: "ZPKG",
        tr: Some("ZREQ"),
        messages: &messages,
    };
    let payload = encode_msag(&request).expect("encoded");
    let lines = ["001 done".to_owned(), "002 done".to_owned()];

    sap.borrow_mut().reply_with = Some(msag_reply_with(&lines, "ACTIVE"));

    let build = |name: &str, _: OutType| generate(&MSAG_TEMPLATE, name, &payload);
    let input = cycle_input(&build);
    let mut scope = ClassScope::default();
    let cancel = CancelFlag::new();
    let mut open = || http_session(&sap);
    let mut run = run_cycle_in(
        &mut scope,
        &input,
        &mut open,
        PostRoute::Cycle,
        &cancel,
        &CycleExtras::default(),
    );
    let nonce = Nonce::parse(NONCE).expect("nonce");

    assert_eq!(settle(&mut run, &nonce, RunMode::Msag), None);

    let RunnerEnd::Posted(response) = &run.end else {
        panic!("expected a posted run, got {:?}", run.end);
    };
    assert_eq!(response.status, 200);

    let body = String::from_utf8_lossy(&response.body);
    let Parsed::Complete(report) = parse_post_reply(&nonce, RunMode::Msag, response.status, &body)
    else {
        panic!("expected a complete report");
    };

    assert_eq!(
        (report.mode, report.status),
        (RunMode::Msag, RunStatus::Active)
    );
    let read: Vec<&str> = report.lines.iter().map(|line| line.as_str()).collect();
    assert_eq!(read, ["001 done", "002 done"]);

    let closed = scope.close(&input, &mut open, &cancel);
    assert!(closed.leftover.is_none(), "{:?}", closed.leftover);
    assert!(sap.borrow().classes.is_empty());
}

#[test]
fn msag_result_of_a_complete_reply_gives_the_done_numbers_and_the_notes() {
    let asked = strings(&["001", "002"]);
    let nonce = Nonce::parse(NONCE).expect("nonce");
    let body = framed(&[
        "unbound text".to_owned(),
        line("BEGIN:MSAG"),
        line(&format!("LINE:{}", hex("001 done"))),
        line(&format!("LINE:{}", hex("002 done"))),
        line(&format!("MSG:W:{}", hex("message stored"))),
        line("STATUS:ACTIVE"),
        line(&format!("END:{}", 5)),
    ]);
    let end = RunnerEnd::Posted(Response::text(200, body));

    let (outcome, notes) = msag_result(&asked, &end, &nonce);

    assert_eq!(
        outcome,
        Outcome::Done {
            done: asked.clone(),
        }
    );
    assert_eq!(
        notes,
        strings(&[
            "W: ignored output line 1 (not bound to this run)",
            "W: message stored",
        ])
    );
}

#[test]
fn msag_result_of_a_lost_reply_leaves_every_number_not_done() {
    let asked = strings(&["001", "002"]);
    let nonce = Nonce::parse(NONCE).expect("nonce");
    let lost = Outcome::Unfinished {
        done: Vec::new(),
        not_done: asked.clone(),
        reason: "the runner reply was lost or cut".to_owned(),
    };
    let post_lost =
        RunnerEnd::PostUncertain(TransportError::PostSendUncertain("no reply".to_owned()));

    let (outcome, notes) = msag_result(&asked, &post_lost, &nonce);

    assert_eq!(outcome, lost);
    assert!(notes.is_empty());

    let cut = framed(&["unbound text".to_owned(), line("BEGIN:MSAG")]);
    let uncertain = RunnerEnd::Posted(Response::text(200, cut));

    let (outcome, notes) = msag_result(&asked, &uncertain, &nonce);

    assert_eq!(outcome, lost);
    assert_eq!(
        notes,
        strings(&["W: ignored output line 1 (not bound to this run)"])
    );
}

#[test]
fn msag_result_when_nothing_ran_names_the_cause() {
    let asked = strings(&["001", "002"]);
    let nonce = Nonce::parse(NONCE).expect("nonce");
    let cases = [
        (
            RunnerEnd::Posted(Response::text(403, "")),
            "ERROR: the classrun reply was HTTP 403",
            1,
        ),
        (
            RunnerEnd::Rejected("runner activate failed: boom".to_owned()),
            "ERROR: runner activate failed: boom",
            1,
        ),
        (
            RunnerEnd::Stop("deploy MSAG cannot use the classrun runner: boom".to_owned()),
            "STOP: deploy MSAG cannot use the classrun runner: boom",
            2,
        ),
        (
            RunnerEnd::Interrupted,
            "CANCELED: interrupted before the classrun POST; nothing ran",
            130,
        ),
        (
            RunnerEnd::NotStarted(TransportError::PreSendConnectivity("no route".to_owned())),
            "ERROR: pre-send connectivity failure: no route",
            1,
        ),
    ];

    for (end, line, code) in cases {
        let (outcome, notes) = msag_result(&asked, &end, &nonce);

        assert_eq!(
            outcome,
            Outcome::NothingWritten {
                line: line.to_owned(),
                code,
            },
            "{line}"
        );
        assert!(notes.is_empty(), "{line}");
    }
}

#[test]
fn msag_result_rejected_before_any_message_line_wrote_nothing() {
    let asked = strings(&["001", "002"]);
    let nonce = Nonce::parse(NONCE).expect("nonce");
    let body = framed(&[
        "unbound text".to_owned(),
        line("BEGIN:MSAG"),
        line(&format!("MSG:W:{}", hex("message stored"))),
        line(&format!("MSG:E:{}", hex("The payload has expired"))),
        line("STATUS:REJECTED"),
        line(&format!("END:{}", 4)),
    ]);
    let end = RunnerEnd::Posted(Response::text(200, body));

    let (outcome, notes) = msag_result(&asked, &end, &nonce);

    assert_eq!(
        outcome,
        Outcome::NothingWritten {
            line: "ERROR: The payload has expired".to_owned(),
            code: 1,
        }
    );
    assert_eq!(
        notes,
        strings(&[
            "W: ignored output line 1 (not bound to this run)",
            "W: message stored",
        ])
    );
}

#[test]
fn msag_result_stays_unfinished_when_a_write_may_have_happened() {
    let asked = strings(&["001", "002"]);
    let nonce = Nonce::parse(NONCE).expect("nonce");
    let posted = |lines: &[String]| RunnerEnd::Posted(Response::text(200, framed(lines)));
    let cases = [
        (
            RunnerEnd::Rejected("runner POST failed: no authorization for ZMSG".to_owned()),
            strings(&[]),
            strings(&["001", "002"]),
            "runner POST failed: no authorization for ZMSG",
            Vec::new(),
        ),
        (
            posted(&[line("BEGIN:MSAG"), line("STATUS:ACTIVE"), line("END:2")]),
            strings(&[]),
            strings(&["001", "002"]),
            "no line for 001, 002",
            Vec::new(),
        ),
        (
            posted(&[
                line("BEGIN:MSAG"),
                line(&format!("LINE:{}", hex("001 failed"))),
                line(&format!("MSG:E:{}", hex("write failed"))),
                line("STATUS:REJECTED"),
                line("END:4"),
            ]),
            strings(&[]),
            strings(&["001", "002"]),
            "001 failed",
            strings(&["W: write failed"]),
        ),
        (
            posted(&[
                line("BEGIN:MSAG"),
                line(&format!("LINE:{}", hex("001 done"))),
                line(&format!("MSG:E:{}", hex("write failed"))),
                line("STATUS:REJECTED"),
                line("END:4"),
            ]),
            strings(&["001"]),
            strings(&["002"]),
            "runner status REJECTED",
            strings(&["W: write failed"]),
        ),
        (
            posted(&[line("BEGIN:MSAG"), line("STATUS:REJECTED"), line("END:2")]),
            strings(&[]),
            strings(&["001", "002"]),
            "runner status REJECTED",
            Vec::new(),
        ),
    ];

    for (end, done, not_done, reason, expected_notes) in cases {
        let (outcome, notes) = msag_result(&asked, &end, &nonce);

        assert_eq!(
            outcome,
            Outcome::Unfinished {
                done,
                not_done,
                reason: reason.to_owned(),
            },
            "{reason}"
        );
        assert_eq!(notes, expected_notes, "{reason}");
    }
}

#[test]
fn msag_runner_sends_at_most_one_post_when_nothing_was_written() {
    let now = Rc::new(Cell::new(Duration::ZERO));
    let sap = new_sap(true, &now, Box::new(|_| World::default()));
    sap.borrow_mut()
        .post_replies
        .push_back(PostReply::Status(405, "method not allowed".to_owned()));
    let languages = Rc::new(RefCell::new(Vec::new()));
    let mut factories = RecordingFactories {
        sap: sap.clone(),
        languages: languages.clone(),
    };
    let connection = connection();
    let cancel = CancelFlag::new();
    let mut clock = FakeClock::new();
    let messages = [("001", "First"), ("002", "Second")];

    let result = msag_write(MsagWrite {
        connection: &connection,
        backend: BackendKind::AdtHttp,
        master: "EN",
        factories: &mut factories,
        name: "ZMSG",
        package: "ZPKG",
        tr: Some("ZREQ"),
        messages: &messages,
        now: 1_800_000_000,
        cancel: &cancel,
        announce: None,
        clock: &mut clock,
    })
    .expect("the call ran");

    assert_eq!(
        result.outcome,
        Outcome::NothingWritten {
            line: "ERROR: the classrun reply was HTTP 405".to_owned(),
            code: 1,
        }
    );
    assert_eq!(sap.borrow().posts, 1);

    let now = Rc::new(Cell::new(Duration::ZERO));
    let sap = new_sap(true, &now, Box::new(|_| World::default()));
    let languages = Rc::new(RefCell::new(Vec::new()));
    let mut factories = RecordingFactories {
        sap: sap.clone(),
        languages: languages.clone(),
    };
    let cancel = CancelFlag::new();

    cancel.set();
    let result = msag_write(MsagWrite {
        connection: &connection,
        backend: BackendKind::AdtHttp,
        master: "EN",
        factories: &mut factories,
        name: "ZMSG",
        package: "ZPKG",
        tr: Some("ZREQ"),
        messages: &messages,
        now: 1_800_000_000,
        cancel: &cancel,
        announce: None,
        clock: &mut clock,
    })
    .expect("the call ran");

    assert_eq!(
        result.outcome,
        Outcome::NothingWritten {
            line: "CANCELED: interrupted before the classrun POST; nothing ran".to_owned(),
            code: 130,
        }
    );
    assert_eq!(sap.borrow().posts, 0);
    assert_eq!(sap.borrow().sessions, 0);
}

#[test]
fn msag_runner_writes_all_messages_with_user_and_expiry_and_keeps_the_class_until_close() {
    let now = Rc::new(Cell::new(Duration::ZERO));
    let sap = new_sap(true, &now, Box::new(|_| World::default()));
    let languages = Rc::new(RefCell::new(Vec::new()));
    let mut factories = RecordingFactories {
        sap: sap.clone(),
        languages: languages.clone(),
    };
    let connection = connection();
    let cancel = CancelFlag::new();
    let mut clock = FakeClock::new();
    let messages = [("001", "First"), ("002", "Second")];
    let now_unix = 1_800_000_000;
    sap.borrow_mut().reply_with = Some(msag_reply_with(&["001 done", "002 done"], "ACTIVE"));

    let result = msag_write(MsagWrite {
        connection: &connection,
        backend: BackendKind::AdtHttp,
        master: "EN",
        factories: &mut factories,
        name: "ZMSG",
        package: "ZPKG",
        tr: Some("ZREQ"),
        messages: &messages,
        now: now_unix,
        cancel: &cancel,
        announce: None,
        clock: &mut clock,
    })
    .expect("the write ran");

    assert_eq!(sap.borrow().posts, 1);
    let payload = payload_of(&sap.borrow().posted[0]);
    let lines: Vec<&str> = payload.lines().collect();
    let expires = format!("EXPIRES={}", expiry(now_unix, BackendKind::AdtHttp, 0));
    assert!(lines.contains(&"LANG=E"), "{payload}");
    assert!(lines.contains(&"USER=DEVUSER"), "{payload}");
    assert!(lines.contains(&expires.as_str()), "{payload}");
    assert!(lines.contains(&"MSG=001=First"), "{payload}");
    assert!(lines.contains(&"MSG=002=Second"), "{payload}");
    assert!(
        languages
            .borrow()
            .iter()
            .all(|language| language.as_deref() == Some("EN")),
        "{:?}",
        languages.borrow()
    );
    assert_eq!(
        result.outcome,
        Outcome::Done {
            done: strings(&["001", "002"]),
        }
    );
    assert_eq!(sap.borrow().classes.len(), 1);
    assert!(!result.retired);

    let closed = result.close();

    assert!(closed.leftovers.is_empty(), "{:?}", closed.leftovers);
    assert!(!closed.left_a_class);
    assert!(sap.borrow().classes.is_empty());
    assert_eq!(languages.borrow().len(), sap.borrow().sessions);
    assert!(
        languages
            .borrow()
            .iter()
            .all(|language| language.as_deref() == Some("EN")),
        "{:?}",
        languages.borrow()
    );
}

#[test]
fn msag_runner_refuses_a_call_with_no_message_before_any_session() {
    let now = Rc::new(Cell::new(Duration::ZERO));
    let sap = new_sap(true, &now, Box::new(|_| World::default()));
    let languages = Rc::new(RefCell::new(Vec::new()));
    let mut factories = RecordingFactories {
        sap: sap.clone(),
        languages: languages.clone(),
    };
    let connection = connection();
    let cancel = CancelFlag::new();
    let mut clock = FakeClock::new();

    let error = msag_write(MsagWrite {
        connection: &connection,
        backend: BackendKind::AdtHttp,
        master: "EN",
        factories: &mut factories,
        name: "ZMSG",
        package: "ZPKG",
        tr: Some("ZREQ"),
        messages: &[],
        now: 1_800_000_000,
        cancel: &cancel,
        announce: None,
        clock: &mut clock,
    })
    .err()
    .expect("refused");

    assert_eq!(error, "an MSAG payload needs at least one message");
    assert_eq!(sap.borrow().sessions, 0);
    assert!(sap.borrow().log.is_empty());
    assert!(languages.borrow().is_empty());
}

#[test]
fn msag_runner_lost_reply_leaves_every_number_not_done_and_the_close_sends_nothing() {
    for (label, reply) in [
        ("lost reply", PostReply::Lost),
        ("cut reply", PostReply::Output(String::new())),
    ] {
        let now = Rc::new(Cell::new(Duration::ZERO));
        let sap = new_sap(true, &now, Box::new(|_| World::default()));
        sap.borrow_mut().post_replies.push_back(reply);
        let languages = Rc::new(RefCell::new(Vec::new()));
        let mut factories = RecordingFactories {
            sap: sap.clone(),
            languages: languages.clone(),
        };
        let connection = connection();
        let cancel = CancelFlag::new();
        let mut clock = FakeClock::new();
        let messages = [("001", "First"), ("002", "Second")];

        let result = msag_write(MsagWrite {
            connection: &connection,
            backend: BackendKind::AdtHttp,
            master: "EN",
            factories: &mut factories,
            name: "ZMSG",
            package: "ZPKG",
            tr: Some("ZREQ"),
            messages: &messages,
            now: 1_800_000_000,
            cancel: &cancel,
            announce: None,
            clock: &mut clock,
        })
        .expect("the call ran");

        assert_eq!(sap.borrow().posts, 1, "{label}");
        let log = sap.borrow().log.clone();
        let post_at = log
            .iter()
            .position(|(_, line)| line.starts_with("POST /sap/bc/adt/oo/classrun/"))
            .expect("the classrun POST");
        let reads = log[post_at + 1..]
            .iter()
            .filter(|(_, line)| line == "GET /sap/bc/adt/messageclass/zmsg")
            .count();
        assert_eq!(reads, 2, "{label}: {log:?}");
        assert_eq!(
            result.outcome,
            Outcome::Unfinished {
                done: Vec::new(),
                not_done: strings(&["001", "002"]),
                reason: "the runner reply was lost or cut".to_owned(),
            },
            "{label}"
        );
        assert!(result.retired, "{label}");
        assert!(
            result
                .notes
                .iter()
                .any(|note| note.contains("the classrun status is uncertain")),
            "{label}: {:?}",
            result.notes
        );
        assert!(
            result
                .runner_line
                .as_deref()
                .is_some_and(|line| line.contains("retired, left in SAP")),
            "{label}: {:?}",
            result.runner_line
        );
        assert_eq!(sap.borrow().classes.len(), 1, "{label}");
        let name = sap
            .borrow()
            .classes
            .keys()
            .next()
            .expect("the runner class")
            .clone();
        let left = format!(
            "RUNNER_LEFTOVER: {name}\nhint: the classrun of this class may still be in progress; delete the class only after that run has ended"
        );
        let sessions = sap.borrow().sessions;
        let requests = sap.borrow().log.len();

        let closed = result.close();

        assert_eq!(closed.leftovers, vec![left], "{label}");
        assert!(closed.left_a_class, "{label}");
        assert_eq!(sap.borrow().sessions, sessions, "{label}");
        assert_eq!(sap.borrow().log.len(), requests, "{label}");
        assert_eq!(sap.borrow().posts, 1, "{label}");
        assert_eq!(sap.borrow().classes.len(), 1, "{label}");
    }
}

#[test]
fn msag_runner_waits_then_announces_and_keeps_the_class_of_a_lost_reply() {
    // Case 1: the wait settles and the close announces the leftover.
    let now = Rc::new(Cell::new(Duration::ZERO));
    let sap = new_sap(true, &now, Box::new(|_| World::default()));
    sap.borrow_mut().post_replies.push_back(PostReply::Lost);
    let languages = Rc::new(RefCell::new(Vec::new()));
    let mut factories = RecordingFactories {
        sap: sap.clone(),
        languages: languages.clone(),
    };
    let connection = connection();
    let cancel = CancelFlag::new();
    let mut clock = FakeClock::new();
    let messages = [("001", "First"), ("002", "Second")];

    WATCHED.with(|watched| *watched.borrow_mut() = Some(sap.clone()));
    ANNOUNCED.with(|seen| seen.borrow_mut().clear());

    let result = msag_write(MsagWrite {
        connection: &connection,
        backend: BackendKind::AdtHttp,
        master: "EN",
        factories: &mut factories,
        name: "ZMSG",
        package: "ZPKG",
        tr: Some("ZREQ"),
        messages: &messages,
        now: 1_800_000_000,
        cancel: &cancel,
        announce: Some(note_announcement),
        clock: &mut clock,
    })
    .expect("the call ran");

    assert!(result.retired);
    assert_eq!(
        result.outcome,
        Outcome::Unfinished {
            done: Vec::new(),
            not_done: strings(&["001", "002"]),
            reason: "the runner reply was lost or cut".to_owned(),
        }
    );
    let name = sap
        .borrow()
        .classes
        .keys()
        .next()
        .expect("the runner class")
        .clone();
    let before_close = ANNOUNCED.with(|seen| seen.borrow().clone());

    assert_eq!(before_close.len(), 1, "{before_close:?}");
    assert_eq!(before_close[0].0, 0, "{before_close:?}");
    assert!(
        before_close[0]
            .1
            .starts_with("I: creating the temporary runner class "),
        "{before_close:?}"
    );
    assert!(before_close[0].1.contains(&name), "{before_close:?}");

    let left = format!(
        "RUNNER_LEFTOVER: {name}\nhint: the classrun of this class may still be in progress; delete the class only after that run has ended"
    );
    let closed = result.close();

    assert!(closed.leftovers.is_empty(), "{:?}", closed.leftovers);
    assert!(closed.left_a_class);
    let after_close = ANNOUNCED.with(|seen| seen.borrow().clone());

    assert_eq!(after_close.len(), 2, "{after_close:?}");
    assert_eq!(after_close[1].1, left);
    assert_eq!(sap.borrow().classes.len(), 1);

    // Case 2: the class reads fail, so the wait gives up after 120 s.
    let now = Rc::new(Cell::new(Duration::ZERO));
    let sap = new_sap(true, &now, Box::new(|_| World::default()));
    sap.borrow_mut().post_replies.push_back(PostReply::Lost);
    sap.borrow_mut().message_class_fails = true;
    let languages = Rc::new(RefCell::new(Vec::new()));
    let mut factories = RecordingFactories {
        sap: sap.clone(),
        languages: languages.clone(),
    };
    let cancel = CancelFlag::new();
    let mut clock = FakeClock::new();

    let result = msag_write(MsagWrite {
        connection: &connection,
        backend: BackendKind::AdtHttp,
        master: "EN",
        factories: &mut factories,
        name: "ZMSG",
        package: "ZPKG",
        tr: Some("ZREQ"),
        messages: &messages,
        now: 1_800_000_000,
        cancel: &cancel,
        announce: None,
        clock: &mut clock,
    })
    .expect("the call ran");

    assert!(result.retired);
    assert_eq!(
        result.outcome,
        Outcome::Unfinished {
            done: Vec::new(),
            not_done: strings(&["001", "002"]),
            reason: "the runner reply was lost or cut, and two equal reads of the class were not seen in 120 s".to_owned(),
        }
    );

    // Case 3: a second interrupt skips the wait before any read.
    let now = Rc::new(Cell::new(Duration::ZERO));
    let sap = new_sap(true, &now, Box::new(|_| World::default()));
    sap.borrow_mut().post_replies.push_back(PostReply::Lost);
    let languages = Rc::new(RefCell::new(Vec::new()));
    let mut factories = RecordingFactories {
        sap: sap.clone(),
        languages: languages.clone(),
    };
    let cancel = CancelFlag::new();
    let hook_flag = cancel.clone();
    let mut clock = FakeClock::new().on_first_wait(move || {
        hook_flag.on_interrupt();
        hook_flag.on_interrupt();
    });

    let result = msag_write(MsagWrite {
        connection: &connection,
        backend: BackendKind::AdtHttp,
        master: "EN",
        factories: &mut factories,
        name: "ZMSG",
        package: "ZPKG",
        tr: Some("ZREQ"),
        messages: &messages,
        now: 1_800_000_000,
        cancel: &cancel,
        announce: None,
        clock: &mut clock,
    })
    .expect("the call ran");

    assert!(result.retired);
    assert_eq!(
        result.outcome,
        Outcome::Unfinished {
            done: Vec::new(),
            not_done: strings(&["001", "002"]),
            reason: "the runner reply was lost or cut, and the wait for the class was interrupted"
                .to_owned(),
        }
    );
    assert_eq!(sap.borrow().count("GET /sap/bc/adt/messageclass/zmsg"), 0);

    // Case 4: a complete rejected reply needs no wait and keeps nothing on close.
    let now = Rc::new(Cell::new(Duration::ZERO));
    let sap = new_sap(true, &now, Box::new(|_| World::default()));
    sap.borrow_mut().reply_with = Some(msag_reply_with(&["001 failed"], "REJECTED"));
    let languages = Rc::new(RefCell::new(Vec::new()));
    let mut factories = RecordingFactories {
        sap: sap.clone(),
        languages: languages.clone(),
    };
    let cancel = CancelFlag::new();
    let mut clock = FakeClock::new();

    let result = msag_write(MsagWrite {
        connection: &connection,
        backend: BackendKind::AdtHttp,
        master: "EN",
        factories: &mut factories,
        name: "ZMSG",
        package: "ZPKG",
        tr: Some("ZREQ"),
        messages: &messages,
        now: 1_800_000_000,
        cancel: &cancel,
        announce: None,
        clock: &mut clock,
    })
    .expect("the call ran");

    assert!(!result.retired);
    assert_eq!(
        result.outcome,
        Outcome::Unfinished {
            done: Vec::new(),
            not_done: strings(&["001", "002"]),
            reason: "001 failed".to_owned(),
        }
    );
    assert_eq!(sap.borrow().count("GET /sap/bc/adt/messageclass/zmsg"), 0);
    assert_eq!(sap.borrow().classes.len(), 1);

    let closed = result.close();

    assert!(closed.leftovers.is_empty(), "{:?}", closed.leftovers);
    assert!(!closed.left_a_class);
    assert!(sap.borrow().classes.is_empty());
}
