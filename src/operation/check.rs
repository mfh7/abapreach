//! `check <dir>`: the planner of the syntax check of the abapGit source files below a directory.
//! It maps each file to its object and settles the files that need no server call; the checkrun
//! itself is not here yet.

use crate::cli::{IncludeKind, ObjectKind};
use crate::hash::local_source_lines;
use crate::object::check_deploy_source;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// The identity of a settled file: the display path the output prints, and the OS path that keeps
/// two names sharing one lossy display path apart.
#[derive(Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct SettledPath {
    display: String,
    os: PathBuf,
}

impl SettledPath {
    fn new(display: String, os: PathBuf) -> Self {
        Self { display, os }
    }

    /// The path relative to the checked directory, `/`-separated; a byte that is not UTF-8 shows
    /// as U+FFFD.
    pub fn display(&self) -> &str {
        &self.display
    }
}

/// What a directory holds: the objects to check and the files settled without the server.
#[derive(Debug, Default)]
pub struct Plan {
    pub objects: Vec<CheckObject>,
    /// Keyed by display path and then OS path, so every settled file keeps its own result.
    pub settled: BTreeMap<SettledPath, FileResult>,
}

#[derive(Debug)]
pub struct CheckObject {
    pub kind: ObjectKind,
    pub name: String,
    pub files: Vec<CheckFile>,
}

#[derive(Debug)]
pub struct CheckFile {
    pub path: String,
    pub include: Option<IncludeKind>,
    pub lines: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileResult {
    pub verdict: Verdict,
    /// The message lines and then the verdict line of the file.
    pub lines: Vec<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Verdict {
    Ok,
    Error,
    Unchecked,
    Skipped,
}

impl FileResult {
    fn settled(verdict: Verdict, path: &str, reason: &str) -> Self {
        let word = if verdict == Verdict::Skipped {
            "SKIPPED"
        } else {
            "UNCHECKED"
        };

        Self {
            verdict,
            lines: vec![format!("{word} {path}: {reason}")],
        }
    }
}

/// One mapped file before its object is settled: the source lines or the reason it is unchecked.
struct Mapped {
    path: String,
    os: PathBuf,
    include: Option<IncludeKind>,
    source: Result<Vec<String>, String>,
}

/// The object an abapGit file name stands for: `<name>.prog.abap`, `<name>.intf.abap`,
/// `<name>.clas.abap` and `<name>.clas.<locals_def|locals_imp|macros|testclasses>.abap`; `#`
/// stands for `/` in a namespace. `Err` is the reason of the `SKIPPED` line.
pub fn object_of(file_name: &str) -> Result<(ObjectKind, String, Option<IncludeKind>), String> {
    const UNKNOWN: &str = "unknown abapGit name";
    let stem = file_name.strip_suffix(".abap").ok_or(UNKNOWN)?;
    let parts: Vec<&str> = stem.split('.').collect();
    let (kind, include) = match parts.as_slice() {
        [_, "prog"] => (ObjectKind::Prog, None),
        [_, "intf"] => (ObjectKind::Intf, None),
        [_, "clas"] => (ObjectKind::Clas, None),
        [_, "clas", include] => (
            ObjectKind::Clas,
            Some(match *include {
                "locals_def" => IncludeKind::Ccdef,
                "locals_imp" => IncludeKind::Ccimp,
                "macros" => IncludeKind::Ccmac,
                "testclasses" => IncludeKind::Ccau,
                _ => return Err(UNKNOWN.to_owned()),
            }),
        ),
        [_, "fugr", ..] => return Err("function group files are not checked yet".to_owned()),
        _ => return Err(UNKNOWN.to_owned()),
    };

    Ok((
        kind,
        parts[0].replace('#', "/").to_ascii_uppercase(),
        include,
    ))
}

/// Walks `dir` (hidden directories and symbolic links below it are not followed), maps every
/// `*.abap` file and reads it. An object with one unchecked file is not checked at all. `Err` is
/// a refusal: a directory cannot be read.
pub fn plan(dir: &Path) -> Result<Plan, String> {
    let mut plan = Plan::default();
    let mut files = Vec::new();
    walk(dir, "", &mut files, &mut plan.settled)?;
    files.sort();

    let mut groups: BTreeMap<(&'static str, String), (ObjectKind, Vec<Mapped>)> = BTreeMap::new();

    for (path, os) in files {
        let file_name = path.rsplit('/').next().unwrap_or(&path);
        let (kind, name, include) = match object_of(file_name) {
            Ok(object) => object,
            Err(reason) => {
                let result = FileResult::settled(Verdict::Skipped, &path, &reason);

                plan.settled.insert(SettledPath::new(path, os), result);
                continue;
            }
        };
        let source = fs::read_to_string(&os)
            .map_err(|error| format!("cannot read: {error}"))
            .map(|text| local_source_lines(&text))
            .and_then(|lines| check_deploy_source(kind, &name, &lines).map(|()| lines));

        groups
            .entry((kind.token(), name))
            .or_insert_with(|| (kind, Vec::new()))
            .1
            .push(Mapped {
                path,
                os,
                include,
                source,
            });
    }

    for ((_, name), (kind, mapped)) in groups {
        settle_object(&mut plan, kind, name, mapped);
    }

    Ok(plan)
}

/// Checks the object only when every file is readable, valid and alone in its slot; otherwise
/// every file of the object is `UNCHECKED`, so no class is checked with a part missing.
fn settle_object(plan: &mut Plan, kind: ObjectKind, name: String, mapped: Vec<Mapped>) {
    let slot = |file: &Mapped| file.include.map(IncludeKind::token);
    // A duplicate slot is reported first: the second file of one slot is a conflict even when its
    // own source would not deploy.
    let reasons: Vec<Option<String>> = mapped
        .iter()
        .enumerate()
        .map(|(index, file)| {
            mapped
                .iter()
                .enumerate()
                .find(|(other_index, other)| *other_index != index && slot(other) == slot(file))
                .map(|(_, other)| format!("same object file as {}", other.path))
                .or_else(|| file.source.as_ref().err().cloned())
        })
        .collect();
    let first_bad = mapped
        .iter()
        .zip(&reasons)
        .find(|(_, reason)| reason.is_some())
        .map(|(file, _)| file.path.clone());

    let Some(first_bad) = first_bad else {
        plan.objects.push(CheckObject {
            kind,
            name,
            files: mapped
                .into_iter()
                .map(|file| CheckFile {
                    path: file.path,
                    include: file.include,
                    lines: file.source.unwrap_or_default(),
                })
                .collect(),
        });
        return;
    };

    for (file, reason) in mapped.into_iter().zip(reasons) {
        let reason =
            reason.unwrap_or_else(|| format!("{first_bad} of the same object is not checked"));

        let result = FileResult::settled(Verdict::Unchecked, &file.path, &reason);

        plan.settled
            .insert(SettledPath::new(file.path, file.os), result);
    }
}

/// Collects every `*.abap` file below `dir` with its relative `/` path and its OS path. A name
/// that is not UTF-8 is settled as `SKIPPED` and, for a directory, not entered.
fn walk(
    dir: &Path,
    prefix: &str,
    files: &mut Vec<(String, PathBuf)>,
    settled: &mut BTreeMap<SettledPath, FileResult>,
) -> Result<(), String> {
    let here = dir.join(prefix);
    let entries =
        fs::read_dir(&here).map_err(|error| format!("cannot read {}: {error}", here.display()))?;

    for entry in entries {
        let entry = entry.map_err(|error| format!("cannot read {}: {error}", here.display()))?;
        let os_name = entry.file_name();
        let kind = entry
            .file_type()
            .map_err(|error| format!("cannot read {}: {error}", entry.path().display()))?;
        let Some(name) = os_name.to_str() else {
            let lossy = os_name.to_string_lossy();
            let path = if prefix.is_empty() {
                lossy.into_owned()
            } else {
                format!("{prefix}/{lossy}")
            };

            if kind.is_dir() || path.ends_with(".abap") {
                let result = FileResult::settled(Verdict::Skipped, &path, "file name is not UTF-8");

                settled.insert(SettledPath::new(path, entry.path()), result);
            }
            continue;
        };
        let path = if prefix.is_empty() {
            name.to_owned()
        } else {
            format!("{prefix}/{name}")
        };

        if kind.is_dir() && !name.starts_with('.') {
            walk(dir, &path, files, settled)?;
        } else if kind.is_file() && name.ends_with(".abap") {
            files.push((path, entry.path()));
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A name that is not UTF-8 is shown lossily, so the display path alone cannot be the key.
    #[test]
    fn two_os_paths_with_one_display_path_keep_two_entries() {
        let display = "zr_\u{fffd}.prog.abap".to_owned();
        let mut settled: BTreeMap<SettledPath, FileResult> = BTreeMap::new();

        for os in ["/a/zr_1.prog.abap", "/a/zr_2.prog.abap"] {
            let result = FileResult::settled(Verdict::Skipped, &display, "file name is not UTF-8");

            settled.insert(SettledPath::new(display.clone(), PathBuf::from(os)), result);
        }

        assert_eq!(settled.len(), 2);
        assert!(
            settled
                .keys()
                .all(|key| key.display() == "zr_\u{fffd}.prog.abap")
        );
    }
}
