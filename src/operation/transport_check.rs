//! The transport gate's request read: `E070` for the request and its tasks, `E07T` for its text
//! and `E071` for its object entries, all through the read-only data preview.

use crate::operation::aunit::TRDIR_CHUNK;
use crate::operation::delete_tr::normalize_request;
use crate::operation::dictionary::PreviewError;
use crate::operation::read_table::{CLI_MAX_ROWS, TableData};
use crate::operation::sql;
use crate::operation::tr_objects::{group_candidate, is_name, pool_owner};
use crate::policy::Policies;
use crate::transport::SadtTransport;
use std::collections::{BTreeMap, BTreeSet};

const E070: &str = "E070";
const E07T: &str = "E07T";
const E071: &str = "E071";
const OWNER_CHUNK: usize = 30;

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

/// One repository object: its `R3TR` type and name.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Owner {
    pub object: String,
    pub name: String,
}

/// One own `LIMU` entry and the repository object it belongs to.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Part {
    /// The `LIMU` object type, such as `METH` or `FUNC`.
    pub object: String,
    /// The entry's `OBJ_NAME`.
    pub name: String,
    pub owner: Owner,
}

/// The `R3TR` objects behind the entries of a request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Owners {
    /// Own `R3TR` entries that `TADIR` holds, sorted and without duplicates.
    pub whole: Vec<Owner>,
    /// Own `LIMU` entries with the object `TADIR` holds for them, sorted and without duplicates.
    pub parts: Vec<Part>,
    /// Function groups `TLIBG` holds, sorted and without duplicates.
    pub groups: Vec<String>,
    /// Sorted `NOT-CHECKED` lines, without duplicates.
    pub not_checked: Vec<String>,
    /// The statements whose reply reached the row limit.
    pub incomplete: Vec<String>,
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

fn literal_ok(name: &str) -> bool {
    !name.is_empty() && !name.chars().any(|c| c == '\'' || c.is_control())
}

fn in_list(names: &[String]) -> String {
    names
        .iter()
        .map(|name| format!("'{name}'"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn first_word(name: &str) -> Option<&str> {
    name.split_whitespace().next()
}

/// The function group behind a function pool program `SAPL<FG>`, including a namespace.
fn sapl_group(program: &str) -> Option<String> {
    let local = match program.strip_prefix('/') {
        Some(rest) => rest.split_once('/')?.1,
        None => program,
    };
    if !local.starts_with("SAPL") {
        return None;
    }
    group_candidate(program)
}

fn simple_owner(object: &str, name: &str) -> Option<Owner> {
    is_name(name).then(|| Owner {
        object: object.to_owned(),
        name: name.to_owned(),
    })
}

/// Names the `R3TR` object each own entry of `request` belongs to. The lookups run in the order
/// `TFDIR`, `TLIBG` and then `TADIR` per object type; only owners that `TADIR` holds count.
pub fn owners(
    transport: &mut dyn SadtTransport,
    request: &Request,
    policies: &Policies,
) -> Result<Owners, CheckError> {
    let mut incomplete = request.incomplete.clone();
    let mut found: Vec<Option<Owner>> = vec![None; request.entries.len()];
    let mut functions = Vec::new();
    let mut includes = Vec::new();
    let mut programs = Vec::new();
    let mut function_names = BTreeSet::new();
    let mut group_names = BTreeSet::new();

    for (at, entry) in request.entries.iter().enumerate() {
        let object = entry.object.as_str();
        let name = entry.name.as_str();
        if entry.pgmid == "R3TR" {
            if is_name(object) && is_name(name) {
                found[at] = Some(Owner {
                    object: object.to_owned(),
                    name: name.to_owned(),
                });
            }
            continue;
        }
        if entry.pgmid != "LIMU" || !literal_ok(name) {
            continue;
        }
        match object {
            "METH" | "CPUB" | "CPRO" | "CPRI" | "CLSD" | "CINC" => {
                let class: String = name.chars().take(30).collect();
                let class = class.trim_end_matches([' ', '=']);
                if is_name(class) {
                    found[at] = Some(Owner {
                        object: "CLAS".to_owned(),
                        name: class.to_owned(),
                    });
                }
            }
            "REPS" | "REPT" => {
                if let Some((kind, owner_name)) = pool_owner(name) {
                    found[at] = Some(Owner {
                        object: kind.to_owned(),
                        name: owner_name,
                    });
                } else if is_name(name) {
                    includes.push(at);
                    if let Some(group) = group_candidate(name) {
                        group_names.insert(group);
                    }
                }
            }
            "DYNP" | "CUAD" => {
                let Some(word) = first_word(name) else {
                    continue;
                };
                if !is_name(word) {
                    continue;
                }
                programs.push(at);
                if let Some(group) = sapl_group(word) {
                    group_names.insert(group);
                }
            }
            "FUNC" => {
                if name.chars().count() <= 30 {
                    functions.push(at);
                    function_names.insert(name.to_owned());
                }
            }
            "MESS" => {
                let count = name.chars().count();
                if count > 3 {
                    let cut: String = name.chars().take(count - 3).collect();
                    let id = cut.trim_end();
                    if is_name(id) {
                        found[at] = Some(Owner {
                            object: "MSAG".to_owned(),
                            name: id.to_owned(),
                        });
                    }
                }
            }
            "WAPP" => {
                let wapa: String = name.chars().take(30).collect();
                let wapa = wapa.trim();
                if is_name(wapa) {
                    found[at] = Some(Owner {
                        object: "WAPA".to_owned(),
                        name: wapa.to_owned(),
                    });
                }
            }
            "DOMD" => found[at] = simple_owner("DOMA", name),
            "DTED" => found[at] = simple_owner("DTEL", name),
            "TABD" | "TABT" => found[at] = simple_owner("TABL", name),
            "VIED" => found[at] = simple_owner("VIEW", name),
            "TTYD" => found[at] = simple_owner("TTYP", name),
            _ => {}
        }
    }

    let function_list: Vec<String> = function_names.into_iter().collect();
    let mut programs_by_function: BTreeMap<String, String> = BTreeMap::new();
    for chunk in function_list.chunks(OWNER_CHUNK) {
        let text = format!(
            "SELECT FUNCNAME, PNAME FROM TFDIR WHERE FUNCNAME IN ({})",
            in_list(chunk)
        );
        let data = statement(transport, "TFDIR", &text, policies, &mut incomplete)?;
        let funcnames = values(&data, "FUNCNAME")?;
        let pnames = values(&data, "PNAME")?;
        for at in 0..funcnames.len() {
            programs_by_function.insert(funcnames[at].clone(), pnames[at].clone());
        }
    }
    for &at in &functions {
        let name = &request.entries[at].name;
        if let Some(group) = programs_by_function
            .get(name)
            .and_then(|program| sapl_group(program))
        {
            found[at] = Some(Owner {
                object: "FUGR".to_owned(),
                name: group,
            });
        }
    }

    let group_list: Vec<String> = group_names.into_iter().collect();
    let mut groups = BTreeSet::new();
    for chunk in group_list.chunks(OWNER_CHUNK) {
        let text = format!("SELECT AREA FROM TLIBG WHERE AREA IN ({})", in_list(chunk));
        let data = statement(transport, "TLIBG", &text, policies, &mut incomplete)?;
        groups.extend(values(&data, "AREA")?);
    }
    for &at in &includes {
        let name = &request.entries[at].name;
        let owner = group_candidate(name)
            .filter(|group| groups.contains(group))
            .map(|group| Owner {
                object: "FUGR".to_owned(),
                name: group,
            })
            .unwrap_or_else(|| Owner {
                object: "PROG".to_owned(),
                name: name.clone(),
            });
        found[at] = Some(owner);
    }
    for &at in &programs {
        let word = first_word(&request.entries[at].name).unwrap_or_default();
        let owner = sapl_group(word)
            .filter(|group| groups.contains(group))
            .map(|group| Owner {
                object: "FUGR".to_owned(),
                name: group,
            })
            .unwrap_or_else(|| Owner {
                object: "PROG".to_owned(),
                name: word.to_owned(),
            });
        found[at] = Some(owner);
    }

    let mut by_type: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for slot in &mut found {
        let Some(owner) = slot.as_ref() else {
            continue;
        };
        let object = owner.object.clone();
        let name = owner.name.clone();
        if is_name(&object) && is_name(&name) {
            by_type.entry(object).or_default().insert(name);
        } else {
            *slot = None;
        }
    }
    let mut confirmed: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (object, names) in &by_type {
        let names: Vec<String> = names.iter().cloned().collect();
        let mut held = BTreeSet::new();
        for chunk in names.chunks(OWNER_CHUNK) {
            let text = format!(
                "SELECT OBJ_NAME FROM TADIR WHERE PGMID = 'R3TR' AND OBJECT = '{object}' AND OBJ_NAME IN ({})",
                in_list(chunk)
            );
            let data = statement(transport, "TADIR", &text, policies, &mut incomplete)?;
            held.extend(values(&data, "OBJ_NAME")?);
        }
        confirmed.insert(object.clone(), held);
    }
    for slot in &mut found {
        let Some(owner) = slot.as_ref() else {
            continue;
        };
        let held = confirmed
            .get(&owner.object)
            .is_some_and(|names| names.contains(&owner.name));
        if !held {
            *slot = None;
        }
    }

    let mut whole = BTreeSet::new();
    let mut parts = BTreeSet::new();
    let mut not_checked = BTreeSet::new();
    for (entry, owner) in request.entries.iter().zip(found) {
        match (entry.pgmid.as_str(), owner) {
            ("R3TR", Some(owner)) => {
                whole.insert(owner);
            }
            ("LIMU", Some(owner)) => {
                parts.insert(Part {
                    object: entry.object.clone(),
                    name: entry.name.clone(),
                    owner,
                });
            }
            _ => {
                not_checked.insert(format!(
                    "NOT-CHECKED {} {} {}",
                    entry.pgmid, entry.object, entry.name
                ));
            }
        }
    }

    Ok(Owners {
        whole: whole.into_iter().collect(),
        parts: parts.into_iter().collect(),
        groups: groups.into_iter().collect(),
        not_checked: not_checked.into_iter().collect(),
        incomplete,
    })
}
