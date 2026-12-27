//! The SELECTs behind deploy simulate: what a message class deploy would lose, sorted into
//! cases (a) to (g).

use crate::operation::dictionary::PreviewError;
use crate::operation::msag::{cells, dokil_select, t100u_select};
use crate::operation::msag_plan::Plan;
use crate::operation::read_table::{CLI_MAX_ROWS, TableData};
use crate::operation::sql;
use crate::policy::Policies;
use crate::transport::SadtTransport;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) const CHUNK_NUMBERS: usize = 100;

fn numbers(plan: &Plan) -> BTreeSet<String> {
    plan.added
        .iter()
        .map(|(number, _)| number.clone())
        .chain(plan.changed.iter().map(|(number, ..)| number.clone()))
        .chain(plan.deleted.iter().map(|(number, _)| number.clone()))
        .collect()
}

/// The most SELECT statements one SAP session takes of the message class simulate: the 13th has
/// no temporary subroutine pool left (D-1103, D-1104).
pub const SESSION_STATEMENTS: usize = 12;

/// The SELECT statements `lookup` sends for this plan: one `T100` and one `DOKIL` statement per
/// chunk of numbers, one `T100U` statement when a message changes, and one unfiltered `DOKIL`
/// statement per chunk of deleted numbers; none without a message change.
pub fn statement_count(plan: &Plan) -> usize {
    let all = numbers(plan);
    if all.is_empty() {
        return 0;
    }
    let deleted: BTreeSet<&str> = plan
        .deleted
        .iter()
        .map(|(number, _)| number.as_str())
        .collect();
    let chunks = all.len().div_ceil(CHUNK_NUMBERS);
    let deleted_chunks = deleted.len().div_ceil(CHUNK_NUMBERS);
    let t100u = usize::from(!plan.changed.is_empty());
    2 * chunks + t100u + deleted_chunks
}

/// The other language keys T100 holds per number, and one set of numbers per case.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Findings {
    /// Each added, changed and deleted number with the other language keys T100 has for it.
    pub languages: BTreeMap<String, BTreeSet<String>>,
    /// Case (a): changed, live selfexplainatory true, a long text in any language.
    pub runner_flag_true: BTreeSet<String>,
    /// Case (b): changed, a long text, none in E.
    pub runner_long_text_without_english: BTreeSet<String>,
    /// Case (c): deleted, a long text.
    pub deleted_long_text: BTreeSet<String>,
    /// Case (d): changed, SELFDEF 1 or 2 in T100U or the filtered DOKIL rows.
    pub runner_selfdef: BTreeSet<String>,
    /// Case (e): added, a long text.
    pub added_long_text: BTreeSet<String>,
    /// Case (f): deleted, an unfiltered DOKIL row whose ID is not NA.
    pub deleted_other_id: BTreeSet<String>,
    /// Case (g): changed, no T100U row.
    pub changed_without_t100u: BTreeSet<String>,
    /// Each added, changed and deleted number with the `DOKIL` long-text header rows
    /// `(LANGU, DOKSTATE)` read for it, including `N` rows.
    pub long_text_rows: BTreeMap<String, BTreeSet<(String, String)>>,
}

fn t100_statement(name: &str, master_key: &str, numbers: &[String]) -> String {
    let listed: Vec<String> = numbers.iter().map(|number| format!("'{number}'")).collect();
    format!(
        "SELECT msgnr, sprsl FROM t100 WHERE arbgb = '{name}' AND sprsl <> '{master_key}' AND msgnr IN ({})",
        listed.join(", ")
    )
}

fn reason(error: PreviewError) -> String {
    match error {
        PreviewError::Refused(message) | PreviewError::Rejected(message) => message,
        PreviewError::Failed { message, .. } => message,
    }
}

pub(crate) fn run_select(
    transport: &mut dyn SadtTransport,
    table: &str,
    text: &str,
    policies: &Policies,
) -> Result<TableData, String> {
    let query = sql::Query::new(text, CLI_MAX_ROWS, CLI_MAX_ROWS, policies)
        .map_err(|reason| format!("{table}: {reason}"))?;
    let data = sql::run(transport, query, policies)
        .map_err(|error| format!("{table}: {}", reason(error)))?;
    if data.rows.len() >= CLI_MAX_ROWS as usize {
        return Err(format!(
            "{table}: the reply reached the {CLI_MAX_ROWS} row limit"
        ));
    }
    Ok(data)
}

fn column(data: &TableData, table: &str, name: &str) -> Result<Vec<String>, String> {
    cells(data, name).ok_or_else(|| format!("{table}: the reply has no {name} column"))
}

/// Runs the SELECTs of one plan on `transport` and sorts the numbers into the cases. `name` is
/// the asked upper-case class name and `master_key` the file's master language key. Any refused,
/// failed or incomplete statement returns an error naming its table, and no later statement runs.
pub fn lookup(
    transport: &mut dyn SadtTransport,
    name: &str,
    master_key: &str,
    plan: &Plan,
    policies: &Policies,
) -> Result<Findings, String> {
    let all = numbers(plan);

    let mut findings = Findings::default();
    if all.is_empty() {
        return Ok(findings);
    }
    for number in &all {
        findings.languages.insert(number.clone(), BTreeSet::new());
        findings
            .long_text_rows
            .insert(number.clone(), BTreeSet::new());
    }
    let numbers: Vec<String> = all.iter().cloned().collect();

    for chunk in numbers.chunks(CHUNK_NUMBERS) {
        let text = t100_statement(name, master_key, chunk);
        let data = run_select(transport, "T100", &text, policies)?;
        let msgnr = column(&data, "T100", "MSGNR")?;
        let sprsl = column(&data, "T100", "SPRSL")?;
        for (number, language) in msgnr.into_iter().zip(sprsl) {
            if let Some(entry) = findings.languages.get_mut(&number) {
                entry.insert(language);
            }
        }
    }

    let mut t100u_rows = BTreeSet::new();
    let mut t100u_flags = BTreeSet::new();
    if !plan.changed.is_empty() {
        let data = run_select(transport, "T100U", &t100u_select(name), policies)?;
        let msgnr = column(&data, "T100U", "MSGNR")?;
        let selfdef = column(&data, "T100U", "SELFDEF")?;
        for (number, flag) in msgnr.into_iter().zip(selfdef) {
            t100u_rows.insert(number.clone());
            if matches!(flag.as_str(), "1" | "2") {
                t100u_flags.insert(number);
            }
        }
    }

    let mut long_text = BTreeSet::new();
    let mut english_long_text = BTreeSet::new();
    let mut dokil_flags = BTreeSet::new();
    for chunk in numbers.chunks(CHUNK_NUMBERS) {
        let text = dokil_select(name, chunk, false);
        let data = run_select(transport, "DOKIL", &text, policies)?;
        let objects = column(&data, "DOKIL", "OBJECT")?;
        let languages = column(&data, "DOKIL", "LANGU")?;
        let states = column(&data, "DOKIL", "DOKSTATE")?;
        let flags = column(&data, "DOKIL", "SELFDEF")?;
        for (((object, language), state), flag) in
            objects.into_iter().zip(languages).zip(states).zip(flags)
        {
            let Some(number) = object.strip_prefix(name) else {
                continue;
            };
            if !all.contains(number) {
                continue;
            }
            if !state.eq_ignore_ascii_case("N") {
                long_text.insert(number.to_owned());
                if language.eq_ignore_ascii_case("E") {
                    english_long_text.insert(number.to_owned());
                }
            }
            if matches!(flag.as_str(), "1" | "2") {
                dokil_flags.insert(number.to_owned());
            }
            findings
                .long_text_rows
                .entry(number.to_owned())
                .or_default()
                .insert((language, state));
        }
    }

    let deleted: BTreeSet<String> = plan.deleted.iter().map(|(n, _)| n.clone()).collect();
    let deleted_numbers: Vec<String> = deleted.iter().cloned().collect();
    let mut other_ids = BTreeSet::new();
    for chunk in deleted_numbers.chunks(CHUNK_NUMBERS) {
        let text = dokil_select(name, chunk, true);
        let data = run_select(transport, "DOKIL", &text, policies)?;
        let objects = column(&data, "DOKIL", "OBJECT")?;
        let ids = column(&data, "DOKIL", "ID")?;
        column(&data, "DOKIL", "LANGU")?;
        column(&data, "DOKIL", "DOKSTATE")?;
        column(&data, "DOKIL", "SELFDEF")?;
        for (object, id) in objects.into_iter().zip(ids) {
            let Some(number) = object.strip_prefix(name) else {
                continue;
            };
            if deleted.contains(number) && !id.eq_ignore_ascii_case("NA") {
                other_ids.insert(number.to_owned());
            }
        }
    }

    for (number, _, _, flag) in &plan.changed {
        let long = long_text.contains(number);
        if flag == "true" && long {
            findings.runner_flag_true.insert(number.clone());
        }
        if long && !english_long_text.contains(number) {
            findings
                .runner_long_text_without_english
                .insert(number.clone());
        }
        if t100u_flags.contains(number) || dokil_flags.contains(number) {
            findings.runner_selfdef.insert(number.clone());
        }
        if !t100u_rows.contains(number) {
            findings.changed_without_t100u.insert(number.clone());
        }
    }
    for (number, _) in &plan.added {
        if long_text.contains(number) {
            findings.added_long_text.insert(number.clone());
        }
    }
    for (number, _) in &plan.deleted {
        if long_text.contains(number) {
            findings.deleted_long_text.insert(number.clone());
        }
        if other_ids.contains(number) {
            findings.deleted_other_id.insert(number.clone());
        }
    }
    Ok(findings)
}

/// Reads the filtered `DOKIL` rows of every number of `plan` in `name` and returns the
/// `(LANGU, DOKSTATE)` rows per number, including `N` rows. A refused, failed or incomplete
/// statement returns its reason; no later statement runs.
pub fn long_text_rows(
    transport: &mut dyn SadtTransport,
    name: &str,
    plan: &Plan,
    policies: &Policies,
) -> Result<BTreeMap<String, BTreeSet<(String, String)>>, String> {
    let all = numbers(plan);
    let mut rows: BTreeMap<String, BTreeSet<(String, String)>> = all
        .iter()
        .map(|number| (number.clone(), BTreeSet::new()))
        .collect();
    let numbers: Vec<String> = all.into_iter().collect();
    for chunk in numbers.chunks(CHUNK_NUMBERS) {
        let text = dokil_select(name, chunk, false);
        let data = run_select(transport, "DOKIL", &text, policies)?;
        let objects = column(&data, "DOKIL", "OBJECT")?;
        let languages = column(&data, "DOKIL", "LANGU")?;
        let states = column(&data, "DOKIL", "DOKSTATE")?;
        for ((object, language), state) in objects.into_iter().zip(languages).zip(states) {
            let Some(number) = object.strip_prefix(name) else {
                continue;
            };
            if let Some(entry) = rows.get_mut(number) {
                entry.insert((language, state));
            }
        }
    }
    Ok(rows)
}
