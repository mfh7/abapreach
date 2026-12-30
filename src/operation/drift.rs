//! Package drift: one status row per key from the manifest, the live read and the file hash, the
//! lines a drift report prints, and `pull`, which writes the live source of each `SAP` row to its
//! file and its hash to the manifest. The statuses are `OK`, `SAP`, `LOCAL`, `BOTH`, `NEW-SAP`,
//! `MISSING-SAP`, `MISSING-LOCAL`, `ERROR`, `UNCHECKED` and `PULLED`. `load` reads the manifest of
//! one export folder, and `compare` reads the package live and hashes every file the manifest
//! names. Only `compare`, `compare_with_runner` and `compare_with_reader` send requests; no
//! function here runs a command.

use crate::backend::{BackendKind, Failure};
use crate::cli::Owner;
use crate::config::Connection;
use crate::hash::{local_source_lines, source_hash};
use crate::operation::ddic_reader::ExportReader;
use crate::operation::delete_adt::Opener;
use crate::operation::deploy::CancelFlag;
use crate::operation::export::{self, CollectError, Collected, MasterLogon, RunnerSource};
use crate::operation::manifest::{self, Entry, Manifest};
use crate::operation::mirror;
use crate::operation::payload::Kind;
use crate::operation::read::ReadError;
use crate::operation::read_ddic::RunnerRead;
use crate::operation::session_renewal::RenewingSession;
use crate::operation::transport_check::printable;
use crate::policy::Policies;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

const CLASS_INCLUDES: [&str; 4] = ["CCAU", "CCDEF", "CCIMP", "CCMAC"];

const WORDS: [&str; 10] = [
    "OK",
    "SAP",
    "LOCAL",
    "BOTH",
    "NEW-SAP",
    "MISSING-SAP",
    "MISSING-LOCAL",
    "ERROR",
    "UNCHECKED",
    "PULLED",
];

/// What the manifest, the live read and the file hash say about one key.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    Ok,
    Sap,
    Local,
    Both,
    NewSap,
    MissingSap,
    MissingLocal,
    Error,
    Unchecked,
    Pulled,
}

impl Status {
    fn index(self) -> usize {
        match self {
            Self::Ok => 0,
            Self::Sap => 1,
            Self::Local => 2,
            Self::Both => 3,
            Self::NewSap => 4,
            Self::MissingSap => 5,
            Self::MissingLocal => 6,
            Self::Error => 7,
            Self::Unchecked => 8,
            Self::Pulled => 9,
        }
    }

    fn word(self) -> &'static str {
        WORDS[self.index()]
    }
}

/// One key and its status; `detail` holds the error text or `same content` for a `Both` row.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Row {
    pub key: String,
    pub status: Status,
    pub detail: Option<String>,
}

/// The lines a drift report prints and whether every row is `Ok` or `Pulled`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Report {
    pub lines: Vec<String>,
    pub passed: bool,
}

/// One export folder compared with the live package: the manifest read from disk, the live read
/// and one status row per key.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Compared {
    pub manifest: Manifest,
    pub live: Collected,
    pub rows: Vec<Row>,
}

/// Reads the manifest of `folder`. A read error names the path, and `manifest::parse` checks the
/// format and that every file entry is one plain name. It opens no connection.
pub fn load(folder: &Path) -> Result<Manifest, String> {
    let path = folder.join(manifest::FILE);
    let content =
        fs::read(&path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;

    manifest::parse(&content)
}

/// Writes the live source of every `Sap` row to the file its manifest entry names, through
/// `mirror::write_file`, and saves the manifest with the new hash. A row that fails becomes
/// `Error` with the cause and later rows are still pulled. When the manifest save fails, that
/// row's old hash is put back first. Every other row stays as it is. It sends no request and runs
/// no command.
pub fn pull(folder: &Path, compared: &mut Compared) {
    for index in 0..compared.rows.len() {
        if compared.rows[index].status != Status::Sap {
            continue;
        }
        let key = compared.rows[index].key.clone();
        let Some(entry) = compared.manifest.objects.get(&key) else {
            continue;
        };
        let file = entry.file.clone();
        let previous_hash = entry.hash.clone();
        let Some(live_entry) = compared.live.objects.get(&key) else {
            compared.rows[index] = Row {
                key,
                status: Status::Error,
                detail: Some("the live read has no entry for this key".to_owned()),
            };
            continue;
        };
        let live_file = live_entry.file.clone();
        let live_hash = live_entry.hash.clone();
        let Some((_, content)) = compared
            .live
            .files
            .iter()
            .find(|(name, _)| name == &live_file)
        else {
            compared.rows[index] = Row {
                key,
                status: Status::Error,
                detail: Some(format!("the live read has no source for {live_file}")),
            };
            continue;
        };

        if let Err(error) = mirror::write_file(folder, &file, content) {
            compared.rows[index] = Row {
                key,
                status: Status::Error,
                detail: Some(format!("cannot write {file}: {error}")),
            };
            continue;
        }
        if let Some(entry) = compared.manifest.objects.get_mut(&key) {
            entry.hash = live_hash;
        }
        if let Err(error) = manifest::save(folder, &compared.manifest) {
            if let Some(entry) = compared.manifest.objects.get_mut(&key) {
                entry.hash = previous_hash;
            }
            compared.rows[index] = Row {
                key,
                status: Status::Error,
                detail: Some(error),
            };
            continue;
        }
        compared.rows[index] = Row {
            key,
            status: Status::Pulled,
            detail: None,
        };
    }
}

/// Reads `manifest.package` live as an export does and hashes the files below `folder` that
/// `manifest.objects` names, then returns one status row per key. A failed listing, a refused
/// logon or a fatal read ends the compare with `Err` and gives no rows. It writes nothing.
pub fn compare(
    session: &mut RenewingSession<'_>,
    folder: &Path,
    manifest: Manifest,
    logon: &mut MasterLogon<'_>,
    policies: &Policies,
) -> Result<Compared, CollectError> {
    let live = collect_live(session, &manifest, logon, policies)?;
    Ok(compared(folder, manifest, live))
}

/// `compare` with the RFC `reader` for the listed `DTEL`, `DOMA`, `TABL`, `TTYP` and `TEXT`
/// entries of `manifest.objects`, once each in key order; new objects, skipped entries and a pool
/// whose owner is gone are not read. `Read` moves the key to `live.objects` under the manifest file
/// name and adds the bytes to `live.files`; `Failed` goes to `live.failed`; `Unavailable` keeps the
/// key in `live.skipped`; `End` gives `CollectError::Read` and no rows. A text pool asks `session`
/// for its owner program, and a failed session open after that lookup ends the compare.
pub fn compare_with_reader(
    session: &mut RenewingSession<'_>,
    folder: &Path,
    manifest: Manifest,
    logon: &mut MasterLogon<'_>,
    policies: &Policies,
    reader: &mut ExportReader<'_>,
) -> Result<Compared, CollectError> {
    let live = collect_live(session, &manifest, logon, policies)?;
    let mut source = |kind: Kind, name: &str, owner: Option<Owner>| match kind {
        Kind::Text => {
            let result = reader.read_text_of(session, name, owner);
            if let Some(error) = session.failed_open() {
                return RunnerRead::End(ReadError {
                    failure: Failure::from(error),
                    message: error.to_string(),
                    stop: false,
                });
            }
            result
        }
        _ => reader.read(kind, name),
    };
    let live = read_listed(&mut source, &manifest, live)?;

    Ok(compared(folder, manifest, live))
}

/// One compare run with the runner reader: its result, the `W:` lines of `close`, class left, signal.
#[derive(Debug)]
pub struct RunnerCompare {
    pub compared: Result<Compared, CollectError>,
    pub notes: Vec<String>,
    pub class_left: bool,
    pub interrupted: bool,
}

/// `compare` with one [`RunnerReader`](crate::operation::read_ddic::RunnerReader) for the listed
/// `DTEL`, `DOMA`, `TABL`, `TTYP` and `TEXT` entries of `manifest.objects`, once each in key
/// order through one temporary class; new objects, skipped entries and a pool whose owner is gone
/// are not read. `Read` moves the key to `live.objects` under the manifest file name and adds the
/// bytes to `live.files`; `Failed` goes to `live.failed`; `End` gives `CollectError::Read` and no
/// rows. Guard and close rules follow `export_package_with_runner`.
#[allow(clippy::too_many_arguments)]
pub fn compare_with_runner<'a>(
    session: &mut RenewingSession<'_>,
    folder: &Path,
    manifest: Manifest,
    logon: &mut MasterLogon<'_>,
    policies: &Policies,
    connection: &'a Connection,
    backend: BackendKind,
    open: &'a mut Opener<'a>,
    cancel: &'a CancelFlag,
    announce: fn(&str),
) -> RunnerCompare {
    let (compared, notes, class_left, interrupted) =
        export::with_runner_reader(connection, backend, open, cancel, announce, |source| {
            let live = collect_live(session, &manifest, logon, policies)?;
            let live = read_listed(source, &manifest, live)?;

            Ok(compared(folder, manifest, live))
        });

    RunnerCompare {
        compared,
        notes,
        class_left,
        interrupted,
    }
}

/// The live side the compare functions start from: `export::collect_with` with no runner source
/// and `text` true, so each listed pool owner is a `skipped` key; a listed `TEXT` key not in
/// `manifest.objects` is dropped, so no text pool becomes `NEW-SAP`.
fn collect_live(
    session: &mut RenewingSession<'_>,
    manifest: &Manifest,
    logon: &mut MasterLogon<'_>,
    policies: &Policies,
) -> Result<Collected, CollectError> {
    let mut live = export::collect_with(session, &manifest.package, logon, policies, true, None)?;

    live.skipped
        .retain(|key, _| !is_text(key) || manifest.objects.contains_key(key));

    Ok(live)
}

/// Reads the listed `manifest.objects` entries once each in key order through `source`; skipped,
/// unlisted and other-type entries stay. `Read` moves the key to `live.objects`, `Failed` to
/// `live.failed`.
fn read_listed(
    source: &mut RunnerSource<'_>,
    manifest: &Manifest,
    mut live: Collected,
) -> Result<Collected, CollectError> {
    for (key, entry) in &manifest.objects {
        if manifest.skipped.contains_key(key) || !live.skipped.contains_key(key) {
            continue;
        }
        let Some((kind, name, owner)) = runner_target(key) else {
            continue;
        };
        let file = entry.file.clone();
        live.skipped.remove(key);
        match source(kind, &name, owner) {
            RunnerRead::Read { lines, hash } => {
                live.files
                    .push((file.clone(), export::source_bytes(&lines)));
                live.objects.insert(key.clone(), Entry { file, hash });
            }
            RunnerRead::Failed(reason) => {
                live.failed.insert(key.clone(), reason);
            }
            RunnerRead::Unavailable(reason) => {
                live.skipped.insert(key.clone(), reason);
            }
            RunnerRead::End(error) => return Err(CollectError::Read(error)),
        }
    }

    Ok(live)
}

/// What a manifest key asks a live source: kind, name and, for a text pool, owner; `None`
/// otherwise.
fn runner_target(key: &str) -> Option<(Kind, String, Option<Owner>)> {
    let mut words = key.split_whitespace();
    let kind = match words.next()? {
        "DTEL" => Kind::Dtel,
        "DOMA" => Kind::Doma,
        "TABL" => Kind::Tabl,
        "TTYP" => Kind::Ttyp,
        "TEXT" => Kind::Text,
        _ => return None,
    };
    let name = words.next()?;
    let owner = if kind == Kind::Text {
        Some(match words.next()? {
            "PROG" => Owner::Prog,
            "CLAS" => Owner::Clas,
            "FUGR" => Owner::Fugr,
            _ => return None,
        })
    } else {
        None
    };
    if words.next().is_some() {
        return None;
    }

    Some((kind, name.to_owned(), owner))
}

fn compared(folder: &Path, manifest: Manifest, live: Collected) -> Compared {
    let mut files = BTreeMap::new();

    for (key, entry) in &manifest.objects {
        files.insert(key.clone(), file_hash(folder, &entry.file));
    }

    let rows = classify(&manifest, &live, &files);

    Compared {
        manifest,
        live,
        rows,
    }
}

fn file_hash(folder: &Path, file: &str) -> Result<Option<String>, String> {
    let path = folder.join(file);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("cannot read {}: {error}", path.display())),
    };
    let text =
        String::from_utf8(bytes).map_err(|_| format!("{} is not valid UTF-8", path.display()))?;

    Ok(Some(source_hash(&local_source_lines(&text))))
}

/// One row per key of `manifest` and `live`, in key order. A key is present when `live` has it in
/// `objects`, `failed` or `skipped`. `files` holds the file hash per `manifest.objects` key,
/// `Ok(None)` for no file and `Err` for an unreadable one. A skipped manifest key gives no row,
/// and a key of `manifest.failed` gives one only when it is present or a `TEXT` key. A `TEXT`
/// entry whose owner is not listed is `MISSING-SAP`, like every other type.
pub fn classify(
    manifest: &Manifest,
    live: &Collected,
    files: &BTreeMap<String, Result<Option<String>, String>>,
) -> Vec<Row> {
    let mut keys: BTreeSet<&str> = BTreeSet::new();
    keys.extend(manifest.objects.keys().map(String::as_str));
    keys.extend(manifest.failed.keys().map(String::as_str));
    keys.extend(live.objects.keys().map(String::as_str));
    keys.extend(live.failed.keys().map(String::as_str));
    keys.extend(live.skipped.keys().map(String::as_str));

    keys.into_iter()
        .filter_map(|key| row_for(key, manifest, live, files))
        .collect()
}

/// The lines a drift report prints for `rows`, the manifest's skipped entries, the live listing's
/// unread types (`other`) and its function group count (`groups`). `passed` is true exactly when
/// every row is `Ok` or `Pulled`. Every line passes through `printable`, so no control character
/// from SAP reaches the terminal.
pub fn report(
    manifest: &Manifest,
    rows: &[Row],
    other: &BTreeMap<String, usize>,
    groups: usize,
) -> Report {
    let mut lines = Vec::new();

    for row in rows {
        if row.status != Status::Ok {
            lines.push(row_line(row));
        }
    }

    let mut skipped: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    for (key, reason) in &manifest.skipped {
        let object = key.split_whitespace().next().unwrap_or("");
        *skipped.entry((object, reason.as_str())).or_default() += 1;
    }
    for ((object, reason), count) in skipped {
        lines.push(format!("SKIPPED {object} {count}: {reason}"));
    }

    for (object, count) in other {
        lines.push(format!("SKIPPED {object} {count}: no read for this type"));
    }

    if groups > 0 {
        lines.push(format!(
            "SKIPPED FUGR {groups}: function group includes are not exported"
        ));
    }

    lines.push(summary(rows));

    Report {
        lines: lines.iter().map(|line| printable(line)).collect(),
        passed: rows
            .iter()
            .all(|row| matches!(row.status, Status::Ok | Status::Pulled)),
    }
}

/// The `NOTE` lines for the `Unchecked` rows of a reader compare, one per distinct reason in
/// `skipped`. A row whose key is absent there is not counted. Every line passes through
/// `printable`.
pub fn unchecked_notes(rows: &[Row], skipped: &BTreeMap<String, String>) -> Vec<String> {
    let mut reasons: BTreeMap<&str, usize> = BTreeMap::new();
    for row in rows {
        if row.status == Status::Unchecked
            && let Some(reason) = skipped.get(&row.key)
        {
            *reasons.entry(reason.as_str()).or_default() += 1;
        }
    }

    reasons
        .into_iter()
        .map(|(reason, count)| {
            printable(&format!(
                "NOTE: {count} entries not read over RFC without --runner ({reason})"
            ))
        })
        .collect()
}

fn row_for(
    key: &str,
    manifest: &Manifest,
    live: &Collected,
    files: &BTreeMap<String, Result<Option<String>, String>>,
) -> Option<Row> {
    let present = is_present(live, key);

    if let Some(entry) = manifest.objects.get(key) {
        return Some(object_row(key, entry, present, live, files));
    }
    if let Some(reason) = manifest.failed.get(key) {
        if present || is_text(key) {
            return Some(Row {
                key: key.to_owned(),
                status: Status::Error,
                detail: Some(format!("failed during export: {reason}")),
            });
        }
        return None;
    }
    if present && !manifest.skipped.contains_key(key) {
        return Some(Row {
            key: key.to_owned(),
            status: Status::NewSap,
            detail: None,
        });
    }
    None
}

/// The first rule of `classify` that fits one key of `manifest.objects`.
fn object_row(
    key: &str,
    entry: &Entry,
    present: bool,
    live: &Collected,
    files: &BTreeMap<String, Result<Option<String>, String>>,
) -> Row {
    let row = |status: Status, detail: Option<String>| Row {
        key: key.to_owned(),
        status,
        detail,
    };
    let main_key = include_main(key);
    // `read_object` reads no include once the main source failed, so the include never reaches
    // `live.objects`.
    let main_failure = main_key.as_deref().and_then(|main| live.failed.get(main));

    if !present && main_failure.is_none() {
        return row(Status::MissingSap, None);
    }

    let file = match files.get(key) {
        None | Some(Ok(None)) => return row(Status::MissingLocal, None),
        Some(Ok(Some(hash))) => hash,
        Some(Err(error)) => return row(Status::Error, Some(error.clone())),
    };

    if let Some(reason) = live.failed.get(key).or(main_failure) {
        return row(Status::Error, Some(reason.clone()));
    }

    if let Some(live_entry) = live.objects.get(key) {
        let live_hash = live_entry.hash.as_str();
        let manifest_hash = entry.hash.as_str();
        let file_hash = file.as_str();

        if live_hash == manifest_hash && manifest_hash == file_hash {
            return row(Status::Ok, None);
        }
        if file_hash == manifest_hash {
            return row(Status::Sap, None);
        }
        if live_hash == manifest_hash {
            return row(Status::Local, None);
        }

        let detail = (live_hash == file_hash).then(|| "same content".to_owned());
        return row(Status::Both, detail);
    }

    row(Status::Unchecked, None)
}

fn row_line(row: &Row) -> String {
    match (row.status, &row.detail) {
        (Status::Error, Some(detail)) => format!("ERROR {}: {detail}", row.key),
        (Status::Both, Some(_)) => format!("BOTH {} (same content)", row.key),
        _ => format!("{} {}", row.status.word(), row.key),
    }
}

fn summary(rows: &[Row]) -> String {
    let mut counts = [0usize; 10];
    for row in rows {
        counts[row.status.index()] += 1;
    }

    let mut parts = Vec::new();
    for (index, word) in WORDS.iter().enumerate() {
        if index == 0 || counts[index] > 0 {
            parts.push(format!("{} {word}", counts[index]));
        }
    }

    format!("DRIFT: {}", parts.join(", "))
}

fn is_present(live: &Collected, key: &str) -> bool {
    live.objects.contains_key(key)
        || live.failed.contains_key(key)
        || live.skipped.contains_key(key)
}

fn is_text(key: &str) -> bool {
    key.split_whitespace().next() == Some("TEXT")
}

/// The main key `CLAS <NAME>` of a class include key, or `None` for any other key.
fn include_main(key: &str) -> Option<String> {
    let mut words = key.split_whitespace();
    match (words.next(), words.next(), words.next(), words.next()) {
        (Some("CLAS"), Some(name), Some(include), None) if CLASS_INCLUDES.contains(&include) => {
            Some(format!("CLAS {name}"))
        }
        _ => None,
    }
}
