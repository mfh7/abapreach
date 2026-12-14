//! `create TR`: the create POST and the checks before it. Scripted transports only; no SAP.

use abapreach::operation::create_tr::{CreateInput, RequestType, create_request};
use abapreach::transport::{
    SadtTransport, TransportError,
    rfc::{FakeRfcApi, RfcTransport},
};

const USER: &str = "DEVUSER";
const TEXT: &str = "ABAPReach D-1 probe";

fn input(kind: RequestType, package: Option<&str>) -> CreateInput {
    CreateInput {
        kind,
        text: TEXT.to_owned(),
        package: package.map(str::to_owned),
        user: USER.to_owned(),
        since: "20261213".to_owned(),
    }
}

#[test]
fn the_workbench_post_carries_the_package_only_when_given() {
    let with = create_request(&input(RequestType::Workbench, Some("zabapreach")))
        .expect("a workbench request");
    let without =
        create_request(&input(RequestType::Workbench, None)).expect("a workbench request");
    let body = |request: &abapreach::transport::Request| {
        String::from_utf8_lossy(&request.body).into_owned()
    };

    assert_eq!(with.uri, "/sap/bc/adt/cts/transports");
    assert_eq!(
        with.headers["Content-Type"],
        "application/vnd.sap.as+xml; charset=UTF-8; dataname=com.sap.ADT.CreateCorrectionRequest"
    );
    assert_eq!(with.headers["Accept"], "text/plain");
    assert_eq!(
        body(&with),
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
         <asx:abap xmlns:asx=\"http://www.sap.com/abapxml\" version=\"1.0\"><asx:values><DATA>\
         <DEVCLASS>ZABAPREACH</DEVCLASS><REQUEST_TEXT>ABAPReach D-1 probe</REQUEST_TEXT>\
         <REF></REF><OPERATION>I</OPERATION></DATA></asx:values></asx:abap>"
    );
    assert_eq!(
        body(&without),
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
         <asx:abap xmlns:asx=\"http://www.sap.com/abapxml\" version=\"1.0\"><asx:values><DATA>\
         <REQUEST_TEXT>ABAPReach D-1 probe</REQUEST_TEXT>\
         <REF></REF><OPERATION>I</OPERATION></DATA></asx:values></asx:abap>"
    );
}

#[test]
fn the_customizing_post_is_the_organizer_document_and_refuses_a_package() {
    let mut customizing = input(RequestType::Customizing, None);
    customizing.text = "a <b> & \"c\"".to_owned();
    let request = create_request(&customizing).expect("a customizing request");

    assert_eq!(request.uri, "/sap/bc/adt/cts/transportrequests");
    assert_eq!(request.headers["Content-Type"], "text/plain");
    assert_eq!(
        request.headers["Accept"],
        "application/vnd.sap.adt.transportorganizer.v1+xml"
    );
    assert_eq!(
        String::from_utf8_lossy(&request.body),
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
         <tm:root xmlns:tm=\"http://www.sap.com/cts/adt/tm\" tm:useraction=\"newrequest\">\
         <tm:request tm:desc=\"a &lt;b&gt; &amp; &quot;c&quot;\" tm:type=\"W\" tm:cts_project=\"\">\
         <tm:task tm:owner=\"DEVUSER\"/></tm:request></tm:root>"
    );
    customizing.package = Some("ZABAPREACH".to_owned());
    assert_eq!(
        create_request(&customizing).unwrap_err(),
        "--package applies to a workbench request only"
    );
}

#[test]
fn an_input_that_fails_a_check_builds_no_request() {
    let long = "x".repeat(61);
    let cases = [
        ("", USER, "20261213", None),
        (long.as_str(), USER, "20261213", None),
        ("a\nb", USER, "20261213", None),
        (TEXT, "BAD USER", "20261213", None),
        (TEXT, USER, "2026-12-13", None),
        (TEXT, USER, "20261213", Some("Z'P")),
        ("a\u{FFFE}", USER, "20261213", None),
        ("a\u{FFFF}", USER, "20261213", None),
        (TEXT, "DEV\u{FFFE}", "20261213", None),
        (TEXT, USER, "20261213", Some("Z\u{FFFF}")),
    ];

    for (text, user, since, package) in cases {
        let mut bad = input(RequestType::Workbench, package);
        bad.text = text.to_owned();
        bad.user = user.to_owned();
        bad.since = since.to_owned();

        assert!(create_request(&bad).is_err(), "{text:?} {user:?}");
    }

    let mut neighbour = input(RequestType::Workbench, None);

    neighbour.text = "a\u{FFFD}b".to_owned();
    assert!(create_request(&neighbour).is_ok());
}

#[test]
fn the_rfc_tunnel_does_not_create_a_request() {
    for kind in [RequestType::Workbench, RequestType::Customizing] {
        let request = create_request(&input(kind, None)).expect("a request");
        let mut transport = RfcTransport::new(FakeRfcApi::ok());

        assert!(
            matches!(
                transport.request(request),
                Err(TransportError::RequestNotAllowed(_))
            ),
            "{kind:?}"
        );
    }
}
