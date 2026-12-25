//! Key conflicts of a transport request: its `E071K` keys against other open requests and tasks.
//!
//! A `R3TR TABU` entry without keys matches every key of the table, and an `E071K_STR` long key is
//! reported as not checked.

use crate::operation::aunit::TRDIR_CHUNK;
use crate::operation::read_table::CLI_MAX_ROWS;
use crate::operation::sql;
use crate::operation::transport_check::{CheckError, Request};
use crate::policy::Policies;
use crate::transport::SadtTransport;
use std::collections::{BTreeMap, BTreeSet};

const KEY_WIDTH: usize = 120;
const MAX_LINES: usize = 200;
const OWN_KEY: &str =
    "SELECT TRKORR, OBJECT, OBJNAME, MASTERTYPE, MASTERNAME, TABKEY FROM E071K WHERE TRKORR IN (";
const OWN_TABU: &str =
    "SELECT TRKORR, OBJ_NAME FROM E071 WHERE PGMID = 'R3TR' AND OBJECT = 'TABU' AND TRKORR IN (";
const OWN_LONG: &str =
    "SELECT TRKORR, OBJECT, OBJNAME, MASTERTYPE, MASTERNAME FROM E071K_STR WHERE TRKORR IN (";
const OTHER_KEY: &str = "SELECT E071K~TRKORR, E071K~OBJNAME, E071K~TABKEY, E070~AS4USER, E070~TRSTATUS, E070~STRKORR FROM E071K INNER JOIN E070 ON E071K~TRKORR = E070~TRKORR WHERE E070~TRSTATUS IN ( 'D', 'L' ) AND E071K~OBJNAME IN (";
const OTHER_TABU: &str = "SELECT E071~TRKORR, E071~OBJ_NAME, E070~AS4USER, E070~TRSTATUS, E070~STRKORR FROM E071 INNER JOIN E070 ON E071~TRKORR = E070~TRKORR WHERE E070~TRSTATUS IN ( 'D', 'L' ) AND E071~PGMID = 'R3TR' AND E071~OBJECT = 'TABU' AND E071~OBJ_NAME IN (";
const OTHER_LONG: &str = "SELECT E071K_STR~TRKORR, E071K_STR~OBJNAME, E070~AS4USER, E070~TRSTATUS, E070~STRKORR FROM E071K_STR INNER JOIN E070 ON E071K_STR~TRKORR = E070~TRKORR WHERE E070~TRSTATUS IN ( 'D', 'L' ) AND E071K_STR~OBJNAME IN (";
const OWN_COLUMNS: [&str; 6] = [
    "TRKORR",
    "OBJECT",
    "OBJNAME",
    "MASTERTYPE",
    "MASTERNAME",
    "TABKEY",
];
const OTHER_COLUMNS: [&str; 6] = [
    "TRKORR", "OBJNAME", "TABKEY", "AS4USER", "TRSTATUS", "STRKORR",
];

/// Key conflicts with other open requests or tasks, and what the check could not cover.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KeyConflicts {
    /// Sorted `CONFLICT-KEY` lines, at most [`MAX_LINES`], then the warning line.
    pub lines: Vec<String>,
    /// Exact number of keys in conflict, printed or not.
    pub count: usize,
    /// Sorted `NOT-CHECKED KEY` lines.
    pub not_checked: Vec<String>,
    /// `(MASTERTYPE, MASTERNAME)` pairs of the covered own entries.
    pub covered: BTreeSet<(String, String)>,
    /// Statements whose reply reached the row limit.
    pub incomplete: Vec<String>,
}

/// Another open request's or task's key on a table.
struct OtherKey {
    key: String,
    padded: String,
    holder: String,
    request: String,
    owner: String,
    status: String,
}

/// Runs `head` over every chunk of `values`; trims all cells except `TABKEY`.
fn read(
    t: &mut dyn SadtTransport,
    p: &Policies,
    inc: &mut Vec<String>,
    table: &str,
    head: &str,
    columns: &[&str],
    values: &[String],
) -> Result<Vec<Vec<String>>, CheckError> {
    let mut out = Vec::new();
    for chunk in values.chunks(TRDIR_CHUNK) {
        let list = format!("'{}'", chunk.join("', '"));
        let q = sql::Query::new(&format!("{head} {list} )"), CLI_MAX_ROWS, CLI_MAX_ROWS, p)
            .map_err(CheckError::Stop)?;
        let data = sql::run(t, q, p).map_err(CheckError::Read)?;
        if data.rows.len() >= CLI_MAX_ROWS as usize {
            let detail = chunk.join(", ");
            inc.push(format!(
                "{table}: the reply reached the {CLI_MAX_ROWS} row limit ({detail})"
            ));
        }
        let indexes = columns
            .iter()
            .map(|name| {
                data.column(name)
                    .ok_or_else(|| CheckError::Unusable(format!("the reply has no {name} column")))
            })
            .collect::<Result<Vec<_>, _>>()?;
        for row in &data.rows {
            out.push(
                columns
                    .iter()
                    .zip(&indexes)
                    .map(|(name, &at)| {
                        if *name == "TABKEY" {
                            row[at].clone()
                        } else {
                            row[at].trim().to_owned()
                        }
                    })
                    .collect(),
            );
        }
    }
    Ok(out)
}

fn printed(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

fn sendable(table: &str) -> bool {
    !table.contains('\'') && !table.chars().any(char::is_control)
}

fn padded(key: &str) -> String {
    let pad = KEY_WIDTH.saturating_sub(key.chars().count());
    format!("{key}{}", " ".repeat(pad))
}

/// Both keys are already padded to [`KEY_WIDTH`] blanks; a generic key ends in `*` and its prefix
/// (blanks before the star included) starts the other.
fn overlaps(a: &str, b: &str) -> bool {
    let (pa, pb) = (
        a.trim_end().strip_suffix('*'),
        b.trim_end().strip_suffix('*'),
    );
    match (pa, pb) {
        (Some(pa), Some(pb)) => pa.starts_with(pb) || pb.starts_with(pa),
        (Some(pa), None) => b.starts_with(pa),
        (None, Some(pb)) => a.starts_with(pb),
        (None, None) => a == b,
    }
}

fn is_own(own: &[String], number: &str) -> bool {
    own.iter().any(|o| o.eq_ignore_ascii_case(number))
}

fn number<'a>(strkorr: &'a str, holder: &'a str) -> &'a str {
    if strkorr.is_empty() { holder } else { strkorr }
}

fn conflict_line(
    ours: &str,
    ours_padded: &str,
    object: &str,
    table: &str,
    theirs: &OtherKey,
) -> String {
    let head = format!(
        "CONFLICT-KEY {} {} key={} in={} request={} owner={} status={}",
        printed(object),
        printed(table),
        printed(ours.trim_end_matches(' ')),
        printed(&theirs.holder),
        printed(&theirs.request),
        printed(&theirs.owner),
        printed(&theirs.status),
    );
    if ours_padded == theirs.padded {
        return head;
    }
    format!(
        "{head} other_key={}",
        printed(theirs.key.trim_end_matches(' '))
    )
}

fn note(object: &str, table: &str, request: &str, reason: &str) -> String {
    let (object, table, request) = (printed(object), printed(table), printed(request));
    format!("NOT-CHECKED KEY {object} {table} request={request} reason={reason}")
}

/// Finds the table keys of `request` that another open request or task also holds.
pub fn key_conflicts(
    t: &mut dyn SadtTransport,
    request: &Request,
    p: &Policies,
) -> Result<KeyConflicts, CheckError> {
    let own = &request.own;
    let mut inc = Vec::new();
    let keys = read(t, p, &mut inc, "E071K", OWN_KEY, &OWN_COLUMNS, own)?;
    let tabu = read(
        t,
        p,
        &mut inc,
        "E071",
        OWN_TABU,
        &["TRKORR", "OBJ_NAME"],
        own,
    )?;
    let long = read(
        t,
        p,
        &mut inc,
        "E071K_STR",
        OWN_LONG,
        &["TRKORR", "OBJECT", "OBJNAME", "MASTERTYPE", "MASTERNAME"],
        own,
    )?;
    let mut own_keys: BTreeMap<String, BTreeSet<(String, String)>> = BTreeMap::new();
    let mut tables: BTreeSet<String> = BTreeSet::new();
    let mut unchecked: BTreeSet<String> = BTreeSet::new();
    let mut marks: BTreeSet<(String, String)> = BTreeSet::new();
    let mut long_tables: BTreeSet<String> = BTreeSet::new();
    let mut excluded: BTreeSet<(String, String)> = BTreeSet::new();
    let mut candidates: BTreeSet<(String, String)> = BTreeSet::new();
    for row in &long {
        let (trkorr, object, table) = (&row[0], &row[1], &row[2]);
        marks.insert((trkorr.to_ascii_uppercase(), table.clone()));
        long_tables.insert(table.clone());
        excluded.insert((row[3].clone(), row[4].clone()));
        unchecked.insert(note(object, table, trkorr, "long-key"));
    }
    for row in &keys {
        let (trkorr, object, table) = (&row[0], &row[1], &row[2]);
        let pair = (row[3].clone(), row[4].clone());
        if !sendable(table) || !sendable(&row[4]) || long_tables.contains(table) {
            excluded.insert(pair.clone());
        }
        if !sendable(table) {
            unchecked.insert(note(object, table, trkorr, "table-name"));
            continue;
        }
        tables.insert(table.clone());
        marks.insert((trkorr.to_ascii_uppercase(), table.clone()));
        own_keys
            .entry(table.clone())
            .or_default()
            .insert((object.clone(), row[5].clone()));
        candidates.insert(pair);
    }
    for row in &tabu {
        let (trkorr, table) = (&row[0], &row[1]);
        let pair = ("TABU".to_owned(), table.clone());
        if !sendable(table) {
            excluded.insert(pair);
            unchecked.insert(note("TABU", table, trkorr, "table-name"));
            continue;
        }
        tables.insert(table.clone());
        if marks.contains(&(trkorr.to_ascii_uppercase(), table.clone())) {
            continue;
        }
        own_keys
            .entry(table.clone())
            .or_default()
            .insert(("TABU".to_owned(), "*".to_owned()));
        if long_tables.contains(table) {
            excluded.insert(pair);
        } else {
            candidates.insert(pair);
        }
    }
    let covered: BTreeSet<(String, String)> = candidates.difference(&excluded).cloned().collect();
    if tables.is_empty() {
        return Ok(KeyConflicts {
            lines: Vec::new(),
            count: 0,
            not_checked: unchecked.into_iter().collect(),
            covered,
            incomplete: inc,
        });
    }
    let tables: Vec<String> = tables.into_iter().collect();
    let keys = read(t, p, &mut inc, "E071K", OTHER_KEY, &OTHER_COLUMNS, &tables)?;
    let tabu = read(
        t,
        p,
        &mut inc,
        "E071",
        OTHER_TABU,
        &["TRKORR", "OBJ_NAME", "AS4USER", "TRSTATUS", "STRKORR"],
        &tables,
    )?;
    let long = read(
        t,
        p,
        &mut inc,
        "E071K_STR",
        OTHER_LONG,
        &["TRKORR", "OBJNAME", "AS4USER", "TRSTATUS", "STRKORR"],
        &tables,
    )?;
    let mut other_keys: BTreeMap<String, Vec<OtherKey>> = BTreeMap::new();
    let mut presence: BTreeSet<(String, String)> = BTreeSet::new();
    for row in &keys {
        let holder = &row[0];
        let table = &row[1];
        presence.insert((holder.to_ascii_uppercase(), table.clone()));
        if is_own(own, holder) {
            continue;
        }
        let key = row[2].clone();
        let padded = padded(&key);
        let e = OtherKey {
            key,
            padded,
            holder: holder.clone(),
            request: number(&row[5], holder).to_owned(),
            owner: row[3].clone(),
            status: row[4].clone(),
        };
        other_keys.entry(table.clone()).or_default().push(e);
    }
    for row in &long {
        let (holder, table) = (&row[0], &row[1]);
        presence.insert((holder.to_ascii_uppercase(), table.clone()));
        if !is_own(own, holder) {
            unchecked.insert(note("TABU", table, number(&row[4], holder), "long-key"));
        }
    }
    for row in &tabu {
        let (holder, table) = (&row[0], &row[1]);
        if is_own(own, holder) || presence.contains(&(holder.to_ascii_uppercase(), table.clone())) {
            continue;
        }
        let e = OtherKey {
            key: "*".to_owned(),
            padded: padded("*"),
            holder: holder.clone(),
            request: number(&row[4], holder).to_owned(),
            owner: row[2].clone(),
            status: row[3].clone(),
        };
        other_keys.entry(table.clone()).or_default().push(e);
    }
    let mut conflicts: BTreeSet<String> = BTreeSet::new();
    for (table, ours) in &own_keys {
        let Some(theirs) = other_keys.get(table) else {
            continue;
        };
        let ours: Vec<(&str, &str, String)> = ours
            .iter()
            .map(|(object, key)| (object.as_str(), key.as_str(), padded(key)))
            .collect();
        for their in theirs {
            for (object, our_key, our_padded) in &ours {
                if overlaps(our_padded, &their.padded) {
                    conflicts.insert(conflict_line(our_key, our_padded, object, table, their));
                }
            }
        }
    }
    let count = conflicts.len();
    let mut lines: Vec<String> = conflicts.into_iter().collect();
    if lines.len() > MAX_LINES {
        let more = lines.len() - MAX_LINES;
        lines.truncate(MAX_LINES);
        lines.push(format!("W: {more} more key conflicts not printed"));
    }
    Ok(KeyConflicts {
        lines,
        count,
        not_checked: unchecked.into_iter().collect(),
        covered,
        incomplete: inc,
    })
}
