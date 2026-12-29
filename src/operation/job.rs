//! Opens, submits and reads a background job through the XBP function modules. `open_job` returns
//! the `JOBCOUNT` and leaves the XMI session open for the caller; a failed open sends
//! `BAPI_XMI_LOGOFF` when the logon succeeded and no transport error happened. `submit` reads the
//! selection screen when it has parameters, refuses an unknown name and takes each `KIND` from
//! that read, then adds one ABAP step, closes the job and starts it as soon as possible. `status`,
//! `log` and `spool` check the owner by `BAPI_XBP_JOB_DEFINITION_GET`, then read the state by
//! `BAPI_XBP_JOB_STATUS_GET`, the log by `BAPI_XBP_JOB_JOBLOG_READ` or the spool list of one step
//! by `BAPI_XBP_JOB_SPOOLLIST_READ_20`.

use crate::app::{Exit, Factories, append_note, end_session, stop};
use crate::backend::BackendKind;
use crate::cli::{ObjectKind, RunKind};
use crate::config::{Connection, scrub};
use crate::hash::{local_source_lines, source_hash};
use crate::mcp_read::SECRET_REJECTED;
use crate::operation::call::{escape_prompt, finish_call, merge_note};
use crate::operation::deploy::CancelFlag;
use crate::operation::locks::printable;
use crate::operation::read_table::MAX_OUTPUT_BYTES;
use crate::operation::run::{RUN_UNKNOWN, Stop, WAIT_TEXT, check_client, column, get, preview};
use crate::operation::run_plan::{
    RawArgs, RunArgs, cli_gate_for, plan_changed_text, plan_mismatch_text,
};
use crate::operation::run_runner::subc_query;
use crate::policy::{Confirmer, RunPolicy, WritePolicy};
use crate::transport::TransportError;
use crate::transport::rfc::{FunctionApi, TypedCall, TypedValue};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const SELECTIONS: &str = "RS_SELECTIONS_DESCRIPTION_RFC";
const FIELD_INFO: &str = "FIELD_INFO";
const LOGON: &str = "BAPI_XMI_LOGON";
const JOB_OPEN: &str = "BAPI_XBP_JOB_OPEN";
const JOB_ADD_STEP: &str = "BAPI_XBP_JOB_ADD_ABAP_STEP";
const JOB_CLOSE: &str = "BAPI_XBP_JOB_CLOSE";
const JOB_START_ASAP: &str = "BAPI_XBP_JOB_START_ASAP";
const JOB_DEFINITION_GET: &str = "BAPI_XBP_JOB_DEFINITION_GET";
const JOB_STATUS_GET: &str = "BAPI_XBP_JOB_STATUS_GET";
const JOB_JOBLOG_READ: &str = "BAPI_XBP_JOB_JOBLOG_READ";
const JOB_SPOOLLIST_READ: &str = "BAPI_XBP_JOB_SPOOLLIST_READ_20";
const SPOOL_LIST_PLAIN: &str = "SPOOL_LIST_PLAIN";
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

/// The name and count of one background job.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JobId {
    pub jobname: String,
    pub jobcount: String,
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
        Some(text) => job_name_rule(text)?,
        None => args.name.chars().take(JOB_NAME_MAX).collect(),
    };
    Ok(JobStep {
        program: args.name,
        jobname,
        variant: args.variant,
        params: args.params,
    })
}

fn job_name_rule(text: &str) -> Result<String, String> {
    let trimmed = text.trim();
    let valid = !trimmed.is_empty()
        && trimmed.len() <= JOB_NAME_MAX
        && trimmed
            .bytes()
            .all(|byte| byte.is_ascii_graphic() || byte == b' ');
    if !valid {
        return Err("job name must be 1-32 printable ASCII characters".to_owned());
    }
    Ok(trimmed.to_owned())
}

/// Builds a job identifier from a job name and an eight-digit job count.
pub fn job_id(jobname: &str, jobcount: &str) -> Result<JobId, String> {
    let jobname = job_name_rule(jobname)?;
    if jobcount.len() != 8 || !jobcount.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("job count must be 8 digits".to_owned());
    }
    Ok(JobId {
        jobname,
        jobcount: jobcount.to_owned(),
    })
}

fn rejected_exit(message: &str) -> Exit {
    Exit {
        code: 1,
        stdout: String::new(),
        stderr: format!("REJECTED: {}", printable(message)),
    }
}

fn plain_error_exit(message: &str) -> Exit {
    Exit {
        code: 1,
        stdout: String::new(),
        stderr: format!("ERROR: {}", printable(message)),
    }
}

fn stop_exit(reason: Stop) -> Exit {
    match reason {
        Stop::Rejected(message) => rejected_exit(&message),
        Stop::Failed { message, .. } => plain_error_exit(&message),
    }
}

fn with_note(mut exit: Exit, note: Option<String>) -> Exit {
    append_note(&mut exit.stderr, note);

    exit
}

/// Reads the client role, the active source hash and the program type of one report on one RFC
/// session, then ends it. A failed close keeps the result and returns its warning as the note.
pub(crate) fn submit_facts(
    connection: &Connection,
    step: &JobStep,
    factories: &mut dyn Factories,
) -> Result<(String, Option<String>), Exit> {
    let mut transport = match factories.rfc(connection) {
        Ok(transport) => transport,
        Err(error) => return Err(plain_error_exit(&error.to_string())),
    };
    let inspected = report_facts(&mut *transport, connection, &step.program);
    let note = end_session(&mut *transport);
    match inspected {
        Ok(hash) => Ok((hash, note)),
        Err(reason) => Err(with_note(stop_exit(reason), note)),
    }
}

/// Checks that every parameter of `step` is on the selection screen of its report. Without
/// parameters nothing is opened; with parameters it opens one function layer and reads the screen
/// once.
pub(crate) fn check_params(
    connection: &Connection,
    step: &JobStep,
    factories: &mut dyn Factories,
) -> Result<(), Exit> {
    if step.params.is_empty() {
        return Ok(());
    }
    let mut api = match factories.function_api(connection) {
        Ok(api) => api,
        Err(error) => return Err(plain_error_exit(&error.to_string())),
    };
    selection_kinds(&mut *api, step).map(|_| ())
}

fn report_facts(
    transport: &mut dyn crate::transport::SadtTransport,
    connection: &Connection,
    name: &str,
) -> Result<String, Stop> {
    check_client(transport, &connection.client)?;
    let uri = ObjectKind::Prog
        .object_uri(name, None)
        .map_err(Stop::Rejected)?;
    let source = get(
        transport,
        &format!("{uri}/source/main?version=active"),
        "text/plain",
    )?;
    match source.status {
        200 => {}
        404 => {
            return Err(Stop::Rejected(format!(
                "report {name} has no active version; activate it first"
            )));
        }
        status => {
            return Err(Stop::Rejected(format!(
                "the active source of report {name} cannot be read: HTTP {status}"
            )));
        }
    }
    let hash = source_hash(&local_source_lines(&String::from_utf8_lossy(&source.body)));
    let data = preview(transport, "TRDIR", &subc_query(name))?;
    let subc = column(&data, "SUBC")
        .and_then(|index| data.rows.first().and_then(|row| row.get(index)))
        .map(|value| value.trim().to_owned())
        .ok_or_else(|| Stop::Rejected(format!("report {name} has no row in TRDIR")))?;
    if subc != "1" {
        return Err(Stop::Rejected(format!(
            "report {name} is not an executable program (SUBC={subc}); only type 1 runs"
        )));
    }

    Ok(hash)
}

/// Runs the preconditions of a `job submit`. `--simulate` reads the facts, reads the selection
/// screen with `--param` and writes a plan file with a path; without `--simulate` the plan and the
/// facts are checked and the job is sent. A connection with policy `write: off` asks on the
/// terminal before it sends; after a yes the plan and the facts are read again and the job is
/// sent.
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
    confirmer: &dyn Confirmer,
) -> Exit {
    let Kind::Prog = kind;
    let step = match job_step(name, variant, params, jobname, allow_standard) {
        Ok(step) => step,
        Err(message) => return stop(printable(&message)),
    };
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
        return send_submit(connection, &step, plan, factories, confirmer);
    }

    let (hash, note) = match submit_facts(connection, &step, factories) {
        Ok(facts) => facts,
        Err(exit) => return exit,
    };
    if let Err(exit) = check_params(connection, &step, factories) {
        return with_note(exit, note);
    }
    let mut exit = simulated_exit(connection, &step, &hash, "--param");
    let plan_file = JobPlan {
        version: JOB_PLAN_VERSION,
        conn: connection.id.clone(),
        client: connection.client.clone(),
        backend: BackendKind::RfcSadt.token().to_owned(),
        name: step.program.clone(),
        hash,
        jobname: step.jobname.clone(),
        variant: step.variant.clone(),
        params: step.params.clone(),
    };
    if let Some(path) = plan {
        if let Err(message) = plan_file.save(path) {
            return with_note(plain_error_exit(&message), note);
        }
        exit.stdout
            .push_str(&format!("\nplan -> {}", path.display()));
    }

    with_note(exit, note)
}

/// The output and warnings of a passed `job submit` simulation: the four `SIMULATED_OK` lines on
/// stdout and the leftover warnings on stderr. `param_flag` is the spelling of the parameter
/// option in the warning (`--param` on the command line, `params` in the tool).
pub(crate) fn simulated_exit(
    connection: &Connection,
    step: &JobStep,
    hash: &str,
    param_flag: &str,
) -> Exit {
    let stdout = format!(
        "SIMULATED_OK job submit PROG {}\nJOBNAME {}\nHASH {hash}\nCLIENT {} (not productive)",
        step.program, step.jobname, connection.client
    );
    let mut stderr =
        "W: a submit leaves the job, its spool request and an XMI log entry in SAP".to_owned();
    if !step.params.is_empty() {
        stderr.push_str(&format!(
            "\nW: {param_flag} leaves a temporary variant in SAP"
        ));
    }

    Exit {
        code: 0,
        stdout,
        stderr,
    }
}

/// The lines of the `write: off` job question: the connection, the report, the job name, the
/// source hash and the arguments, each scrubbed of the connection secrets and escaped.
pub(crate) fn prompt_lines(connection: &Connection, step: &JobStep, hash: &str) -> Vec<String> {
    let secrets = connection.secrets();
    let line = |text: &str| escape_prompt(&scrub(text, &secrets));
    let mut lines = vec![
        line(&format!("Connection: {}", connection.id)),
        line(&format!(
            "SAP system: {} client {}",
            connection.system_id, connection.client
        )),
        line("Backend: rfc"),
        line(&format!("Logon user: {}", connection.user)),
        line(&format!("Report: {}", step.program)),
        line(&format!("Job name: {}", step.jobname)),
        line(&format!("Source hash: {hash}")),
    ];
    if let Some(variant) = &step.variant {
        lines.push(line(&format!("Variant: {variant}")));
    }
    if step.params.is_empty() && step.variant.is_none() {
        lines.push(line("Arguments: no arguments"));
    } else {
        for (name, value) in &step.params {
            lines.push(line(&format!("Parameter: {name}={value}")));
        }
    }
    lines.push(line(
        "the report can change the system, also with write: off",
    ));

    lines
}

fn send_submit(
    connection: &Connection,
    step: &JobStep,
    plan: Option<&Path>,
    factories: &mut dyn Factories,
    confirmer: &dyn Confirmer,
) -> Exit {
    let asks = connection.policies.write == WritePolicy::Off;
    if asks && !confirmer.interactive() {
        return stop(format!(
            "job submit on {} asks before it sends and needs a terminal (policy write: off)",
            connection.id
        ));
    }
    let expected = JobPlan {
        version: JOB_PLAN_VERSION,
        conn: connection.id.clone(),
        client: connection.client.clone(),
        backend: BackendKind::RfcSadt.token().to_owned(),
        name: step.program.clone(),
        hash: String::new(),
        jobname: step.jobname.clone(),
        variant: step.variant.clone(),
        params: step.params.clone(),
    };
    let plan_file = match plan {
        Some(path) => {
            let loaded = match JobPlan::load(path) {
                Ok(loaded) => loaded,
                Err(message) => return stop(printable(&message)),
            };
            if let Some(message) = loaded.argument_mismatch(&expected) {
                return stop(printable(&message));
            }
            Some(loaded)
        }
        None => None,
    };
    let (hash, mut note) = match submit_facts(connection, step, factories) {
        Ok(facts) => facts,
        Err(exit) => return exit,
    };
    if let Some(loaded) = &plan_file
        && let Some(message) = loaded.source_mismatch(&hash)
    {
        return with_note(stop(printable(&message)), note);
    }
    if asks {
        if let Err(exit) = check_params(connection, step, factories) {
            return with_note(exit, note);
        }
        let prompt = scrub(
            format!(
                "{}\nSubmit? [y/N] ",
                prompt_lines(connection, step, &hash).join("\n")
            ),
            &connection.secrets(),
        );
        if !confirmer.confirm(&prompt) {
            return with_note(
                rejected_exit("job submit declined at the prompt; nothing was sent"),
                note,
            );
        }

        let reloaded = match plan {
            Some(path) => {
                let loaded = match JobPlan::load(path) {
                    Ok(loaded) => loaded,
                    Err(message) => return with_note(stop(printable(&message)), note),
                };
                if let Some(message) = loaded.argument_mismatch(&expected) {
                    return with_note(stop(printable(&message)), note);
                }
                Some(loaded)
            }
            None => None,
        };
        let (live_hash, second_note) = match submit_facts(connection, step, factories) {
            Ok(facts) => facts,
            Err(exit) => return with_note(exit, note),
        };
        merge_note(&mut note, second_note);
        if live_hash != hash {
            return with_note(stop(printable(&plan_changed_text("source hash"))), note);
        }
        if let Some(loaded) = &reloaded
            && let Some(message) = loaded.source_mismatch(&live_hash)
        {
            return with_note(stop(printable(&message)), note);
        }

        return send_job(connection, step, factories, note, None).into_exit();
    }

    send_job(connection, step, factories, note, None).into_exit()
}

/// The result of one send: the exit of its job calls, or a stop after the screen read and before
/// `open_job` because the request was cancelled, which sent nothing.
pub(crate) enum SendOutcome {
    Sent(Exit),
    Cancelled,
}

impl SendOutcome {
    fn into_exit(self) -> Exit {
        match self {
            Self::Sent(exit) => exit,
            Self::Cancelled => canceled_before_send_exit(),
        }
    }
}

/// The result of a request cancelled before anything was sent.
pub(crate) const CANCELED_BEFORE_SEND: &str =
    "CANCELED: the request was cancelled before anything was sent";

fn canceled_before_send_exit() -> Exit {
    Exit {
        code: 1,
        stdout: String::new(),
        stderr: CANCELED_BEFORE_SEND.to_owned(),
    }
}

pub(crate) fn send_job(
    connection: &Connection,
    step: &JobStep,
    factories: &mut dyn Factories,
    note: Option<String>,
    cancel: Option<&CancelFlag>,
) -> SendOutcome {
    let mut api = match factories.function_api(connection) {
        Ok(api) => api,
        Err(error) => {
            return SendOutcome::Sent(with_note(plain_error_exit(&error.to_string()), note));
        }
    };
    let guard = factories.cancel();
    let leftover = scrub(
        format!(
            "W: job {} may have been opened or started; check SM37",
            step.jobname
        ),
        &connection.secrets(),
    );
    let outcome = {
        let _running = guard.hold_run_leaving(WAIT_TEXT, leftover);

        submit_with(&mut *api, &connection.user, step, cancel)
    };
    match outcome {
        SendOutcome::Cancelled => SendOutcome::Cancelled,
        SendOutcome::Sent(exit) => {
            let interrupted = guard.run_interrupted();

            SendOutcome::Sent(finish_call(exit, interrupted, note))
        }
    }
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

enum LogonReply {
    Pass,
    Refused(String),
    NoReturn,
    Failed(String),
}

fn xmi_logon(api: &mut dyn FunctionApi) -> LogonReply {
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
        Err(error) => return LogonReply::Failed(error.to_string()),
    };
    match returned(LOGON, &reply.outputs) {
        Reply::Pass => LogonReply::Pass,
        Reply::Refused(why) => LogonReply::Refused(why),
        Reply::NoReturn => LogonReply::NoReturn,
    }
}

/// Opens a background job for `user` and returns its `JOBCOUNT`. The XMI session stays open for
/// the caller; on failure the finished `Exit` already sent the logoff where the rules ask for it.
pub fn open_job(api: &mut dyn FunctionApi, user: &str, jobname: &str) -> Result<String, Exit> {
    match xmi_logon(api) {
        LogonReply::Pass => {}
        LogonReply::Failed(error) => return Err(error_exit(format!("{LOGON}: {error}"))),
        LogonReply::Refused(why) => return Err(error_exit(why)),
        LogonReply::NoReturn => return Err(error_exit(format!("{LOGON}: no RETURN"))),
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

fn job_refused_exit(id: &JobId, fm: &str, why: &str) -> Exit {
    let detail = why
        .strip_prefix(fm)
        .and_then(|rest| rest.strip_prefix(": "))
        .unwrap_or(why);
    rejected_exit(&format!("job {} {}: {}", id.jobname, id.jobcount, detail))
}

fn owner_refused_exit(id: &JobId, user: &str) -> Exit {
    rejected_exit(&format!(
        "job {} {} was not scheduled by {}",
        id.jobname,
        id.jobcount,
        user.to_uppercase()
    ))
}

fn job_inputs(user: &str, id: &JobId) -> Vec<(String, TypedValue)> {
    vec![
        input("JOBNAME", &id.jobname),
        input("JOBCOUNT", &id.jobcount),
        input("EXTERNAL_USER_NAME", &user.to_uppercase()),
    ]
}

fn logon_or_exit(api: &mut dyn FunctionApi, id: &JobId) -> Result<(), Exit> {
    match xmi_logon(api) {
        LogonReply::Pass => Ok(()),
        LogonReply::Failed(error) => Err(plain_error_exit(&error)),
        LogonReply::Refused(why) => Err(job_refused_exit(id, LOGON, &why)),
        LogonReply::NoReturn => Err(plain_error_exit(&format!("{LOGON}: no RETURN"))),
    }
}

fn check_owner(
    api: &mut dyn FunctionApi,
    user: &str,
    id: &JobId,
) -> Result<Vec<(String, TypedValue)>, Exit> {
    let mut inputs = job_inputs(user, id);
    inputs.push(("STEP_TBL".to_owned(), TypedValue::Table(Vec::new())));
    let call = TypedCall {
        function: JOB_DEFINITION_GET.to_owned(),
        inputs,
        outputs: vec!["JOB_HEAD".to_owned(), RETURN.to_owned()],
    };
    let reply = match api.call_function_typed(&call) {
        Ok(reply) => reply,
        Err(error) => return Err(plain_error_exit(&error.to_string())),
    };
    match returned(JOB_DEFINITION_GET, &reply.outputs) {
        Reply::Pass => {}
        Reply::Refused(why) => {
            return Err(finished(
                api,
                job_refused_exit(id, JOB_DEFINITION_GET, &why),
                None,
                true,
            ));
        }
        Reply::NoReturn => {
            return Err(finished(
                api,
                plain_error_exit(&format!("{JOB_DEFINITION_GET}: no RETURN")),
                None,
                true,
            ));
        }
    }
    let head = match field(&reply.outputs, "JOB_HEAD") {
        Some(TypedValue::Structure(fields)) => fields.clone(),
        _ => Vec::new(),
    };
    let expected = user.to_uppercase();
    let owner = field_text(&head, "SDLUNAME").map(|name| name.trim());
    let blank = user.trim().is_empty() || owner.is_none() || owner == Some("");
    if blank || owner != Some(expected.as_str()) {
        return Err(finished(api, owner_refused_exit(id, user), None, true));
    }
    Ok(head)
}

fn status_word(code: &str) -> Option<&'static str> {
    match code {
        "P" => Some("scheduled"),
        "S" => Some("released"),
        "Y" => Some("ready"),
        "R" => Some("running"),
        "F" => Some("finished"),
        "A" => Some("aborted"),
        _ => None,
    }
}

fn status_exit(id: &JobId, code: &str, head: &[(String, TypedValue)]) -> Exit {
    let mut stdout = format!(
        "STATUS {} {} {}",
        printable(&id.jobname),
        printable(&id.jobcount),
        printable(code)
    );
    if let Some(word) = status_word(code) {
        stdout.push(' ');
        stdout.push_str(word);
    }
    for (label, date_field, time_field) in [
        ("scheduled", "SDLDATE", "SDLTIME"),
        ("started", "STRTDATE", "STRTTIME"),
        ("ended", "ENDDATE", "ENDTIME"),
    ] {
        let date = field_text(head, date_field).unwrap_or_default();
        if !date.trim().is_empty() && date != "00000000" {
            let time = field_text(head, time_field).unwrap_or_default();
            stdout.push_str(&format!(
                "\n{label} {} {}",
                printable(date),
                printable(time)
            ));
        }
    }
    Exit {
        code: 0,
        stdout,
        stderr: String::new(),
    }
}

/// Prints the status of the job `id` of `user`. `user` must be the logon user of the same
/// authenticated connection that `api` comes from; the function cannot check this because
/// `FunctionApi` exposes no logon user.
pub fn status(api: &mut dyn FunctionApi, user: &str, id: &JobId) -> Exit {
    if let Err(exit) = logon_or_exit(api, id) {
        return exit;
    }
    let head = match check_owner(api, user, id) {
        Ok(head) => head,
        Err(exit) => return exit,
    };
    let call = TypedCall {
        function: JOB_STATUS_GET.to_owned(),
        inputs: job_inputs(user, id),
        outputs: vec!["STATUS".to_owned(), RETURN.to_owned()],
    };
    let reply = match api.call_function_typed(&call) {
        Ok(reply) => reply,
        Err(error) => return plain_error_exit(&error.to_string()),
    };
    let exit = match returned(JOB_STATUS_GET, &reply.outputs) {
        Reply::Pass => {
            match field_text(&reply.outputs, "STATUS").filter(|code| !code.trim().is_empty()) {
                Some(code) => status_exit(id, code, &head),
                None => plain_error_exit(&format!("{JOB_STATUS_GET}: no STATUS")),
            }
        }
        Reply::Refused(why) => job_refused_exit(id, JOB_STATUS_GET, &why),
        Reply::NoReturn => plain_error_exit(&format!("{JOB_STATUS_GET}: no RETURN")),
    };
    finished(api, exit, None, true)
}

fn log_exit(rows: &[Vec<(String, TypedValue)>]) -> Exit {
    let stdout = if rows.is_empty() {
        "NO LOG".to_owned()
    } else {
        rows.iter()
            .map(|row| {
                let cell = |name: &str| printable(field_text(row, name).unwrap_or_default());
                format!(
                    "{} {} {} {} {}",
                    cell("ENTERDATE"),
                    cell("ENTERTIME"),
                    cell("MSGID"),
                    cell("MSGNO"),
                    cell("TEXT")
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    Exit {
        code: 0,
        stdout,
        stderr: String::new(),
    }
}

/// Prints the job log of the job `id` of `user`. `user` must be the logon user of the same
/// authenticated connection that `api` comes from; the function cannot check this because
/// `FunctionApi` exposes no logon user.
pub fn log(api: &mut dyn FunctionApi, user: &str, id: &JobId) -> Exit {
    if let Err(exit) = logon_or_exit(api, id) {
        return exit;
    }
    if let Err(exit) = check_owner(api, user, id) {
        return exit;
    }
    let call = TypedCall {
        function: JOB_JOBLOG_READ.to_owned(),
        inputs: job_inputs(user, id),
        outputs: vec!["JOB_PROTOCOL".to_owned(), RETURN.to_owned()],
    };
    let reply = match api.call_function_typed(&call) {
        Ok(reply) => reply,
        Err(error) => return plain_error_exit(&error.to_string()),
    };
    let exit = match returned(JOB_JOBLOG_READ, &reply.outputs) {
        Reply::Pass => match field(&reply.outputs, "JOB_PROTOCOL") {
            Some(TypedValue::Table(rows)) => log_exit(rows),
            _ => plain_error_exit(&format!("{JOB_JOBLOG_READ}: no JOB_PROTOCOL")),
        },
        Reply::Refused(why) => job_refused_exit(id, JOB_JOBLOG_READ, &why),
        Reply::NoReturn => plain_error_exit(&format!("{JOB_JOBLOG_READ}: no RETURN")),
    };
    finished(api, exit, None, true)
}

/// Prints or writes the spool list of one step of the job `id` of `user`. `user` must be the
/// logon user of the same authenticated connection that `api` comes from; the function cannot
/// check this because `FunctionApi` exposes no logon user.
pub fn spool(
    api: &mut dyn FunctionApi,
    connection: &Connection,
    user: &str,
    id: &JobId,
    step: u32,
    out: Option<&Path>,
) -> Exit {
    if let Err(exit) = logon_or_exit(api, id) {
        return exit;
    }
    if let Err(exit) = check_owner(api, user, id) {
        return exit;
    }
    let mut inputs = job_inputs(user, id);
    inputs.push(input("STEP_NUMBER", &step.to_string()));
    inputs.push(input("PLAIN", "X"));
    let call = TypedCall {
        function: JOB_SPOOLLIST_READ.to_owned(),
        inputs,
        outputs: vec![SPOOL_LIST_PLAIN.to_owned(), RETURN.to_owned()],
    };
    let reply = match api.call_function_typed(&call) {
        Ok(reply) => reply,
        Err(error) => return plain_error_exit(&error.to_string()),
    };
    match returned(JOB_SPOOLLIST_READ, &reply.outputs) {
        Reply::Pass => {}
        Reply::Refused(why) => {
            return finished(
                api,
                job_refused_exit(id, JOB_SPOOLLIST_READ, &why),
                None,
                true,
            );
        }
        Reply::NoReturn => {
            return finished(
                api,
                plain_error_exit(&format!("{JOB_SPOOLLIST_READ}: no RETURN")),
                None,
                true,
            );
        }
    }
    let Some(TypedValue::Table(rows)) = field(&reply.outputs, SPOOL_LIST_PLAIN) else {
        return finished(
            api,
            plain_error_exit(&format!("{JOB_SPOOLLIST_READ}: no {SPOOL_LIST_PLAIN}")),
            None,
            true,
        );
    };
    if rows.is_empty() {
        return finished(
            api,
            Exit {
                code: 0,
                stdout: "NO SPOOL".to_owned(),
                stderr: String::new(),
            },
            None,
            true,
        );
    }
    let raw_lines: Vec<&str> = rows
        .iter()
        .map(|row| field_text(row, "LINE").unwrap_or_default())
        .collect();
    if raw_lines.iter().any(|line| connection.holds_secret(line)) {
        return finished(
            api,
            Exit {
                code: 1,
                stdout: String::new(),
                stderr: SECRET_REJECTED.to_owned(),
            },
            None,
            true,
        );
    }
    let lines: Vec<String> = raw_lines.into_iter().map(printable).collect();
    let exit = match out {
        Some(path) => {
            let content: String = lines.iter().map(|line| format!("{line}\n")).collect();
            match std::fs::write(path, content) {
                Ok(()) => Exit {
                    code: 0,
                    stdout: format!("SPOOL {} lines -> {}", lines.len(), path.display()),
                    stderr: String::new(),
                },
                Err(error) => Exit {
                    code: 1,
                    stdout: String::new(),
                    stderr: format!("ERROR: cannot write {}: {error}", path.display()),
                },
            }
        }
        None => {
            let text = lines.join("\n");
            if text.len() > MAX_OUTPUT_BYTES {
                Exit {
                    code: 1,
                    stdout: String::new(),
                    stderr: format!(
                        "ERROR: the spool is {} bytes, over the limit of {MAX_OUTPUT_BYTES} bytes; use --out <FILE>",
                        text.len()
                    ),
                }
            } else {
                Exit {
                    code: 0,
                    stdout: text,
                    stderr: String::new(),
                }
            }
        }
    };
    finished(api, exit, None, true)
}

/// What `job` reads: the status, the log or the spool list of one step of a background job.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum JobRead {
    Status,
    Log,
    Spool {
        step: u32,
        out: Option<PathBuf>,
        force: bool,
    },
}

/// Runs the preconditions of `job status`, `job log` and `job spool`: the job identifier, the run
/// policy, the RFC connection, the existing `--out` file check, the RFC library, then the client
/// role on one RFC session and the read over one function layer as the logon user of the same
/// authenticated connection.
pub fn read_job(
    connection: &Connection,
    read: JobRead,
    jobname: &str,
    jobcount: &str,
    factories: &mut dyn Factories,
) -> Exit {
    let id = match job_id(jobname, jobcount) {
        Ok(id) => id,
        Err(message) => return stop(printable(&message)),
    };
    if connection.policies.run == RunPolicy::Off {
        return stop(format!("run is off for {} (policy run)", connection.id));
    }
    if connection.rfc.is_none() {
        return stop(format!(
            "job needs an RFC connection; connection {} has none",
            connection.id
        ));
    }
    if let JobRead::Spool {
        out: Some(path),
        force: false,
        ..
    } = &read
        && path.exists()
    {
        return stop(format!(
            "{} already exists; use --force to overwrite",
            path.display()
        ));
    }
    if let Err(reason) = factories.rfc_library(connection) {
        return stop(format!("job needs the SAP RFC library: {reason}"));
    }

    let mut transport = match factories.rfc(connection) {
        Ok(transport) => transport,
        Err(error) => return plain_error_exit(&error.to_string()),
    };
    let checked = check_client(&mut *transport, &connection.client);
    let note = end_session(&mut *transport);
    if let Err(reason) = checked {
        return with_note(stop_exit(reason), note);
    }

    let mut api = match factories.function_api(connection) {
        Ok(api) => api,
        Err(error) => return with_note(plain_error_exit(&error.to_string()), note),
    };
    let exit = match read {
        JobRead::Status => status(&mut *api, &connection.user, &id),
        JobRead::Log => log(&mut *api, &connection.user, &id),
        JobRead::Spool { step, out, .. } => spool(
            &mut *api,
            connection,
            &connection.user,
            &id,
            step,
            out.as_deref(),
        ),
    };
    with_note(exit, note)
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

/// Reads the selection screen of the report for the parameters of `step` and returns one `KIND`
/// per parameter, in order; a blank `KIND` is `P`. A name the screen does not list, a screen that
/// has no selections and a screen that cannot be read return an exit before any XMI or XBP call.
pub(crate) fn selection_kinds(
    api: &mut dyn FunctionApi,
    step: &JobStep,
) -> Result<Vec<String>, Exit> {
    let call = TypedCall {
        function: SELECTIONS.to_owned(),
        inputs: vec![input("REPORT", &step.program), input("DEFAULT_VALUES", " ")],
        outputs: vec![FIELD_INFO.to_owned(), RETURN.to_owned()],
    };
    let reply = match api.call_function_typed(&call) {
        Ok(reply) => reply,
        Err(error) if is_no_selections(&error) => {
            let name = step
                .params
                .first()
                .map(|(name, _)| name.as_str())
                .unwrap_or_default();
            return Err(not_on_screen(step, name));
        }
        Err(_) => return Err(cannot_read(step)),
    };
    if !matches!(returned(SELECTIONS, &reply.outputs), Reply::Pass) {
        return Err(cannot_read(step));
    }
    let Some(TypedValue::Table(rows)) = field(&reply.outputs, FIELD_INFO) else {
        return Err(cannot_read(step));
    };
    let mut kinds = Vec::with_capacity(step.params.len());
    for (name, _) in &step.params {
        let wanted = name.trim_end_matches(' ').to_uppercase();
        let row = rows.iter().find(|row| {
            field_text(row, "NAME")
                .map(|known| known.trim_end_matches(' ').to_uppercase() == wanted)
                .unwrap_or(false)
        });
        let Some(row) = row else {
            return Err(not_on_screen(step, name));
        };
        let kind = field_text(row, "KIND")
            .map(|kind| kind.trim_end_matches(' '))
            .filter(|kind| !kind.is_empty())
            .unwrap_or("P");
        kinds.push(kind.to_owned());
    }
    Ok(kinds)
}

/// Matches the variant, not the rendered text: a message that holds `authori` turns the ABAP
/// exception into `Authorization`, and both variants carry the key first.
fn is_no_selections(error: &TransportError) -> bool {
    match error {
        TransportError::Sent(inner) => is_no_selections(inner),
        TransportError::Protocol(text) | TransportError::Authorization(text) => text
            .strip_prefix("RfcInvoke [")
            .and_then(|rest| rest.split_once("]:"))
            .is_some_and(|(key, _)| key == "NO_SELECTIONS"),
        _ => false,
    }
}

fn not_on_screen(step: &JobStep, name: &str) -> Exit {
    rejected_exit(&format!(
        "parameter {} is not on the selection screen of report {}",
        name, step.program
    ))
}

fn cannot_read(step: &JobStep) -> Exit {
    rejected_exit(&format!(
        "the selection screen of report {} cannot be read",
        step.program
    ))
}

/// Adds one ABAP step to the job `step.jobname`, closes the job and starts it as soon as possible,
/// then logs off. A job already opened stays in SAP on any failure after `open_job`.
pub fn submit(api: &mut dyn FunctionApi, user: &str, step: &JobStep) -> Exit {
    submit_with(api, user, step, None).into_exit()
}

fn submit_with(
    api: &mut dyn FunctionApi,
    user: &str,
    step: &JobStep,
    cancel: Option<&CancelFlag>,
) -> SendOutcome {
    let kinds = if step.params.is_empty() {
        Vec::new()
    } else {
        match selection_kinds(api, step) {
            Ok(kinds) => kinds,
            Err(exit) => {
                if cancel.is_some_and(CancelFlag::is_set) {
                    return SendOutcome::Cancelled;
                }
                return SendOutcome::Sent(exit);
            }
        }
    };
    let user = user.to_uppercase();
    if cancel.is_some_and(CancelFlag::is_set) {
        return SendOutcome::Cancelled;
    }

    SendOutcome::Sent(submit_after_screen(api, user, step, kinds))
}

fn submit_after_screen(
    api: &mut dyn FunctionApi,
    user: String,
    step: &JobStep,
    kinds: Vec<String>,
) -> Exit {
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
            .zip(kinds)
            .map(|((name, value), kind)| {
                vec![
                    input("SELNAME", name),
                    input("KIND", &kind),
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
