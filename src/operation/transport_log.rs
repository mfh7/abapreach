//! `transport-log <TRKORR>`: the request line and one line per action of the request's log.
//! The facts come from one read-only `E070` preview; the log from a read-only snippet through
//! the temporary runner class (`TR_READ_GLOBAL_INFO_OF_REQUEST`).

use crate::backend::{BackendKind, Failure};

use crate::cli::RunKind;

use crate::config::Connection;

use crate::domain::Outcome;

use crate::operation::delete_adt::Opener;

use crate::operation::deploy::CancelFlag;

use crate::operation::dictionary::PreviewError;

use crate::operation::read_table::{ReadTableError, fetch};

use crate::operation::run::{DEFAULT_TIMEOUT_SECS, Verdict};

use crate::operation::run_plan::{RawArgs, RunArgs};

use crate::operation::run_runner::{DEFAULT_MAX_OUTPUT, RunCall, RunSettings, unix_now};

use crate::operation::runner_route::random_nonce;

use crate::transport::SadtTransport;

const E070: &str = "E070";

const COLUMNS: &str = "TRKORR, STRKORR, TRSTATUS, TARSYSTEM, AS4USER";

const LEN: usize = 10;

const STEP_TEXTS: &str = concat!(
    "A=Dictionary Activation;B=Inactive Import;C=HANA Deployment;D=Import of Objects in Readable Format;E=Export;e=Pre-Export Methods;F=Check-in VCS;f=Checks at Operating System Level;G=Generation of Programs and Screens;",
    "H=Import of Dictionary Objects;I=Import;K=R3trans Shadow Import;L=Import of Order List;M=Matchcode and Enqueue Activation;m=Creation of Transport Info File;O=Trace Patch Manager;P=Test Import;p=Waiting for QA Approval;Q=unknown step;q=QA Approval Granted;R=Method Execution;",
    "r=File Transfer between Transport Groups;T=Deployment (non-ABAP / cCTS Collections);t=Check Deployment Status;V=Check Versions;v=Versioning after Import;W=Forwarding;w=Versioning before Import;X=Export of Application Objects;Y=Further Transport with Merge Request;",
    "7=Method Execution Post-processing;<=Selection for Import;>=Deleted from Buffer;|=Import not Approved;)=Source System;(=Continued in another Transport Group;:=Other Domain;#=ADO Code Page Change;!=Import Finished",
);

/// The upper-case request number, exactly `[A-Z0-9]{3}K[0-9]{6}`. `Err` is the text of a STOP.
pub fn normalize_request(text: &str) -> Result<String, String> {
    let number = text.to_ascii_uppercase();
    let bytes = number.as_bytes();
    let valid = bytes.len() == LEN
        && bytes[..3]
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        && bytes[3] == b'K'
        && bytes[4..].iter().all(u8::is_ascii_digit);
    valid.then_some(number).ok_or_else(|| {
        format!("request number must be [A-Z0-9]{{3}}K[0-9]{{6}} (for example DEVK900001): {text}")
    })
}

/// The `REQUEST` line built from one read-only `E070` preview.
pub fn request_line(
    transport: &mut dyn SadtTransport,
    request: &str,
) -> Result<String, PreviewError> {
    let body = format!("SELECT {COLUMNS} FROM {E070} WHERE TRKORR IN ( '{request}' )");
    let data = fetch(transport, E070, &body, 1).map_err(|error| match error {
        ReadTableError::Failed {
            failure: failure @ Failure::PreSendConnectivity,
            message,
        } => PreviewError::Failed { failure, message },
        ReadTableError::Failed { message, .. } | ReadTableError::Rejected(message) => {
            PreviewError::Refused(format!("cannot read request {request}: {message}"))
        }
    })?;
    let missing = || PreviewError::Refused(format!("request {request} does not exist"));
    let Some(row) = data.rows.first() else {
        return Err(missing());
    };
    let cell = |name: &str| {
        data.column(name)
            .and_then(|index| row.get(index))
            .map_or("", |value| value.trim())
    };
    if !cell("TRKORR").eq_ignore_ascii_case(request) {
        return Err(missing());
    }
    if !cell("STRKORR").is_empty() {
        return Err(PreviewError::Refused(format!(
            "request {request} is a task, not a request"
        )));
    }
    let target = if cell("TARSYSTEM").is_empty() {
        "-"
    } else {
        cell("TARSYSTEM")
    };
    Ok(format!(
        "REQUEST {request} status {} target {target} owner {}",
        cell("TRSTATUS"),
        cell("AS4USER")
    ))
}

/// The built-in snippet that prints one `L|<rc>|<date>|<time>|<sysid>|<client>|<step>` line per
/// action and one closing `END|<count>`. Only the checked request number enters the source.
pub fn snippet(request: &str) -> String {
    format!(
        r#"DATA: ls_settings TYPE ctslg_settings, ls_cofile TYPE ctslg_cofile.
DATA: ls_system TYPE ctslg_system, ls_step TYPE ctslg_step.
DATA: ls_action TYPE ctslg_action, lv_count TYPE i.
ls_settings-point_to_missing_steps = 'X'.
ls_settings-detailed_depiction = 'X'.
CALL FUNCTION 'TR_READ_GLOBAL_INFO_OF_REQUEST'
  EXPORTING
    iv_trkorr = '{request}'
    is_settings = ls_settings
  IMPORTING
    es_cofile = ls_cofile
  EXCEPTIONS
    OTHERS = 1.
IF sy-subrc <> 0.
  RETURN.
ENDIF.
LOOP AT ls_cofile-systems INTO ls_system.
  LOOP AT ls_system-steps INTO ls_step.
    LOOP AT ls_step-actions INTO ls_action.
      lv_count = lv_count + 1.
      print( |L\|{{ ls_action-rc }}\|{{ ls_action-date DATE = ISO }}\|{{ ls_action-time TIME = ISO }}\|{{ ls_system-systemid }}\|{{ ls_step-clientid }}\|{{ ls_step-stepid }}| ).
    ENDLOOP.
  ENDLOOP.
ENDLOOP.
print( |END\|{{ lv_count }}| ).
"#
    )
}

/// The fixed English step texts of `LTR_LOG_OVERVIEWF02 write_step_description`.
pub fn step_text(step: &str) -> &'static str {
    STEP_TEXTS
        .split(';')
        .find_map(|entry| {
            let (id, text) = entry.split_once('=')?;
            (id == step).then_some(text)
        })
        .unwrap_or("unknown step")
}

fn not_done(rc: i32) -> bool {
    rc == -1 || (9997..=9999).contains(&rc)
}

fn running(rc: i32) -> bool {
    (8996..=8999).contains(&rc)
}

fn is_state(rc: i32) -> bool {
    not_done(rc) || running(rc)
}

struct Action<'a> {
    rc: i32,
    client: &'a str,
    step: &'a str,
}

struct System<'a> {
    id: &'a str,
    actions: Vec<Action<'a>>,
}

/// One `SUMMARY: <SYSID> <status> rc=<n>` line per system, in first-appearance order.
fn summary_lines(systems: &[System<'_>]) -> Vec<String> {
    systems
        .iter()
        .map(|system| {
            let mut last: Vec<&Action<'_>> = Vec::new();
            for action in &system.actions {
                if let Some(slot) = last
                    .iter_mut()
                    .find(|other| other.step == action.step && other.client == action.client)
                {
                    *slot = action;
                } else {
                    last.push(action);
                }
            }
            let has_import = system
                .actions
                .iter()
                .any(|action| action.step == "I" || action.step == "H");
            let rc = last
                .iter()
                .filter(|action| !is_state(action.rc))
                .filter(|action| !matches!(action.step, "<" | ">" | ":"))
                .filter(|action| !(action.step == "P" && has_import))
                .map(|action| action.rc)
                .max();
            let running_now = last.iter().any(|action| running(action.rc));
            let e_not_done = last
                .iter()
                .any(|action| action.step == "E" && not_done(action.rc));
            let e_done = last
                .iter()
                .any(|action| action.step == "E" && !is_state(action.rc));
            let import_done = last
                .iter()
                .any(|action| (action.step == "I" || action.step == "H") && !is_state(action.rc));
            let status = if running_now {
                "RUNNING"
            } else if rc.is_some_and(|rc| rc > 4) {
                "FAILED"
            } else if e_not_done {
                "NOT EXPORTED"
            } else if import_done {
                "IMPORTED"
            } else if e_done && !has_import {
                "EXPORTED"
            } else {
                "NOT IMPORTED"
            };
            let rc = rc.map_or_else(|| "-".to_owned(), |rc| rc.to_string());
            format!("SUMMARY: {} {status} rc={rc}", system.id)
        })
        .collect()
}

/// The shape of an ISO date (`YYYY-MM-DD`) or time (`HH:MM:SS`); compact digits are not accepted.
fn shaped(value: &str, sep: u8, [first, second]: [usize; 2]) -> bool {
    let bytes = value.as_bytes();
    let width = if sep == b'-' { 10 } else { 8 };
    bytes.len() == width
        && bytes[first] == sep
        && bytes[second] == sep
        && bytes
            .iter()
            .enumerate()
            .all(|(at, byte)| at == first || at == second || byte.is_ascii_digit())
}

/// Parse the snippet's stdout into the printed step lines and one summary line per system. Any
/// line other than `L|...` or the closing `END|<count>`, a count mismatch, a missing `END`, or a
/// malformed field is an error and no line is printed.
pub fn parse_output(text: &str) -> Result<Vec<String>, String> {
    let mut lines = Vec::new();
    let mut systems: Vec<System<'_>> = Vec::new();
    let mut actions = 0usize;
    let mut end: Option<usize> = None;
    for line in text.lines() {
        if end.is_some() {
            return Err("lines after END".to_owned());
        }
        if let Some(count) = line.strip_prefix("END|") {
            end = Some(
                count
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| format!("malformed END line {line:?}"))?,
            );
            continue;
        }
        let fields: Vec<&str> = line.splitn(7, '|').collect();
        if !line.starts_with("L|") || fields.len() != 7 {
            return Err(format!("malformed line {line:?}"));
        }
        let rc = fields[1]
            .trim()
            .parse::<i32>()
            .map_err(|_| format!("malformed rc {:?}", fields[1]))?;
        let (date, time) = (fields[2].trim(), fields[3].trim());
        let (system, client, step) = (fields[4].trim(), fields[5].trim(), fields[6].trim());
        if system.is_empty() || step.chars().count() != 1 {
            return Err(format!("malformed action line {line:?}"));
        }
        let at = match systems.iter().position(|entry| entry.id == system) {
            Some(at) => at,
            None => {
                systems.push(System {
                    id: system,
                    actions: Vec::new(),
                });
                systems.len() - 1
            }
        };
        systems[at].actions.push(Action { rc, client, step });
        let date_ok = shaped(date, b'-', [4, 7]);
        let time_ok = shaped(time, b':', [2, 5]);
        if (!date.is_empty() && !date_ok) || (!time.is_empty() && !time_ok) {
            return Err(format!("malformed date or time in {line:?}"));
        }
        let head = format!("{system} {step} {}", step_text(step));
        if not_done(rc) {
            lines.push(format!("{head} NOT DONE"));
        } else if !date_ok || !time_ok {
            return Err(format!("malformed date or time in {line:?}"));
        } else if running(rc) {
            lines.push(format!("{head} {date} {time} RUNNING"));
        } else {
            lines.push(format!("{head} {date} {time} rc={rc}"));
        }
        actions += 1;
    }
    let count = end.ok_or_else(|| "the log has no END line".to_owned())?;
    if count != actions {
        return Err(format!("the log count is {count}, not {actions}"));
    }
    lines.extend(summary_lines(&systems));
    Ok(lines)
}

/// One finished `transport-log` attempt: what it prints, with the failure the router needs to
/// decide whether RFC may take the command.
pub struct LogRun {
    pub outcome: Outcome,
    pub failure: Option<Failure>,
    pub fallback_allowed: bool,
    pub detail: Option<String>,
}

impl LogRun {
    fn finished(exit: i32, stdout: String, stderr: String) -> Self {
        Self {
            outcome: Outcome {
                status: None,
                exit,
                stdout,
                stderr,
            },
            failure: None,
            fallback_allowed: false,
            detail: None,
        }
    }
}

/// Read the request and its log on one backend. `Err` is a preview failure that routing handles.
pub fn run(
    transport: &mut dyn SadtTransport,
    open: &mut Opener<'_>,
    connection: &Connection,
    request: &str,
    backend: BackendKind,
    cancel: &CancelFlag,
) -> Result<LogRun, PreviewError> {
    let request_line = request_line(transport, request)?;
    let raw = RawArgs {
        kind: RunKind::Snippet,
        target: "SNIPPET",
        params: &[],
        variant: None,
        alv: None,
        alv_columns: None,
        max_output: None,
    };
    let args = match RunArgs::parse(&raw, Some(&snippet(request))) {
        Ok(args) => args,
        Err(reason) => {
            return Ok(LogRun::finished(
                2,
                String::new(),
                format!("STOP: {reason}"),
            ));
        }
    };
    let nonce = random_nonce();
    let settings = RunSettings {
        connection,
        args: &args,
        backend,
        timeout: DEFAULT_TIMEOUT_SECS,
        cancel,
        max_output: DEFAULT_MAX_OUTPUT,
        nonce: &nonce,
        now_unix: unix_now(),
    };
    let result = RunCall::new(&settings).execute(transport, None, open);
    let stderr = result.outcome.stderr;
    if result.outcome.exit != 0 || result.verdict != Some(Verdict::Ran) {
        let exit = result.outcome.exit.max(1);
        return Ok(LogRun {
            failure: result.failure,
            fallback_allowed: result.fallback_allowed,
            detail: result.detail,
            ..LogRun::finished(exit, request_line, stderr)
        });
    }
    match parse_output(&result.outcome.stdout) {
        Ok(lines) => {
            let mut parts = vec![request_line];
            parts.extend(lines);
            let stdout = if parts.len() == 1 {
                format!("{}\nNO LOG", parts[0])
            } else {
                parts.join("\n")
            };
            Ok(LogRun::finished(0, stdout, stderr))
        }
        Err(reason) => {
            let stderr = if stderr.is_empty() {
                format!("ERROR: {reason}")
            } else {
                format!("{stderr}\nERROR: {reason}")
            };
            Ok(LogRun::finished(1, request_line, stderr))
        }
    }
}
