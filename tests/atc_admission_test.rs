//! The four ATC requests over RFC-SADT: admission accepts their exact shapes and refuses near
//! misses.

use abapreach::operation::atc::{
    customizing_request, run_request, worklist_read_request, worklist_request,
};
use abapreach::operation::aunit::{AunitKind, AunitTarget};
use abapreach::transport::{
    Request, SadtTransport, TransportError,
    rfc::{FakeRfcApi, RfcTransport},
};

const WORKLIST_ID: &str = "0123456789ABCDEF0123456789abcdef";

fn admits(request: &Request) -> bool {
    let mut transport = RfcTransport::new(FakeRfcApi::ok());

    match transport.request(request.clone()) {
        Ok(_) => true,
        Err(TransportError::RequestNotAllowed(_)) => false,
        Err(error) => panic!("{request:?}: {error}"),
    }
}

fn target(kind: AunitKind, name: &str) -> AunitTarget {
    AunitTarget::new(kind, name).unwrap()
}

fn objects() -> Vec<AunitTarget> {
    vec![
        target(AunitKind::Prog, "ZPROG"),
        target(AunitKind::Clas, "ZCL_A"),
        target(AunitKind::Fugr, "ZGROUP"),
    ]
}

fn with_uri(mut request: Request, uri: impl Into<String>) -> Request {
    request.uri = uri.into();
    request
}

fn with_body(mut request: Request, body: impl Into<Vec<u8>>) -> Request {
    request.body = body.into();
    request
}

fn with_method(mut request: Request, method: &str) -> Request {
    request.method = method.to_owned();
    request
}

fn run_body() -> String {
    String::from_utf8(run_request(WORKLIST_ID, &objects()).body).unwrap()
}

#[test]
fn rfc_admits_the_four_atc_requests() {
    assert!(admits(&customizing_request()));
    assert!(admits(&worklist_request("DEFAULT")));
    assert!(admits(&worklist_request("/ABC/DEFAULT")));
    assert!(admits(&worklist_request(&"A".repeat(30))));
    assert!(admits(&worklist_read_request(WORKLIST_ID)));
    assert!(admits(&run_request(WORKLIST_ID, &objects())));
    assert!(admits(&run_request(
        WORKLIST_ID,
        &[target(AunitKind::Clas, "ZCL_A")]
    )));
    assert!(admits(&run_request(
        WORKLIST_ID,
        &vec![target(AunitKind::Clas, "ZCL_A"); 100]
    )));
}

#[test]
fn rfc_refuses_near_misses_of_the_atc_requests() {
    let worklist = worklist_request("DEFAULT");
    let run = run_request(WORKLIST_ID, &objects());
    let body = run_body();

    for request in [
        with_uri(customizing_request(), "/sap/bc/adt/atc/customizing?x=1"),
        with_uri(
            worklist.clone(),
            "/sap/bc/adt/atc/worklists?checkVariant=DEFAULT&x=1",
        ),
        with_uri(
            worklist_read_request(WORKLIST_ID),
            format!("/sap/bc/adt/atc/worklists/{WORKLIST_ID}?includeExemptedFindings=false&x=1"),
        ),
        with_uri(
            run.clone(),
            format!("/sap/bc/adt/atc/runs?worklistId={WORKLIST_ID}&x=1"),
        ),
    ] {
        assert!(!admits(&request), "{request:?}");
    }

    let extra_element = body.replace("</atc:run>", "<extra/></atc:run>");
    let extra_attribute = body.replace(
        r#"<objectSets xmlns:adtcore="http://www.sap.com/adt/core">"#,
        r#"<objectSets xmlns:adtcore="http://www.sap.com/adt/core" extra="1">"#,
    );
    let lower_limit = body.replace(r#"maximumVerdicts="10000""#, r#"maximumVerdicts="1""#);
    let text = body.replace("</atc:run>", "text</atc:run>");
    let duplicate_declaration = format!(r#"<?xml version="1.0" encoding="UTF-8"?>{}"#, body);

    let missing_version = body.replace(
        r#"<?xml version="1.0" encoding="UTF-8"?>"#,
        r#"<?xml encoding="UTF-8"?>"#,
    );
    let no_declaration = body.replace(r#"<?xml version="1.0" encoding="UTF-8"?>"#, "");
    let version_only = body.replace(
        r#"<?xml version="1.0" encoding="UTF-8"?>"#,
        r#"<?xml version="1.0"?>"#,
    );
    let no_space_before_encoding = body.replace(
        r#"<?xml version="1.0" encoding="UTF-8"?>"#,
        r#"<?xml version="1.0"encoding="UTF-8"?>"#,
    );
    let no_space_between_run_attributes = body.replace(
        r#"<atc:run maximumVerdicts="10000" xmlns:atc="http://www.sap.com/adt/atc">"#,
        r#"<atc:run maximumVerdicts="10000"xmlns:atc="http://www.sap.com/adt/atc">"#,
    );
    let encoded_hyphen = body.replace(r#"encoding="UTF-8""#, r#"encoding="UTF&#45;8""#);
    let nonbreaking_space = body.replace("</atc:run>", "\u{a0}</atc:run>");
    let unclosed = body.trim_end_matches("</atc:run>").to_owned();
    let queried_uri = body.replace(
        "/sap/bc/adt/oo/classes/zcl_a",
        "/sap/bc/adt/oo/classes/zcl_a?x=1",
    );
    let wrong_uri = body.replace(
        "/sap/bc/adt/oo/classes/zcl_a",
        "/sap/bc/adt/ddic/tables/zcl_a",
    );

    for malformed in [
        extra_element,
        extra_attribute,
        lower_limit,
        text,
        duplicate_declaration,
        missing_version,
        no_declaration,
        version_only,
        no_space_before_encoding,
        no_space_between_run_attributes,
        encoded_hyphen,
        nonbreaking_space,
        unclosed,
        queried_uri,
        wrong_uri,
    ] {
        let request = with_body(run.clone(), malformed);
        assert!(!admits(&request), "{request:?}");
    }

    let mut wrong_content_type = run.clone();
    wrong_content_type
        .headers
        .insert("Content-Type".to_owned(), "text/plain".to_owned());
    assert!(!admits(&wrong_content_type));

    let too_many = run_request(WORKLIST_ID, &vec![target(AunitKind::Clas, "ZCL_A"); 101]);
    assert!(!admits(&too_many), "{too_many:?}");
    assert!(!admits(&run_request(WORKLIST_ID, &[])));

    assert!(!admits(&with_body(worklist.clone(), b"body".to_vec())));
    assert!(!admits(&with_method(worklist.clone(), "PUT")));
    assert!(!admits(&with_method(run.clone(), "DELETE")));

    for variant in [String::new(), "A".repeat(31)] {
        assert!(!admits(&worklist_request(&variant)), "{variant:?}");
    }

    let short_id = "A".repeat(31);
    assert!(!admits(&worklist_read_request(&short_id)));
    assert!(!admits(&run_request(&short_id, &objects())));
}
