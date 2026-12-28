//! `atc`: the check variant, its name rule and its existence read in `SCICHKV_HD`.

mod common;

use abapreach::backend::Failure;
use abapreach::operation::atc::check_variant;
use abapreach::operation::quality::QualityError;
use abapreach::transport::{Response, TransportError};
use common::{ScriptedTransport, preview};

const CUSTOMIZING: &str = include_str!("fixtures/m7/atc-customizing.xml");
const CUSTOMIZING_URI: &str = "/sap/bc/adt/atc/customizing";
const PREVIEW_URI: &str = "/sap/bc/adt/datapreview/ddic?rowNumber=1&ddicEntityName=SCICHKV_HD";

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
