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
const PART_CHUNK: usize = 14;
const PATTERN_CHUNK: usize = 20;
const COLS: &[&str] = &[
    "TRKORR", "PGMID", "OBJECT", "OBJ_NAME", "AS4USER", "TRSTATUS", "STRKORR",
];
type Names = BTreeMap<String, BTreeSet<String>>;
const CONFLICT_HEAD: &str = "SELECT E071~TRKORR, E071~PGMID, E071~OBJECT, E071~OBJ_NAME, E070~AS4USER, E070~TRSTATUS, E070~STRKORR FROM E071 INNER JOIN E070 ON E071~TRKORR = E070~TRKORR WHERE E070~TRSTATUS IN ( 'D', 'L' ) AND";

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

pub(crate) fn values(data: &TableData, name: &str) -> Result<Vec<String>, CheckError> {
    let index = data
        .column(name)
        .ok_or_else(|| CheckError::Unusable(format!("the reply has no {name} column")))?;

    Ok(data
        .rows
        .iter()
        .map(|row| row[index].trim().to_owned())
        .collect())
}

pub(crate) fn printable(line: &str) -> String {
    line.chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

pub(crate) fn statement(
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

/// The `E070` reply for the request `number` and its tasks.
pub(crate) fn request_rows(
    transport: &mut dyn SadtTransport,
    number: &str,
    policies: &Policies,
    incomplete: &mut Vec<String>,
) -> Result<TableData, CheckError> {
    let text = format!(
        "SELECT TRKORR, STRKORR, TRFUNCTION, TRSTATUS, AS4USER, AS4DATE FROM {E070} WHERE TRKORR = '{number}' OR STRKORR = '{number}'"
    );
    statement(transport, E070, &text, policies, incomplete)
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

    let data = request_rows(transport, &number, policies, &mut incomplete)?;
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
    lines.push(printable(&head_line));
    for (task, task_owner, task_status) in &tasks {
        lines.push(printable(&format!(
            "TASK {task} owner={task_owner} status={task_status}"
        )));
    }
    if !matches!(status[head].as_str(), "D" | "L") {
        lines.push(printable(&format!(
            "W: request {number} has status {}, not D or L",
            status[head]
        )));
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
        lines.push(printable(&format!(
            "OBJECT {} {} {} task={}",
            entry.pgmid, entry.object, entry.name, entry.holder
        )));
    }

    Ok(Request {
        lines,
        own,
        entries,
        incomplete,
    })
}

pub(crate) fn literal_ok(name: &str) -> bool {
    !name.is_empty() && !name.chars().any(|c| c == '\'' || c.is_control())
}

/// An own `R3TR` name may hold blanks, as `SICF` paths do, but stays within 40 characters.
fn r3tr_name(name: &str) -> bool {
    literal_ok(name) && name.chars().count() <= 40
}

pub(crate) fn in_list(names: &[String]) -> String {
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
pub(crate) fn sapl_group(program: &str) -> Option<String> {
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

/// The message class a `LIMU` message entry belongs to. `MSAD` names the class directly; a
/// `MESS` name drops its trailing three-digit message number when it has one.
fn message_class_owner(object: &str, name: &str) -> Option<Owner> {
    let cut = match object {
        "MSAD" => None,
        "MESS" => {
            let count = name.chars().count();
            let numbered = count >= 3 && name.chars().skip(count - 3).all(|c| c.is_ascii_digit());
            numbered.then(|| name.chars().take(count - 3).collect::<String>())
        }
        _ => return None,
    };
    simple_owner("MSAG", cut.as_deref().unwrap_or(name).trim_end())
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
            if is_name(object) && r3tr_name(name) {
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
            "MSAD" | "MESS" => {
                if let Some(owner) = message_class_owner(object, name) {
                    found[at] = Some(owner);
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
    for (entry, slot) in request.entries.iter().zip(&mut found) {
        let Some(owner) = slot.as_ref() else {
            continue;
        };
        let object = owner.object.clone();
        let name = owner.name.clone();
        let name_ok = if entry.pgmid == "R3TR" {
            r3tr_name(&name)
        } else {
            is_name(&name)
        };
        if is_name(&object) && name_ok {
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
                not_checked.insert(printable(&format!(
                    "NOT-CHECKED {} {} {}",
                    entry.pgmid, entry.object, entry.name
                )));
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

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Conflicts {
    pub lines: Vec<String>,
    pub not_checked: Vec<String>,
    pub incomplete: Vec<String>,
}

pub(crate) fn owner_of(object: &str, name: &str) -> Owner {
    Owner {
        object: object.to_owned(),
        name: name.to_owned(),
    }
}

pub(crate) fn sapl_program(group: &str) -> String {
    let split = group.strip_prefix('/').and_then(|r| r.split_once('/'));
    match split {
        Some((space, local)) => format!("/{space}/SAPL{local}"),
        None => format!("SAPL{group}"),
    }
}

pub(crate) fn owner_patterns(owner: &Owner) -> Vec<String> {
    let mut p = vec![format!("{}%", owner.name)];
    if owner.object == "FUGR" {
        let (pre, local) = match owner.name.rsplit_once('/') {
            Some((space, local)) if space.starts_with('/') => (format!("{space}/"), local),
            Some(_) => return p,
            None => (String::new(), owner.name.as_str()),
        };
        p.extend([format!("{pre}SAPL{local}%"), format!("{pre}L{local}%")]);
    }
    p
}

pub(crate) fn mapped_owner(
    pgmid: &str,
    object: &str,
    name: &str,
    groups: &BTreeSet<String>,
    modules: &BTreeMap<String, String>,
) -> Option<Owner> {
    if pgmid != "LIMU" || !literal_ok(name) {
        return None;
    }
    let group = |c: Option<String>| c.filter(|g| groups.contains(g));
    match object {
        "METH" | "CPUB" | "CPRO" | "CPRI" | "CLSD" | "CINC" => {
            let class: String = name.chars().take(30).collect();
            simple_owner("CLAS", class.trim_end_matches([' ', '=']))
        }
        "REPS" | "REPT" => match pool_owner(name) {
            Some((kind, owner_name)) => Some(owner_of(kind, &owner_name)),
            None if is_name(name) => Some(
                group(group_candidate(name))
                    .map_or_else(|| owner_of("PROG", name), |g| owner_of("FUGR", &g)),
            ),
            None => None,
        },
        "DYNP" | "CUAD" => {
            let word = first_word(name).filter(|w| is_name(w))?;
            let owner = group(sapl_group(word));
            Some(owner.map_or_else(|| owner_of("PROG", word), |g| owner_of("FUGR", &g)))
        }
        "FUNC" if name.chars().count() <= 30 => modules.get(name).map(|g| owner_of("FUGR", g)),
        "FUNC" => None,
        "MSAD" | "MESS" => message_class_owner(object, name),
        "WAPP" => simple_owner("WAPA", name.chars().take(30).collect::<String>().trim()),
        "DOMD" => simple_owner("DOMA", name),
        "DTED" => simple_owner("DTEL", name),
        "TABD" | "TABT" => simple_owner("TABL", name),
        "VIED" => simple_owner("VIEW", name),
        "TTYD" => simple_owner("TTYP", name),
        _ => None,
    }
}

struct Scan<'a> {
    own: &'a [String],
    whole: &'a BTreeSet<Owner>,
    owners: &'a BTreeSet<Owner>,
    parts: &'a BTreeMap<(String, String), Owner>,
    groups: &'a BTreeSet<String>,
    modules: &'a BTreeMap<String, String>,
    lines: BTreeSet<String>,
    not_checked: BTreeSet<String>,
}

impl Scan<'_> {
    fn consider(&mut self, cols: &[Vec<String>], at: usize, third: bool) {
        let r = [0, 1, 2, 3, 4, 5, 6].map(|n| cols[n][at].as_str());
        let (tr, pgmid, object, name, user, status, parent) =
            (r[0], r[1], r[2], r[3], r[4], r[5], r[6]);
        if self.own.iter().any(|n| n.eq_ignore_ascii_case(tr)) {
            return;
        }
        let request = if parent.is_empty() { tr } else { parent };
        let owner = if pgmid == "R3TR" {
            let owner = owner_of(object, name);
            self.owners.contains(&owner).then_some(owner)
        } else if pgmid != "LIMU" {
            None
        } else if let Some(owner) = self.parts.get(&(object.to_owned(), name.to_owned())) {
            Some(owner.clone())
        } else if object == "FUNC"
            && let Some(g) = self.modules.get(name)
        {
            Some(owner_of("FUGR", g))
        } else {
            mapped_owner(pgmid, object, name, self.groups, self.modules)
                .filter(|o| self.whole.contains(o))
        };
        if let Some(owner) = owner {
            let line = format!(
                "CONFLICT R3TR {} {} in={tr} request={request} owner={user} status={status} via={pgmid} {object} {name}",
                owner.object, owner.name
            );
            self.lines.insert(printable(&line));
            return;
        }
        if !third {
            return;
        }
        let word = name.split([' ', '=']).next().unwrap_or_default();
        if word.is_empty() || !self.whole.iter().any(|o| o.name == word) {
            return;
        }
        if mapped_owner(pgmid, object, name, self.groups, self.modules).is_some() {
            return;
        }
        let line = format!("NOT-CHECKED {pgmid} {object} {name} request={request}");
        self.not_checked.insert(printable(&line));
    }
}

fn rows(
    t: &mut dyn SadtTransport,
    p: &Policies,
    inc: &mut Vec<String>,
    scan: &mut Scan<'_>,
    text: &str,
    third: bool,
) -> Result<(), CheckError> {
    let data = statement(t, E071, text, p, inc)?;
    let cols: Vec<Vec<_>> = COLS
        .iter()
        .map(|n| values(&data, n))
        .collect::<Result<_, _>>()?;
    for at in 0..cols[0].len() {
        scan.consider(&cols, at, third);
    }
    Ok(())
}

fn named(
    t: &mut dyn SadtTransport,
    p: &Policies,
    inc: &mut Vec<String>,
    scan: &mut Scan<'_>,
    pgmid: &str,
    map: Names,
    chunk: usize,
) -> Result<(), CheckError> {
    for (object, names) in map {
        let names: Vec<String> = names.into_iter().filter(|n| literal_ok(n)).collect();
        for part in names.chunks(chunk) {
            let text = format!(
                "{CONFLICT_HEAD} E071~PGMID = '{pgmid}' AND E071~OBJECT = '{object}' AND E071~OBJ_NAME IN ({})",
                in_list(part)
            );
            rows(t, p, inc, scan, &text, false)?;
        }
    }
    Ok(())
}

/// The module name to function group map `TFDIR` gives for the own whole function groups.
pub(crate) fn group_modules(
    transport: &mut dyn SadtTransport,
    whole_fugr: &BTreeSet<String>,
    policies: &Policies,
    incomplete: &mut Vec<String>,
) -> Result<BTreeMap<String, String>, CheckError> {
    let mut modules = BTreeMap::new();
    let programs: Vec<String> = whole_fugr.iter().map(|g| sapl_program(g)).collect();
    for chunk in programs.chunks(OWNER_CHUNK) {
        let text = format!(
            "SELECT FUNCNAME, PNAME FROM TFDIR WHERE PNAME IN ({})",
            in_list(chunk)
        );
        let data = statement(transport, "TFDIR", &text, policies, incomplete)?;
        let (funcs, pnames) = (values(&data, "FUNCNAME")?, values(&data, "PNAME")?);
        for (func, pname) in funcs.iter().zip(&pnames) {
            if let Some(g) = sapl_group(pname)
                && whole_fugr.contains(&g)
                && literal_ok(func)
            {
                modules.insert(func.clone(), g);
            }
        }
    }
    Ok(modules)
}

/// Finds the objects of the request that other open requests and tasks also hold.
pub fn object_conflicts(
    transport: &mut dyn SadtTransport,
    request: &Request,
    owners: &Owners,
    policies: &Policies,
) -> Result<Conflicts, CheckError> {
    let mut inc = owners.incomplete.clone();
    let whole: BTreeSet<Owner> = owners.whole.iter().cloned().collect();
    let mut all_owners = whole.clone();
    let mut parts = BTreeMap::new();
    for part in &owners.parts {
        all_owners.insert(part.owner.clone());
        parts.insert((part.object.clone(), part.name.clone()), part.owner.clone());
    }
    let whole_fugr: BTreeSet<String> = whole
        .iter()
        .filter(|o| o.object == "FUGR")
        .map(|o| o.name.clone())
        .collect();
    let mut groups: BTreeSet<String> = owners.groups.iter().cloned().collect();
    groups.extend(whole_fugr.iter().cloned());

    let modules = group_modules(transport, &whole_fugr, policies, &mut inc)?;

    let mut scan = Scan {
        own: &request.own,
        whole: &whole,
        owners: &all_owners,
        parts: &parts,
        groups: &groups,
        modules: &modules,
        lines: BTreeSet::new(),
        not_checked: owners.not_checked.iter().cloned().collect(),
    };
    let mut owner_names = Names::new();
    for owner in &all_owners {
        owner_names
            .entry(owner.object.clone())
            .or_default()
            .insert(owner.name.clone());
    }
    named(
        transport,
        policies,
        &mut inc,
        &mut scan,
        "R3TR",
        owner_names,
        OWNER_CHUNK,
    )?;

    let mut part_names = Names::new();
    for (object, name) in parts.keys() {
        part_names
            .entry(object.clone())
            .or_default()
            .insert(name.clone());
    }
    for func in modules.keys() {
        part_names
            .entry("FUNC".to_owned())
            .or_default()
            .insert(func.clone());
    }
    named(
        transport, policies, &mut inc, &mut scan, "LIMU", part_names, PART_CHUNK,
    )?;

    let patterns: Vec<String> = whole.iter().flat_map(owner_patterns).collect();
    for chunk in patterns.chunks(PATTERN_CHUNK) {
        let terms: Vec<_> = chunk
            .iter()
            .map(|p| format!("E071~OBJ_NAME LIKE '{p}'"))
            .collect();
        let text = format!(
            "{CONFLICT_HEAD} E071~PGMID = 'LIMU' AND ( {} )",
            terms.join(" OR ")
        );
        rows(transport, policies, &mut inc, &mut scan, &text, true)?;
    }

    Ok(Conflicts {
        lines: scan.lines.into_iter().collect(),
        not_checked: scan.not_checked.into_iter().collect(),
        incomplete: inc,
    })
}
