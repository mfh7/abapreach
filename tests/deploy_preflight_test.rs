mod common;
mod replay;

use abapreach::backend::Failure;
use abapreach::config::Connection;
use abapreach::domain::Status;
use abapreach::hash::source_hash;
use abapreach::operation::deploy::{
    CancelFlag, DeployInput, DeployProg, DeploySource, encode_lock_handle,
};
use abapreach::transport::rfc::{FakeRfcApi, RfcEndpointResponse, RfcTransport};
use abapreach::transport::{Response, TransportError};
use replay::{Step, fx, no_inactive, replay};
use std::collections::BTreeMap;

const FIXTURE: &str = "dev-750-rfc.json";
const V1_HASH: &str = "63886692bf652fa419147f746d6b7760d6c991606fa9603d8ade3caf08ac7c64";

fn input(source: &[&str], base: Option<&str>) -> DeployInput {
    DeployInput {
        name: "YTEST_ABAPREACH01".to_owned(),
        source: DeploySource::Full(source.iter().map(|line| (*line).to_owned()).collect()),
        base: base.map(str::to_owned),
        simulate: true,
        tr: None,
    }
}

fn v1(base: Option<&str>) -> DeployInput {
    input(&["REPORT ytest_abapreach01.", "", "WRITE / 'v1'."], base)
}

fn v2() -> DeployInput {
    input(&["REPORT ytest_abapreach01.", "", "WRITE / 'v2'."], None)
}

fn changed_reread() -> Step {
    Step::ReplyTo(6, Ok(Response::text(200, "REPORT changed.\n")))
}

#[test]
fn no_change_replays_fixture_v1_and_includes_tls_warning() {
    let mut transport = replay(FIXTURE, vec![fx(6)]);
    let outcome = DeployProg::run(&mut transport, v1(None), Some(&Connection::test_insecure()));

    let DeploySource::Full(source) = v1(None).source else {
        unreachable!("v1 is a full source")
    };

    assert_eq!(source_hash(&source), V1_HASH);
    assert_eq!(outcome.exit, 0);
    assert_eq!(outcome.status, None);
    assert_eq!(
        outcome.stdout,
        "WARNING: connection DEV_100 uses insecure TLS or HTTP.\nno changes"
    );
    assert_eq!(transport.calls.len(), 1);
    assert_eq!(transport.closes, 1);
    transport.assert_finished();
}

#[test]
fn a_failed_session_end_after_no_changes_does_not_warn_about_a_lock() {
    let mut transport = replay(FIXTURE, vec![fx(6)])
        .failing_close(TransportError::PostSendUncertain("gone".to_owned()));
    let outcome = DeployProg::run(&mut transport, v1(None), None);

    assert_eq!(outcome.exit, 0);
    assert_eq!(
        outcome.stderr,
        "W: session close failed: post-send outcome uncertain: gone"
    );
    assert!(!outcome.stderr.contains("may remain"));
    transport.assert_finished();
}

#[test]
fn a_failed_session_end_after_an_unsent_lock_does_not_warn_about_a_lock() {
    let mut transport = replay(
        FIXTURE,
        vec![
            fx(6),
            no_inactive(),
            Step::Any(Err(TransportError::PreSendConnectivity(
                "no route".to_owned(),
            ))),
        ],
    )
    .failing_close(TransportError::PostSendUncertain("gone".to_owned()));
    let outcome = DeployProg::run(&mut transport, v2(), None);

    assert_eq!(outcome.exit, 1);
    assert_eq!(
        outcome.stderr,
        concat!(
            "ERROR: pre-send connectivity failure: no route\n",
            "W: session close failed: post-send outcome uncertain: gone"
        )
    );
    assert!(!outcome.stderr.contains("may remain"));
    transport.assert_finished();
}

#[test]
fn initial_base_mismatch_stops_before_lock() {
    let mut transport = replay(FIXTURE, vec![fx(6)]);
    let outcome = DeployProg::run(&mut transport, v1(Some("00")), None);

    assert_eq!(outcome.exit, 2);
    assert!(outcome.stderr.starts_with("STOP: live changed:"));
    assert!(outcome.stderr.contains(V1_HASH));
    assert!(outcome.stderr.contains("--base 00"));
    assert_eq!(transport.calls.len(), 1);
    transport.assert_finished();

    let mut transport = replay(FIXTURE, vec![fx(6)]);
    let outcome = DeployProg::run(&mut transport, v1(Some(V1_HASH)), None);

    assert_eq!((outcome.exit, outcome.stdout.as_str()), (0, "no changes"));
}

#[test]
fn a_wrong_base_stop_names_the_hash_form() {
    let mut transport = replay(FIXTURE, vec![fx(6)]);
    let wrong = "a".repeat(64);
    let outcome = DeployProg::run(&mut transport, v1(Some(&wrong)), None);

    assert_eq!(outcome.exit, 2);
    assert_eq!(
        outcome.stderr,
        format!(
            "STOP: live changed: live hash {V1_HASH} != --base {wrong} (--base takes the hash \
             that read prints, not the sha256 of a file)"
        )
    );
    assert_eq!(transport.calls.len(), 1);
    transport.assert_finished();
}

#[test]
fn diff_and_live_hash_precede_locked_reread_and_unlock() {
    let mut transport = replay(
        FIXTURE,
        vec![fx(6), no_inactive(), fx(7), changed_reread(), fx(9)],
    );
    let outcome = DeployProg::run(&mut transport, v2(), None);
    let position = |needle: &str| outcome.stdout.find(needle).unwrap();

    assert_eq!(outcome.exit, 2);
    assert!(
        outcome
            .stderr
            .starts_with("STOP: live changed since initial read")
    );
    assert!(outcome.stdout.starts_with("--- live\n+++ file\n@@"));
    assert!(position("@@") < position("live hash"));
    assert!(outcome.stdout.contains("-WRITE / 'v1'.\n+WRITE / 'v2'."));
    assert!(outcome.stdout.ends_with(&format!("live hash {V1_HASH}")));
    assert_eq!(
        transport
            .uris()
            .iter()
            .map(|call| call.split('?').next().unwrap())
            .collect::<Vec<_>>(),
        vec![
            "GET /sap/bc/adt/programs/programs/ytest_abapreach01/source/main",
            "GET /sap/bc/adt/programs/programs/ytest_abapreach01/source/main/versions",
            "POST /sap/bc/adt/programs/programs/ytest_abapreach01",
            "GET /sap/bc/adt/programs/programs/ytest_abapreach01/source/main",
            "POST /sap/bc/adt/programs/programs/ytest_abapreach01",
        ]
    );
    assert_eq!(transport.closes, 1);
    transport.assert_finished();
}

#[test]
fn cancel_after_lock_unlocks_and_closes() {
    let mut transport = replay(FIXTURE, vec![fx(6), no_inactive(), fx(7), fx(9)]);
    let cancel = CancelFlag::new();

    cancel.set();

    let outcome = DeployProg::run_with_cancel(&mut transport, v2(), &cancel);

    assert_eq!(outcome.exit, 130);
    assert!(outcome.stderr.starts_with("CANCELED"));
    assert!(
        transport
            .calls
            .last()
            .unwrap()
            .uri
            .contains("_action=UNLOCK")
    );
    assert_eq!(transport.closes, 1);
    transport.assert_finished();
}

#[test]
fn invalid_input_stops_before_any_request() {
    let long = "x".repeat(256);
    let mut transport = replay(FIXTURE, vec![]);
    let outcome = DeployProg::run(&mut transport, input(&[&long], None), None);

    assert_eq!(outcome.exit, 2);
    assert!(outcome.stderr.starts_with("STOP: line 1 length 256"));
    assert!(transport.calls.is_empty());
}

#[test]
fn failure_class_and_fallback_permission_follow_the_failing_request() {
    let run = |steps: Vec<Step>| {
        let mut transport = replay(FIXTURE, steps);

        DeployProg::run_classified(&mut transport, v2(), None, &CancelFlag::new())
    };
    let pre_send = || Err(TransportError::PreSendConnectivity("no route".to_owned()));

    let first = run(vec![Step::Any(pre_send())]);

    assert_eq!(first.failure, Some(Failure::PreSendConnectivity));
    assert!(first.fallback_allowed);
    assert_eq!(first.outcome.exit, 1);
    assert!(
        first
            .outcome
            .stderr
            .starts_with("ERROR: pre-send connectivity failure")
    );

    let later = run(vec![fx(6), no_inactive(), Step::Any(pre_send())]);

    assert_eq!(later.failure, Some(Failure::PreSendConnectivity));
    assert!(later.fallback_allowed);

    let uncertain = run(vec![Step::Any(Err(TransportError::PostSendUncertain(
        "x".to_owned(),
    )))]);

    assert_eq!(uncertain.failure, Some(Failure::PostSendUncertain));
    assert!(!uncertain.fallback_allowed);

    let denied = run(vec![Step::Any(Ok(Response::empty(401)))]);

    assert_eq!(denied.failure, Some(Failure::Authorization));
    assert!(!denied.fallback_allowed);
    assert_eq!(denied.outcome.exit, 1);
    assert_eq!(
        denied.outcome.stderr,
        "ERROR: authorization failed: HTTP 401"
    );
}

#[test]
fn rejected_lock_is_reported_without_unlock() {
    for (status, failure) in [(423, Failure::Conflict), (403, Failure::Validation)] {
        let mut transport = replay(
            FIXTURE,
            vec![fx(6), no_inactive(), Step::Any(Ok(Response::empty(status)))],
        );
        let result = DeployProg::run_classified(&mut transport, v2(), None, &CancelFlag::new());

        assert_eq!(
            result.outcome.status,
            Some(Status::Rejected),
            "HTTP {status}"
        );
        assert_eq!(result.outcome.exit, 1, "HTTP {status}");
        assert!(
            result
                .outcome
                .stdout
                .ends_with(&format!("REJECTED: lock failed: HTTP {status}")),
            "HTTP {status}"
        );
        assert_eq!(result.failure, Some(failure), "HTTP {status}");
        assert_eq!(transport.calls.len(), 3, "HTTP {status}");
    }

    let mut transport = replay(
        FIXTURE,
        vec![
            fx(6),
            no_inactive(),
            Step::Any(Ok(Response::text(200, "<DATA/>"))),
        ],
    );
    let outcome = DeployProg::run(&mut transport, v2(), None);

    assert_eq!(outcome.exit, 2);
    assert!(
        outcome
            .stderr
            .starts_with("STOP: unreadable lock response: no LOCK_HANDLE")
    );
    assert!(
        outcome
            .stderr
            .contains("the lock on YTEST_ABAPREACH01 may remain")
    );
    assert_eq!(transport.calls.len(), 3);
}

#[test]
fn an_unreadable_lock_reply_never_claims_the_lock_was_released() {
    let mut transport = replay(
        FIXTURE,
        vec![
            fx(6),
            no_inactive(),
            Step::Any(Ok(Response::text(200, "<DATA/>"))),
        ],
    )
    .failing_close(TransportError::PostSendUncertain("gone".to_owned()));
    let outcome = DeployProg::run(&mut transport, v2(), None);

    // The lock exists and its handle is unknown, so it cannot be released: no claim about it.
    assert_eq!(outcome.exit, 2);
    assert!(
        outcome
            .stderr
            .contains("the lock on YTEST_ABAPREACH01 may remain (the lock handle is unknown)")
    );
    assert!(
        !outcome.stderr.contains("lock was released"),
        "{}",
        outcome.stderr
    );
    assert_eq!(transport.closes, 1);
}

#[test]
fn an_unanswered_lock_and_failed_session_end_warn_that_the_lock_may_remain() {
    let mut transport = replay(
        FIXTURE,
        vec![
            fx(6),
            no_inactive(),
            Step::Any(Err(TransportError::PostSendUncertain(
                "reply lost".to_owned(),
            ))),
        ],
    )
    .failing_close(TransportError::PostSendUncertain("close lost".to_owned()));
    let outcome = DeployProg::run(&mut transport, v2(), None);

    assert_eq!(outcome.exit, 1);
    assert!(
        outcome.stderr.contains(
            "W: the lock request got no reply; a lock on YTEST_ABAPREACH01 may remain, check SM12"
        ),
        "{}",
        outcome.stderr
    );
    assert!(
        outcome.stderr.contains(
            "W: session close failed: post-send outcome uncertain: close lost; a lock on \
             YTEST_ABAPREACH01 may remain, check SM12"
        ),
        "{}",
        outcome.stderr
    );
    assert!(!outcome.stderr.contains("lock was released"));
    assert_eq!(transport.closes, 1);
    transport.assert_finished();
}

#[test]
fn a_refused_lock_and_failed_session_end_do_not_warn_about_a_lock() {
    let mut transport = replay(
        FIXTURE,
        vec![fx(6), no_inactive(), Step::Any(Ok(Response::empty(423)))],
    )
    .failing_close(TransportError::PostSendUncertain("close lost".to_owned()));
    let outcome = DeployProg::run(&mut transport, v2(), None);

    // A refused LOCK creates no lock, so the session-end note must not mention one.
    assert_eq!(outcome.exit, 1);
    assert!(
        outcome.stdout.ends_with("REJECTED: lock failed: HTTP 423"),
        "{}",
        outcome.stdout
    );
    assert_eq!(
        outcome.stderr,
        "W: session close failed: post-send outcome uncertain: close lost"
    );
    assert_eq!(transport.closes, 1);
    transport.assert_finished();
}

#[test]
fn failed_or_uncertain_unlock_forces_exit_1() {
    let failures = [
        (Ok(Response::empty(500)), "UNLOCK FAILED (HTTP 500)"),
        (
            Err(TransportError::PostSendUncertain("reset".to_owned())),
            "UNLOCK FAILED (post-send outcome uncertain: reset)",
        ),
    ];

    for (reply, note) in failures {
        let mut transport = replay(
            FIXTURE,
            vec![
                fx(6),
                no_inactive(),
                fx(7),
                changed_reread(),
                Step::ReplyTo(9, reply),
            ],
        );
        let outcome = DeployProg::run(&mut transport, v2(), None);

        assert_eq!(outcome.exit, 1);
        assert!(
            outcome
                .stderr
                .starts_with("STOP: live changed since initial read")
        );
        assert!(outcome.stderr.contains(note), "{}", outcome.stderr);
        assert!(
            outcome
                .stderr
                .contains("the lock on YTEST_ABAPREACH01 may remain")
        );
        assert_eq!(transport.closes, 1);
    }
}

#[test]
fn lock_handle_is_percent_encoded() {
    assert_eq!(encode_lock_handle("a+b/c="), "a%2Bb%2Fc%3D");
    assert_eq!(encode_lock_handle("AZaz09-_.~"), "AZaz09-_.~");
    assert_eq!(
        encode_lock_handle("qdbcyR6xoaD+xAqwYue9KQ4XHbM="),
        "qdbcyR6xoaD%2BxAqwYue9KQ4XHbM%3D"
    );
}

fn sap_exception(message: &str, localized: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\
         <exc:exception xmlns:exc=\"http://www.sap.com/abapxml/types/communicationframework\">\
         <namespace id=\"com.sap.adt\"/><type id=\"ExceptionResourceNoAccess\"/>\
         <message lang=\"EN\">{message}</message>\
         <localizedMessage lang=\"EN\">{localized}</localizedMessage>\
         <properties/></exc:exception>"
    )
}

#[test]
fn a_refused_lock_names_the_sap_text_over_adt_http() {
    for (status, failure) in [(423, Failure::Conflict), (403, Failure::Validation)] {
        let body = sap_exception(
            "internal-id",
            "User X\n  is currently   editing YTEST_ABAPREACH01",
        );
        let mut transport = replay(
            FIXTURE,
            vec![
                fx(6),
                no_inactive(),
                Step::Any(Ok(Response::text(status, body))),
            ],
        );
        let result = DeployProg::run_classified(&mut transport, v2(), None, &CancelFlag::new());

        assert_eq!(
            result.outcome.status,
            Some(Status::Rejected),
            "HTTP {status}"
        );
        assert_eq!(result.outcome.exit, 1, "HTTP {status}");
        assert!(
            result.outcome.stdout.ends_with(&format!(
                "REJECTED: lock failed: HTTP {status}: User X is currently editing YTEST_ABAPREACH01"
            )),
            "HTTP {status}: {}",
            result.outcome.stdout
        );
        assert!(
            !result.outcome.stdout.contains("internal-id"),
            "HTTP {status}: {}",
            result.outcome.stdout
        );
        assert_eq!(result.failure, Some(failure), "HTTP {status}");
        assert!(!result.fallback_allowed, "HTTP {status}");
        assert_eq!(transport.calls.len(), 3, "HTTP {status}");
        transport.assert_finished();
    }

    let cdata = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\
                 <exc:exception xmlns:exc=\"http://www.sap.com/abapxml/types/communicationframework\">\
                 <localizedMessage lang=\"EN\"><![CDATA[User X\n  is currently   editing YTEST_ABAPREACH01]]></localizedMessage>\
                 </exc:exception>";
    let mut transport = replay(
        FIXTURE,
        vec![
            fx(6),
            no_inactive(),
            Step::Any(Ok(Response::text(403, cdata))),
        ],
    );
    let result = DeployProg::run_classified(&mut transport, v2(), None, &CancelFlag::new());

    assert_eq!(result.outcome.status, Some(Status::Rejected));
    assert!(
        result.outcome.stdout.ends_with(
            "REJECTED: lock failed: HTTP 403: User X is currently editing YTEST_ABAPREACH01"
        ),
        "{}",
        result.outcome.stdout
    );

    let nested = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\
                  <exc:exception xmlns:exc=\"http://www.sap.com/abapxml/types/communicationframework\">\
                  <localizedMessage lang=\"EN\">User X<message>nested-id</message></localizedMessage>\
                  </exc:exception>";
    let mut transport = replay(
        FIXTURE,
        vec![
            fx(6),
            no_inactive(),
            Step::Any(Ok(Response::text(403, nested))),
        ],
    );
    let result = DeployProg::run_classified(&mut transport, v2(), None, &CancelFlag::new());

    assert!(
        result
            .outcome
            .stdout
            .ends_with("REJECTED: lock failed: HTTP 403: User X"),
        "{}",
        result.outcome.stdout
    );
    assert!(
        !result.outcome.stdout.contains("nested-id"),
        "{}",
        result.outcome.stdout
    );

    let with_doctype = |doctype: &str| {
        sap_exception("internal-id", "User X is editing").replacen("?>", &format!("?>{doctype}"), 1)
    };
    let prolog_doctype = with_doctype("<!DOCTYPE exc:exception>");
    let mut transport = replay(
        FIXTURE,
        vec![
            fx(6),
            no_inactive(),
            Step::Any(Ok(Response::text(403, prolog_doctype))),
        ],
    );
    let result = DeployProg::run_classified(&mut transport, v2(), None, &CancelFlag::new());

    assert!(
        result
            .outcome
            .stdout
            .ends_with("REJECTED: lock failed: HTTP 403: User X is editing"),
        "{}",
        result.outcome.stdout
    );

    for suffix in ["\n  ", "<!-- x -->"] {
        let body = format!(
            "{}{suffix}",
            sap_exception("internal-id", "User X is editing")
        );
        let mut transport = replay(
            FIXTURE,
            vec![
                fx(6),
                no_inactive(),
                Step::Any(Ok(Response::text(403, body))),
            ],
        );
        let result = DeployProg::run_classified(&mut transport, v2(), None, &CancelFlag::new());

        assert!(
            result
                .outcome
                .stdout
                .ends_with("REJECTED: lock failed: HTTP 403: User X is editing"),
            "{suffix}: {}",
            result.outcome.stdout
        );
    }
}

#[test]
fn a_refused_lock_names_the_sap_text_over_rfc_sadt() {
    let reply = |status: u16, body: String| RfcEndpointResponse {
        status,
        headers: BTreeMap::new(),
        body: body.into_bytes(),
    };
    let mut transport = RfcTransport::new(FakeRfcApi::with_responses(vec![
        reply(
            200,
            "REPORT ytest_abapreach01.\n\nWRITE / 'v1'.\n".to_owned(),
        ),
        reply(200, replay::NO_INACTIVE_FEED.to_owned()),
        reply(
            403,
            sap_exception(
                "internal-id",
                "User X is currently editing YTEST_ABAPREACH01",
            ),
        ),
    ]));

    let result = DeployProg::run_classified(&mut transport, v2(), None, &CancelFlag::new());

    assert!(
        result.outcome.stdout.ends_with(
            "REJECTED: lock failed: HTTP 403: User X is currently editing YTEST_ABAPREACH01"
        ),
        "{}",
        result.outcome.stdout
    );
    assert_eq!(result.outcome.status, Some(Status::Rejected));
    assert_eq!(result.outcome.exit, 1);
    assert_eq!(result.failure, Some(Failure::Validation));
    assert_eq!(transport.api().counts(), (1, 1, 3));
}

#[test]
fn a_refused_lock_without_a_readable_sap_text_keeps_the_bare_line() {
    let full = sap_exception("internal-id", "User X is editing");
    let second_doctype = full.replacen(
        "?>",
        "?><!DOCTYPE exc:exception><!DOCTYPE exc:exception>",
        1,
    );
    let bodies = [
        String::from(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\
             <exc:exception xmlns:exc=\"http://www.sap.com/abapxml/types/communicationframework\">\
             <namespace id=\"com.sap.adt\"/><type id=\"ExceptionResourceNoAccess\"/>\
             <message lang=\"EN\">internal-id</message><properties/></exc:exception>",
        ),
        sap_exception("internal-id", "   "),
        String::from("<localizedMessage>User X is editing</wrongtag>"),
        String::from("Service temporarily unavailable"),
        full[..full.find("</localizedMessage>").unwrap()].to_owned(),
        full[..full.find("</exc:exception>").unwrap()].to_owned(),
        format!(
            "{}{}",
            sap_exception("internal-id", "User X is editing"),
            "<other/>"
        ),
        format!(
            "{}{}",
            sap_exception("internal-id", "User X is editing"),
            "garbage"
        ),
        format!(
            "{}{}",
            sap_exception("internal-id", "User X is editing"),
            "<![CDATA[ ]]>"
        ),
        format!(
            "{}{}",
            sap_exception("internal-id", "User X is editing"),
            "<?xml version=\"1.0\"?>"
        ),
        format!(
            "{}{}",
            sap_exception("internal-id", "User X is editing"),
            "<!DOCTYPE other>"
        ),
        second_doctype,
        format!(
            "{}{}",
            sap_exception("internal-id", "User X is editing"),
            '\u{00A0}'
        ),
        format!(
            "{}{}",
            sap_exception("internal-id", "User X is editing"),
            "<!-- invalid -- comment -->"
        ),
    ];

    for body in bodies {
        let mut transport = replay(
            FIXTURE,
            vec![
                fx(6),
                no_inactive(),
                Step::Any(Ok(Response::text(403, body))),
            ],
        );
        let result = DeployProg::run_classified(&mut transport, v2(), None, &CancelFlag::new());

        assert!(
            result
                .outcome
                .stdout
                .ends_with("REJECTED: lock failed: HTTP 403"),
            "{}",
            result.outcome.stdout
        );
        assert!(
            !result.outcome.stdout.contains(": HTTP 403:"),
            "{}",
            result.outcome.stdout
        );
    }
}

#[test]
fn a_long_lock_text_is_cut_at_a_word_boundary() {
    let words = |count: usize| {
        let mut words = vec!["aaaa"; count];
        *words.last_mut().unwrap() = "aaaaa";
        words.join(" ")
    };
    let exact = words(40);
    let long = words(52);
    let unbroken = "b".repeat(260);
    let cut_words = vec!["aaaa"; 40].join(" ");

    assert_eq!(exact.chars().count(), 200);
    assert_eq!(long.chars().count(), 260);
    assert_eq!(cut_words.chars().count(), 199);
    assert!(cut_words.ends_with("aaaa"));

    for (localized, expected_end) in [
        (exact.clone(), exact),
        (long, cut_words),
        (unbroken, "(message cut)".to_owned()),
    ] {
        let mut transport = replay(
            FIXTURE,
            vec![
                fx(6),
                no_inactive(),
                Step::Any(Ok(Response::text(
                    403,
                    sap_exception("internal-id", &localized),
                ))),
            ],
        );
        let result = DeployProg::run_classified(&mut transport, v2(), None, &CancelFlag::new());

        assert_eq!(result.outcome.status, Some(Status::Rejected));
        assert!(
            result
                .outcome
                .stdout
                .ends_with(&format!("REJECTED: lock failed: HTTP 403: {expected_end}")),
            "{}",
            result.outcome.stdout
        );
    }
}
