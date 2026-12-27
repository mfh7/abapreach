//! Evidence of a runner operation: facts read from a NEW session through the ADT data preview of
//! a fixed list of tables, and the repository preflight that runs before the runner class exists.
//!
//! Every preview here names a table of [`FIXED_TABLES`] chosen by this module, with values that
//! passed a strict alphabet check. Nothing a user types reaches a table name, and the `read-table`
//! deny list is not involved. A run counts as confirmed only when its own proof AND this evidence
//! agree.

use crate::backend::Failure;
use crate::domain::Status;
use crate::operation::delete_adt::Opener;
use crate::operation::payload::Kind;
use crate::operation::read_table::{ReadTableError, fetch};
use crate::operation::runner_template::OutType;
use crate::transport::{SadtTransport, TransportError};
use std::collections::{BTreeMap, BTreeSet};

/// The only tables a preview of this module reads, in the order of [`Table`].
pub const FIXED_TABLES: [&str; 12] = [
    "DD01L",
    "DD04L",
    "DD02L",
    "DD40L",
    "TADIR",
    "TSTC",
    "SEOCLASS",
    "T000",
    "TRNSPACE",
    "SEOSUBCODF",
    "REPOSRC",
    "TRDIR",
];
/// The most previews one operation sends, far below the 35 per connection of the RFC route.
pub const PREVIEWS_MAX: usize = 6;
/// Of those, the checks before the class exists send at most this many (the two of the preflight
/// and the type of the classrun `OUT` parameter); the evidence sends the rest.
pub const PREFLIGHT_PREVIEWS: usize = 3;

const NAME_MAX: usize = 30;

#[derive(Clone, Copy)]
enum Table {
    Dd01l,
    Dd04l,
    Dd02l,
    Dd40l,
    Tadir,
    Tstc,
    Seoclass,
    T000,
    Trnspace,
    Seosubcodf,
    Reposrc,
    Trdir,
}

impl Table {
    fn name(self) -> &'static str {
        FIXED_TABLES[self as usize]
    }
}

/// One row of a preview: column name to trimmed value.
pub type Row = BTreeMap<String, String>;

/// What one preview saw: no row, a row, or why it could not tell.
pub type Probe = Result<Option<Row>, String>;

/// An upper-case DDIC name of at most `max` characters, as a literal for a preview condition.
fn literal_within(value: &str, max: usize) -> Result<&str, String> {
    let valid = !value.is_empty()
        && value.len() <= max
        && value.bytes().all(|byte| {
            byte.is_ascii_uppercase() || byte.is_ascii_digit() || b"_/".contains(&byte)
        });

    if valid {
        Ok(value)
    } else {
        Err(format!(
            "{value:?} is not an object name for an evidence preview"
        ))
    }
}

/// An upper-case DDIC name of at most 30 characters, as a literal for a preview condition.
fn literal(value: &str) -> Result<&str, String> {
    literal_within(value, NAME_MAX)
}

fn read(
    transport: &mut dyn SadtTransport,
    table: Table,
    fields: &str,
    condition: &str,
) -> Result<Option<Row>, ReadTableError> {
    let body = format!("SELECT {fields} FROM {} WHERE {condition}", table.name());
    let data = fetch(transport, table.name(), &body, 1)?;

    Ok(data.rows.first().map(|row| {
        data.columns
            .iter()
            .cloned()
            .zip(row.iter().map(|value| value.trim().to_owned()))
            .collect()
    }))
}

fn describe(table: Table, error: &ReadTableError) -> String {
    match error {
        ReadTableError::Rejected(message) | ReadTableError::Failed { message, .. } => {
            format!("{}: {message}", table.name())
        }
    }
}

/// Whether `row` carries `expected` in the column `column`, ignoring case and blank space. A
/// column that is missing, blank or different answers `false`.
fn key_is(row: &Row, column: &str, expected: &str) -> bool {
    row.get(column)
        .is_some_and(|value| value.trim().eq_ignore_ascii_case(expected))
}

/// A preview of the object `expected`: the row it returns must name that object, or the answer is
/// not trusted.
fn probe(
    transport: &mut dyn SadtTransport,
    table: Table,
    fields: &str,
    condition: &str,
    key: &str,
    expected: &str,
) -> Probe {
    match read(transport, table, fields, condition) {
        Err(error) => Err(describe(table, &error)),
        Ok(None) => Ok(None),
        Ok(Some(row))
            if row
                .get(key)
                .is_some_and(|got| got.eq_ignore_ascii_case(expected)) =>
        {
            Ok(Some(row))
        }
        Ok(Some(_)) => Err(format!("{} returned a different object", table.name())),
    }
}

/// The definition table, its key column, and the fields to read for a kind. `TRAN` has no
/// active/inactive column, and its row carries the report.
fn definition_of(kind: Kind) -> (Table, &'static str, &'static str) {
    match kind {
        Kind::Dtel => (Table::Dd04l, "ROLLNAME", "ROLLNAME"),
        Kind::Doma => (Table::Dd01l, "DOMNAME", "DOMNAME"),
        Kind::Tabl => (Table::Dd02l, "TABNAME", "TABNAME"),
        Kind::Ttyp => (Table::Dd40l, "TYPENAME", "TYPENAME"),
        Kind::Tran => (Table::Tstc, "TCODE", "TCODE, PGMNA"),
        // A text pool has no definition table and is never read back; `read` of TEXT skips this.
        Kind::Text => unreachable!("TEXT has no definition table"),
    }
}

/// What the new session saw for one object and for the runner class.
#[derive(Clone, Debug)]
pub struct Evidence {
    pub definition: Probe,
    pub directory: Probe,
    pub runner: Probe,
    /// `W:` lines for the stderr.
    pub notes: Vec<String>,
}

impl Evidence {
    fn unreadable(reason: &str) -> Self {
        let probe = || Err(reason.to_owned());

        Self {
            definition: probe(),
            directory: probe(),
            runner: probe(),
            notes: Vec::new(),
        }
    }
}

/// Reads the facts of `name` (definition table, TADIR row) and of the runner class from a new
/// session, three previews, and closes that session again. Nothing is sent when a name fails the
/// alphabet check or the session cannot be opened.
pub fn read_evidence(open: &mut Opener<'_>, kind: Kind, name: &str, runner: &str) -> Evidence {
    let (name, runner) = match (literal(name), literal(runner)) {
        (Ok(name), Ok(runner)) => (name, runner),
        (Err(reason), _) | (_, Err(reason)) => return Evidence::unreadable(&reason),
    };
    let mut session = match open() {
        Ok(session) => session,
        Err(error) => {
            return Evidence::unreadable(&format!("cannot open a new session: {error}"));
        }
    };
    let (table, key, fields) = definition_of(kind);
    let active = if kind == Kind::Tran {
        ""
    } else {
        " AND AS4LOCAL = 'A'"
    };
    let definition = probe(
        &mut *session,
        table,
        fields,
        &format!("{key} = '{name}'{active}"),
        key,
        name,
    );
    let directory = probe(
        &mut *session,
        Table::Tadir,
        "OBJ_NAME, DEVCLASS, DELFLAG",
        &format!(
            "PGMID = 'R3TR' AND OBJECT = '{}' AND OBJ_NAME = '{name}'",
            kind.token()
        ),
        "OBJ_NAME",
        name,
    );
    let runner = probe(
        &mut *session,
        Table::Seoclass,
        "CLSNAME",
        &format!("CLSNAME = '{runner}'"),
        "CLSNAME",
        runner,
    );
    let mut notes = Vec::new();

    if let Err(error) = session.close() {
        notes.push(format!("W: session close failed: {error}"));
    }

    Evidence {
        definition,
        directory,
        runner,
        notes,
    }
}

/// Whether an inactive version of `name` exists (`AS4LOCAL = 'N'`), read from a new session that
/// is closed again. `TRAN` has no inactive version. One preview.
pub fn read_inactive(open: &mut Opener<'_>, kind: Kind, name: &str) -> Probe {
    let name = literal(name)?;

    if kind == Kind::Tran {
        return Ok(None);
    }

    let mut session = open().map_err(|error| format!("cannot open a new session: {error}"))?;
    let (table, key, _) = definition_of(kind);
    let found = probe(
        &mut *session,
        table,
        key,
        &format!("{key} = '{name}' AND AS4LOCAL = 'N'"),
        key,
        name,
    );

    // A failed close cannot change what the preview saw.
    let _ = session.close();

    found
}

/// The TADIR probe without a row that only records a deletion: a transportable object that was
/// deleted keeps its TADIR row with `DELFLAG = X` until the request is imported, and that object
/// is gone. A blank flag, or a row without the column, is a live entry.
pub fn without_deleted(directory: &Probe) -> Probe {
    match directory {
        Ok(Some(row)) if row.get("DELFLAG").is_some_and(|flag| flag == "X") => Ok(None),
        other => other.clone(),
    }
}

/// What a finished run should have left behind.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Expect<'a> {
    /// The object exists and is active; the package and the `TRAN` report are compared when given.
    Present {
        package: Option<&'a str>,
        report: Option<&'a str>,
    },
    /// The object is gone from the definition table and from TADIR (a row flagged `DELFLAG = X`
    /// does not count).
    Absent,
}

/// The verdict of the new session on one run.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Proof {
    Matches,
    /// A fact differs from the expectation; the text names it.
    Mismatch(String),
    /// A preview could not be read: nothing is proven.
    Unreadable(String),
}

fn describe_row(row: &Row) -> String {
    row.iter()
        .map(|(column, value)| format!("{column} {value}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Compares the evidence with the expectation. The runner class must be gone in both cases. A
/// definite difference outranks an unreadable preview.
pub fn judge(expect: &Expect<'_>, kind: Kind, evidence: &Evidence) -> Proof {
    let mut wrong = Vec::new();
    let mut unread = Vec::new();
    let present = matches!(expect, Expect::Present { .. });
    let (table, _, _) = definition_of(kind);
    let mut seen = |label: String, probe: &Probe, want: bool| match probe {
        Err(error) => {
            unread.push(format!("{label}: {error}"));

            None
        }
        Ok(None) => {
            if want {
                wrong.push(format!("{label} has no row"));
            }

            None
        }
        Ok(Some(row)) => {
            if !want {
                wrong.push(format!("{label} still has a row ({})", describe_row(row)));
            }

            Some(row.clone())
        }
    };
    let definition = seen(
        format!("definition {}", table.name()),
        &evidence.definition,
        present,
    );
    let directory = if present {
        seen("TADIR".to_owned(), &evidence.directory, true)
    } else {
        seen(
            "TADIR".to_owned(),
            &without_deleted(&evidence.directory),
            false,
        )
    };

    seen("SEOCLASS".to_owned(), &evidence.runner, false);

    if let Expect::Present { package, report } = expect {
        let differs = |want: &str, got: Option<&String>| {
            got.is_some_and(|got| !got.eq_ignore_ascii_case(want))
        };

        if let (Some(want), Some(row)) = (package, &directory)
            && differs(want, row.get("DEVCLASS"))
        {
            wrong.push(format!(
                "TADIR package {}, expected {want}",
                row["DEVCLASS"]
            ));
        }

        if let (Some(want), Some(row)) = (report, &definition)
            && differs(want, row.get("PGMNA"))
        {
            wrong.push(format!("TSTC PGMNA {}, expected {want}", row["PGMNA"]));
        }
    }

    if !wrong.is_empty() {
        Proof::Mismatch(wrong.join("; "))
    } else if !unread.is_empty() {
        Proof::Unreadable(unread.join("; "))
    } else {
        Proof::Matches
    }
}

/// The status rule: `Active` (the claim holds; a delete prints it as deleted) only when the run
/// reported success with an OK in-run proof AND the new session agrees; otherwise `Partial`.
pub fn confirm(run_reported_ok: bool, proof: &Proof) -> Status {
    if run_reported_ok && *proof == Proof::Matches {
        Status::Active
    } else {
        Status::Partial
    }
}

/// The ABAP interface a classrun handler implements; `doctor` reads it from the repository table
/// because the 7.40 discovery document is empty.
const CLASSRUN_INTERFACE: &str = "IF_OO_ADT_CLASSRUN";

/// Whether the classrun interface exists, from one preview of `SEOCLASS`. `Err` is the reason it
/// could not be read.
pub fn classrun_interface(transport: &mut dyn SadtTransport) -> Result<bool, String> {
    probe(
        transport,
        Table::Seoclass,
        "CLSNAME",
        &format!("CLSNAME = '{CLASSRUN_INTERFACE}'"),
        "CLSNAME",
        CLASSRUN_INTERFACE,
    )
    .map(|row| row.is_some())
}

/// Whether `TADIR` still holds a row for the runner class, from one preview. `Err` is the reason
/// it could not be read, starting with `TADIR`. The delete of a class can leave the row behind
/// when no source is left, so the class `GET` alone does not prove the cleanup.
pub fn runner_directory_row(
    transport: &mut dyn SadtTransport,
    runner: &str,
) -> Result<bool, String> {
    let runner = literal(runner)?;
    let condition = format!("OBJ_NAME IN ( '{runner}' )");

    match read(
        transport,
        Table::Tadir,
        "PGMID, OBJECT, OBJ_NAME",
        &condition,
    ) {
        Ok(None) => Ok(false),
        Ok(Some(row))
            if row
                .get("OBJ_NAME")
                .is_some_and(|got| got.eq_ignore_ascii_case(runner)) =>
        {
            Ok(true)
        }
        Ok(Some(_)) => Err("TADIR returned a different object".to_owned()),
        Err(ReadTableError::Rejected(message) | ReadTableError::Failed { message, .. }) => {
            Err(format!("TADIR {message}"))
        }
    }
}

/// The most rows of one class-pool include preview.
const INCLUDE_ROWS: u32 = 100;

/// An answer of `REPOSRC` that names no program: no include proof either way.
const NO_PROGRAM: &str = "REPOSRC answered without a program name";

/// What the class-pool include preview found.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Includes {
    /// Fewer rows than the limit came back: these are all the includes the repository holds.
    Found(Vec<String>),
    /// The preview returned the row limit: the names seen are kept, the list may miss some.
    Incomplete(Vec<String>),
}

impl Includes {
    /// The row limit of one include preview, as printed.
    pub const LIMIT: u32 = INCLUDE_ROWS;
}

/// The class pool of `runner`: its name right-padded with `=` to 30 characters, the prefix every
/// class-pool include of the class carries. `runner` passed [`literal`], so it fits.
fn pool_name(runner: &str) -> String {
    let mut pool = runner.to_owned();

    pool.extend(std::iter::repeat_n('=', NAME_MAX - pool.len()));

    pool
}

/// The directory entry of `name` under the object type `object` (`CLAS` or `PROG`), from one
/// `TADIR` preview. `None` is no row, `Some(true)` a row flagged `DELFLAG = X`, and `Some(false)`
/// any other row. Only `OBJ_NAME` in the reply is checked; a missing `DELFLAG` column is a live
/// row. `Err` is the reason it could not be read, starting with `TADIR`.
pub fn directory_entry(
    transport: &mut dyn SadtTransport,
    object: &str,
    name: &str,
) -> Result<Option<bool>, String> {
    let object = literal(object)?;
    // SAP names are upper-case; a caller that sends another case still names the same object.
    let upper = name.to_ascii_uppercase();
    // The name limit of the type: a program name may be 40 characters, a class name 30.
    let max = if object == "PROG" { 40 } else { NAME_MAX };
    let name = literal_within(&upper, max)?;
    let condition = format!("PGMID = 'R3TR' AND OBJECT = '{object}' AND OBJ_NAME = '{name}'");

    match read(
        transport,
        Table::Tadir,
        "PGMID, OBJECT, OBJ_NAME, DELFLAG",
        &condition,
    ) {
        Ok(None) => Ok(None),
        Ok(Some(row))
            if row
                .get("OBJ_NAME")
                .is_some_and(|got| got.eq_ignore_ascii_case(name)) =>
        {
            Ok(Some(key_is(&row, "DELFLAG", "X")))
        }
        Ok(Some(_)) => Err("TADIR returned a different object".to_owned()),
        Err(ReadTableError::Rejected(message) | ReadTableError::Failed { message, .. }) => {
            Err(format!("TADIR {message}"))
        }
    }
}

/// The directory row of `name` under the object type `object` (`CLAS` or `PROG`), from one
/// preview. [`runner_directory_row`] matches on `OBJ_NAME` alone, so a class and a program of the
/// same name answer for each other; this read names the type. A row flagged `DELFLAG = X` counts as
/// no row. `Err` is the reason it could not be read, starting with `TADIR`.
pub fn directory_row(
    transport: &mut dyn SadtTransport,
    object: &str,
    name: &str,
) -> Result<bool, String> {
    Ok(directory_entry(transport, object, name)? == Some(false))
}

/// Whether `TADIR` still holds an interface row for `name`, from one preview. Unlike
/// [`directory_row`], the whole key must match, so a row of another type or PGMID is a read that
/// cannot tell, never evidence. A row flagged `DELFLAG = X` counts as no row. `Err` is the reason
/// it could not be read, starting with `TADIR`.
pub fn interface_directory_row(
    transport: &mut dyn SadtTransport,
    name: &str,
) -> Result<bool, String> {
    let upper = name.to_ascii_uppercase();
    let name = literal(&upper)?;
    let condition = format!("PGMID = 'R3TR' AND OBJECT = 'INTF' AND OBJ_NAME = '{name}'");

    match read(
        transport,
        Table::Tadir,
        "PGMID, OBJECT, OBJ_NAME, DELFLAG",
        &condition,
    ) {
        Ok(None) => Ok(false),
        Ok(Some(row))
            if key_is(&row, "PGMID", "R3TR")
                && key_is(&row, "OBJECT", "INTF")
                && key_is(&row, "OBJ_NAME", name) =>
        {
            Ok(!key_is(&row, "DELFLAG", "X"))
        }
        Ok(Some(_)) => Err("TADIR returned a different object".to_owned()),
        Err(ReadTableError::Rejected(message) | ReadTableError::Failed { message, .. }) => {
            Err(format!("TADIR {message}"))
        }
    }
}

/// Whether `SEOCLASS` still holds a row for `name`, from one preview: the class definition row an
/// interface keeps after its own object is gone. `Err` is the reason it could not be read and
/// starts with `SEOCLASS`.
pub fn class_row(transport: &mut dyn SadtTransport, name: &str) -> Result<bool, String> {
    let upper = name.to_ascii_uppercase();
    let name = literal(&upper).map_err(|reason| format!("SEOCLASS {reason}"))?;

    probe(
        transport,
        Table::Seoclass,
        "CLSNAME",
        &format!("CLSNAME = '{name}'"),
        "CLSNAME",
        name,
    )
    .map(|row| row.is_some())
}

/// Whether `REPOSRC` still holds a source row of the program `name`, from one preview: the row an
/// inactive-only program keeps after its `TRDIR` row is gone. `Err` is the reason it could not be
/// read, starting with `REPOSRC`.
pub fn program_source_rows(transport: &mut dyn SadtTransport, name: &str) -> Result<bool, String> {
    let upper = name.to_ascii_uppercase();
    let name = literal_within(&upper, 40)?;
    let condition = format!("PROGNAME = '{name}'");

    match read(transport, Table::Reposrc, "PROGNAME", &condition) {
        Ok(None) => Ok(false),
        Ok(Some(row)) => match row.get("PROGNAME") {
            None => Err(NO_PROGRAM.to_owned()),
            Some(got) if got.eq_ignore_ascii_case(name) => Ok(true),
            Some(got) if got.is_empty() => Err(NO_PROGRAM.to_owned()),
            Some(_) => Err("REPOSRC returned a different program".to_owned()),
        },
        Err(ReadTableError::Rejected(message) | ReadTableError::Failed { message, .. }) => {
            Err(format!("REPOSRC {message}"))
        }
    }
}

/// The distinct `R3STATE` values of the source rows of the program `name`, sorted and upper-case,
/// from one preview: a program whose `TRDIR` row is gone but whose source rows remain. A reply
/// that does not name `PROGNAME` and `R3STATE`, returns the row cap, or names another program
/// cannot tell the states and is an `Err` starting with `REPOSRC`.
pub fn program_source_states(
    transport: &mut dyn SadtTransport,
    name: &str,
) -> Result<Vec<String>, String> {
    const ROW_LIMIT: u32 = 3;
    let upper = name.to_ascii_uppercase();
    let name = literal_within(&upper, 40).map_err(|reason| format!("REPOSRC {reason}"))?;
    let body = format!("SELECT PROGNAME, R3STATE FROM REPOSRC WHERE PROGNAME = '{name}'");
    let data = fetch(transport, Table::Reposrc.name(), &body, ROW_LIMIT)
        .map_err(|error| describe(Table::Reposrc, &error))?;
    let (Some(program), Some(state)) = (
        data.columns.iter().position(|column| column == "PROGNAME"),
        data.columns.iter().position(|column| column == "R3STATE"),
    ) else {
        return Err("REPOSRC answered without the expected columns".to_owned());
    };
    if data.rows.len() >= ROW_LIMIT as usize {
        return Err(format!("REPOSRC returned the row limit of {ROW_LIMIT}"));
    }
    let mut states: BTreeSet<String> = BTreeSet::new();
    for row in &data.rows {
        let Some(got) = row.get(program) else {
            return Err(NO_PROGRAM.to_owned());
        };
        let got = got.trim().to_ascii_uppercase();
        if got.is_empty() {
            return Err(NO_PROGRAM.to_owned());
        }
        if !got.eq_ignore_ascii_case(name) {
            return Err("REPOSRC returned a different program".to_owned());
        }
        let Some(value) = row.get(state) else {
            return Err("REPOSRC answered without a source state".to_owned());
        };
        states.insert(value.trim().to_ascii_uppercase());
    }
    Ok(states.into_iter().collect())
}

/// One row of `table` whose `key` column must name `name`, with both `key` and `value` columns
/// present in the reply. `None` is a reply without a row. Values are trimmed; `Err` starts with
/// the table name.
fn program_field(
    transport: &mut dyn SadtTransport,
    table: Table,
    fields: &str,
    key: &str,
    value: &str,
    name: &str,
) -> Result<Option<String>, String> {
    let table_name = table.name();
    let body = format!("SELECT {fields} FROM {table_name} WHERE {key} = '{name}'");
    let data = fetch(transport, table_name, &body, 1).map_err(|error| describe(table, &error))?;
    let column = |wanted: &str| data.columns.iter().position(|column| column == wanted);
    let (Some(key_at), Some(value_at)) = (column(key), column(value)) else {
        return Err(format!(
            "{table_name} answered without the expected columns"
        ));
    };
    let Some(row) = data.rows.first() else {
        return Ok(None);
    };
    let found = row.get(key_at).map_or("", String::as_str).trim();
    if found.is_empty() {
        return Err(format!("{table_name} answered without the program name"));
    }
    if !found.eq_ignore_ascii_case(name) {
        return Err(format!("{table_name} returned a different program"));
    }
    let found = row.get(value_at).map_or("", String::as_str).trim();

    Ok(Some(found.to_owned()))
}

/// The type (`SUBC`) of the program `name`, from one `TRDIR` preview. `None` is a reply that
/// names `NAME` and `SUBC` and has no row; a blank value stays `Some("")`. `Err` starts with
/// `TRDIR`.
pub fn program_type(
    transport: &mut dyn SadtTransport,
    name: &str,
) -> Result<Option<String>, String> {
    let upper = name.to_ascii_uppercase();
    let name = literal_within(&upper, 40).map_err(|reason| format!("TRDIR {reason}"))?;

    program_field(transport, Table::Trdir, "NAME, SUBC", "NAME", "SUBC", name)
}

/// The transaction of the report `name`, from one `TSTC` preview. `None` is a reply that names
/// `TCODE` and `PGMNA` and has no row; a blank `TCODE` is an `Err`, as is any `Err` here, starting
/// with `TSTC`.
pub fn program_transaction(
    transport: &mut dyn SadtTransport,
    name: &str,
) -> Result<Option<String>, String> {
    let upper = name.to_ascii_uppercase();
    let name = literal_within(&upper, 40).map_err(|reason| format!("TSTC {reason}"))?;
    let code = program_field(
        transport,
        Table::Tstc,
        "TCODE, PGMNA",
        "PGMNA",
        "TCODE",
        name,
    )?;

    match code {
        Some(code) if code.is_empty() => Err("TSTC answered without a transaction code".to_owned()),
        other => Ok(other),
    }
}

/// Whether `TRDIR` still holds a row for the program `name`, from one preview: an existing
/// program, which `--remains` refuses. `Err` is the reason it could not be read, starting with
/// `TRDIR`.
pub fn program_trdir_row(transport: &mut dyn SadtTransport, name: &str) -> Result<bool, String> {
    let upper = name.to_ascii_uppercase();
    let name = literal_within(&upper, 40).map_err(|reason| format!("TRDIR {reason}"))?;
    probe(
        transport,
        Table::Trdir,
        "NAME",
        &format!("NAME = '{name}'"),
        "NAME",
        name,
    )
    .map(|row| row.is_some())
}

/// Whether `rest` is the suffix of a class-pool include: two characters starting with `C` (`CP`,
/// `CU`, `CO`, `CI`, `CT`, `CS`), `CCAU` (the local types of the class), or five starting with
/// `CC` (`CCDEF`, `CCIMP`, `CCMAC`) or `CM` (`CM001`, ...).
fn is_include_suffix(rest: &str) -> bool {
    if !rest.is_ascii() {
        return false;
    }

    let alphanumeric = |text: &str| {
        text.bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
    };

    match rest.len() {
        2 => rest.starts_with('C') && rest[1..].bytes().all(|byte| byte.is_ascii_uppercase()),
        4 => rest == "CCAU",
        5 => (rest.starts_with("CC") || rest.starts_with("CM")) && alphanumeric(&rest[2..]),
        _ => false,
    }
}

/// Whether `rest` is the suffix of an interface-pool include: exactly two characters starting
/// with `I`, such as `IP` (public section), `IU` (private section) or `IT` (protected section).
fn is_interface_suffix(rest: &str) -> bool {
    rest.is_ascii()
        && rest.len() == 2
        && rest.starts_with('I')
        && rest[1..].bytes().all(|byte| byte.is_ascii_uppercase())
}

/// The class-pool includes of `runner` that `REPOSRC` still holds, from one preview. The table
/// keeps one row per version, so only distinct names are returned. A name that does not start
/// with the pool literally is dropped: a preview `LIKE` treats `_` as one arbitrary character, so
/// the pattern also matches another program. `Err` is why the includes are unknown and starts with
/// `REPOSRC`; a deny list that refuses this table lands there too.
pub fn runner_class_includes(
    transport: &mut dyn SadtTransport,
    runner: &str,
) -> Result<Includes, String> {
    pool_includes(transport, runner, is_include_suffix)
}

/// The class-pool includes of `runner` that `TRDIR` still holds, from one preview, with the
/// suffix rule and row limit of [`runner_class_includes`]; `TRDIR` names the program in `NAME`.
pub fn runner_class_trdir_includes(
    transport: &mut dyn SadtTransport,
    runner: &str,
) -> Result<Includes, String> {
    let name = literal(runner)?;
    let pool = pool_name(name);
    let body = format!("SELECT NAME FROM TRDIR WHERE NAME LIKE '{pool}%'");
    let data = fetch(transport, Table::Trdir.name(), &body, INCLUDE_ROWS)
        .map_err(|error| describe(Table::Trdir, &error))?;
    let no_program = || "TRDIR answered without a program name".to_owned();
    let Some(column) = data.columns.iter().position(|got| got == "NAME") else {
        return Err(no_program());
    };
    let mut names: Vec<String> = Vec::new();
    for row in &data.rows {
        let Some(value) = row.get(column) else {
            return Err(no_program());
        };
        let name = value.trim().to_ascii_uppercase();
        if name.is_empty() {
            return Err(no_program());
        }
        let Some(rest) = name.strip_prefix(pool.as_str()) else {
            continue;
        };
        if is_include_suffix(rest) {
            names.push(name);
        }
    }
    names.sort_unstable();
    names.dedup();
    Ok(if data.rows.len() >= INCLUDE_ROWS as usize {
        Includes::Incomplete(names)
    } else {
        Includes::Found(names)
    })
}

/// The interface-pool includes of `name` that `REPOSRC` still holds, from one preview: the source
/// rows an interface keeps after its own object is gone. The rest of the read is the one of
/// [`runner_class_includes`], with the suffix rule of an interface pool.
pub fn interface_pool_includes(
    transport: &mut dyn SadtTransport,
    name: &str,
) -> Result<Includes, String> {
    pool_includes(transport, name, is_interface_suffix)
}

/// The includes of the pool of `name` that `REPOSRC` still holds, keeping only the names whose
/// rest after the pool `is_suffix` accepts.
fn pool_includes(
    transport: &mut dyn SadtTransport,
    name: &str,
    is_suffix: fn(&str) -> bool,
) -> Result<Includes, String> {
    let name = literal(name)?;
    let pool = pool_name(name);
    let body = format!("SELECT PROGNAME FROM REPOSRC WHERE PROGNAME LIKE '{pool}%'");
    let data = fetch(transport, Table::Reposrc.name(), &body, INCLUDE_ROWS)
        .map_err(|error| describe(Table::Reposrc, &error))?;
    // A reply that does not say which program each row is could not prove an include gone.
    let Some(column) = data.columns.iter().position(|column| column == "PROGNAME") else {
        return Err(NO_PROGRAM.to_owned());
    };
    let mut names: Vec<String> = Vec::new();

    for row in &data.rows {
        let Some(value) = row.get(column) else {
            return Err(NO_PROGRAM.to_owned());
        };
        let name = value.trim().to_ascii_uppercase();

        if name.is_empty() {
            return Err(NO_PROGRAM.to_owned());
        }

        let Some(rest) = name.strip_prefix(pool.as_str()) else {
            continue;
        };

        if is_suffix(rest) {
            names.push(name);
        }
    }

    names.sort_unstable();
    names.dedup();

    Ok(if data.rows.len() >= INCLUDE_ROWS as usize {
        Includes::Incomplete(names)
    } else {
        Includes::Found(names)
    })
}

/// The most rows of one orphan preview.
const ORPHAN_ROWS: u32 = 50;

/// What the orphan previews found.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Orphans {
    /// The runner classes that have a directory row and no class.
    Found(Vec<String>),
    /// A preview returned the row limit: a cut class list would report live classes as orphans
    /// and a cut directory list would hide some, so no list is given.
    Incomplete,
}

impl Orphans {
    /// The row limit of one orphan preview, as printed.
    pub const LIMIT: u32 = ORPHAN_ROWS;
}

/// The names of the class rows of `TADIR` under `prefix` that have no row in `SEOCLASS`: the
/// directory entry of a runner class whose class is gone. Two previews. `Err` is the reason one
/// of them could not be read.
pub fn runner_orphans(transport: &mut dyn SadtTransport, prefix: &str) -> Result<Orphans, String> {
    let prefix = literal(prefix)?;
    let column = |data: &crate::operation::read_table::TableData, name: &str| {
        data.columns.iter().position(|column| column == name)
    };
    let directory = fetch(
        transport,
        Table::Tadir.name(),
        &format!("SELECT PGMID, OBJECT, OBJ_NAME FROM TADIR WHERE OBJ_NAME LIKE '{prefix}%'"),
        ORPHAN_ROWS,
    )
    .map_err(|error| describe(Table::Tadir, &error))?;
    let classes = fetch(
        transport,
        Table::Seoclass.name(),
        &format!("SELECT CLSNAME FROM SEOCLASS WHERE CLSNAME LIKE '{prefix}%'"),
        ORPHAN_ROWS,
    )
    .map_err(|error| describe(Table::Seoclass, &error))?;
    if [&directory, &classes]
        .iter()
        .any(|data| data.rows.len() >= ORPHAN_ROWS as usize)
    {
        return Ok(Orphans::Incomplete);
    }

    let (Some(object), Some(name), Some(class)) = (
        column(&directory, "OBJECT"),
        column(&directory, "OBJ_NAME"),
        column(&classes, "CLSNAME"),
    ) else {
        return Err("TADIR or SEOCLASS answered without the expected columns".to_owned());
    };
    let present: Vec<String> = classes
        .rows
        .iter()
        .filter_map(|row| row.get(class))
        .map(|value| value.trim().to_ascii_uppercase())
        .collect();

    Ok(Orphans::Found(
        directory
            .rows
            .iter()
            .filter(|row| row.get(object).is_some_and(|value| value.trim() == "CLAS"))
            .filter_map(|row| row.get(name))
            .map(|value| value.trim().to_ascii_uppercase())
            .filter(|value| !present.contains(value))
            .collect(),
    ))
}

/// Why the type of the classrun `OUT` parameter is not known.
#[derive(Debug)]
pub enum OutTypeError {
    /// A lost connection or a refused logon: the command may try another route.
    Lost(TransportError),
    /// The command stops (exit 2) with this text: the preview failed, or the type is not one the
    /// runner knows.
    Stop(String),
}

/// The type of parameter `OUT` of `IF_OO_ADT_CLASSRUN~MAIN`, from one preview of `SEOSUBCODF`.
/// Releases differ in it, and the runner declares its output reference with it.
pub fn classrun_out_type(transport: &mut dyn SadtTransport) -> Result<OutType, OutTypeError> {
    // `IN` with one value: a single-value `=` in a data preview is unreliable on some releases.
    let condition = format!(
        "CLSNAME IN ( '{CLASSRUN_INTERFACE}' ) AND CMPNAME IN ( 'MAIN' ) AND SCONAME IN ( 'OUT' )"
    );
    let row = match read(
        transport,
        Table::Seosubcodf,
        "CLSNAME, CMPNAME, SCONAME, TYPE",
        &condition,
    ) {
        Ok(row) => row,
        Err(ReadTableError::Failed {
            failure: Failure::Authorization,
            message,
        }) => return Err(OutTypeError::Lost(TransportError::Authorization(message))),
        Err(ReadTableError::Failed {
            failure: Failure::PreSendConnectivity,
            message,
        }) => {
            return Err(OutTypeError::Lost(TransportError::PreSendConnectivity(
                message,
            )));
        }
        Err(error) => {
            return Err(OutTypeError::Stop(format!(
                "the type of the classrun OUT parameter could not be read ({})",
                describe(Table::Seosubcodf, &error)
            )));
        }
    };
    // A row of another parameter is not trusted.
    let found = row
        .filter(|row| {
            [
                ("CLSNAME", CLASSRUN_INTERFACE),
                ("CMPNAME", "MAIN"),
                ("SCONAME", "OUT"),
            ]
            .iter()
            .all(|(key, want)| {
                row.get(*key)
                    .is_some_and(|got| got.eq_ignore_ascii_case(want))
            })
        })
        .and_then(|mut row| row.remove("TYPE"))
        .unwrap_or_default();

    OutType::from_found(&found).map_err(OutTypeError::Stop)
}

/// What the repository preflight found.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Preflight {
    /// The `RUNNER: preflight ...` line.
    pub line: String,
    /// Set when repository changes are not allowed; the text after `(` in the STOP.
    pub refusal: Option<String>,
    /// `W:` lines for sources that could not be read.
    pub notes: Vec<String>,
}

/// One preflight source. A lost connection or a refused logon stops everything; any other failure
/// leaves the source unknown with a warning, because the preflight blocks only on facts that are
/// read and unambiguous.
fn read_soft(
    transport: &mut dyn SadtTransport,
    table: Table,
    fields: &str,
    condition: &str,
    notes: &mut Vec<String>,
) -> Result<Option<Row>, TransportError> {
    match read(transport, table, fields, condition) {
        Ok(row) => Ok(row),
        Err(ReadTableError::Failed {
            failure: Failure::Authorization,
            message,
        }) => Err(TransportError::Authorization(message)),
        Err(ReadTableError::Failed {
            failure: Failure::PreSendConnectivity,
            message,
        }) => Err(TransportError::PreSendConnectivity(message)),
        Err(error) => {
            notes.push(format!(
                "W: repository preflight could not read {}",
                describe(table, &error)
            ));

            Ok(None)
        }
    }
}

/// Reads `T000` (client role) and the customer namespace `/0CUST/` (`TRNSPACE`), two previews.
/// Only a customer namespace whose `EDITFLAG` is not `X` refuses; the client settings are printed.
pub fn preflight(
    transport: &mut dyn SadtTransport,
    client: &str,
) -> Result<Preflight, TransportError> {
    if client.len() != 3 || !client.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(TransportError::Protocol(format!(
            "client {client:?} is not three digits"
        )));
    }

    let mut notes = Vec::new();
    let t000 = read_soft(
        transport,
        Table::T000,
        "CCCATEGORY, CCCORACTIV, CCNOCLIIND",
        &format!("MANDT = '{client}'"),
        &mut notes,
    )?;
    let space = read_soft(
        transport,
        Table::Trnspace,
        "EDITFLAG",
        "NAMESPACE = '/0CUST/'",
        &mut notes,
    )?;
    let value = |row: &Option<Row>, column: &str| match row.as_ref().and_then(|row| row.get(column))
    {
        Some(text) if text.is_empty() => "-".to_owned(),
        Some(text) => text.clone(),
        None => "?".to_owned(),
    };
    let flag = value(&space, "EDITFLAG");
    let refusal = (space.is_some() && flag != "X")
        .then(|| format!("customer namespace /0CUST/ is not modifiable; TRNSPACE EDITFLAG {flag}"));

    Ok(Preflight {
        line: format!(
            "RUNNER: preflight T000 CCCATEGORY={} CCCORACTIV={} CCNOCLIIND={} TRNSPACE /0CUST/ EDITFLAG={flag}",
            value(&t000, "CCCATEGORY"),
            value(&t000, "CCCORACTIV"),
            value(&t000, "CCNOCLIIND"),
        ),
        refusal,
        notes,
    })
}

#[cfg(test)]
mod tests {
    use super::{is_include_suffix, pool_name};

    #[test]
    fn the_pool_name_pads_the_class_name_to_thirty_characters() {
        assert_eq!(
            pool_name("YTEST_ABAPREACH_RUN_AA"),
            "YTEST_ABAPREACH_RUN_AA========"
        );
        // A 30-character class name is the pool itself: no padding.
        assert_eq!(
            pool_name("YTEST_ABAPREACH_RUN_ABCDEFGHIJ"),
            "YTEST_ABAPREACH_RUN_ABCDEFGHIJ"
        );
    }

    #[test]
    fn only_a_known_pool_suffix_is_an_include() {
        for suffix in [
            "CP", "CU", "CZ", "CCAU", "CCDEF", "CCIMP", "CCMAC", "CM001", "CM00Z",
        ] {
            assert!(is_include_suffix(suffix), "{suffix}");
        }

        for suffix in [
            "", "C", "cP", "PZ", "CCD", "CCDE", "CCA", "CM00", "MC001", "CPX",
        ] {
            assert!(!is_include_suffix(suffix), "{suffix}");
        }
    }
}
