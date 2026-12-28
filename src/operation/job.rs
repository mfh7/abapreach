//! Opens and submits a background job through the XBP function modules. `open_job` returns the
//! `JOBCOUNT` and leaves the XMI session open for the caller; a failed open sends
//! `BAPI_XMI_LOGOFF` when the logon succeeded and no transport error happened. `submit` adds one
//! ABAP step, closes the job and starts it as soon as possible.

use crate::app::{Exit, Factories, append_note, stop};
use crate::cli::RunKind;
use crate::config::Connection;
use crate::operation::locks::printable;
use crate::operation::run::RUN_UNKNOWN;
use crate::operation::run_plan::{
    RawArgs, RunArgs, cli_gate_for, plan_changed_text, plan_mismatch_text,
};
use crate::policy::RunPolicy;
use crate::transport::rfc::{FunctionApi, TypedCall, TypedValue};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use std::path::Path;

const LOGON: &str = "BAPI_XMI_LOGON";
const JOB_OPEN: &str = "BAPI_XBP_JOB_OPEN";
const JOB_ADD_STEP: &str = "BAPI_XBP_JOB_ADD_ABAP_STEP";
const JOB_CLOSE: &str = "BAPI_XBP_JOB_CLOSE";
const JOB_START_ASAP: &str = "BAPI_XBP_JOB_START_ASAP";
const LOGOFF: &str = "BAPI_XMI_LOGOFF";
const RETURN: &str = "RETURN";
const XBP: &str = "XBP";
const JOB_NAME_MAX: usize = 32;
const JOB_PLAN_VERSION: u32 = 1;

/// The object kinds `job submit` accepts.
#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub enum Kind {
    #[value(name = "PROG")]
    Prog,
}

/// One ABAP step of a background job: a report, an optional variant and selection screen
/// parameters.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JobStep {
    pub program: String,
    pub jobname: String,
    pub variant: Option<String>,
    pub params: Vec<(String, String)>,
}

/// Builds the step of a report job with the argument rules of `run PROG` and the job name rule.
pub fn job_step(
    program: &str,
    variant: Option<&str>,
    params: &[String],
    jobname: Option<&str>,
    allow_standard: bool,
) -> Result<JobStep, String> {
    let args = RunArgs::parse(
        &RawArgs {
            kind: RunKind::Prog,
            target: program,
            params,
            variant,
            alv: None,
            alv_columns: None,
            max_output: None,
        },
        None,
    )?;
    args.check_scope(allow_standard)?;
    if args.variant.is_some() && !args.params.is_empty() {
        return Err("--variant and --param cannot be combined".to_owned());
    }
    let jobname = match jobname {
        Some(text) => {
            let trimmed = text.trim();
            let valid = !trimmed.is_empty()
                && trimmed.len() <= JOB_NAME_MAX
                && trimmed
                    .bytes()
                    .all(|byte| byte.is_ascii_graphic() || byte == b' ');
            if !valid {
                return Err("job name must be 1-32 printable ASCII characters".to_owned());
            }
            trimmed.to_owned()
        }
        None => args.name.chars().take(JOB_NAME_MAX).collect(),
    };
    Ok(JobStep {
        program: args.name,
        jobname,
        variant: args.variant,
        params: args.params,
    })
}

/// Runs the preconditions of a `job submit` before any connection and refuses until the facts
/// and the plan of job c-ii exist.
#[allow(clippy::too_many_arguments)]
pub fn submit_cli(
    connection: &Connection,
    kind: Kind,
    name: &str,
    variant: Option<&str>,
    params: &[String],
    jobname: Option<&str>,
    allow_standard: bool,
    simulate: bool,
    plan: Option<&Path>,
    factories: &mut dyn Factories,
) -> Exit {
    let Kind::Prog = kind;
    if let Err(message) = job_step(name, variant, params, jobname, allow_standard) {
        return stop(printable(&message));
    }
    if connection.policies.run == RunPolicy::Off {
        return stop(format!("run is off for {} (policy run)", connection.id));
    }
    if connection.rfc.is_none() {
        return stop(format!(
            "job needs an RFC connection; connection {} has none",
            connection.id
        ));
    }
    if let Err(reason) = factories.rfc_library(connection) {
        return stop(format!("job needs the SAP RFC library: {reason}"));
    }
    if let Err(message) = cli_gate_for(
        "job submit",
        &connection.policies,
        &connection.id,
        simulate,
        plan,
    ) {
        return stop(printable(&message));
    }
    if !simulate {
        return stop("job submit can only be simulated so far");
    }

    stop("job submit cannot be simulated yet")
}

/// The plan file of a `job submit`: written by its simulate and read by the submit that follows.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct JobPlan {
    pub version: u32,
    pub conn: String,
    pub client: String,
    pub backend: String,
    pub name: String,
    pub hash: String,
    pub jobname: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<(String, String)>,
}

impl JobPlan {
    /// Reads the plan file of a job submit; a file of another version is refused.
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|error| format!("plan file cannot be read: {}: {error}", path.display()))?;
        let plan: Self = serde_json::from_str(&text)
            .map_err(|error| format!("plan file cannot be read: {}: {error}", path.display()))?;
        if plan.version != JOB_PLAN_VERSION {
            return Err(format!(
                "plan file {} has version {}; this program writes version {JOB_PLAN_VERSION}; \
                 simulate again",
                path.display(),
                plan.version
            ));
        }
        Ok(plan)
    }

    /// Writes the plan file; an existing file is replaced.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let json = serde_json::to_string_pretty(self).map_err(|error| error.to_string())?;
        std::fs::write(path, json)
            .map_err(|error| format!("plan file cannot be written: {}: {error}", path.display()))
    }

    /// The first argument the plan does not bind to, or `None` when the plan is the plan of
    /// these arguments. The source hash is not part of this comparison.
    pub fn argument_mismatch(&self, expected: &Self) -> Option<String> {
        [
            ("conn", self.conn == expected.conn),
            ("client", self.client == expected.client),
            ("backend", self.backend == expected.backend),
            ("name", self.name == expected.name),
            ("jobname", self.jobname == expected.jobname),
            ("variant", self.variant == expected.variant),
            ("params", self.params == expected.params),
        ]
        .into_iter()
        .find_map(|(field, equal)| (!equal).then(|| plan_mismatch_text(field)))
    }

    /// `None` when the live source hash still matches the plan.
    pub fn source_mismatch(&self, live_hash: &str) -> Option<String> {
        if live_hash == self.hash {
            None
        } else {
            Some(plan_changed_text("source hash"))
        }
    }
}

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
        Err(error) if error.is_post_send_uncertain() => {
            return Err(Exit {
                code: 1,
                stdout: String::new(),
                stderr: format!(
                    "{RUN_UNKNOWN}\nW: job {} may have been opened",
                    printable(jobname)
                ),
            });
        }
        Err(error) if error.was_sent() => {
            let mut exit = error_exit(format!("{JOB_OPEN}: {error}"));
            append_note(
                &mut exit.stderr,
                Some(format!(
                    "W: job {} may have been opened",
                    printable(jobname)
                )),
            );
            return Err(exit);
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

fn not_started(jobname: &str, count: &str, why: &str) -> String {
    format!(
        "PARTIAL: job {} {} stays in SAP, not started: {}",
        printable(jobname),
        printable(count),
        printable(why)
    )
}

fn start_unknown(jobname: &str, count: &str) -> String {
    format!(
        "PARTIAL: job {} {} stays in SAP; whether it started is unknown",
        printable(jobname),
        printable(count)
    )
}

fn finished(
    api: &mut dyn FunctionApi,
    mut exit: Exit,
    variant_note: Option<String>,
    logoff_needed: bool,
) -> Exit {
    append_note(&mut exit.stderr, variant_note);
    if logoff_needed {
        append_note(&mut exit.stderr, logoff(api));
    }
    exit
}

fn partial_not_started(
    api: &mut dyn FunctionApi,
    step: &JobStep,
    count: &str,
    why: String,
    variant_note: Option<String>,
    logoff_needed: bool,
) -> Exit {
    let exit = Exit {
        code: 1,
        stdout: not_started(&step.jobname, count, &why),
        stderr: String::new(),
    };
    finished(api, exit, variant_note, logoff_needed)
}

/// Adds one ABAP step to the job `step.jobname`, closes the job and starts it as soon as possible,
/// then logs off. A job already opened stays in SAP on any failure after `open_job`.
pub fn submit(api: &mut dyn FunctionApi, user: &str, step: &JobStep) -> Exit {
    let user = user.to_uppercase();
    let count = match open_job(api, &user, &step.jobname) {
        Ok(count) => count,
        Err(exit) => return exit,
    };
    let mut step_inputs = vec![
        input("JOBNAME", &step.jobname),
        input("JOBCOUNT", &count),
        input("EXTERNAL_USER_NAME", &user),
        input("ABAP_PROGRAM_NAME", &step.program),
    ];
    if let Some(variant) = &step.variant {
        step_inputs.push(input("ABAP_VARIANT_NAME", variant));
    }
    if !step.params.is_empty() {
        let rows = step
            .params
            .iter()
            .map(|(name, value)| {
                vec![
                    input("SELNAME", name),
                    input("KIND", "P"),
                    input("SIGN", "I"),
                    input("OPTION", "EQ"),
                    input("LOW", value),
                ]
            })
            .collect();
        step_inputs.push(("SELINFO".to_owned(), TypedValue::Table(rows)));
    }
    let add = TypedCall {
        function: JOB_ADD_STEP.to_owned(),
        inputs: step_inputs,
        outputs: vec![
            "STEP_NUMBER".to_owned(),
            "TEMP_VARIANT".to_owned(),
            RETURN.to_owned(),
        ],
    };
    let reply = match api.call_function_typed(&add) {
        Ok(reply) => reply,
        Err(error) => {
            let why = format!("{JOB_ADD_STEP}: {error}");
            let note = if step.params.is_empty() || !error.was_sent() {
                None
            } else {
                Some("W: a temporary variant may stay in SAP".to_owned())
            };
            return partial_not_started(api, step, &count, why, note, false);
        }
    };
    let variant_note = if step.params.is_empty() {
        None
    } else {
        Some(match field_text(&reply.outputs, "TEMP_VARIANT") {
            Some(name) if !name.trim().is_empty() => {
                format!("W: temporary variant {} stays in SAP", printable(name))
            }
            _ => "W: a temporary variant may stay in SAP".to_owned(),
        })
    };
    match returned(JOB_ADD_STEP, &reply.outputs) {
        Reply::Pass => {}
        Reply::Refused(why) => {
            return partial_not_started(api, step, &count, why, variant_note, true);
        }
        Reply::NoReturn => {
            return partial_not_started(
                api,
                step,
                &count,
                format!("{JOB_ADD_STEP}: no RETURN"),
                variant_note,
                true,
            );
        }
    }

    let close = TypedCall {
        function: JOB_CLOSE.to_owned(),
        inputs: vec![
            input("JOBNAME", &step.jobname),
            input("JOBCOUNT", &count),
            input("EXTERNAL_USER_NAME", &user),
        ],
        outputs: vec![RETURN.to_owned()],
    };
    let reply = match api.call_function_typed(&close) {
        Ok(reply) => reply,
        Err(error) => {
            let why = format!("{JOB_CLOSE}: {error}");
            return partial_not_started(api, step, &count, why, variant_note, false);
        }
    };
    match returned(JOB_CLOSE, &reply.outputs) {
        Reply::Pass => {}
        Reply::Refused(why) => {
            return partial_not_started(api, step, &count, why, variant_note, true);
        }
        Reply::NoReturn => {
            return partial_not_started(
                api,
                step,
                &count,
                format!("{JOB_CLOSE}: no RETURN"),
                variant_note,
                true,
            );
        }
    }

    let start = TypedCall {
        function: JOB_START_ASAP.to_owned(),
        inputs: vec![
            input("JOBNAME", &step.jobname),
            input("JOBCOUNT", &count),
            input("EXTERNAL_USER_NAME", &user),
            input("TARGET_SERVER", ""),
        ],
        outputs: vec![RETURN.to_owned()],
    };
    let reply = match api.call_function_typed(&start) {
        Ok(reply) => reply,
        Err(error) if error.is_post_send_uncertain() => {
            let exit = Exit {
                code: 1,
                stdout: start_unknown(&step.jobname, &count),
                stderr: RUN_UNKNOWN.to_owned(),
            };
            return finished(api, exit, variant_note, false);
        }
        Err(error) if error.was_sent() => {
            let why = format!("{JOB_START_ASAP}: {error}");
            let exit = Exit {
                code: 1,
                stdout: format!(
                    "{}: {}",
                    start_unknown(&step.jobname, &count),
                    printable(&why)
                ),
                stderr: String::new(),
            };
            return finished(api, exit, variant_note, false);
        }
        Err(error) => {
            let why = format!("{JOB_START_ASAP}: {error}");
            return partial_not_started(api, step, &count, why, variant_note, false);
        }
    };
    let exit = match returned(JOB_START_ASAP, &reply.outputs) {
        Reply::Pass => Exit {
            code: 0,
            stdout: format!(
                "SUBMITTED job {} {}",
                printable(&step.jobname),
                printable(&count)
            ),
            stderr: "W: the job, its spool request and the XMI log entry stay in SAP".to_owned(),
        },
        Reply::Refused(why) => {
            return partial_not_started(api, step, &count, why, variant_note, true);
        }
        Reply::NoReturn => {
            let why = format!("{JOB_START_ASAP}: no RETURN");
            let exit = Exit {
                code: 1,
                stdout: format!(
                    "{}: {}",
                    start_unknown(&step.jobname, &count),
                    printable(&why)
                ),
                stderr: String::new(),
            };
            return finished(api, exit, variant_note, true);
        }
    };
    finished(api, exit, variant_note, true)
}
