//! `atc` request builders and parsers. The customizing reply is the anonymised live probe of
//! 2026-12-27.

use abapreach::operation::atc::{
    MAXIMUM_VERDICTS, customizing_request, parse_customizing, parse_worklist_id, run_request,
    worklist_read_request, worklist_request,
};
use abapreach::operation::aunit::{AunitKind, AunitTarget};

const CUSTOMIZING: &str = include_str!("fixtures/m7/atc-customizing.xml");
const WORKLIST_ID: &str = "0123456789ABCDEF0123456789abcdef";

fn target(kind: AunitKind, name: &str) -> AunitTarget {
    AunitTarget {
        kind,
        name: name.to_owned(),
    }
}

#[test]
fn the_four_atc_requests_have_the_probed_shapes() {
    let customizing = customizing_request();
    assert_eq!(customizing.method, "GET");
    assert_eq!(customizing.uri, "/sap/bc/adt/atc/customizing");
    assert_eq!(customizing.headers.len(), 1);
    assert_eq!(
        customizing.headers["Accept"],
        "application/xml, application/vnd.sap.atc.customizing-v1+xml"
    );
    assert!(customizing.body.is_empty());

    let worklist = worklist_request("/ABC/DEFAULT");
    assert_eq!(worklist.method, "POST");
    assert_eq!(
        worklist.uri,
        "/sap/bc/adt/atc/worklists?checkVariant=/ABC/DEFAULT"
    );
    assert_eq!(worklist.headers.len(), 1);
    assert_eq!(worklist.headers["Accept"], "text/plain");
    assert!(worklist.body.is_empty());

    let run = run_request(
        WORKLIST_ID,
        &[
            target(AunitKind::Prog, "Z&P"),
            target(AunitKind::Clas, "ZCL_A"),
        ],
    );
    assert_eq!(run.method, "POST");
    assert_eq!(
        run.uri,
        format!("/sap/bc/adt/atc/runs?worklistId={WORKLIST_ID}")
    );
    assert_eq!(run.headers.len(), 2);
    assert_eq!(run.headers["Accept"], "application/xml");
    assert_eq!(run.headers["Content-Type"], "application/xml");
    assert_eq!(
        String::from_utf8(run.body).unwrap(),
        concat!(
            r#"<?xml version="1.0" encoding="UTF-8"?>"#,
            r#"<atc:run maximumVerdicts="10000" xmlns:atc="http://www.sap.com/adt/atc">"#,
            r#"<objectSets xmlns:adtcore="http://www.sap.com/adt/core">"#,
            r#"<objectSet kind="inclusive"><adtcore:objectReferences>"#,
            r#"<adtcore:objectReference adtcore:uri="/sap/bc/adt/programs/programs/z&amp;p"/>"#,
            r#"<adtcore:objectReference adtcore:uri="/sap/bc/adt/oo/classes/zcl_a"/>"#,
            r#"</adtcore:objectReferences></objectSet></objectSets></atc:run>"#,
        )
    );
    assert_eq!(MAXIMUM_VERDICTS, 10000);

    let read = worklist_read_request(WORKLIST_ID);
    assert_eq!(read.method, "GET");
    assert_eq!(
        read.uri,
        format!("/sap/bc/adt/atc/worklists/{WORKLIST_ID}?includeExemptedFindings=false")
    );
    assert_eq!(read.headers.len(), 1);
    assert_eq!(read.headers["Accept"], "application/atc.worklist.v1+xml");
    assert!(read.body.is_empty());
}

#[test]
fn the_probed_customizing_reply_gives_the_system_check_variant() {
    assert_eq!(parse_customizing(CUSTOMIZING).unwrap(), "DEFAULT");
}

#[test]
fn the_worklist_id_is_32_letters_or_digits_with_white_space_trimmed() {
    let padded = format!(" \r\n\t{WORKLIST_ID}\n ");
    assert_eq!(parse_worklist_id(&padded).unwrap(), WORKLIST_ID);
    assert!(parse_worklist_id(&"A".repeat(31)).is_err());
    assert!(parse_worklist_id(&"A".repeat(33)).is_err());
    assert!(parse_worklist_id(&format!("{}_", "A".repeat(31))).is_err());
}

#[test]
fn a_customizing_reply_without_a_variant_value_is_an_error() {
    let absent = CUSTOMIZING.replace(
        r#"<property name="systemCheckVariant" value="DEFAULT"/>"#,
        "",
    );
    assert!(parse_customizing(&absent).is_err());

    let empty = CUSTOMIZING.replace(r#"value="DEFAULT""#, r#"value="""#);
    assert!(parse_customizing(&empty).is_err());
}

#[test]
fn a_customizing_reply_that_is_not_the_expected_one_is_an_error() {
    let renamed = CUSTOMIZING
        .replace("<atc:customizing ", "<atc:customized ")
        .replace("</atc:customizing>", "</atc:customized>");
    assert!(parse_customizing(&renamed).is_err());

    let declaration = CUSTOMIZING.split_once("<atc:customizing").unwrap().0;
    assert!(parse_customizing(declaration).is_err());

    let mark = r#"<property name="systemCheckVariant" value="DEFAULT"/>"#;
    let end = CUSTOMIZING.find(mark).unwrap() + mark.len();
    assert!(parse_customizing(&CUSTOMIZING[..end]).is_err());
}
