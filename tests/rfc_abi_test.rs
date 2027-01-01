use abapreach::backend::Failure;
use abapreach::config::Connection;
use abapreach::transport::TransportError;
use abapreach::transport::rfc::{
    DynamicRfcApi, Env, RfcLibrary, RfcPhase, RfcSymbols, classify_rfc_error,
    connection_parameters, init_trace_environment, is_abap_runtime_failure,
    is_sent_abap_authorization,
};

// RFC_RC values from sapnwrfc.h, kept as literals so a wrong constant in the product is caught.
const COMMUNICATION_FAILURE: i32 = 1;
const LOGON_FAILURE: i32 = 2;
const ABAP_RUNTIME_FAILURE: i32 = 3;
const ABAP_MESSAGE: i32 = 4;
const ABAP_EXCEPTION: i32 = 5;
const CLOSED: i32 = 6;
const TIMEOUT: i32 = 8;
const CONVERSION_FAILURE: i32 = 22;
const ABAP_CLASS_EXCEPTION: i32 = 27;
const AUTHORIZATION_FAILURE: i32 = 29;

#[test]
fn symbols_are_the_complete_dynamic_abi_surface() {
    assert_eq!(
        RfcSymbols::required_names(),
        vec![
            "RfcOpenConnection",
            "RfcPing",
            "RfcGetVersion",
            "RfcGetFunctionDesc",
            "RfcCreateFunction",
            "RfcGetStructure",
            "RfcGetTable",
            "RfcAppendNewRow",
            "RfcSetString",
            "RfcSetXString",
            "RfcGetStringLength",
            "RfcGetString",
            "RfcGetXString",
            "RfcInvoke",
            "RfcDestroyFunction",
            "RfcCloseConnection",
        ]
    );
}

#[test]
fn ffi_layout_matches_the_spike_definitions() {
    assert!(DynamicRfcApi::abi_layout_checked());
}

#[test]
fn open_connect_failure_is_pre_send() {
    let error = classify_rfc_error(RfcPhase::Open, COMMUNICATION_FAILURE, "no route");

    assert!(
        matches!(error, TransportError::PreSendConnectivity(_)),
        "{error:?}"
    );
}

#[test]
fn authorization_failures_keep_their_class_and_mark_invoke_as_sent() {
    for phase in [RfcPhase::Open, RfcPhase::Prepare, RfcPhase::Invoke] {
        for code in [LOGON_FAILURE, AUTHORIZATION_FAILURE] {
            let error = classify_rfc_error(phase, code, "denied");

            assert_eq!(Failure::from(&error), Failure::Authorization);
            assert_eq!(error.was_sent(), phase == RfcPhase::Invoke);
        }
    }
}

#[test]
fn sdk_authorization_and_conversion_codes_are_never_swapped() {
    let denied = classify_rfc_error(RfcPhase::Open, AUTHORIZATION_FAILURE, "denied");

    assert_eq!(Failure::from(&denied), Failure::Authorization);
    assert!(!denied.was_sent(), "{denied:?}");

    let class_exception = classify_rfc_error(RfcPhase::Invoke, ABAP_CLASS_EXCEPTION, "ZCX_FAILURE");
    let conversion = classify_rfc_error(RfcPhase::Invoke, CONVERSION_FAILURE, "bad parameter");

    assert_eq!(Failure::from(&class_exception), Failure::Validation);
    assert!(class_exception.was_sent(), "{class_exception:?}");
    assert!(conversion.was_sent(), "{conversion:?}");
    assert!(
        !matches!(conversion, TransportError::PreSendConnectivity(_)),
        "{conversion:?}"
    );
}

#[test]
fn prepare_communication_failure_is_pre_send_and_other_prepare_errors_stop() {
    let lost = classify_rfc_error(RfcPhase::Prepare, COMMUNICATION_FAILURE, "lost");
    let other = classify_rfc_error(RfcPhase::Prepare, 15, "invalid parameter");

    assert!(
        matches!(lost, TransportError::PreSendConnectivity(_)),
        "{lost:?}"
    );
    assert!(matches!(other, TransportError::Protocol(_)), "{other:?}");
}

#[test]
fn invoke_communication_failure_is_post_send_uncertain() {
    for code in [COMMUNICATION_FAILURE, CLOSED, TIMEOUT] {
        let error = classify_rfc_error(RfcPhase::Invoke, code, "connection lost");

        assert!(error.is_post_send_uncertain(), "{code}: {error:?}");
    }
}

#[test]
fn invoke_abap_failures_are_sent_and_keep_their_failure_class() {
    let exception = classify_rfc_error(RfcPhase::Invoke, ABAP_EXCEPTION, "NO_SUCH_ENTRY");
    let runtime = classify_rfc_error(RfcPhase::Invoke, ABAP_RUNTIME_FAILURE, "SYSTEM_FAILURE");
    let denied = classify_rfc_error(
        RfcPhase::Invoke,
        ABAP_RUNTIME_FAILURE,
        "No authorization for S_RFC",
    );

    assert!(exception.was_sent());
    assert!(runtime.was_sent());
    assert!(denied.was_sent());
    assert_eq!(Failure::from(&exception), Failure::Validation);
    assert_eq!(Failure::from(&runtime), Failure::Validation);
    assert_eq!(Failure::from(&denied), Failure::Authorization);
}

fn names(parameters: &[(String, String)]) -> Vec<&str> {
    parameters.iter().map(|(name, _)| name.as_str()).collect()
}

#[test]
fn connection_parameters_use_sdk_names_and_optional_saprouter() {
    let mut connection = Connection::test_insecure();
    let parameters = connection_parameters(&connection).unwrap();

    assert_eq!(
        names(&parameters),
        vec![
            "ASHOST",
            "SYSNR",
            "CLIENT",
            "USER",
            "PASSWD",
            "LANG",
            "NO_BASXML"
        ]
    );
    assert_eq!(parameters[0].1, "example.com");
    assert_eq!(parameters[2].1, "100");
    // Classic serialization: the server fails to read a basXML stream of high-entropy data from
    // about 64 KB on, which a source file in `MESSAGE_BODY` is.
    assert_eq!(parameters[6].1, "1");

    connection.rfc.as_mut().unwrap().saprouter = Some("/H/router.example.com/S/3299/H/".to_owned());
    let parameters = connection_parameters(&connection).unwrap();

    assert_eq!(parameters.last().unwrap().0, "SAPROUTER");
}

#[test]
fn installed_library_resolves_every_symbol_and_reports_a_version() {
    // `load` no longer sets the trace environment; `run_main` does, while the main thread only
    // waits in `join` and reads no environment, before `ctrlc` starts its handler.
    init_trace_environment();

    let Ok(library) = RfcLibrary::load(&Env::current()) else {
        eprintln!("skipped: no loadable RFC library on this machine");
        return;
    };
    let api = DynamicRfcApi::load(library, Vec::new()).unwrap();
    let (major, _minor, _patch) = api.version();

    assert!(major >= 7, "unexpected RFC library major version {major}");
}

#[test]
fn only_a_sent_abap_code_makes_an_authorization_error_uncertain() {
    for code in [
        ABAP_RUNTIME_FAILURE,
        ABAP_MESSAGE,
        ABAP_EXCEPTION,
        ABAP_CLASS_EXCEPTION,
    ] {
        let error = classify_rfc_error(RfcPhase::Invoke, code, "no authorization");

        assert!(is_sent_abap_authorization(&error), "{code}: {error:?}");
    }

    for code in [LOGON_FAILURE, AUTHORIZATION_FAILURE] {
        let error = classify_rfc_error(RfcPhase::Invoke, code, "no authorization");

        assert!(!is_sent_abap_authorization(&error), "{code}: {error:?}");
    }

    let unsent = classify_rfc_error(RfcPhase::Prepare, ABAP_EXCEPTION, "no authorization");
    let http = TransportError::Authorization("HTTP 401".to_owned());
    let protocol = TransportError::Protocol("x (RFC code 3)".to_owned()).after_send();

    assert!(!is_sent_abap_authorization(&unsent), "{unsent:?}");
    assert!(!is_sent_abap_authorization(&http), "{http:?}");
    assert!(!is_sent_abap_authorization(&protocol), "{protocol:?}");
}

#[test]
fn rfc_closed_is_a_runtime_failure_only_for_a_known_dump_text() {
    let screen = classify_rfc_error(
        RfcPhase::Invoke,
        CLOSED,
        "Screen output without connection to user.",
    );
    let shouted = classify_rfc_error(
        RfcPhase::Invoke,
        CLOSED,
        "SCREEN OUTPUT WITHOUT CONNECTION TO USER",
    );
    let other = classify_rfc_error(RfcPhase::Invoke, CLOSED, "connection closed");
    // The text alone is not enough: the code must be RFC_CLOSED or RFC_ABAP_RUNTIME_FAILURE.
    let wrong_code = classify_rfc_error(
        RfcPhase::Invoke,
        COMMUNICATION_FAILURE,
        "Screen output without connection to user.",
    );
    let runtime = classify_rfc_error(RfcPhase::Invoke, ABAP_RUNTIME_FAILURE, "SYSTEM_FAILURE");
    let exception = classify_rfc_error(RfcPhase::Invoke, ABAP_EXCEPTION, "NO_SUCH_ENTRY");

    assert!(is_abap_runtime_failure(&screen), "{screen:?}");
    assert!(is_abap_runtime_failure(&shouted), "{shouted:?}");
    assert!(!is_abap_runtime_failure(&other), "{other:?}");
    assert!(!is_abap_runtime_failure(&wrong_code), "{wrong_code:?}");
    assert!(is_abap_runtime_failure(&runtime), "{runtime:?}");
    assert!(!is_abap_runtime_failure(&exception), "{exception:?}");
}

#[test]
fn rfc_closed_is_a_runtime_failure_for_the_758_dynpro_send_text() {
    let text =
        "Sending of dynpro YTEST_ABAPREACH_X17A 1000 not possible: No window system type specified";
    let dynpro = classify_rfc_error(RfcPhase::Invoke, CLOSED, text);
    // The text alone is not enough: the code must be RFC_CLOSED or RFC_ABAP_RUNTIME_FAILURE.
    let wrong_code = classify_rfc_error(RfcPhase::Invoke, COMMUNICATION_FAILURE, text);

    assert!(is_abap_runtime_failure(&dynpro), "{dynpro:?}");
    assert!(!is_abap_runtime_failure(&wrong_code), "{wrong_code:?}");
}
