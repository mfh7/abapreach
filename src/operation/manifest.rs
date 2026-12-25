//! The export manifest `.abapreach-export.json`, its parser, `save`, which writes one manifest,
//! and the order in which the files of one export are written.

use crate::operation::mirror;
use crate::operation::transport_check::printable;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

pub const FILE: &str = ".abapreach-export.json";
const FORMAT: u32 = 1;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub format: u32,
    pub conn: String,
    pub package: String,
    pub exported_at: String,
    pub runner: bool,
    pub text: bool,
    pub objects: BTreeMap<String, Entry>,
    pub failed: BTreeMap<String, String>,
    pub skipped: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub file: String,
    pub hash: String,
}

/// Reads a manifest and checks its format and the plain file name of every object. The same
/// checks run on every OS.
pub fn parse(content: &[u8]) -> Result<Manifest, String> {
    let manifest: Manifest = serde_json::from_slice(content)
        .map_err(|error| format!("invalid manifest JSON: {error}"))?;

    if manifest.format != FORMAT {
        return Err(format!("unsupported manifest format {}", manifest.format));
    }
    for entry in manifest.objects.values() {
        if !plain_file_name(&entry.file) {
            return Err(format!(
                "manifest file name {:?} is not one plain file name",
                entry.file
            ));
        }
    }

    Ok(manifest)
}

/// Reads the old manifest and removes it before writing any file, then writes `files` in order
/// and the new manifest last. An unreadable or invalid old manifest and the old files that
/// `files` does not hold each add one `W:` line.
pub fn write(
    folder: &Path,
    manifest: &Manifest,
    files: &[(String, Vec<u8>)],
) -> Result<Vec<String>, String> {
    let path = folder.join(FILE);
    let mut lines = Vec::new();
    let mut remove_old = false;

    match fs::read(&path) {
        Ok(content) => {
            remove_old = true;
            match parse(&content) {
                Ok(old) => {
                    let stale = stale_names(&old, files);
                    if !stale.is_empty() {
                        let count = stale.len();
                        let names: Vec<String> = stale.iter().map(|name| printable(name)).collect();
                        lines.push(printable(&format!(
                            "W: the old manifest names {count} files that were not written: {}",
                            names.join(", ")
                        )));
                    }
                }
                Err(error) => {
                    lines.push(printable(&format!(
                        "W: cannot read the old manifest {FILE}: {error}"
                    )));
                }
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            remove_old = true;
            lines.push(printable(&format!(
                "W: cannot read the old manifest {FILE}: {error}"
            )));
        }
    }
    if remove_old {
        fs::remove_file(&path).map_err(|error| {
            format!("cannot remove the old manifest {}: {error}", path.display())
        })?;
    }

    for (name, content) in files {
        mirror::write_file(folder, name, content)
            .map_err(|error| format!("cannot write {name}: {error}"))?;
    }

    save(folder, manifest)?;

    Ok(lines)
}

/// Writes `manifest` as JSON with a trailing newline to `FILE` below `folder`, through
/// `mirror::write_file`.
pub fn save(folder: &Path, manifest: &Manifest) -> Result<(), String> {
    let mut content = serde_json::to_vec_pretty(manifest)
        .map_err(|error| format!("cannot serialize manifest: {error}"))?;
    content.push(b'\n');
    mirror::write_file(folder, FILE, &content)
        .map_err(|error| format!("cannot write {FILE}: {error}"))?;

    Ok(())
}

fn plain_file_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.chars().any(|c| matches!(c, '/' | '\\' | ':'))
}

fn stale_names(old: &Manifest, files: &[(String, Vec<u8>)]) -> BTreeSet<String> {
    let held: BTreeSet<&str> = files.iter().map(|(name, _)| name.as_str()).collect();
    old.objects
        .values()
        .map(|entry| entry.file.as_str())
        .filter(|name| !held.contains(name))
        .map(str::to_owned)
        .collect()
}
