//! Rows a runner write must leave unchanged: `DOKHL`, `DOKTL`, `T100U` and `T100` read before and
//! after, and the lines that name each difference.

use crate::operation::export::LanguageOpener;
use crate::operation::msag::{cells, is_three_digits, t100u_select};
use crate::operation::msag_lookup::{CHUNK_NUMBERS, SESSION_STATEMENTS, run_select};
use crate::operation::read_table::TableData;
use crate::operation::where_used::{Kind as WhereUsedKind, check_plain_name};
use crate::policy::Policies;
use crate::transport::SadtTransport;
use std::collections::{BTreeMap, BTreeSet};

pub type Row = BTreeMap<String, String>;
type Headers = BTreeMap<String, BTreeSet<Row>>;
type Lines = BTreeMap<String, BTreeMap<String, u64>>;
type Texts = BTreeMap<String, BTreeMap<String, String>>;

/// The rows read for one class.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Evidence {
    /// `DOKHL` rows per number.
    pub headers: Headers,
    /// `DOKTL` count per number and language.
    pub lines: Lines,
    /// `T100U` `SELFDEF` per number; a blank flag is present with `""`.
    pub flags: BTreeMap<String, String>,
    /// `T100` text per number and language.
    pub translations: Texts,
}

const DOKHL: &str = "SELECT * FROM DOKHL WHERE ID = 'NA' AND TYP = 'E' AND OBJECT IN";
const DOKTL: &str = "SELECT OBJECT, LANGU, COUNT( * ) AS CNT FROM DOKTL WHERE ID = 'NA' AND TYP = 'E' AND OBJECT IN";
const T100: &str = "SELECT MSGNR, SPRSL, TEXT FROM T100 WHERE ARBGB =";

struct Sessions<'a, 'b> {
    open: &'a mut LanguageOpener<'b>,
    language: String,
    current: Option<Box<dyn SadtTransport>>,
    statements: usize,
}

impl<'a, 'b> Sessions<'a, 'b> {
    fn close(&mut self) {
        if let Some(mut session) = self.current.take() {
            let _ = session.close();
        }
        self.statements = 0;
    }

    fn statement(
        &mut self,
        table: &str,
        text: &str,
        policies: &Policies,
    ) -> Result<TableData, String> {
        if self.current.is_some() && self.statements >= SESSION_STATEMENTS {
            self.close();
        }
        if self.current.is_none() {
            let reason = |error| {
                format!(
                    "cannot open a session in language {}: {error}",
                    self.language
                )
            };
            let opened = (self.open)(&self.language).map_err(reason)?;
            self.current = Some(opened);
            self.statements = 0;
        }
        self.statements += 1;
        let session = self.current.as_deref_mut().expect("a session is open");
        run_select(session, table, text, policies)
    }
}

impl Drop for Sessions<'_, '_> {
    fn drop(&mut self) {
        self.close();
    }
}

fn numbers_literal(numbers: &[String], prefix: &str) -> String {
    numbers
        .iter()
        .map(|number| format!("'{prefix}{number}'"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn column(data: &TableData, table: &str, name: &str) -> Result<Vec<String>, String> {
    cells(data, name).ok_or_else(|| format!("{table}: the reply has no {name} column"))
}

fn check_inputs(
    class: &str,
    master_key: &str,
    numbers: &BTreeSet<String>,
) -> Result<String, String> {
    let class = class.to_ascii_uppercase();
    check_plain_name(WhereUsedKind::Msag, &class)?;
    let key = master_key.len() == 1
        && master_key
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
    if !key {
        return Err(format!(
            "master language key {master_key:?} is not one SAP language key"
        ));
    }
    if let Some(number) = numbers.iter().find(|number| !is_three_digits(number)) {
        return Err(format!("message number {number:?} is not 3 digits"));
    }
    Ok(class)
}

fn subject<'a>(object: &'a str, class: &str, numbers: &BTreeSet<String>) -> Option<&'a str> {
    let number = object.strip_prefix(class)?;
    numbers.contains(number).then_some(number)
}

fn row(data: &TableData, index: usize) -> Row {
    data.columns
        .iter()
        .enumerate()
        .map(|(position, name)| {
            let value = data
                .rows
                .get(index)
                .and_then(|row| row.get(position))
                .map(|value| value.trim().to_owned())
                .unwrap_or_default();
            (name.clone(), value)
        })
        .collect()
}

/// Reads `DOKHL`, `DOKTL`, `T100U` and `T100` for the numbers of `class` in sessions opened through
/// `open` in `master_key`. Every 12 statements the current session closes and the next opens.
pub fn read(
    open: &mut LanguageOpener<'_>,
    class: &str,
    master_key: &str,
    numbers: &BTreeSet<String>,
    policies: &Policies,
) -> Result<Evidence, String> {
    let class = check_inputs(class, master_key, numbers)?;
    let mut evidence = Evidence::default();
    if numbers.is_empty() {
        return Ok(evidence);
    }
    let listed: Vec<String> = numbers.iter().cloned().collect();
    let mut sessions = Sessions {
        open,
        language: master_key.to_owned(),
        current: None,
        statements: 0,
    };
    for chunk in listed.chunks(CHUNK_NUMBERS) {
        let text = format!("{DOKHL} ({})", numbers_literal(chunk, &class));
        let data = sessions.statement("DOKHL", &text, policies)?;
        for (index, object) in column(&data, "DOKHL", "OBJECT")?.into_iter().enumerate() {
            let Some(number) = subject(&object, &class, numbers) else {
                continue;
            };
            evidence
                .headers
                .entry(number.to_owned())
                .or_default()
                .insert(row(&data, index));
        }
        let text = format!(
            "{DOKTL} ({}) GROUP BY OBJECT, LANGU",
            numbers_literal(chunk, &class)
        );
        let data = sessions.statement("DOKTL", &text, policies)?;
        let objects = column(&data, "DOKTL", "OBJECT")?;
        let languages = column(&data, "DOKTL", "LANGU")?;
        let counts = column(&data, "DOKTL", "CNT")?;
        for ((object, language), count) in objects.into_iter().zip(languages).zip(counts) {
            let Some(number) = subject(&object, &class, numbers) else {
                continue;
            };
            let count = count.parse::<u64>().map_err(|_| {
                format!("DOKTL: the reply has a count {count:?} that is not a number")
            })?;
            evidence
                .lines
                .entry(number.to_owned())
                .or_default()
                .insert(language, count);
        }
        let text = format!(
            "{T100} '{class}' AND SPRSL <> '{master_key}' AND MSGNR IN ({})",
            numbers_literal(chunk, "")
        );
        let data = sessions.statement("T100", &text, policies)?;
        let msgnr = column(&data, "T100", "MSGNR")?;
        let sprsl = column(&data, "T100", "SPRSL")?;
        let texts = column(&data, "T100", "TEXT")?;
        for ((number, language), text) in msgnr.into_iter().zip(sprsl).zip(texts) {
            if numbers.contains(&number) {
                evidence
                    .translations
                    .entry(number)
                    .or_default()
                    .insert(language, text);
            }
        }
    }
    let data = sessions.statement("T100U", &t100u_select(&class), policies)?;
    let msgnr = column(&data, "T100U", "MSGNR")?;
    for (number, flag) in msgnr.into_iter().zip(column(&data, "T100U", "SELFDEF")?) {
        if numbers.contains(&number) {
            evidence.flags.insert(number, flag);
        }
    }
    sessions.close();
    Ok(evidence)
}

fn option_text<T>(value: Option<&T>, render: fn(&T) -> String) -> String {
    value.map_or_else(|| "none".to_owned(), render)
}

fn header_text(rows: &BTreeSet<Row>) -> String {
    rows.iter()
        .map(|row| {
            row.iter()
                .map(|(name, value)| format!("{name}={value}"))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .collect::<Vec<_>>()
        .join(" | ")
}

fn counts_text(counts: &BTreeMap<String, u64>) -> String {
    counts
        .iter()
        .map(|(language, count)| format!("{language}={count}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn translations_text(texts: &BTreeMap<String, String>) -> String {
    texts
        .iter()
        .map(|(language, text)| format!("{language} {text:?}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn flag_text(flag: Option<&String>) -> String {
    flag.map_or_else(|| "none".to_owned(), |value| format!("{value:?}"))
}

/// The differences between two reads, one line per changed number and kind, sorted by number.
pub fn compare(before: &Evidence, after: &Evidence) -> Vec<String> {
    let numbers: BTreeSet<&str> = before
        .headers
        .keys()
        .map(String::as_str)
        .chain(after.headers.keys().map(String::as_str))
        .chain(before.lines.keys().map(String::as_str))
        .chain(after.lines.keys().map(String::as_str))
        .chain(before.flags.keys().map(String::as_str))
        .chain(after.flags.keys().map(String::as_str))
        .chain(before.translations.keys().map(String::as_str))
        .chain(after.translations.keys().map(String::as_str))
        .collect();
    let mut lines = Vec::new();
    for number in numbers {
        let old = before.headers.get(number).filter(|rows| !rows.is_empty());
        let new = after.headers.get(number).filter(|rows| !rows.is_empty());
        if old != new {
            let text = format!(
                "doc header {number}: {} -> {}",
                option_text(old, header_text),
                option_text(new, header_text)
            );
            lines.push(text);
        }
        let old = before.lines.get(number).filter(|counts| !counts.is_empty());
        let new = after.lines.get(number).filter(|counts| !counts.is_empty());
        if old != new {
            let text = format!(
                "doc lines {number}: {} -> {}",
                option_text(old, counts_text),
                option_text(new, counts_text)
            );
            lines.push(text);
        }
        let (old, new) = (before.flags.get(number), after.flags.get(number));
        let changed = match (old, new) {
            (None, None) => false,
            (None, Some(flag)) => !flag.trim().is_empty(),
            (Some(old), Some(new)) => old != new,
            (Some(_), None) => true,
        };
        if changed {
            let text = format!(
                "flag row {number}: {} -> {}",
                flag_text(old),
                flag_text(new)
            );
            lines.push(text);
        }
        let old = before
            .translations
            .get(number)
            .filter(|texts| !texts.is_empty());
        let new = after
            .translations
            .get(number)
            .filter(|texts| !texts.is_empty());
        if old != new {
            let text = format!(
                "translation {number}: {} -> {}",
                option_text(old, translations_text),
                option_text(new, translations_text)
            );
            lines.push(text);
        }
    }
    lines
}
