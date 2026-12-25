//! Package drift: one status row per key from the manifest, the live read and the file hash, and
//! the lines a drift report prints. The statuses are `OK`, `SAP`, `LOCAL`, `BOTH`, `NEW-SAP`,
//! `MISSING-SAP`, `MISSING-LOCAL`, `ERROR` and `UNCHECKED`. `load` reads the manifest of one
//! export folder, and `compare` reads the package live and hashes every file the manifest names.
//! The other functions send no request, read no file and run no command.

use crate::hash::{local_source_lines, source_hash};
use crate::operation::export::{self, CollectError, Collected, MasterLogon};
use crate::operation::manifest::{self, Entry, Manifest};
use crate::operation::session_renewal::RenewingSession;
use crate::operation::transport_check::printable;
use crate::policy::Policies;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

const CLASS_INCLUDES: [&str; 4] = ["CCAU", "CCDEF", "CCIMP", "CCMAC"];

const WORDS: [&str; 9] = [
    "OK",
    "SAP",
    "LOCAL",
    "BOTH",
    "NEW-SAP",
    "MISSING-SAP",
    "MISSING-LOCAL",
    "ERROR",
    "UNCHECKED",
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

/// The lines a drift report prints and whether every row is `Ok`.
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
    let live = export::collect(session, &manifest.package, logon, policies)?;
    let mut files = BTreeMap::new();

    for (key, entry) in &manifest.objects {
        files.insert(key.clone(), file_hash(folder, &entry.file));
    }

    let rows = classify(&manifest, &live, &files);

    Ok(Compared {
        manifest,
        live,
        rows,
    })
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
/// and a key of `manifest.failed` gives one only when it is present or a `TEXT` key.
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
/// every row is `Ok`. Every line passes through `printable`, so no control character from SAP
/// reaches the terminal.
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
        passed: rows.iter().all(|row| row.status == Status::Ok),
    }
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

    if !present && !is_text(key) && main_failure.is_none() {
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
    let mut counts = [0usize; 9];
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
