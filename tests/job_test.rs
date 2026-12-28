//! The job opening on the typed function layer: the XMI logon, the XBP open, the logoff and their
//! outcomes, against a fake that records each call.

use abapreach::operation::job::{JobStep, open_job, submit};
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

fn screen_row(name: &str, kind: &str) -> Vec<(String, TypedValue)> {
    vec![text("NAME", name), text("KIND", kind)]
}

fn screen_ok(rows: Vec<Vec<(String, TypedValue)>>) -> Result<TypedResult, TransportError> {
    ok(vec![
        ("FIELD_INFO".to_owned(), TypedValue::Table(rows)),
        ("RETURN".to_owned(), return_structure("S", "", "000", "")),
    ])
}

fn step_with(params: &[(&str, &str)]) -> JobStep {
    JobStep {
        program: "ZREPORT".to_owned(),
        jobname: "ZJOB".to_owned(),
        variant: None,
        params: params
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect(),
    }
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

#[test]
fn an_open_reply_that_cannot_be_read_is_not_a_lost_reply() {
    let mut api = FakeApi::new(vec![
        logon_ok(),
        Err(TransportError::Protocol(
            "RFC call: the module has run and the result cannot be read: boom".to_owned(),
        )
        .after_send()),
    ]);

    let error = open_job(&mut api, "sapuser", "ZJOB").expect_err("the open reply cannot be read");

    assert_eq!(error.code, 1);
    assert_eq!(error.stdout, "");
    assert_eq!(
        error.stderr,
        "ERROR: job submit: BAPI_XBP_JOB_OPEN: protocol error: RFC call: the module has run and the result cannot be read: boom\nW: job ZJOB may have been opened"
    );
    assert_eq!(api.calls.len(), 2);
}

#[test]
fn a_param_takes_its_kind_from_the_selection_screen() {
    let mut api = FakeApi::new(vec![
        screen_ok(vec![
            screen_row("p_date      ", " "),
            screen_row("S_BUKRS", "S"),
        ]),
        logon_ok(),
        ok(vec![
            text("JOBCOUNT", "12345678"),
            ("RETURN".to_owned(), return_structure("S", "", "000", "")),
        ]),
        ok(vec![
            text("STEP_NUMBER", "1"),
            text("TEMP_VARIANT", "TMPVAR1"),
            ("RETURN".to_owned(), return_structure("S", "", "000", "")),
        ]),
        logon_ok(),
        logon_ok(),
        logoff_ok(),
    ]);
    let step = step_with(&[("P_DATE", "20260101"), ("S_BUKRS", "1000")]);

    let exit = submit(&mut api, "sapuser", &step);

    assert_eq!(exit.code, 0);
    assert_eq!(api.calls.len(), 7);
    assert_eq!(api.calls[0].function, "RS_SELECTIONS_DESCRIPTION_RFC");
    assert_eq!(
        api.calls[3].inputs[4],
        (
            "SELINFO".to_owned(),
            TypedValue::Table(vec![
                vec![
                    text("SELNAME", "P_DATE"),
                    text("KIND", "P"),
                    text("SIGN", "I"),
                    text("OPTION", "EQ"),
                    text("LOW", "20260101"),
                ],
                vec![
                    text("SELNAME", "S_BUKRS"),
                    text("KIND", "S"),
                    text("SIGN", "I"),
                    text("OPTION", "EQ"),
                    text("LOW", "1000"),
                ],
            ]),
        )
    );
}

#[test]
fn an_unknown_name_or_a_screen_that_cannot_be_read_opens_nothing() {
    let not_on_screen = |name: &str| {
        format!("REJECTED: parameter {name} is not on the selection screen of report ZREPORT")
    };
    let cannot_read = "REJECTED: the selection screen of report ZREPORT cannot be read";
    let cases = vec![
        (
            screen_ok(vec![screen_row("P_DATE", "P")]),
            step_with(&[("P_TYPO", "1")]),
            not_on_screen("P_TYPO"),
        ),
        (
            Err(TransportError::Protocol(
                "RfcInvoke [NO_SELECTIONS]: abap exception (RFC code 5)".to_owned(),
            )
            .after_send()),
            step_with(&[("P_DATE", "1"), ("P_USER", "2")]),
            not_on_screen("P_DATE"),
        ),
        (
            Err(TransportError::Authorization(
                "RfcInvoke [NO_SELECTIONS]: no authorization (RFC code 5)".to_owned(),
            )
            .after_send()),
            step_with(&[("P_DATE", "1")]),
            not_on_screen("P_DATE"),
        ),
        (
            Err(TransportError::Protocol(
                "RfcInvoke [REPORT_NOT_EXISTENT]: report not found; [NO_SELECTIONS] in the message (RFC code 5)"
                    .to_owned(),
            )
            .after_send()),
            step_with(&[("P_DATE", "1")]),
            cannot_read.to_owned(),
        ),
        (
            ok(vec![
                (
                    "FIELD_INFO".to_owned(),
                    TypedValue::Table(vec![screen_row("P_DATE", "P")]),
                ),
                (
                    "RETURN".to_owned(),
                    return_structure("E", "ZBAPI", "001", "screen refused"),
                ),
            ]),
            step_with(&[("P_DATE", "1")]),
            cannot_read.to_owned(),
        ),
    ];

    for (reply, step, expected) in cases {
        let mut api = FakeApi::new(vec![reply]);
        let exit = submit(&mut api, "sapuser", &step);
        assert_eq!(exit.code, 1);
        assert_eq!(exit.stdout, "");
        assert_eq!(exit.stderr, expected);
        assert_eq!(api.calls.len(), 1);
        assert_eq!(api.calls[0].function, "RS_SELECTIONS_DESCRIPTION_RFC");
    }
}

#[test]
fn a_submit_sends_the_six_calls_once_with_the_step_arguments() {
    let mut api = FakeApi::new(vec![
        screen_ok(vec![screen_row("P_DATE", "P"), screen_row("P_USER", "P")]),
        logon_ok(),
        ok(vec![
            text("JOBCOUNT", "12345678"),
            ("RETURN".to_owned(), return_structure("S", "", "000", "")),
        ]),
        ok(vec![
            text("STEP_NUMBER", "1"),
            text("TEMP_VARIANT", "TMPVAR1"),
            ("RETURN".to_owned(), return_structure("S", "", "000", "")),
        ]),
        logon_ok(),
        logon_ok(),
        logoff_ok(),
    ]);
    let step = JobStep {
        program: "ZREPORT".to_owned(),
        jobname: "ZJOB".to_owned(),
        variant: Some("ZVAR".to_owned()),
        params: vec![
            ("P_DATE".to_owned(), "20260101".to_owned()),
            ("P_USER".to_owned(), "SAPUSER".to_owned()),
        ],
    };

    let exit = submit(&mut api, "sapuser", &step);

    assert_eq!(exit.code, 0);
    assert_eq!(exit.stdout, "SUBMITTED job ZJOB 12345678");
    assert_eq!(
        exit.stderr,
        "W: the job, its spool request and the XMI log entry stay in SAP\nW: temporary variant TMPVAR1 stays in SAP"
    );
    let functions: Vec<&str> = api
        .calls
        .iter()
        .map(|call| call.function.as_str())
        .collect();
    assert_eq!(
        functions,
        vec![
            "RS_SELECTIONS_DESCRIPTION_RFC",
            "BAPI_XMI_LOGON",
            "BAPI_XBP_JOB_OPEN",
            "BAPI_XBP_JOB_ADD_ABAP_STEP",
            "BAPI_XBP_JOB_CLOSE",
            "BAPI_XBP_JOB_START_ASAP",
            "BAPI_XMI_LOGOFF",
        ]
    );
    assert_eq!(
        api.calls[0],
        TypedCall {
            function: "RS_SELECTIONS_DESCRIPTION_RFC".to_owned(),
            inputs: vec![text("REPORT", "ZREPORT"), text("DEFAULT_VALUES", " ")],
            outputs: vec!["FIELD_INFO".to_owned(), "RETURN".to_owned()],
        }
    );
    assert_eq!(
        api.calls[2].inputs,
        vec![
            text("JOBNAME", "ZJOB"),
            text("EXTERNAL_USER_NAME", "SAPUSER")
        ]
    );
    assert_eq!(
        api.calls[3].inputs,
        vec![
            text("JOBNAME", "ZJOB"),
            text("JOBCOUNT", "12345678"),
            text("EXTERNAL_USER_NAME", "SAPUSER"),
            text("ABAP_PROGRAM_NAME", "ZREPORT"),
            text("ABAP_VARIANT_NAME", "ZVAR"),
            (
                "SELINFO".to_owned(),
                TypedValue::Table(vec![
                    vec![
                        text("SELNAME", "P_DATE"),
                        text("KIND", "P"),
                        text("SIGN", "I"),
                        text("OPTION", "EQ"),
                        text("LOW", "20260101"),
                    ],
                    vec![
                        text("SELNAME", "P_USER"),
                        text("KIND", "P"),
                        text("SIGN", "I"),
                        text("OPTION", "EQ"),
                        text("LOW", "SAPUSER"),
                    ],
                ]),
            ),
        ]
    );
    assert_eq!(
        api.calls[3].outputs,
        vec![
            "STEP_NUMBER".to_owned(),
            "TEMP_VARIANT".to_owned(),
            "RETURN".to_owned(),
        ]
    );
    assert_eq!(
        api.calls[4].inputs,
        vec![
            text("JOBNAME", "ZJOB"),
            text("JOBCOUNT", "12345678"),
            text("EXTERNAL_USER_NAME", "SAPUSER"),
        ]
    );
    assert_eq!(api.calls[4].outputs, vec!["RETURN".to_owned()]);
    assert_eq!(
        api.calls[5].inputs,
        vec![
            text("JOBNAME", "ZJOB"),
            text("JOBCOUNT", "12345678"),
            text("EXTERNAL_USER_NAME", "SAPUSER"),
            text("TARGET_SERVER", ""),
        ]
    );
    assert_eq!(api.calls[5].outputs, vec!["RETURN".to_owned()]);
    assert_eq!(api.calls[6].function, "BAPI_XMI_LOGOFF");
    assert_eq!(api.calls[6].inputs, vec![text("INTERFACE", "XBP")]);
}

#[test]
fn a_return_of_type_e_after_open_names_the_job_and_logs_off() {
    let mut api = FakeApi::new(vec![
        screen_ok(vec![screen_row("P_DATE", "P")]),
        logon_ok(),
        ok(vec![
            text("JOBCOUNT", "12345678"),
            ("RETURN".to_owned(), return_structure("S", "", "000", "")),
        ]),
        ok(vec![
            text("STEP_NUMBER", "0"),
            text("TEMP_VARIANT", "  "),
            (
                "RETURN".to_owned(),
                return_structure("E", "ZBAPI", "001", "step refused"),
            ),
        ]),
        logoff_ok(),
    ]);
    let step = step_with(&[("P_DATE", "20260101")]);

    let exit = submit(&mut api, "sapuser", &step);

    assert_eq!(exit.code, 1);
    assert_eq!(
        exit.stdout,
        "PARTIAL: job ZJOB 12345678 stays in SAP, not started: BAPI_XBP_JOB_ADD_ABAP_STEP: ZBAPI 001 step refused"
    );
    assert_eq!(exit.stderr, "W: a temporary variant may stay in SAP");
    let functions: Vec<&str> = api
        .calls
        .iter()
        .map(|call| call.function.as_str())
        .collect();
    assert_eq!(
        functions,
        vec![
            "RS_SELECTIONS_DESCRIPTION_RFC",
            "BAPI_XMI_LOGON",
            "BAPI_XBP_JOB_OPEN",
            "BAPI_XBP_JOB_ADD_ABAP_STEP",
            "BAPI_XMI_LOGOFF",
        ]
    );
}

#[test]
fn a_start_without_a_clear_answer_is_unknown() {
    let step = || JobStep {
        program: "ZREPORT".to_owned(),
        jobname: "ZJOB".to_owned(),
        variant: None,
        params: Vec::new(),
    };
    let opened = || {
        vec![
            logon_ok(),
            ok(vec![
                text("JOBCOUNT", "12345678"),
                ("RETURN".to_owned(), return_structure("S", "", "000", "")),
            ]),
            logon_ok(),
            logon_ok(),
        ]
    };

    // Lost reply: RUN_UNKNOWN and no logoff.
    let mut replies = opened();
    replies.push(Err(TransportError::PostSendUncertain("timeout".to_owned())));
    let mut api = FakeApi::new(replies);
    let exit = submit(&mut api, "sapuser", &step());
    assert_eq!(exit.code, 1);
    assert_eq!(
        exit.stdout,
        "PARTIAL: job ZJOB 12345678 stays in SAP; whether it started is unknown"
    );
    assert_eq!(
        exit.stderr,
        "RUN_UNKNOWN: the reply was lost; the code may have run"
    );
    assert_eq!(api.calls.len(), 5);

    // A reply that arrived but cannot be read: unknown with the reason, no RUN_UNKNOWN.
    let mut replies = opened();
    replies.push(Err(TransportError::Protocol(
        "RFC call: the module has run and the result cannot be read: boom".to_owned(),
    )
    .after_send()));
    let mut api = FakeApi::new(replies);
    let exit = submit(&mut api, "sapuser", &step());
    assert_eq!(exit.code, 1);
    assert_eq!(
        exit.stdout,
        "PARTIAL: job ZJOB 12345678 stays in SAP; whether it started is unknown: BAPI_XBP_JOB_START_ASAP: protocol error: RFC call: the module has run and the result cannot be read: boom"
    );
    assert_eq!(exit.stderr, "");
    assert_eq!(api.calls.len(), 5);

    // A reply without RETURN: unknown with the reason, no RUN_UNKNOWN, with the logoff.
    let mut replies = opened();
    replies.push(ok(vec![]));
    replies.push(logoff_ok());
    let mut api = FakeApi::new(replies);
    let exit = submit(&mut api, "sapuser", &step());
    assert_eq!(exit.code, 1);
    assert_eq!(
        exit.stdout,
        "PARTIAL: job ZJOB 12345678 stays in SAP; whether it started is unknown: BAPI_XBP_JOB_START_ASAP: no RETURN"
    );
    assert_eq!(exit.stderr, "");
    assert_eq!(api.calls.len(), 6);
    assert_eq!(api.calls[5].function, "BAPI_XMI_LOGOFF");
}
