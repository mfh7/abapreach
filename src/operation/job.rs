//! Opens a background job through the XBP function modules. `open_job` returns the `JOBCOUNT` and
//! leaves the XMI session open for the caller; a failed open sends `BAPI_XMI_LOGOFF` when the
//! logon succeeded and no transport error happened.

use crate::app::{Exit, append_note};
use crate::operation::locks::printable;
use crate::operation::run::RUN_UNKNOWN;
use crate::transport::rfc::{FunctionApi, TypedCall, TypedValue};

const LOGON: &str = "BAPI_XMI_LOGON";
const JOB_OPEN: &str = "BAPI_XBP_JOB_OPEN";
const LOGOFF: &str = "BAPI_XMI_LOGOFF";
const RETURN: &str = "RETURN";
const XBP: &str = "XBP";

enum Reply {
    /// `TYPE` is neither `E` nor `A`.
    Pass,
    /// `TYPE` is `E` or `A`; the `<why>` names the module and the SAP message.
    Refused(String),
    /// The reply has no `RETURN` structure or no `TYPE`.
    NoReturn,
}

fn field<'a>(fields: &'a [(String, TypedValue)], name: &str) -> Option<&'a TypedValue> {
    fields
        .iter()
        .find_map(|(field, value)| (field == name).then_some(value))
}

fn field_text<'a>(fields: &'a [(String, TypedValue)], name: &str) -> Option<&'a str> {
    match field(fields, name)? {
        TypedValue::Text(text) => Some(text),
        _ => None,
    }
}

fn input(name: &str, value: &str) -> (String, TypedValue) {
    (name.to_owned(), TypedValue::Text(value.to_owned()))
}

fn returned(fm: &str, output: &[(String, TypedValue)]) -> Reply {
    let Some(TypedValue::Structure(fields)) = field(output, RETURN) else {
        return Reply::NoReturn;
    };
    let Some(kind) = field_text(fields, "TYPE") else {
        return Reply::NoReturn;
    };
    if !matches!(kind, "E" | "A") {
        return Reply::Pass;
    }
    Reply::Refused(format!(
        "{fm}: {} {} {}",
        printable(field_text(fields, "ID").unwrap_or_default()),
        printable(field_text(fields, "NUMBER").unwrap_or_default()),
        printable(field_text(fields, "MESSAGE").unwrap_or_default()),
    ))
}

fn error_exit(why: String) -> Exit {
    Exit {
        code: 1,
        stdout: String::new(),
        stderr: format!("ERROR: job submit: {}", printable(&why)),
    }
}

/// Sends `BAPI_XMI_LOGOFF` once and returns its warning when it fails.
fn logoff(api: &mut dyn FunctionApi) -> Option<String> {
    let call = TypedCall {
        function: LOGOFF.to_owned(),
        inputs: vec![input("INTERFACE", XBP)],
        outputs: vec![RETURN.to_owned()],
    };
    match api.call_function_typed(&call) {
        Ok(result) if matches!(returned(LOGOFF, &result.outputs), Reply::Pass) => None,
        _ => Some("W: XMI logoff failed".to_owned()),
    }
}

fn refused_exit(api: &mut dyn FunctionApi, why: String) -> Exit {
    let mut exit = error_exit(why);
    append_note(&mut exit.stderr, logoff(api));
    exit
}

fn maybe_opened_exit(api: &mut dyn FunctionApi, jobname: &str, why: String) -> Exit {
    let mut exit = error_exit(why);
    append_note(
        &mut exit.stderr,
        Some(format!(
            "W: job {} may have been opened",
            printable(jobname)
        )),
    );
    append_note(&mut exit.stderr, logoff(api));
    exit
}

/// Opens a background job for `user` and returns its `JOBCOUNT`. The XMI session stays open for
/// the caller; on failure the finished `Exit` already sent the logoff where the rules ask for it.
pub fn open_job(api: &mut dyn FunctionApi, user: &str, jobname: &str) -> Result<String, Exit> {
    let logon = TypedCall {
        function: LOGON.to_owned(),
        inputs: vec![
            input("EXTCOMPANY", "ABAPREACH"),
            input("EXTPRODUCT", "ABAPREACH"),
            input("INTERFACE", XBP),
            input("VERSION", "3.0"),
        ],
        outputs: vec![RETURN.to_owned()],
    };
    let reply = match api.call_function_typed(&logon) {
        Ok(reply) => reply,
        Err(error) => return Err(error_exit(format!("{LOGON}: {error}"))),
    };
    match returned(LOGON, &reply.outputs) {
        Reply::Pass => {}
        Reply::Refused(why) => return Err(error_exit(why)),
        Reply::NoReturn => return Err(error_exit(format!("{LOGON}: no RETURN"))),
    }

    let open = TypedCall {
        function: JOB_OPEN.to_owned(),
        inputs: vec![
            input("JOBNAME", jobname),
            input("EXTERNAL_USER_NAME", &user.to_uppercase()),
        ],
        outputs: vec!["JOBCOUNT".to_owned(), RETURN.to_owned()],
    };
    let reply = match api.call_function_typed(&open) {
        Ok(reply) => reply,
        Err(error) if error.was_sent() => {
            return Err(Exit {
                code: 1,
                stdout: String::new(),
                stderr: format!(
                    "{RUN_UNKNOWN}\nW: job {} may have been opened",
                    printable(jobname)
                ),
            });
        }
        Err(error) => return Err(error_exit(format!("{JOB_OPEN}: {error}"))),
    };
    match returned(JOB_OPEN, &reply.outputs) {
        Reply::Pass => {}
        Reply::Refused(why) => return Err(refused_exit(api, why)),
        Reply::NoReturn => {
            return Err(maybe_opened_exit(
                api,
                jobname,
                format!("{JOB_OPEN}: no RETURN"),
            ));
        }
    }
    match field(&reply.outputs, "JOBCOUNT") {
        Some(TypedValue::Text(count)) if !count.trim().is_empty() => Ok(printable(count)),
        _ => Err(maybe_opened_exit(
            api,
            jobname,
            format!("{JOB_OPEN}: empty JOBCOUNT"),
        )),
    }
}
