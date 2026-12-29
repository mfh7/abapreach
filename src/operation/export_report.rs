//! The report of an export prints each `FAILED <key>: <reason>` and `SKIPPED <TYPE> <count>:
//! <reason>` line, the `SKIPPED FUGR` line when the package has function groups, and the
//! `SUMMARY:` line with its counts and folder. A message class in the files adds one warning that
//! they hold the master language only, and a DDIC or text pool file adds one warning that those
//! texts are in the logon language only.

use crate::operation::export::Exported;
use crate::operation::transport_check::printable;
use std::collections::BTreeMap;

/// The lines `report` prints for one export and the warnings that go with them.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Report {
    pub lines: Vec<String>,
    pub warnings: Vec<String>,
}

/// Turns one written export into its printed lines and warnings. It opens nothing and reads no
/// file. The failed and skipped entries come first, then the summary and the folder; each line is
/// passed through `printable` so no control character from SAP reaches the terminal. A message
/// class in the files adds one warning, and a DDIC or text pool file adds one warning about the
/// logon language.
pub fn report(exported: &Exported) -> Report {
    let manifest = &exported.manifest;
    let mut lines = Vec::new();

    for (key, reason) in &manifest.failed {
        lines.push(format!("FAILED {key}: {reason}"));
    }

    let mut skipped: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    for (key, reason) in &manifest.skipped {
        let object = key.split_whitespace().next().unwrap_or("");
        *skipped.entry((object, reason.as_str())).or_default() += 1;
    }
    for ((object, reason), count) in skipped {
        lines.push(format!("SKIPPED {object} {count}: {reason}"));
    }

    let mut other_skipped = 0;
    for (object, count) in &exported.other {
        lines.push(format!("SKIPPED {object} {count}: no read for this type"));
        other_skipped += count;
    }

    if exported.groups > 0 {
        lines.push(format!(
            "SKIPPED FUGR {}: function group includes are not exported",
            exported.groups
        ));
    }

    lines.push(format!(
        "SUMMARY: {} files, {} failed, {} skipped, folder {}",
        manifest.objects.len(),
        manifest.failed.len(),
        manifest.skipped.len() + other_skipped,
        exported.folder.display()
    ));

    let mut warnings = exported.warnings.clone();
    if manifest.objects.keys().any(|key| key.starts_with("MSAG ")) {
        warnings.push(
            "W: the files hold the master language only; translations, long texts and self-explanatory flags are not in them; read MSAG counts them"
                .to_owned(),
        );
    }
    if manifest.objects.keys().any(|key| {
        matches!(
            key.split_whitespace().next(),
            Some("DTEL" | "DOMA" | "TABL" | "TTYP" | "TEXT")
        )
    }) {
        warnings.push("W: DDIC texts and text pools are in the logon language only".to_owned());
    }

    Report {
        lines: lines.iter().map(|line| printable(line)).collect(),
        warnings,
    }
}
