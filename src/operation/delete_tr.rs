//! `delete TR:<TRKORR> --simulate`: the read-only guards of an empty, unreleased, own request,
//! its output and its plan. Nothing is written to SAP.
use crate::cli::{DeleteKind, DeleteTarget, Owner};
use crate::domain::Outcome;
use crate::operation::delete::{Plan, sha256_hex};
use crate::operation::dictionary::PreviewError;
use crate::operation::read_table::{ReadTableError, TableData, fetch};
use crate::operation::where_used::discovery_hrefs;
use crate::transport::SadtTransport;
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
    simulate: bool,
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
    let request = normalize_request(&target.name)?;
    if simulate {
        return Ok(request);
    }
    Err(format!("delete TR:{request} can only be simulated so far"))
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
/// A data preview with every column the rule reads required, so a cut reply is a STOP.
fn preview(
    t: &mut dyn SadtTransport,
    entity: &str,
    body: &str,
    rows: u32,
    cols: &[&str],
    what: &str,
    req: &str,
) -> Result<TableData, String> {
    let at = format!("cannot read {what} of request {req}");
    let data = fetch(t, entity, body, rows).map_err(|e| {
        let d = match e {
            ReadTableError::Rejected(m) | ReadTableError::Failed { message: m, .. } => m,
        };
        format!("{at}: {d}")
    })?;
    match cols.iter().find(|name| data.column(name).is_none()) {
        Some(name) => Err(format!("{at}: the reply lacks column {name}")),
        None => Ok(data),
    }
}
/// The request's kind, owner, target and task rows `(number, owner)` after guards 1 to 5.
type Facts = (&'static str, String, String, Vec<(String, String)>);
fn read_request(t: &mut dyn SadtTransport, request: &str, user: &str) -> Result<Facts, String> {
    let cols = "TRKORR, STRKORR, TRFUNCTION, TRSTATUS, AS4USER, TARSYSTEM";
    let body = format!("SELECT {cols} FROM {E070} WHERE TRKORR IN ( '{request}' )");
    let cols: Vec<&str> = cols.split(", ").collect();
    let data = preview(t, E070, &body, 1, &cols, "the request from E070", request)?;
    let Some(row) = data.rows.first() else {
        return Err(format!("request {request} does not exist"));
    };
    let v = |name: &str| cell(&data, row, name);
    if !v("TRKORR").eq_ignore_ascii_case(request) {
        return Err(format!("request {request} does not exist"));
    }
    if !v("STRKORR").is_empty() {
        return Err(format!("request {request} is a task, not a request"));
    }
    let kind = match v("TRFUNCTION") {
        "K" => "workbench",
        "W" => "customizing",
        o => {
            return Err(format!(
                "request {request} is not a workbench or customizing request (TRFUNCTION={o})"
            ));
        }
    };
    let status = v("TRSTATUS");
    if status != "D" {
        return Err(format!(
            "request {request} is not modifiable (TRSTATUS={status})"
        ));
    }
    let owner = v("AS4USER").to_owned();
    if !owner.eq_ignore_ascii_case(user) {
        let rule = format!("request {request} is not owned by the logon user {user}");
        return Err(format!("{rule} (AS4USER={owner})"));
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
        return Err(format!("request {request} has more than {TASKS} tasks"));
    }
    let mut tasks = Vec::new();
    for row in &data.rows {
        let v = |name: &str| cell(&data, row, name);
        let number = valid_name(v("TRKORR"), MAX)
            .ok_or_else(|| format!("request {request} has a malformed task number"))?;
        let status = v("TRSTATUS");
        if status != "D" {
            let at = format!("task {number} of request {request}");
            return Err(format!("{at} is not modifiable (TRSTATUS={status})"));
        }
        let task_owner = v("AS4USER").to_owned();
        if !task_owner.eq_ignore_ascii_case(user) {
            let at = format!("task {number} of request {request}");
            let rule = format!("{at} is not owned by the logon user {user}");
            return Err(format!("{rule} (AS4USER={task_owner})"));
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
) -> Result<(), String> {
    let list = std::iter::once(request)
        .chain(tasks.iter().map(|(n, _)| n.as_str()))
        .map(|n| format!("'{n}'"))
        .collect::<Vec<_>>()
        .join(", ");
    let body = format!("SELECT TRKORR FROM {E071} WHERE TRKORR IN ( {list} )");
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
        return Err(format!(
            "request {request} is not empty: E071 holds objects"
        ));
    }
    let hrefs = discovery_hrefs(t).map_err(|e| {
        let d = match e {
            PreviewError::Refused(m) | PreviewError::Rejected(m) => m,
            PreviewError::Failed { message: m, .. } => m,
        };
        format!("cannot read the ADT discovery of {request}: {d}")
    })?;
    if hrefs.iter().any(|href| href == CTS) {
        return Ok(());
    }
    Err("this system cannot delete a request over ADT".into())
}
/// The read-only simulate of `delete TR`: the guards, the plan file and its output. `Err` is the
/// text of a `STOP`.
pub fn simulate(t: &mut dyn SadtTransport, input: &SimulateInput<'_>) -> Result<Outcome, String> {
    let request = normalize_request(input.tr)?;
    let Some(user) = valid_name(input.user, USER_MAX) else {
        let user = format!("{:?}", input.user);
        return Err(format!("the logon user {user} cannot be used in a request"));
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
    for (number, owner) in &tasks {
        let line = format!("TASK {number} owner {owner} status D objects 0");
        lines.push(line.clone());
        hashed.push(line);
    }
    hashed.push(format!("OBJECTS 0 TASKS {}", tasks.len()));
    let hash = sha256_hex(&hashed.join("\n"));
    let plan = Plan {
        conn: input.conn.to_owned(),
        tr: None,
        objects: vec![("TR".to_owned(), request, hash)],
        backends: Vec::new(),
    };
    let json = serde_json::to_string_pretty(&plan).map_err(|e| e.to_string())?;
    let path = input.plan.display();
    std::fs::write(input.plan, json).map_err(|e| format!("cannot write plan {path}: {e}"))?;
    lines.push(format!("plan -> {path}"));
    let stdout = format!("{}\n", lines.join("\n"));
    Ok(Outcome {
        status: None,
        exit: 0,
        stdout,
        stderr: String::new(),
    })
}
