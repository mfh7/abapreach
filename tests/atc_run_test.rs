//! `atc`: the check variant, its name rule, its existence read in `SCICHKV_HD` and the run over
//! one scope.

mod common;

use abapreach::backend::Failure;
use abapreach::domain::Status;
use abapreach::operation::atc::{check_variant, run, run_request};
use abapreach::operation::aunit::{AunitKind, AunitTarget, Scope};
use abapreach::operation::quality::QualityError;
use abapreach::transport::http::HttpTransport;
use abapreach::transport::{Response, TransportError};
use common::{ScriptedTransport, preview};
use std::time::Duration;

const CUSTOMIZING: &str = include_str!("fixtures/m7/atc-customizing.xml");
const RUN_REPLY: &str = include_str!("fixtures/m7/atc-run.xml");
const WORKLIST: &str = include_str!("fixtures/m7/atc-worklist.xml");
const CUSTOMIZING_URI: &str = "/sap/bc/adt/atc/customizing";
const PREVIEW_URI: &str = "/sap/bc/adt/datapreview/ddic?rowNumber=1&ddicEntityName=SCICHKV_HD";
const T000_URI: &str = "/sap/bc/adt/datapreview/ddic?rowNumber=1&ddicEntityName=T000";
const CLASS_URI: &str = "/sap/bc/adt/oo/classes/ytest_abapreach_atc";
const WORKLIST_ID: &str = "00000000000000000000000000000001";
const WORKLISTS_URI: &str = "/sap/bc/adt/atc/worklists?checkVariant=ZVAR";
const RUNS_URI: &str = "/sap/bc/adt/atc/runs?worklistId=00000000000000000000000000000001";
const WORKLIST_READ_URI: &str =
    "/sap/bc/adt/atc/worklists/00000000000000000000000000000001?includeExemptedFindings=false";

type Reply = Result<Response, TransportError>;

fn ok(body: impl AsRef<str>) -> Reply {
    Ok(Response::text(200, body))
}

/// A passing preview of one global `SCICHKV_HD` row.
fn global_row(name: &str) -> Reply {
    ok(preview(&[
        ("CHECKVNAME", &[Some(name)]),
        ("CIUSER", &[None]),
    ]))
}

fn client(category: &str) -> Reply {
    ok(preview(&[("CCCATEGORY", &[Some(category)])]))
}

fn class_scope(name: &str) -> Scope {
    Scope::Object(AunitTarget::new(AunitKind::Clas, name).unwrap())
}

/// The replies of a successful run of one existing class with variant `ZVAR`.
fn successful_run() -> Vec<Reply> {
    vec![
        client("T"),
        ok(""),
        global_row("ZVAR"),
        ok(WORKLIST_ID),
        ok(RUN_REPLY),
        ok(WORKLIST),
    ]
}

fn rejected(error: QualityError) -> String {
    match error {
        QualityError::Rejected(message) => message,
        other => panic!("expected Rejected, got {other:?}"),
    }
}

#[test]
fn a_given_variant_is_checked_in_scichkv_hd_without_a_customizing_read() {
    let mut sap = ScriptedTransport::replies(vec![global_row("ZVAR")]);

    assert_eq!(check_variant(&mut sap, Some("zvar")).unwrap(), "ZVAR");
    assert_eq!(sap.calls.len(), 1);
    assert_eq!(sap.calls[0].method, "POST");
    assert_eq!(sap.calls[0].uri, PREVIEW_URI);
    assert_eq!(
        String::from_utf8(sap.calls[0].body.clone()).unwrap(),
        "SELECT CHECKVNAME, CIUSER FROM SCICHKV_HD WHERE CHECKVNAME = 'ZVAR' AND CIUSER = ' '"
    );
}

#[test]
fn the_default_variant_comes_from_the_customizing_and_is_checked_too() {
    let mut sap = ScriptedTransport::replies(vec![ok(CUSTOMIZING), global_row("DEFAULT")]);

    assert_eq!(check_variant(&mut sap, None).unwrap(), "DEFAULT");
    assert_eq!(sap.calls.len(), 2);
    assert_eq!(sap.calls[0].method, "GET");
    assert_eq!(sap.calls[0].uri, CUSTOMIZING_URI);
    assert_eq!(sap.calls[1].method, "POST");
    assert_eq!(sap.calls[1].uri, PREVIEW_URI);
    assert_eq!(
        String::from_utf8(sap.calls[1].body.clone()).unwrap(),
        "SELECT CHECKVNAME, CIUSER FROM SCICHKV_HD WHERE CHECKVNAME = 'DEFAULT' AND CIUSER = ' '"
    );
}

#[test]
fn a_bad_variant_name_is_refused_before_it_is_used() {
    let long = "A".repeat(31);

    for bad in ["", long.as_str(), "A'B", "A B"] {
        let mut sap = ScriptedTransport::replies(Vec::new());
        let error = check_variant(&mut sap, Some(bad)).unwrap_err();

        assert_eq!(
            rejected(error),
            format!("invalid ATC check variant name: {bad:?}")
        );
        assert!(sap.calls.is_empty(), "{bad:?}");
    }

    let thirty = "A".repeat(30);

    for good in [thirty.as_str(), "/ABC/V_1"] {
        let mut sap = ScriptedTransport::replies(vec![global_row(good)]);

        assert_eq!(check_variant(&mut sap, Some(good)).unwrap(), good);
        assert_eq!(sap.calls.len(), 1, "{good}");
    }

    let customizing = CUSTOMIZING.replace(r#"value="DEFAULT""#, r#"value="A'B""#);
    let mut sap = ScriptedTransport::replies(vec![ok(customizing)]);
    let error = check_variant(&mut sap, None).unwrap_err();

    assert_eq!(rejected(error), r#"invalid ATC check variant name: "A'B""#);
    assert_eq!(sap.calls.len(), 1);
    assert_eq!(sap.calls[0].method, "GET");
    assert_eq!(sap.calls[0].uri, CUSTOMIZING_URI);
}

#[test]
fn a_variant_without_a_global_row_is_rejected() {
    let none: &[Option<&str>] = &[];
    let cases = [
        preview(&[("CHECKVNAME", none), ("CIUSER", none)]),
        preview(&[
            ("CHECKVNAME", &[Some("ZVAR")]),
            ("CIUSER", &[Some("USER1")]),
        ]),
        preview(&[("CHECKVNAME", &[Some("OTHER")]), ("CIUSER", &[None])]),
    ];

    for body in cases {
        let mut sap = ScriptedTransport::replies(vec![ok(body)]);
        let error = check_variant(&mut sap, Some("ZVAR")).unwrap_err();

        assert_eq!(
            rejected(error),
            "the ATC check variant ZVAR has no global row in SCICHKV_HD; nothing was run"
        );
        assert_eq!(sap.calls.len(), 1);
    }

    let mut sap = ScriptedTransport::replies(vec![ok(preview(&[("OTHER", &[Some("X")])]))]);
    let error = check_variant(&mut sap, Some("ZVAR")).unwrap_err();

    assert_eq!(
        rejected(error),
        "the preview lacks the column CHECKVNAME, CIUSER"
    );
}

#[test]
fn a_failed_variant_read_is_an_error_and_never_a_pass() {
    let cases: [(Reply, Failure); 3] = [
        (Ok(Response::text(500, "")), Failure::Validation),
        (
            Err(TransportError::PreSendConnectivity("no route".to_owned())),
            Failure::PreSendConnectivity,
        ),
        (ok("<html/>"), Failure::Validation),
    ];

    for (reply, expected) in cases {
        let mut sap = ScriptedTransport::replies(vec![reply]);
        let error = check_variant(&mut sap, Some("ZVAR")).unwrap_err();

        assert!(
            matches!(&error, QualityError::Failed { failure, .. } if *failure == expected),
            "{error:?}"
        );
        assert_eq!(sap.calls.len(), 1, "{expected:?}");
    }

    let mut sap = ScriptedTransport::replies(vec![Ok(Response::text(500, ""))]);
    let error = check_variant(&mut sap, None).unwrap_err();

    assert_eq!(
        rejected(error),
        "reading the ATC customizing answered HTTP 500"
    );
    assert_eq!(sap.calls.len(), 1);
    assert_eq!(sap.calls[0].method, "GET");
    assert_eq!(sap.calls[0].uri, CUSTOMIZING_URI);
}

// ---- atc: the run over one scope -----------------------------------------------------------------

#[test]
fn one_object_is_checked_run_and_reported() {
    let mut sap = HttpTransport::for_test(successful_run());
    let outcome = run(
        &mut sap,
        &class_scope("YTEST_ABAPREACH_ATC"),
        Some("zvar"),
        "100",
    )
    .unwrap();

    let uris: Vec<&str> = sap
        .recorded()
        .iter()
        .map(|call| call.uri.as_str())
        .collect();
    assert_eq!(
        uris,
        [
            T000_URI,
            CLASS_URI,
            PREVIEW_URI,
            WORKLISTS_URI,
            RUNS_URI,
            WORKLIST_READ_URI,
        ]
    );
    assert_eq!(
        sap.limits(),
        [None, None, None, None, Some(Duration::from_secs(600)), None,]
    );
    assert_eq!(outcome.status, Some(Status::Active));
    assert_eq!(outcome.exit, 0);
    assert_eq!(
        outcome.stdout,
        concat!(
            "2 CLAS YTEST_ABAPREACH_ATC PROBE:3 Extended Program Check (SLIN): ",
            "The line contains a BREAK-POINT statement.\n",
            "ATC: 1 findings (0 priority 1, 1 priority 2, 0 priority 3)",
        )
    );
}

#[test]
fn a_package_runs_once_and_names_a_missing_object() {
    let tadir = ok(preview(&[
        ("OBJECT", &[Some("CLAS"), Some("CLAS"), Some("CLAS")]),
        ("OBJ_NAME", &[Some("ZCL_C"), Some("ZCL_B"), Some("ZCL_A")]),
    ]));
    let mut sap = ScriptedTransport::replies(vec![
        client("T"),
        tadir,
        ok(""),
        Ok(Response::empty(404)),
        ok(""),
        global_row("ZVAR"),
        ok(WORKLIST_ID),
        ok(RUN_REPLY),
        ok(WORKLIST),
    ]);
    let outcome = run(
        &mut sap,
        &Scope::Package("ZPKG".to_owned()),
        Some("zvar"),
        "100",
    )
    .unwrap();

    let runs: Vec<_> = sap
        .calls
        .iter()
        .filter(|call| call.uri.contains("/atc/runs"))
        .collect();
    assert_eq!(runs.len(), 1);
    let expected = run_request(
        WORKLIST_ID,
        &[
            AunitTarget::new(AunitKind::Clas, "ZCL_A").unwrap(),
            AunitTarget::new(AunitKind::Clas, "ZCL_C").unwrap(),
        ],
    );
    assert_eq!(
        String::from_utf8(runs[0].body.clone()).unwrap(),
        String::from_utf8(expected.body).unwrap()
    );
    assert_eq!(outcome.exit, 0);
    assert_eq!(
        outcome.stdout,
        concat!(
            "NOT-CHECKED CLAS ZCL_B\n",
            "2 CLAS YTEST_ABAPREACH_ATC PROBE:3 Extended Program Check (SLIN): ",
            "The line contains a BREAK-POINT statement.\n",
            "ATC: 1 findings (0 priority 1, 1 priority 2, 0 priority 3)",
        )
    );
    assert_eq!(sap.calls.len(), 9);
}

#[test]
fn an_empty_scope_sends_no_atc_request() {
    let none: &[Option<&str>] = &[];
    let no_row = ok(preview(&[("OBJECT", none), ("OBJ_NAME", none)]));
    let one_gone = vec![
        client("T"),
        ok(preview(&[
            ("OBJECT", &[Some("CLAS")]),
            ("OBJ_NAME", &[Some("ZCL_A")]),
        ])),
        Ok(Response::empty(404)),
    ];
    let cases: [(Vec<Reply>, usize, &str); 2] = [
        (
            vec![client("T"), no_row],
            2,
            "W: no PROG, CLAS or FUGR object (Z/Y) to check",
        ),
        (
            one_gone,
            3,
            "NOT-CHECKED CLAS ZCL_A\nW: no PROG, CLAS or FUGR object (Z/Y) to check",
        ),
    ];

    for (replies, calls, expected) in cases {
        let mut sap = ScriptedTransport::replies(replies);
        let outcome = run(&mut sap, &Scope::Package("ZPKG".to_owned()), None, "100").unwrap();

        assert_eq!(outcome.status, Some(Status::Rejected));
        assert_eq!(outcome.exit, 1);
        assert_eq!(outcome.stderr, "");
        assert_eq!(outcome.stdout, expected);
        assert_eq!(sap.calls.len(), calls);
        assert!(sap.calls.iter().all(|call| !call.uri.contains("/atc/")));
    }
}

#[test]
fn a_productive_client_stops_after_the_t000_read() {
    let mut sap = ScriptedTransport::replies(vec![client("P")]);
    let error = run(
        &mut sap,
        &class_scope("YTEST_ABAPREACH_ATC"),
        Some("zvar"),
        "100",
    )
    .unwrap_err();

    assert_eq!(
        rejected(error),
        "client 100 is productive (T000 CCCATEGORY P); nothing was sent"
    );
    assert_eq!(sap.calls.len(), 1);
    assert_eq!(sap.calls[0].uri, T000_URI);
}

#[test]
fn a_missing_object_stops_before_the_worklist() {
    let mut sap = ScriptedTransport::replies(vec![client("T"), Ok(Response::empty(404))]);
    let error = run(
        &mut sap,
        &class_scope("YTEST_ABAPREACH_ATC"),
        Some("zvar"),
        "100",
    )
    .unwrap_err();

    assert_eq!(rejected(error), "CLAS YTEST_ABAPREACH_ATC does not exist");
    assert_eq!(sap.calls.len(), 2);
    assert_eq!(sap.calls[0].uri, T000_URI);
    assert_eq!(sap.calls[1].uri, CLASS_URI);
}

#[test]
fn an_unusable_atc_reply_stops_the_run() {
    let mut bad_id = successful_run();

    bad_id.truncate(4);
    bad_id[3] = ok("<html/>");

    let mut run_500 = successful_run();

    run_500.truncate(5);
    run_500[4] = Ok(Response::empty(500));

    let mut different_id = successful_run();

    different_id.truncate(5);
    different_id[3] = ok("00000000000000000000000000000002");

    let mut bad_worklist = successful_run();

    bad_worklist[5] = ok("<html/>");

    let cases: [(Vec<Reply>, usize, &str); 4] = [
        (
            bad_id,
            4,
            "cannot read the ATC worklist id: not a 32 character worklist id: length 7",
        ),
        (run_500, 5, "the ATC run answered HTTP 500"),
        (
            different_id,
            5,
            "the ATC run answered for another worklist; its findings were not read",
        ),
        (
            bad_worklist,
            6,
            "cannot read the ATC worklist: not a worklist reply: root html",
        ),
    ];

    for (replies, calls, expected) in cases {
        let mut sap = ScriptedTransport::replies(replies);
        let error = run(
            &mut sap,
            &class_scope("YTEST_ABAPREACH_ATC"),
            Some("zvar"),
            "100",
        )
        .unwrap_err();

        assert_eq!(rejected(error), expected);
        assert_eq!(sap.calls.len(), calls);
    }
}

#[test]
fn a_run_post_that_fails_keeps_its_class() {
    let cases: [(TransportError, Failure, &str); 2] = [
        (
            TransportError::PreSendConnectivity("no route".to_owned()),
            Failure::PreSendConnectivity,
            "pre-send connectivity failure: no route",
        ),
        (
            TransportError::PostSendUncertain("reset".to_owned()),
            Failure::PostSendUncertain,
            "post-send outcome uncertain: reset",
        ),
    ];

    for (failure, expected, message) in cases {
        let mut replies = successful_run();

        replies.truncate(5);
        replies[4] = Err(failure);

        let mut sap = ScriptedTransport::replies(replies);
        let error = run(
            &mut sap,
            &class_scope("YTEST_ABAPREACH_ATC"),
            Some("zvar"),
            "100",
        )
        .unwrap_err();

        match error {
            QualityError::Failed {
                failure: actual_failure,
                message: actual_message,
            } => {
                assert_eq!(actual_failure, expected);
                assert_eq!(actual_message, message);
            }
            other => panic!("expected Failed, got {other:?}"),
        }
        assert_eq!(sap.calls.len(), 5);
    }
}

#[test]
fn a_lost_worklist_read_after_the_run_is_post_send_uncertain() {
    let cases: [(TransportError, Failure, &str); 3] = [
        (
            TransportError::NoResponse("gone".to_owned()),
            Failure::PostSendUncertain,
            "the ATC run may have finished; its findings were not read: no response to a read-only request: gone",
        ),
        (
            TransportError::PreSendConnectivity("no route".to_owned()),
            Failure::PostSendUncertain,
            "the ATC run may have finished; its findings were not read: pre-send connectivity failure: no route",
        ),
        (
            TransportError::Authorization("denied".to_owned()),
            Failure::Authorization,
            "authorization failed: denied",
        ),
    ];

    for (failure, expected, message) in cases {
        let mut replies = successful_run();

        replies[5] = Err(failure);

        let mut sap = ScriptedTransport::replies(replies);
        let error = run(
            &mut sap,
            &class_scope("YTEST_ABAPREACH_ATC"),
            Some("zvar"),
            "100",
        )
        .unwrap_err();

        match error {
            QualityError::Failed {
                failure: actual_failure,
                message: actual_message,
            } => {
                assert_eq!(actual_failure, expected);
                assert_eq!(actual_message, message);
            }
            other => panic!("expected Failed, got {other:?}"),
        }
        assert_eq!(sap.calls.len(), 6);
    }
}
