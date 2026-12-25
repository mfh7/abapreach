//! `export::read_object` on a scripted transport: the read path of each kind, the class includes
//! that exist, and the failures that stay in a part or end the read.

mod common;

use abapreach::backend::Failure;
use abapreach::cli::{IncludeKind, ObjectKind};
use abapreach::operation::export::{Part, read_object};
use abapreach::transport::{Response, TransportError};
use common::ScriptedTransport;

type Reply = Result<Response, TransportError>;

const SEARCH_XML: &str = r#"<adtcore:objectReferences xmlns:adtcore="http://www.sap.com/adt/core"><adtcore:objectReference uri="/sap/bc/adt/functions/groups/ytest_abapreach_fg3/fmodules/ytest_abapreach_fm3" adtcore:type="FUGR/FF" adtcore:name="YTEST_ABAPREACH_FM3"/></adtcore:objectReferences>"#;

const CLAS_MAIN: &str = "/sap/bc/adt/oo/classes/zcl_x/source/main?version=active";

fn include_uri(segment: &str) -> String {
    format!("/sap/bc/adt/oo/classes/zcl_x/includes/{segment}?version=active")
}

fn lines(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn ok(body: impl AsRef<str>) -> Reply {
    Ok(Response::text(200, body.as_ref()))
}

fn assert_get_requests(transport: &ScriptedTransport) {
    for call in &transport.calls {
        assert_eq!(call.method, "GET", "{}", call.uri);
    }
}

#[test]
fn export_reads_prog_intf_and_func_through_the_read_path() {
    let mut transport = ScriptedTransport::replies(vec![ok("REPORT zprog_a.\r\nWRITE 'x'.\r\n")]);

    let parts = read_object(&mut transport, ObjectKind::Prog, "ZPROG_A", None).unwrap();

    assert_eq!(
        parts,
        [Part {
            include: None,
            source: Ok(lines(&["REPORT zprog_a.", "WRITE 'x'."])),
        }]
    );
    assert_eq!(
        transport.calls[0].uri,
        "/sap/bc/adt/programs/programs/zprog_a/source/main?version=active"
    );
    assert_get_requests(&transport);

    // A PROG that is an include answers 404 on the program source and is read from the include
    // URI the properties answer names.
    let mut transport = ScriptedTransport::replies(vec![
        Ok(Response::empty(404)),
        Ok(Response::empty(404)),
        ok(""),
        ok("INCLUDE zinc_a.\r\n"),
    ]);

    let parts = read_object(&mut transport, ObjectKind::Prog, "ZINC_A", None).unwrap();

    assert_eq!(
        parts,
        [Part {
            include: None,
            source: Ok(lines(&["INCLUDE zinc_a."])),
        }]
    );
    let uris: Vec<&str> = transport
        .calls
        .iter()
        .map(|call| call.uri.as_str())
        .collect();
    assert_eq!(
        uris,
        [
            "/sap/bc/adt/programs/programs/zinc_a/source/main?version=active",
            "/sap/bc/adt/programs/programs/zinc_a",
            "/sap/bc/adt/programs/includes/zinc_a",
            "/sap/bc/adt/programs/includes/zinc_a/source/main?version=active",
        ]
    );
    assert_get_requests(&transport);

    let mut transport = ScriptedTransport::replies(vec![ok("INTERFACE zif_x.\nENDINTERFACE.")]);

    let parts = read_object(&mut transport, ObjectKind::Intf, "ZIF_X", None).unwrap();

    assert_eq!(
        parts,
        [Part {
            include: None,
            source: Ok(lines(&["INTERFACE zif_x.", "ENDINTERFACE."])),
        }]
    );
    assert_eq!(
        transport.calls[0].uri,
        "/sap/bc/adt/oo/interfaces/zif_x/source/main?version=active"
    );
    assert_get_requests(&transport);

    // A FUNC searches its function group, then reads the source through the resolved group.
    let mut transport = ScriptedTransport::replies(vec![
        ok(SEARCH_XML),
        ok("FUNCTION ytest_abapreach_fm3.\r\n"),
    ]);

    let parts = read_object(
        &mut transport,
        ObjectKind::Func,
        "YTEST_ABAPREACH_FM3",
        None,
    )
    .unwrap();

    assert_eq!(
        parts,
        [Part {
            include: None,
            source: Ok(lines(&["FUNCTION ytest_abapreach_fm3."])),
        }]
    );
    let uris: Vec<&str> = transport
        .calls
        .iter()
        .map(|call| call.uri.as_str())
        .collect();
    assert_eq!(
        uris,
        [
            "/sap/bc/adt/repository/informationsystem/search?operation=quickSearch&query=YTEST_ABAPREACH_FM3&maxResults=10&objectType=FUGR%2FFF",
            "/sap/bc/adt/functions/groups/ytest_abapreach_fg3/fmodules/ytest_abapreach_fm3/source/main?version=active",
        ]
    );
    assert_get_requests(&transport);
}

#[test]
fn export_reads_a_class_main_and_only_the_includes_that_exist() {
    let mut transport = ScriptedTransport::replies(vec![
        ok("CLASS zcl_x DEFINITION.\r\nENDCLASS.\r\n"),
        Ok(Response::empty(404)),
        ok(""),
        Ok(Response::empty(404)),
        ok("CLASS zcl_x IMPLEMENTATION.\nENDCLASS."),
    ]);

    let parts = read_object(&mut transport, ObjectKind::Clas, "ZCL_X", None).unwrap();

    assert_eq!(
        parts,
        [
            Part {
                include: None,
                source: Ok(lines(&["CLASS zcl_x DEFINITION.", "ENDCLASS."])),
            },
            Part {
                include: Some(IncludeKind::Ccimp),
                source: Ok(Vec::new()),
            },
            Part {
                include: Some(IncludeKind::Ccau),
                source: Ok(lines(&["CLASS zcl_x IMPLEMENTATION.", "ENDCLASS."])),
            },
        ]
    );
    let uris: Vec<String> = transport
        .calls
        .iter()
        .map(|call| call.uri.clone())
        .collect();
    assert_eq!(
        uris,
        [
            CLAS_MAIN.to_owned(),
            include_uri("definitions"),
            include_uri("implementations"),
            include_uri("macros"),
            include_uri("testclasses"),
        ]
    );
    assert_get_requests(&transport);
}

#[test]
fn export_keeps_a_failed_source_as_the_reason_of_its_part() {
    // A failed main class source is one part and stops before any include.
    let mut transport = ScriptedTransport::replies(vec![Ok(Response::empty(404))]);

    let parts = read_object(&mut transport, ObjectKind::Clas, "ZCL_X", None).unwrap();

    assert_eq!(
        parts,
        [Part {
            include: None,
            source: Err("read CLAS ZCL_X: HTTP 404".to_owned()),
        }]
    );
    assert_eq!(transport.calls.len(), 1);

    // A failed include is its own part; the other includes are still requested.
    let mut transport = ScriptedTransport::replies(vec![
        ok("CLASS zcl_x DEFINITION.\nENDCLASS."),
        Ok(Response::empty(403)),
        ok("METHODS m."),
        Ok(Response::empty(404)),
        Ok(Response::empty(404)),
    ]);

    let parts = read_object(&mut transport, ObjectKind::Clas, "ZCL_X", None).unwrap();

    assert_eq!(
        parts,
        [
            Part {
                include: None,
                source: Ok(lines(&["CLASS zcl_x DEFINITION.", "ENDCLASS."])),
            },
            Part {
                include: Some(IncludeKind::Ccdef),
                source: Err("read CLAS ZCL_X CCDEF: HTTP 403".to_owned()),
            },
            Part {
                include: Some(IncludeKind::Ccimp),
                source: Ok(lines(&["METHODS m."])),
            },
        ]
    );
    assert_eq!(transport.calls.len(), 5);
    let uris: Vec<String> = transport
        .calls
        .iter()
        .map(|call| call.uri.clone())
        .collect();
    assert_eq!(
        uris,
        [
            CLAS_MAIN.to_owned(),
            include_uri("definitions"),
            include_uri("implementations"),
            include_uri("macros"),
            include_uri("testclasses"),
        ]
    );
}

#[test]
fn export_ends_the_read_on_a_logon_or_connection_failure() {
    let mut transport = ScriptedTransport::replies(vec![Ok(Response::empty(401))]);

    let error = read_object(&mut transport, ObjectKind::Prog, "ZPROG_A", None).unwrap_err();

    assert_eq!(error.failure, Failure::Authorization);
    assert_eq!(error.message, "authorization failed: HTTP 401");
    assert_eq!(transport.calls.len(), 1);

    let mut transport = ScriptedTransport::replies(vec![
        ok("CLASS zcl_x DEFINITION.\nENDCLASS."),
        Ok(Response::empty(401)),
    ]);

    let error = read_object(&mut transport, ObjectKind::Clas, "ZCL_X", None).unwrap_err();

    assert_eq!(error.failure, Failure::Authorization);
    assert_eq!(error.message, "authorization failed: HTTP 401");
    assert_eq!(transport.calls.len(), 2);

    let mut transport = ScriptedTransport::replies(vec![
        ok("CLASS zcl_x DEFINITION.\nENDCLASS."),
        Err(TransportError::NoResponse("connection reset".to_owned())),
    ]);

    let error = read_object(&mut transport, ObjectKind::Clas, "ZCL_X", None).unwrap_err();

    assert_eq!(error.failure, Failure::PreSendConnectivity);
    assert_eq!(
        error.message,
        "no response to a read-only request: connection reset"
    );
    assert_eq!(transport.calls.len(), 2);

    let mut transport = ScriptedTransport::replies(vec![Err(TransportError::PostSendUncertain(
        "send outcome lost".to_owned(),
    ))]);

    let error = read_object(&mut transport, ObjectKind::Prog, "ZPROG_A", None).unwrap_err();

    assert_eq!(error.failure, Failure::PostSendUncertain);
    assert_eq!(
        error.message,
        "post-send outcome uncertain: send outcome lost"
    );
    assert_eq!(transport.calls.len(), 1);
}
