//! `delete TR:<TRKORR>`: the guards of an empty, unreleased, own request, its plan, the one
//! `DELETE` and the `E070` read-back that decides the outcome.
use crate::backend::Failure;
use crate::cli::{DeleteKind, DeleteTarget, Owner};
use crate::domain::Outcome;
use crate::operation::create_tr::refusal;
use crate::operation::delete::{PLAN_CHANGED, Plan, sha256_hex};
use crate::operation::deploy::CancelFlag;
use crate::operation::dictionary::PreviewError;
use crate::operation::read_table::{ReadTableError, TableData, fetch};
use crate::operation::where_used::discovery_hrefs;
use crate::transport::{Request, SadtTransport, TransportError};
use std::path::Path;
const E070: &str = "E070";
const E071: &str = "E071";
const LEN: usize = 10;
const MAX: usize = 20;
const USER_MAX: usize = 12;
const TASKS: usize = 100;
const CTS: &str = "/sap/bc/adt/cts/transportrequests";
pub struct SimulateInput<'a> {
    pub conn: &'a str,
    pub user: &'a str,
    pub tr: &'a str,
    pub plan: &'a Path,
}
/// The rules of a `delete TR` command before any connection; `Ok` is the upper-case request
/// number. Every `Err` is the text of a `STOP`.
pub fn check_command(
    targets: &[DeleteTarget],
    tr: Option<&str>,
    owner: Option<Owner>,
    remains: bool,
) -> Result<String, String> {
    let target = match targets {
        [target] if target.kind == DeleteKind::Tr => target,
        _ => return Err("delete TR takes exactly one TR target".into()),
    };
    let options = [
        (tr.is_some(), "--tr does not apply to TR"),
        (owner.is_some(), "--owner does not apply to TR"),
        (remains, "--remains does not apply to TR"),
    ];
    if let Some((_, rule)) = options.iter().find(|(given, _)| *given) {
        return Err((*rule).into());
    }
    normalize_request(&target.name)
}
/// Checks a loaded plan against the one `TR` target and the connection it was simulated for.
pub fn check_plan(plan: &Plan, conn: &str, request: &str) -> Result<(), String> {
    let one = plan.objects.len() == 1 && plan.objects[0].0 == "TR" && plan.objects[0].1 == request;
    if plan.conn == conn && plan.tr.is_none() && one {
        Ok(())
    } else {
        Err("plan does not match the arguments (conn/objects/--tr); simulate again".to_owned())
    }
}
/// The upper-case request number, ten characters of `A-Z` and `0-9`.
pub fn normalize_request(text: &str) -> Result<String, String> {
    let n = text.to_ascii_uppercase();
    let valid = n.len() == LEN
        && n.bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
    valid
        .then_some(n)
        .ok_or_else(|| format!("TR number must be {LEN} characters of A-Z and 0-9: {text}"))
}
/// A user or task name: upper-case letters, digits, `_` and `/`, at most `longest` long.
fn valid_name(text: &str, longest: usize) -> Option<String> {
    let n = text.to_ascii_uppercase();
    let plain = |b: u8| b.is_ascii_uppercase() || b.is_ascii_digit() || b"_/".contains(&b);
    (!n.is_empty() && n.len() <= longest && n.bytes().all(plain)).then_some(n)
}
fn cell<'a>(data: &'a TableData, row: &'a [String], name: &str) -> &'a str {
    data.column(name)
        .and_then(|i| row.get(i))
        .map_or("", |v| v.trim())
}
fn refused(message: impl Into<String>) -> PreviewError {
    PreviewError::Refused(message.into())
}
/// A data preview with every column the rule reads required, so a cut reply is a STOP.
fn preview(
    t: &mut dyn SadtTransport,
    entity: &str,
    body: &str,
    rows: u32,
    cols: &[&str],
    what: &str,
    req: &str,
) -> Result<TableData, PreviewError> {
    let at = format!("cannot read {what} of request {req}");
    let data = fetch(t, entity, body, rows).map_err(|error| match error {
        ReadTableError::Rejected(message) => refused(format!("{at}: {message}")),
        ReadTableError::Failed {
            failure: failure @ Failure::PreSendConnectivity,
            message,
        } => PreviewError::Failed {
            failure,
            message: format!("{at}: {message}"),
        },
        ReadTableError::Failed { message, .. } => refused(format!("{at}: {message}")),
    })?;
    match cols.iter().find(|name| data.column(name).is_none()) {
        Some(name) => Err(refused(format!("{at}: the reply lacks column {name}"))),
        None => Ok(data),
    }
}
/// The request's kind, owner, target and task rows `(number, owner)` after guards 1 to 5.
type Facts = (&'static str, String, String, Vec<(String, String)>);
fn read_request(
    t: &mut dyn SadtTransport,
    request: &str,
    user: &str,
) -> Result<Facts, PreviewError> {
    let cols = "TRKORR, STRKORR, TRFUNCTION, TRSTATUS, AS4USER, TARSYSTEM";
    let body = format!("SELECT {cols} FROM {E070} WHERE TRKORR IN ( '{request}' )");
    let cols: Vec<&str> = cols.split(", ").collect();
    let data = preview(t, E070, &body, 1, &cols, "the request from E070", request)?;
    let Some(row) = data.rows.first() else {
        return Err(refused(format!("request {request} does not exist")));
    };
    let v = |name: &str| cell(&data, row, name);
    if !v("TRKORR").eq_ignore_ascii_case(request) {
        return Err(refused(format!("request {request} does not exist")));
    }
    if !v("STRKORR").is_empty() {
        return Err(refused(format!(
            "request {request} is a task, not a request"
        )));
    }
    let kind = match v("TRFUNCTION") {
        "K" => "workbench",
        "W" => "customizing",
        o => {
            return Err(refused(format!(
                "request {request} is not a workbench or customizing request (TRFUNCTION={o})"
            )));
        }
    };
    let status = v("TRSTATUS");
    if status != "D" {
        return Err(refused(format!(
            "request {request} is not modifiable (TRSTATUS={status})"
        )));
    }
    let owner = v("AS4USER").to_owned();
    if !owner.eq_ignore_ascii_case(user) {
        let rule = format!("request {request} is not owned by the logon user {user}");
        return Err(refused(format!("{rule} (AS4USER={owner})")));
    }
    let cols = "TRKORR, TRSTATUS, AS4USER";
    let body = format!("SELECT {cols} FROM {E070} WHERE STRKORR IN ( '{request}' )");
    let cols: Vec<&str> = cols.split(", ").collect();
    let data = preview(
        t,
        E070,
        &body,
        TASKS as u32 + 1,
        &cols,
        "the tasks from E070",
        request,
    )?;
    if data.rows.len() > TASKS {
        return Err(refused(format!(
            "request {request} has more than {TASKS} tasks"
        )));
    }
    let mut tasks = Vec::new();
    for row in &data.rows {
        let v = |name: &str| cell(&data, row, name);
        let number = valid_name(v("TRKORR"), MAX)
            .ok_or_else(|| refused(format!("request {request} has a malformed task number")))?;
        let status = v("TRSTATUS");
        if status != "D" {
            let at = format!("task {number} of request {request}");
            return Err(refused(format!(
                "{at} is not modifiable (TRSTATUS={status})"
            )));
        }
        let task_owner = v("AS4USER").to_owned();
        if !task_owner.eq_ignore_ascii_case(user) {
            let at = format!("task {number} of request {request}");
            let rule = format!("{at} is not owned by the logon user {user}");
            return Err(refused(format!("{rule} (AS4USER={task_owner})")));
        }
        tasks.push((number, task_owner));
    }
    Ok((kind, owner, v("TARSYSTEM").to_owned(), tasks))
}
/// Guards 6 and 8: no `E071` row for the request or a task, and the discovery lists the resource.
fn check_empty_and_resource(
    t: &mut dyn SadtTransport,
    request: &str,
    tasks: &[(String, String)],
) -> Result<(), PreviewError> {
    let names = std::iter::once(request).chain(tasks.iter().map(|(n, _)| n.as_str()));
    let body = format!(
        "SELECT TRKORR FROM {E071} WHERE TRKORR IN ( {} )",
        list(names)
    );
    let data = preview(
        t,
        E071,
        &body,
        1,
        &["TRKORR"],
        "the entries from E071",
        request,
    )?;
    if !data.rows.is_empty() {
        return Err(refused(format!(
            "request {request} is not empty: E071 holds objects"
        )));
    }
    let hrefs = discovery_hrefs(t).map_err(|error| {
        let at = format!("cannot read the ADT discovery of {request}");
        match error {
            PreviewError::Failed {
                failure: failure @ Failure::PreSendConnectivity,
                message,
            } => PreviewError::Failed {
                failure,
                message: format!("{at}: {message}"),
            },
            PreviewError::Failed { message, .. } => refused(format!("{at}: {message}")),
            PreviewError::Refused(message) | PreviewError::Rejected(message) => {
                refused(format!("{at}: {message}"))
            }
        }
    })?;
    if hrefs.iter().any(|href| href == CTS) {
        return Ok(());
    }
    Err(refused("this system cannot delete a request over ADT"))
}
/// A SQL `IN` list of quoted names.
fn list<'a>(names: impl Iterator<Item = &'a str>) -> String {
    names
        .map(|n| format!("'{n}'"))
        .collect::<Vec<_>>()
        .join(", ")
}
/// What guards 1 to 8 say about the request for one run.
struct Checked {
    tasks: Vec<String>,
    hash: String,
    lines: Vec<String>,
}
fn check(t: &mut dyn SadtTransport, input: &SimulateInput<'_>) -> Result<Checked, PreviewError> {
    let request = normalize_request(input.tr).map_err(refused)?;
    let Some(user) = valid_name(input.user, USER_MAX) else {
        let user = format!("{:?}", input.user);
        return Err(refused(format!(
            "the logon user {user} cannot be used in a request"
        )));
    };
    let (kind, owner, target, tasks) = read_request(t, &request, &user)?;
    check_empty_and_resource(t, &request, &tasks)?;
    let target = if target.is_empty() {
        "-".to_owned()
    } else {
        target
    };
    let head = format!("DELETE TR {request} type {kind} owner {owner} target {target}");
    let mut lines = vec![format!("{head} objects 0")];
    let mut hashed = vec![format!("{head} status D objects 0")];
    let mut numbers = Vec::with_capacity(tasks.len());
    for (number, owner) in &tasks {
        let line = format!("TASK {number} owner {owner} status D objects 0");
        lines.push(line.clone());
        hashed.push(line);
        numbers.push(number.clone());
    }
    hashed.push(format!("OBJECTS 0 TASKS {}", tasks.len()));
    let hash = sha256_hex(&hashed.join("\n"));
    Ok(Checked {
        tasks: numbers,
        hash,
        lines,
    })
}
/// The read-only simulate of `delete TR`: the guards, the plan file and its output.
pub fn simulate(
    t: &mut dyn SadtTransport,
    input: &SimulateInput<'_>,
) -> Result<Outcome, PreviewError> {
    let request = normalize_request(input.tr).map_err(refused)?;
    let checked = check(t, input)?;
    let objects = vec![("TR".to_owned(), request, checked.hash)];
    let plan = Plan {
        conn: input.conn.to_owned(),
        tr: None,
        objects,
        backends: Vec::new(),
    };
    let json = serde_json::to_string_pretty(&plan).map_err(|e| refused(e.to_string()))?;
    let path = input.plan.display();
    std::fs::write(input.plan, json)
        .map_err(|e| refused(format!("cannot write plan {path}: {e}")))?;
    let mut lines = checked.lines;
    lines.push(format!("plan -> {path}"));
    Ok(Outcome {
        status: None,
        exit: 0,
        stdout: format!("{}\n", lines.join("\n")),
        stderr: String::new(),
    })
}
/// One `E070` preview for the request and the plan's tasks.
fn read_back(
    t: &mut dyn SadtTransport,
    request: &str,
    tasks: &[String],
) -> Result<TableData, String> {
    let names = std::iter::once(request).chain(tasks.iter().map(String::as_str));
    let body = format!(
        "SELECT TRKORR FROM {E070} WHERE TRKORR IN ( {} )",
        list(names)
    );
    let at = format!("cannot read E070 for request {request}");
    let data = fetch(t, E070, &body, tasks.len() as u32 + 1).map_err(|error| match error {
        ReadTableError::Rejected(message) | ReadTableError::Failed { message, .. } => {
            format!("{at}: {message}")
        }
    })?;
    if data.column("TRKORR").is_none() {
        return Err(format!("{at}: the reply lacks column TRKORR"));
    }
    Ok(data)
}
/// The one-shot `DELETE`, then the read-back that decides the outcome.
pub fn execute(
    t: &mut dyn SadtTransport,
    input: &SimulateInput<'_>,
    plan: &Plan,
    cancel: &CancelFlag,
    fresh: &mut dyn FnMut() -> Result<Box<dyn SadtTransport>, TransportError>,
) -> Result<Outcome, PreviewError> {
    let request = normalize_request(input.tr).map_err(refused)?;
    check_plan(plan, input.conn, &request).map_err(refused)?;
    let stopped = || Outcome {
        status: None,
        exit: 130,
        stdout: String::new(),
        stderr: String::new(),
    };
    if cancel.is_set() {
        return Ok(stopped());
    }
    let checked = check(t, input)?;
    if checked.hash != plan.objects[0].2 {
        return Err(refused(PLAN_CHANGED));
    }
    let (response, lost, read) = {
        let _write = cancel.hold_write();
        if cancel.is_set() {
            return Ok(stopped());
        }
        let (response, lost) = match t.request(Request::delete(format!("{CTS}/{request}"))) {
            Ok(response) => (Some(response), None),
            Err(error) if error.was_sent() => (None, Some(error.to_string())),
            Err(error) => {
                return Err(PreviewError::Failed {
                    failure: Failure::from(&error),
                    message: format!("the DELETE was not sent: {error}"),
                });
            }
        };
        let read = if lost.is_some() {
            match fresh() {
                Ok(mut session) => {
                    let read = read_back(session.as_mut(), &request, &checked.tasks);
                    let _ = session.close();
                    read
                }
                Err(error) => Err(format!("cannot open a new session: {error}")),
            }
        } else {
            read_back(t, &request, &checked.tasks)
        };
        (response, lost, read)
    };
    let status = response.as_ref().map(|r| r.status);
    let two_xx = status.is_some_and(|s| (200..300).contains(&s));
    let sap = response
        .as_ref()
        .filter(|r| !(200..300).contains(&r.status))
        .map(refusal);
    let reply_why = lost
        .as_ref()
        .map(|e| format!("the DELETE reply was lost: {e}"))
        .or_else(|| sap.as_ref().map(|t| format!("SAP answered {t}")));
    let unknown = |reason: String| (1, format!("UNKNOWN TR {request}: {reason}"), String::new());
    let (exit, line, stderr) = match read {
        Err(reason) => unknown(format!("the read-back failed: {reason}; check SE09")),
        Ok(data) => {
            let present = |name: &str| {
                data.rows
                    .iter()
                    .any(|r| cell(&data, r, "TRKORR").eq_ignore_ascii_case(name))
            };
            let request_present = present(&request);
            let remaining: Vec<String> = checked
                .tasks
                .iter()
                .filter(|t| present(t))
                .cloned()
                .collect();
            let all_tasks = remaining.len() == checked.tasks.len();
            if !request_present && remaining.is_empty() {
                if two_xx {
                    (0, format!("DELETED TR {request}"), String::new())
                } else {
                    let why = reply_why.unwrap_or_else(|| "SAP did not answer 2xx".to_owned());
                    (
                        1,
                        format!("DELETED (reconciled) TR {request}"),
                        format!("ERROR: {why}; E070 shows no row"),
                    )
                }
            } else if !request_present {
                let why = format!(
                    "E070 holds tasks without the request ({}); check SE09",
                    remaining.join(", ")
                );
                unknown(why)
            } else if !all_tasks {
                let still = if remaining.is_empty() {
                    "none".to_owned()
                } else {
                    remaining.join(", ")
                };
                (1, format!("PARTIAL TR {request}: {still}"), String::new())
            } else if let Some(text) = sap {
                (1, format!("REJECTED TR {request}: {text}"), String::new())
            } else {
                let why = match &lost {
                    Some(error) => format!("the DELETE reply was lost ({error})"),
                    None => format!("SAP answered HTTP {}", status.unwrap_or(0)),
                };
                unknown(format!(
                    "{why} but the request and its tasks are still in E070; check SE09"
                ))
            }
        }
    };
    let mut outcome = Outcome {
        status: None,
        exit,
        stdout: format!("{line}\n"),
        stderr,
    };
    if cancel.is_set() {
        outcome.exit = 130;
    }
    Ok(outcome)
}
