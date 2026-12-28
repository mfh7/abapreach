//! The transport half of the `write: off` guard: with the guard on, the allow-list lets reads
//! leave and refuses every repository write before anything is sent, on both transports.

use abapreach::backend::{Failure, OperationKind, Router};
use abapreach::cli::ObjectKind;
use abapreach::config::Connection;
use abapreach::operation::deploy::CancelFlag;
use abapreach::policy::{Policies, WritePolicy};
use abapreach::transport::{
    Request, Response, SadtTransport, TransportError,
    http::HttpTransport,
    rfc::{FakeRfcApi, RfcTransport},
};
use abapreach::{Factories, RealFactories};
use std::net::TcpListener;
use std::time::Duration;

const PREFIX: &str = "ZCL_RUNX_";
const RUNNER: &str = "YCL_ABAPREACH_RUN_AB12CD34";
const CLASSRUN: &str = "/sap/bc/adt/oo/classrun";

fn scripted() -> HttpTransport {
    HttpTransport::for_test(vec![Ok(Response::empty(200)); 2])
}

fn post(uri: &str) -> Request {
    Request::post(uri, Vec::new())
}

fn lock(uri: &str) -> Request {
    Request::post(format!("{uri}?_action=LOCK&accessMode=MODIFY"), Vec::new())
}

fn unlock(uri: &str, handle: &str) -> Request {
    Request::post(
        format!("{uri}?_action=UNLOCK&lockHandle={handle}"),
        Vec::new(),
    )
}

/// Every POST shape `src` sends, with whether it is a read or a run that passes the guard.
fn every_post_in_src() -> Vec<(&'static str, Request, bool)> {
    let flow = "/sap/bc/adt/programs/programs/zprog";
    let class = "/sap/bc/adt/oo/classes/zcl_a";

    vec![
        (
            "run CLAS classrun",
            post(&format!("{CLASSRUN}/ZCL_A")),
            true,
        ),
        (
            "runner classrun",
            post(&format!("{CLASSRUN}/{RUNNER}")),
            false,
        ),
        ("runner create", post("/sap/bc/adt/oo/classes"), false),
        ("runner LOCK", lock(class), false),
        ("runner UNLOCK", unlock(class, "handle"), false),
        (
            "runner activation",
            post("/sap/bc/adt/activation?method=activate&preauditRequested=true"),
            false,
        ),
        (
            "activate",
            post("/sap/bc/adt/activation?method=activate&preauditRequested=false"),
            false,
        ),
        (
            "usageReferences read",
            post(
                "/sap/bc/adt/repository/informationsystem/usageReferences?uri=%2Fsap%2Fbc%2Fadt%2Foo%2Fclasses%2Fzcl_a",
            ),
            true,
        ),
        ("deploy LOCK", lock(flow), false),
        (
            "create class include",
            post("/sap/bc/adt/oo/classes/zcl_a/includes?lockHandle=handle"),
            false,
        ),
        (
            "deploy activation",
            post("/sap/bc/adt/activation?method=activate&preauditRequested=true"),
            false,
        ),
        (
            "checkruns read",
            post("/sap/bc/adt/checkruns?reporters=abapCheckRun"),
            true,
        ),
        ("deploy UNLOCK", unlock(flow, "handle"), false),
        (
            "nodestructure read",
            post(
                "/sap/bc/adt/repository/nodestructure?parent_type=FUGR%2FF&parent_name=ZGROUP&withShortDescriptions=false",
            ),
            true,
        ),
        (
            "delete usageReferences",
            post(
                "/sap/bc/adt/repository/informationsystem/usageReferences?uri=%2Fsap%2Fbc%2Fadt%2Fprograms%2Fprograms%2Fzprog",
            ),
            true,
        ),
        ("delete UNLOCK", unlock(flow, "handle"), false),
        ("delete LOCK", lock(flow), false),
        (
            "check checkruns",
            post("/sap/bc/adt/checkruns?reporters=abapCheckRun"),
            true,
        ),
        (
            "data preview ddic",
            post("/sap/bc/adt/datapreview/ddic?rowNumber=5&ddicEntityName=T001"),
            true,
        ),
        (
            "data preview freestyle",
            post("/sap/bc/adt/datapreview/freestyle?rowNumber=5"),
            true,
        ),
        (
            "create TR workbench",
            post("/sap/bc/adt/cts/transports"),
            false,
        ),
        (
            "create TR customizing",
            post("/sap/bc/adt/cts/transportrequests"),
            false,
        ),
        (
            "where-used usageReferences",
            post(
                "/sap/bc/adt/repository/informationsystem/usageReferences?uri=%2Fsap%2Fbc%2Fadt%2Fprograms%2Fprograms%2Fzprog",
            ),
            true,
        ),
        (
            "aunit testruns",
            post("/sap/bc/adt/abapunit/testruns"),
            true,
        ),
        (
            "atc worklists",
            post("/sap/bc/adt/atc/worklists?checkVariant=DEFAULT"),
            true,
        ),
        (
            "atc runs",
            post("/sap/bc/adt/atc/runs?worklistId=0123456789ABCDEF0123456789abcdef"),
            true,
        ),
        ("msag LOCK", lock("/sap/bc/adt/messageclass/zmsag"), false),
        (
            "msag UNLOCK",
            unlock("/sap/bc/adt/messageclass/zmsag", "handle"),
            false,
        ),
        (
            "message class create",
            post("/sap/bc/adt/messageclass"),
            false,
        ),
        (
            "program validation",
            post(
                "/sap/bc/adt/programs/validation?objname=ZPROG&packagename=&description=&objtype=PROG/P",
            ),
            true,
        ),
        (
            "function validation",
            post(
                "/sap/bc/adt/functions/validation?objtype=FUGR%2FF&objname=ZGROUP&description=&packagename=",
            ),
            true,
        ),
        (
            "object name validation",
            post(
                "/sap/bc/adt/oo/validation/objectname?objtype=CLAS%2FOC&objname=ZCL_A&description=&packagename=",
            ),
            true,
        ),
        ("create object", post("/sap/bc/adt/oo/classes"), false),
    ]
}

#[test]
fn write_off_passes_the_reads_and_refuses_the_writes_of_every_post_in_src() {
    for (name, request, passes) in every_post_in_src() {
        let mut guarded = scripted();
        guarded.set_write_off(PREFIX);
        let result = guarded.request(request.clone());

        if passes {
            assert!(result.is_ok(), "{name}: {result:?}");
            assert_eq!(guarded.recorded().len(), 1, "{name}: read not recorded");
        } else {
            assert!(
                matches!(result, Err(TransportError::RequestNotAllowed(_))),
                "{name}: {result:?}"
            );
            assert!(
                guarded.recorded().is_empty(),
                "{name}: write was sent with the guard on"
            );
        }

        let mut open = scripted();
        assert!(
            open.request(request).is_ok(),
            "{name}: unguarded request failed"
        );
        assert_eq!(
            open.recorded().len(),
            1,
            "{name}: unguarded request not recorded"
        );
    }
}

#[test]
fn write_off_passes_get_and_refuses_other_methods_and_unknown_paths() {
    let mut transport = scripted();
    transport.set_write_off(PREFIX);

    assert!(
        transport
            .request(Request::get("/sap/bc/adt/anything"))
            .is_ok()
    );
    assert_eq!(transport.recorded().len(), 1);

    let refused = [
        Request::put(
            "/sap/bc/adt/programs/programs/zprog/source/main",
            Vec::new(),
        ),
        Request::delete("/sap/bc/adt/programs/programs/zprog"),
        post("/sap/bc/adt/oo/classes/zcl_a"),
        post("/sap/bc/adt/repository/informationsystem/search?query=Z*"),
    ];

    for request in refused {
        let result = transport.request(request.clone());

        assert!(
            matches!(result, Err(TransportError::RequestNotAllowed(_))),
            "{request:?}: {result:?}"
        );
    }

    assert_eq!(transport.recorded().len(), 1);
}

#[test]
fn write_off_refuses_the_run_of_a_temporary_runner_class() {
    let mut transport = scripted();
    transport.set_write_off(PREFIX);

    for name in [format!("{PREFIX}AB12CD34"), RUNNER.to_owned()] {
        let result = transport.request(post(&format!("{CLASSRUN}/{name}")));

        assert!(
            matches!(result, Err(TransportError::RequestNotAllowed(_))),
            "{name}: {result:?}"
        );
    }

    assert!(
        transport
            .request(post(&format!("{CLASSRUN}/YCL_ABAPREACH_RUN_HELPER")))
            .is_ok()
    );
    assert_eq!(transport.recorded().len(), 1);
}

#[test]
fn write_off_refuses_an_encoded_or_doubled_path_to_classrun() {
    let mut transport = scripted();
    transport.set_write_off(PREFIX);

    for uri in [
        "/sap/bc/adt/oo/classrun%2FZCL_X",
        "/sap/bc/adt//oo/classrun/ZCL_X",
        "/sap/bc/adt/oo/%63lassrun/ZCL_X",
    ] {
        let result = transport.request(post(uri));

        assert!(
            matches!(result, Err(TransportError::RequestNotAllowed(_))),
            "{uri}: {result:?}"
        );
    }

    assert!(transport.recorded().is_empty());
}

#[test]
fn write_off_refusal_sends_nothing_on_both_transports() {
    let lock_uri = "/sap/bc/adt/oo/classes/zcl_a?_action=LOCK&accessMode=MODIFY&lockHandle=SECRET";
    let request = Request::post(lock_uri, Vec::new());

    let mut http = scripted();
    http.set_write_off(PREFIX);

    let first = http.request(request.clone());
    let second = http.request_within(request.clone(), Duration::from_secs(1));

    for result in [first, second] {
        let error = result.expect_err("HTTP LOCK must be refused");
        let text = error.to_string();

        assert!(matches!(error, TransportError::RequestNotAllowed(_)));
        assert!(text.contains("write: off"), "{text}");
        assert!(text.contains("POST /sap/bc/adt/oo/classes/zcl_a"), "{text}");
        assert!(!text.contains('?'), "{text}");
        assert!(!text.contains("SECRET"), "{text}");
    }

    assert!(http.recorded().is_empty(), "HTTP sent the refused LOCK");

    let mut rfc = RfcTransport::new(FakeRfcApi::ok());
    rfc.set_write_off(PREFIX);

    let first = rfc.request(request.clone());
    let second = rfc.request_within(request.clone(), Duration::from_secs(1));

    for result in [first, second] {
        let error = result.expect_err("RFC LOCK must be refused");
        let text = error.to_string();

        assert!(matches!(error, TransportError::RequestNotAllowed(_)));
        assert!(text.contains("write: off"), "{text}");
        assert!(text.contains("POST /sap/bc/adt/oo/classes/zcl_a"), "{text}");
        assert!(!text.contains('?'), "{text}");
        assert!(!text.contains("SECRET"), "{text}");
    }

    assert_eq!(rfc.api().counts(), (0, 0, 0));
}

#[test]
fn write_off_refusal_is_a_validation_failure_that_never_reroutes() {
    let mut transport = scripted();
    transport.set_write_off(PREFIX);
    let error = transport
        .request(lock("/sap/bc/adt/programs/programs/zprog"))
        .expect_err("LOCK must be refused");
    let failure = Failure::from(&error);

    assert_eq!(failure, Failure::Validation);
    assert!(
        Router::both()
            .select(
                OperationKind::Deploy(ObjectKind::Prog),
                None,
                false,
                failure,
            )
            .is_err()
    );
}

#[test]
fn write_off_keeps_the_rfc_admission_check() {
    let mut transport = RfcTransport::new(FakeRfcApi::ok());
    transport.set_write_off(PREFIX);

    let refused = transport
        .request(Request::get(
            "/sap/bc/adt/programs/programs/zprog/source/main",
        ))
        .expect_err("admission refuses a source read without version=active");

    assert!(matches!(refused, TransportError::RequestNotAllowed(_)));
    assert!(!refused.to_string().contains("write: off"), "{refused}");
    assert_eq!(transport.api().counts(), (0, 0, 0));

    transport
        .request(Request::get("/sap/bc/adt/discovery"))
        .expect("discovery is admitted with the guard on");
    assert_eq!(transport.api().counts(), (1, 0, 1));
}

#[test]
fn a_write_off_connection_sends_no_write_over_http() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut connection = Connection::test_insecure();
    let adt = connection.adt.as_mut().unwrap();
    adt.host = "127.0.0.1".to_owned();
    adt.port = address.port();
    adt.scheme = "http".to_owned();
    adt.insecure = false;
    connection.policies = Policies {
        write: WritePolicy::Off,
        ..Policies::default()
    };
    connection.runner_prefix = PREFIX.to_owned();
    let mut factories = RealFactories::new(CancelFlag::new());
    let mut transport = factories.adt(&connection).expect("open HTTP transport");

    for request in [
        lock("/sap/bc/adt/oo/classes/zcl_a"),
        post(&format!("{CLASSRUN}/{PREFIX}AB12CD34")),
    ] {
        let result = transport.request(request);

        assert!(
            matches!(result, Err(TransportError::RequestNotAllowed(_))),
            "{result:?}"
        );
    }

    assert!(
        listener.accept().is_err(),
        "a write: off connection connected to the listener"
    );
    drop(listener);

    connection.policies = Policies::default();
    let mut transport = factories
        .adt(&connection)
        .expect("open unguarded HTTP transport");
    let error = transport
        .request(lock("/sap/bc/adt/oo/classes/zcl_a"))
        .expect_err("the closed listener refuses the connection");

    assert!(
        !matches!(error, TransportError::RequestNotAllowed(_)),
        "{error:?}"
    );
}
