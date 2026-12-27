//! The job opening on the typed function layer: the XMI logon, the XBP open, the logoff and their
//! outcomes, against a fake that records each call.

use abapreach::operation::job::open_job;
use abapreach::transport::TransportError;
use abapreach::transport::rfc::{
    FunctionApi, FunctionCall, FunctionInfo, FunctionResult, TypedCall, TypedResult, TypedValue,
};
use std::collections::VecDeque;

struct FakeApi {
    replies: VecDeque<Result<TypedResult, TransportError>>,
    calls: Vec<TypedCall>,
}

impl FakeApi {
    fn new(replies: Vec<Result<TypedResult, TransportError>>) -> Self {
        Self {
            replies: replies.into(),
            calls: Vec::new(),
        }
    }
}

impl FunctionApi for FakeApi {
    fn describe_function(&mut self, _: &str) -> Result<Option<FunctionInfo>, TransportError> {
        panic!("the job operation only calls the typed function")
    }

    fn call_function(&mut self, _: &FunctionCall) -> Result<FunctionResult, TransportError> {
        panic!("the job operation only calls the typed function")
    }

    fn call_function_typed(&mut self, call: &TypedCall) -> Result<TypedResult, TransportError> {
        self.calls.push(call.clone());
        self.replies
            .pop_front()
            .expect("a queued reply for every call")
    }
}

fn text(name: &str, value: &str) -> (String, TypedValue) {
    (name.to_owned(), TypedValue::Text(value.to_owned()))
}

fn return_structure(kind: &str, id: &str, number: &str, message: &str) -> TypedValue {
    TypedValue::Structure(vec![
        text("TYPE", kind),
        text("ID", id),
        text("NUMBER", number),
        text("MESSAGE", message),
    ])
}

fn ok(outputs: Vec<(String, TypedValue)>) -> Result<TypedResult, TransportError> {
    Ok(TypedResult { outputs })
}

fn logon_ok() -> Result<TypedResult, TransportError> {
    ok(vec![(
        "RETURN".to_owned(),
        return_structure("S", "", "000", ""),
    )])
}

fn logoff_ok() -> Result<TypedResult, TransportError> {
    ok(vec![(
        "RETURN".to_owned(),
        return_structure("S", "", "000", ""),
    )])
}

fn refusal() -> (String, TypedValue) {
    (
        "RETURN".to_owned(),
        return_structure("E", "ZBAPI", "001", "job refused"),
    )
}

#[test]
fn open_job_sends_the_logon_and_the_open_once() {
    let mut api = FakeApi::new(vec![
        logon_ok(),
        ok(vec![
            text("JOBCOUNT", "12345678"),
            ("RETURN".to_owned(), return_structure("S", "", "000", "")),
        ]),
    ]);

    let count = open_job(&mut api, "josé", "ZJOB").expect("the job opens");

    assert_eq!(count, "12345678");
    assert_eq!(api.calls.len(), 2);
    assert_eq!(api.calls[0].function, "BAPI_XMI_LOGON");
    assert_eq!(
        api.calls[0].inputs,
        vec![
            text("EXTCOMPANY", "ABAPREACH"),
            text("EXTPRODUCT", "ABAPREACH"),
            text("INTERFACE", "XBP"),
            text("VERSION", "3.0"),
        ]
    );
    assert_eq!(api.calls[0].outputs, vec!["RETURN".to_owned()]);
    assert_eq!(api.calls[1].function, "BAPI_XBP_JOB_OPEN");
    assert_eq!(
        api.calls[1].inputs,
        vec![text("JOBNAME", "ZJOB"), text("EXTERNAL_USER_NAME", "JOSÉ"),]
    );
    assert_eq!(
        api.calls[1].outputs,
        vec!["JOBCOUNT".to_owned(), "RETURN".to_owned()]
    );
}

#[test]
fn a_refused_open_logs_off_and_a_refused_logon_does_not() {
    // Refused open: the logon succeeded, so the logoff is sent once.
    let mut api = FakeApi::new(vec![logon_ok(), ok(vec![refusal()]), logoff_ok()]);
    let error = open_job(&mut api, "sapuser", "ZJOB").expect_err("the open is refused");
    assert_eq!(error.code, 1);
    assert_eq!(error.stdout, "");
    assert_eq!(
        error.stderr,
        "ERROR: job submit: BAPI_XBP_JOB_OPEN: ZBAPI 001 job refused"
    );
    assert_eq!(api.calls.len(), 3);
    assert_eq!(api.calls[2].function, "BAPI_XMI_LOGOFF");
    assert_eq!(api.calls[2].inputs, vec![text("INTERFACE", "XBP")]);
    assert_eq!(api.calls[2].outputs, vec!["RETURN".to_owned()]);

    // Refused logon: no logoff.
    let mut api = FakeApi::new(vec![ok(vec![refusal()])]);
    let error = open_job(&mut api, "sapuser", "ZJOB").expect_err("the logon is refused");
    assert_eq!(error.code, 1);
    assert_eq!(
        error.stderr,
        "ERROR: job submit: BAPI_XMI_LOGON: ZBAPI 001 job refused"
    );
    assert_eq!(api.calls.len(), 1);
    assert_eq!(api.calls[0].function, "BAPI_XMI_LOGON");

    // A failing logoff only adds its warning.
    let mut api = FakeApi::new(vec![
        logon_ok(),
        ok(vec![refusal()]),
        Err(TransportError::PostSendUncertain(
            "logoff timeout".to_owned(),
        )),
    ]);
    let error = open_job(&mut api, "sapuser", "ZJOB").expect_err("the open is refused");
    assert_eq!(error.code, 1);
    assert_eq!(
        error.stderr,
        "ERROR: job submit: BAPI_XBP_JOB_OPEN: ZBAPI 001 job refused\nW: XMI logoff failed"
    );
    assert_eq!(api.calls.len(), 3);
}

#[test]
fn an_open_without_a_clear_answer_may_have_opened_the_job() {
    // A lost reply: RUN_UNKNOWN, no logoff after a transport error.
    let mut api = FakeApi::new(vec![
        logon_ok(),
        Err(TransportError::PostSendUncertain("timeout".to_owned())),
    ]);
    let error = open_job(&mut api, "sapuser", "ZJOB").expect_err("the open may have run");
    assert_eq!(error.code, 1);
    assert_eq!(error.stdout, "");
    assert_eq!(
        error.stderr,
        "RUN_UNKNOWN: the reply was lost; the code may have run\nW: job ZJOB may have been opened"
    );
    assert_eq!(api.calls.len(), 2);

    // A reply without RETURN: the error line and the warning, with the logoff.
    let mut api = FakeApi::new(vec![logon_ok(), ok(vec![]), logoff_ok()]);
    let error = open_job(&mut api, "sapuser", "ZJOB").expect_err("the reply is unclear");
    assert_eq!(error.code, 1);
    assert_eq!(
        error.stderr,
        "ERROR: job submit: BAPI_XBP_JOB_OPEN: no RETURN\nW: job ZJOB may have been opened"
    );
    assert_eq!(api.calls.len(), 3);
    assert_eq!(api.calls[2].function, "BAPI_XMI_LOGOFF");

    // A blank JOBCOUNT with no E/A: the error line and the warning, with the logoff.
    let mut api = FakeApi::new(vec![
        logon_ok(),
        ok(vec![
            text("JOBCOUNT", "  "),
            ("RETURN".to_owned(), return_structure("S", "", "000", "")),
        ]),
        logoff_ok(),
    ]);
    let error = open_job(&mut api, "sapuser", "ZJOB").expect_err("the count is empty");
    assert_eq!(error.code, 1);
    assert_eq!(
        error.stderr,
        "ERROR: job submit: BAPI_XBP_JOB_OPEN: empty JOBCOUNT\nW: job ZJOB may have been opened"
    );
    assert_eq!(api.calls.len(), 3);
}
