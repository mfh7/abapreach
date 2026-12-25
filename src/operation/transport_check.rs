//! The transport gate's request read: `E070` for the request and its tasks, `E07T` for its text
//! and `E071` for its object entries, all through the read-only data preview.

use crate::operation::aunit::TRDIR_CHUNK;
use crate::operation::delete_tr::normalize_request;
use crate::operation::dictionary::PreviewError;
use crate::operation::read_table::{CLI_MAX_ROWS, TableData};
use crate::operation::sql;
use crate::policy::Policies;
use crate::transport::SadtTransport;
use std::collections::BTreeMap;

const E070: &str = "E070";
const E07T: &str = "E07T";
const E071: &str = "E071";

/// Why the request could not be read.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CheckError {
    /// The number is bad, the request is unknown or a task, or a statement was refused locally.
    Stop(String),
    /// The data preview or its dictionary check failed; the caller routes by its failure class.
    Read(PreviewError),
    /// The reply cannot give a complete read.
    Unusable(String),
}

/// One distinct `E071` entry and the own number that holds it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry {
    pub pgmid: String,
    pub object: String,
    pub name: String,
    pub holder: String,
}

/// The request, its tasks and its objects as the gate prints them.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Request {
    pub lines: Vec<String>,
    /// The request number, then its task numbers in ascending order.
    pub own: Vec<String>,
    /// The distinct entries, sorted by `(pgmid, object, name)`.
    pub entries: Vec<Entry>,
    /// The statements whose reply reached the row limit.
    pub incomplete: Vec<String>,
}

fn values(data: &TableData, name: &str) -> Result<Vec<String>, CheckError> {
    let index = data
        .column(name)
        .ok_or_else(|| CheckError::Unusable(format!("the reply has no {name} column")))?;

    Ok(data
        .rows
        .iter()
        .map(|row| row[index].trim().to_owned())
        .collect())
}

fn statement(
    transport: &mut dyn SadtTransport,
    table: &str,
    text: &str,
    policies: &Policies,
    incomplete: &mut Vec<String>,
) -> Result<TableData, CheckError> {
    let query =
        sql::Query::new(text, CLI_MAX_ROWS, CLI_MAX_ROWS, policies).map_err(CheckError::Stop)?;
    let data = sql::run(transport, query, policies).map_err(CheckError::Read)?;

    if data.rows.len() >= CLI_MAX_ROWS as usize {
        incomplete.push(format!(
            "{table}: the reply reached the {CLI_MAX_ROWS} row limit"
        ));
    }

    Ok(data)
}

/// Reads the request `number`, its tasks and its objects. An unknown request or a task number is
/// a STOP, so a task never reports its siblings as conflicts.
pub fn read_request(
    transport: &mut dyn SadtTransport,
    number: &str,
    policies: &Policies,
) -> Result<Request, CheckError> {
    let number = normalize_request(number).map_err(CheckError::Stop)?;
    let mut incomplete = Vec::new();

    let text = format!(
        "SELECT TRKORR, STRKORR, TRFUNCTION, TRSTATUS, AS4USER, AS4DATE FROM {E070} WHERE TRKORR = '{number}' OR STRKORR = '{number}'"
    );
    let data = statement(transport, E070, &text, policies, &mut incomplete)?;
    let trkorr = values(&data, "TRKORR")?;
    let strkorr = values(&data, "STRKORR")?;
    let function = values(&data, "TRFUNCTION")?;
    let status = values(&data, "TRSTATUS")?;
    let owner = values(&data, "AS4USER")?;
    let date = values(&data, "AS4DATE")?;
    let Some(head) = trkorr
        .iter()
        .position(|value| value.eq_ignore_ascii_case(&number))
    else {
        return Err(CheckError::Stop(format!(
            "transport request {number} does not exist"
        )));
    };
    if !strkorr[head].is_empty() {
        return Err(CheckError::Stop(format!(
            "{number} is a task of request {}",
            strkorr[head]
        )));
    }

    let mut tasks: Vec<(String, String, String)> = Vec::new();
    for at in 0..trkorr.len() {
        if at != head && strkorr[at].eq_ignore_ascii_case(&number) {
            tasks.push((trkorr[at].clone(), owner[at].clone(), status[at].clone()));
        }
    }
    tasks.sort_by(|left, right| left.0.cmp(&right.0));

    let text = format!("SELECT LANGU, AS4TEXT FROM {E07T} WHERE TRKORR = '{number}'");
    let texts = statement(transport, E07T, &text, policies, &mut incomplete)?;
    let languages = values(&texts, "LANGU")?;
    let descriptions = values(&texts, "AS4TEXT")?;
    let description = languages
        .iter()
        .position(|language| language.eq_ignore_ascii_case("E"))
        .or_else(|| (!descriptions.is_empty()).then_some(0))
        .map(|at| descriptions[at].clone())
        .unwrap_or_default();

    let mut lines = Vec::new();
    let mut head_line = format!(
        "TRANSPORT {number} {} status={} owner={} date={}",
        function[head], status[head], owner[head], date[head]
    );
    if !description.is_empty() {
        head_line.push(' ');
        head_line.push_str(&description);
    }
    lines.push(head_line);
    for (task, task_owner, task_status) in &tasks {
        lines.push(format!(
            "TASK {task} owner={task_owner} status={task_status}"
        ));
    }
    if !matches!(status[head].as_str(), "D" | "L") {
        lines.push(format!(
            "W: request {number} has status {}, not D or L",
            status[head]
        ));
    }

    let mut own = Vec::with_capacity(tasks.len() + 1);
    own.push(number);
    own.extend(tasks.iter().map(|(task, _, _)| task.clone()));

    let mut holders: BTreeMap<(String, String, String), (usize, String)> = BTreeMap::new();
    for chunk in own.chunks(TRDIR_CHUNK) {
        let list = chunk
            .iter()
            .map(|value| format!("'{value}'"))
            .collect::<Vec<_>>()
            .join(", ");
        let text = format!(
            "SELECT TRKORR, PGMID, OBJECT, OBJ_NAME FROM {E071} WHERE TRKORR IN ( {list} )"
        );
        let data = statement(transport, E071, &text, policies, &mut incomplete)?;
        let trkorr = values(&data, "TRKORR")?;
        let pgmid = values(&data, "PGMID")?;
        let object = values(&data, "OBJECT")?;
        let name = values(&data, "OBJ_NAME")?;
        for at in 0..trkorr.len() {
            let key = (pgmid[at].clone(), object[at].clone(), name[at].clone());
            let rank = own
                .iter()
                .position(|value| value.eq_ignore_ascii_case(&trkorr[at]))
                .unwrap_or(usize::MAX);
            let replace = holders.get(&key).is_none_or(|(seen, _)| rank < *seen);
            if replace {
                holders.insert(key, (rank, trkorr[at].clone()));
            }
        }
    }

    let entries: Vec<Entry> = holders
        .into_iter()
        .map(|((pgmid, object, name), (_, holder))| Entry {
            pgmid,
            object,
            name,
            holder,
        })
        .collect();
    for entry in &entries {
        lines.push(format!(
            "OBJECT {} {} {} task={}",
            entry.pgmid, entry.object, entry.name, entry.holder
        ));
    }

    Ok(Request {
        lines,
        own,
        entries,
        incomplete,
    })
}
