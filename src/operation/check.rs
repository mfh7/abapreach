//! `check <dir>`: the syntax check of the abapGit source files below a directory, and of `.abap`
//! files the abapGit rule rejects, which are mapped by the object their source declares, on the
//! server and without saving. The planner maps each file to its object and settles the files that
//! need no server call; then one checkrun per object sends all its files, a class with its local
//! includes.

use crate::adt::check_reply;
use crate::backend::Failure;
use crate::cli::{IncludeKind, ObjectKind};
use crate::domain::Outcome;
use crate::hash::{local_source_lines, normalize, validate_name_within};
use crate::object::{check_deploy_source, context_uri, group_context_uri};
use crate::operation::deploy::checkrun_xml_artifacts;
use crate::operation::func_source::adt_spelling;
use crate::operation::include::{
    CheckContext, Located, ProgTarget, ResolveError, check_context, locate, statements,
};
use crate::operation::ping::{NOT_AUTHORIZED, UNREADABLE_REPLY, reason_of};
use crate::operation::quality::QualityError;
use crate::operation::read::resolve_group;
use crate::transport::{Request, SadtTransport, TransportError};
use std::collections::{BTreeMap, BTreeSet};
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
            lines: vec![one_line(&format!("{word} {path}: {reason}"))],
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

/// The reason of a name the abapGit rule does not recognise; the file is mapped by its source.
const UNKNOWN_NAME: &str = "unknown abapGit name";

/// The reason of a source whose statements declare no object.
const NO_CANDIDATE: &str =
    "cannot tell the object from the source; a class include or an include program needs --map";
/// The reason of a source whose statements declare more than one distinct object.
const SEVERAL_OBJECTS: &str = "the source declares more than one object";

/// The object an abapGit file name stands for: `<name>.prog.abap`, `<name>.intf.abap`,
/// `<name>.clas.abap` and `<name>.clas.<locals_def|locals_imp|macros|testclasses>.abap`; `#`
/// stands for `/` in a namespace. `Err` is the reason of the `SKIPPED` line, except
/// `unknown abapGit name`, for which the file is mapped by its source.
pub fn object_of(file_name: &str) -> Result<(ObjectKind, String, Option<IncludeKind>), String> {
    let stem = file_name.strip_suffix(".abap").ok_or(UNKNOWN_NAME)?;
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
                _ => return Err(UNKNOWN_NAME.to_owned()),
            }),
        ),
        _ => return Err(UNKNOWN_NAME.to_owned()),
    };

    Ok((
        kind,
        parts[0].replace('#', "/").to_ascii_uppercase(),
        include,
    ))
}

/// The function group a `<fg>.fugr.<...>.abap` file name names, `#` read as `/`; `None` for any
/// other file name.
fn file_group(path: &str) -> Option<String> {
    let file_name = path.rsplit('/').next().unwrap_or(path);
    let stem = file_name.strip_suffix(".abap")?;
    let mut parts = stem.split('.');
    let group = parts.next()?;

    match parts.next()? {
        "fugr" => Some(group.replace('#', "/").to_ascii_uppercase()),
        _ => None,
    }
}

/// Reads `os` as UTF-8 source lines; `Err` is the reason of the `cannot read:` line.
fn read_lines(os: &Path) -> Result<Vec<String>, String> {
    fs::read_to_string(os)
        .map_err(|error| format!("cannot read: {error}"))
        .map(|text| local_source_lines(&text))
}

/// Checks source lines for the object `kind` and `name`: the lines, or the reason the file is
/// unchecked. An empty class include is checked as the one comment line `*`, and the file on disk
/// stays empty.
fn checked_source(
    kind: ObjectKind,
    name: &str,
    include: Option<IncludeKind>,
    lines: Vec<String>,
) -> Result<Vec<String>, String> {
    let lines = if kind == ObjectKind::Func {
        adt_spelling(&lines)
    } else {
        lines
    };
    let lines = if include.is_some() && normalize(lines.clone()).is_empty() {
        vec!["*".to_owned()]
    } else {
        lines
    };

    check_deploy_source(kind, name, &lines).map(|()| lines)
}

fn skip_file(plan: &mut Plan, path: String, os: PathBuf, reason: &str) {
    let result = FileResult::settled(Verdict::Skipped, &path, reason);

    plan.settled.insert(SettledPath::new(path, os), result);
}

/// The object a source declares from its complete statements: `REPORT`/`PROGRAM`, a global
/// `CLASS <name> DEFINITION PUBLIC`, a global `INTERFACE <name> PUBLIC` or `FUNCTION <name>`.
/// Words match case-insensitively and the name is the second token, upper-cased. `PUBLIC` must
/// stand right after `DEFINITION` or the interface name, so a local class or interface is not a
/// candidate. `Err` is the reason the file is skipped.
fn detect_object(lines: &[String]) -> Result<(ObjectKind, String), String> {
    let mut found: Option<(ObjectKind, String)> = None;

    for tokens in statements(lines) {
        let Some(candidate) = candidate_of(&tokens) else {
            continue;
        };

        match found.as_ref() {
            Some(seen) if *seen != candidate => return Err(SEVERAL_OBJECTS.to_owned()),
            Some(_) => continue,
            None => {}
        }
        found = Some(candidate);
    }

    match found {
        None => Err(NO_CANDIDATE.to_owned()),
        Some(candidate) => Ok(candidate),
    }
}

/// One candidate object of one statement, if the statement declares one.
fn candidate_of(tokens: &[String]) -> Option<(ObjectKind, String)> {
    let word = |index: usize, expected: &str| {
        tokens
            .get(index)
            .is_some_and(|token| token.eq_ignore_ascii_case(expected))
    };
    let token = tokens.get(1)?;

    // An assignment such as `function = 1.` names a variable, not an object.
    if starts_with_assignment_operator(token) {
        return None;
    }

    let name = token.to_ascii_uppercase();

    if word(0, "REPORT") || word(0, "PROGRAM") {
        Some((ObjectKind::Prog, name))
    } else if word(0, "FUNCTION") {
        Some((ObjectKind::Func, name))
    } else if word(0, "CLASS") && word(2, "DEFINITION") && word(3, "PUBLIC") {
        Some((ObjectKind::Clas, name))
    } else if word(0, "INTERFACE") && word(2, "PUBLIC") {
        Some((ObjectKind::Intf, name))
    } else {
        None
    }
}

/// Whether `token` begins with an ABAP assignment operator (`=`, `+=`, `-=`, `*=`, `/=`,
/// `&&=` or `?=`), so a statement such as `function = 1.` assigns to a variable. `=>` is a
/// selector and `==` is not an assignment.
fn starts_with_assignment_operator(token: &str) -> bool {
    const OPERATORS: [&str; 7] = ["&&=", "?=", "+=", "-=", "*=", "/=", "="];

    OPERATORS.iter().any(|operator| {
        token
            .strip_prefix(operator)
            .is_some_and(|rest| !rest.starts_with('=') && !rest.starts_with('>'))
    })
}

/// Walks `dir` (hidden directories and symbolic links below it are not followed), maps every
/// `*.abap` file and reads it. An object with one unchecked file is not checked at all. `Err` is
/// a refusal: a directory cannot be read.
pub fn plan(dir: &Path) -> Result<Plan, String> {
    plan_dir(dir, None)
}

/// Like [`plan`], with the map file `map`: a mapped file is the object the map names and every
/// other file keeps the rule of [`plan`]. `Err` is a refusal: a directory or the map cannot be
/// read, or a map line is bad.
pub fn plan_with_map(dir: &Path, map: &Path) -> Result<Plan, String> {
    plan_dir(dir, Some(map))
}

/// The path is the exact relative path `walk` builds, not the printed one.
struct MapEntry {
    path: String,
    kind: ObjectKind,
    name: String,
    include: Option<IncludeKind>,
}

fn plan_dir(dir: &Path, map: Option<&Path>) -> Result<Plan, String> {
    let mut plan = Plan::default();
    let mut files = Vec::new();
    walk(dir, "", &mut files, &mut plan.settled).map_err(|message| {
        if map.is_some() {
            one_line(&message)
        } else {
            message
        }
    })?;
    files.sort();

    let mapped = match map {
        Some(map) => read_map(map, dir, &files).map_err(|message| one_line(&message))?,
        None => BTreeMap::new(),
    };

    let mut groups: BTreeMap<(&'static str, String), (ObjectKind, Vec<Mapped>)> = BTreeMap::new();

    for (path, os) in files {
        let (kind, name, include, source) = if let Some(entry) = mapped.get(&path) {
            let source = read_lines(&os)
                .and_then(|lines| checked_source(entry.kind, &entry.name, entry.include, lines));

            (entry.kind, entry.name.clone(), entry.include, source)
        } else {
            let file_name = path.rsplit('/').next().unwrap_or(&path);
            match object_of(file_name) {
                Ok((kind, name, include)) => {
                    let source = read_lines(&os)
                        .and_then(|lines| checked_source(kind, &name, include, lines));
                    (kind, name, include, source)
                }
                Err(reason) if reason == UNKNOWN_NAME => {
                    let lines = match read_lines(&os) {
                        Ok(lines) => lines,
                        Err(reason) => {
                            skip_file(&mut plan, path, os, &reason);
                            continue;
                        }
                    };
                    match detect_object(&lines) {
                        Ok((kind, name))
                            if kind == ObjectKind::Func || file_group(&path).is_none() =>
                        {
                            let source = checked_source(kind, &name, None, lines);
                            (kind, name, None, source)
                        }
                        Ok(_) => {
                            skip_file(&mut plan, path, os, NO_CANDIDATE);
                            continue;
                        }
                        Err(reason) => {
                            skip_file(&mut plan, path, os, &reason);
                            continue;
                        }
                    }
                }
                Err(reason) => {
                    skip_file(&mut plan, path, os, &reason);
                    continue;
                }
            }
        };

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

/// Reads the map file `map` and returns its entries by path; `Err` is the refusal of the first
/// bad line in map order, or of the map file itself.
fn read_map(
    map: &Path,
    dir: &Path,
    files: &[(String, PathBuf)],
) -> Result<BTreeMap<String, MapEntry>, String> {
    let text = fs::read_to_string(map)
        .map_err(|error| format!("cannot read {}: {error}", map.display()))?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let walked: BTreeSet<&str> = files.iter().map(|(path, _)| path.as_str()).collect();
    let mut mapped: BTreeMap<String, MapEntry> = BTreeMap::new();
    let mut mapped_at: BTreeMap<String, usize> = BTreeMap::new();

    for (index, line) in text.lines().enumerate() {
        let line_no = index + 1;
        let Some(entry) = parse_map_line(line_no, line)? else {
            continue;
        };

        if hidden_part(&entry.path) {
            return Err(format!(
                "map line {line_no}: {} lies under a hidden directory",
                entry.path
            ));
        }

        if let Some(earlier) = mapped_at.get(&entry.path) {
            return Err(format!(
                "map line {line_no}: {} is already mapped on line {earlier}",
                entry.path
            ));
        }

        if !walked.contains(entry.path.as_str()) {
            return Err(format!(
                "map line {line_no}: no such file below {}: {}",
                dir.display(),
                entry.path
            ));
        }

        mapped_at.insert(entry.path.clone(), line_no);
        mapped.insert(entry.path.clone(), entry);
    }

    Ok(mapped)
}

/// Whether a directory part of `path` starts with `.` and is neither `.` nor `..`.
fn hidden_part(path: &str) -> bool {
    path.split('/')
        .rev()
        .skip(1)
        .any(|part| part.starts_with('.') && part != "." && part != "..")
}

/// Parses one map line: `None` for a blank line, `Err` for a refusal.
fn parse_map_line(line_no: usize, line: &str) -> Result<Option<MapEntry>, String> {
    let line = line.trim_start();

    if line.is_empty() {
        return Ok(None);
    }

    let expected = || format!("map line {line_no}: expected <path>.abap <KIND> <NAME> [<include>]");
    let Some(end) = path_end(line) else {
        return Err(expected());
    };
    let path = &line[..end];
    let fields: Vec<&str> = line[end..].split_whitespace().collect();

    if fields.len() < 2 || fields.len() > 3 {
        return Err(expected());
    }

    let kind = match fields[0] {
        "PROG" => ObjectKind::Prog,
        "CLAS" => ObjectKind::Clas,
        "INTF" => ObjectKind::Intf,
        "FUNC" => ObjectKind::Func,
        other => {
            return Err(format!(
                "map line {line_no}: unknown KIND {other}; use PROG, CLAS, INTF or FUNC"
            ));
        }
    };
    let include = match fields.get(2) {
        None => None,
        Some(word) => {
            let include = match *word {
                "CCDEF" => IncludeKind::Ccdef,
                "CCIMP" => IncludeKind::Ccimp,
                "CCMAC" => IncludeKind::Ccmac,
                "CCAU" => IncludeKind::Ccau,
                other => {
                    return Err(format!(
                        "map line {line_no}: unknown include {other}; use CCDEF, CCIMP, CCMAC or CCAU"
                    ));
                }
            };

            if kind != ObjectKind::Clas {
                return Err(format!(
                    "map line {line_no}: only a CLAS line takes an include"
                ));
            }

            Some(include)
        }
    };
    let name = fields[1].to_ascii_uppercase();

    validate_name_within(&name, kind.max_name())
        .map_err(|error| format!("map line {line_no}: {error}"))?;

    Ok(Some(MapEntry {
        path: path.to_owned(),
        kind,
        name,
        include,
    }))
}

/// The end of the `<path>.abap` of a map line: the first `.abap` followed by whitespace.
fn path_end(line: &str) -> Option<usize> {
    let mut from = 0;

    while let Some(index) = line[from..].find(".abap") {
        let end = from + index + ".abap".len();

        if line[end..].starts_with(char::is_whitespace) {
            return Some(end);
        }

        from = end;
    }

    None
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

/// The reason of an object the server does not have: unchecked, nothing is written (D-507 F1).
const MISSING: &str = "object does not exist";

/// The largest reply body that is parsed and the most messages printed for one file. The reply
/// is read in full before this limit applies, so it bounds parsing, not reading. The messages
/// beyond the cap are counted in one line and still decide the verdict (architect proposals).
const MAX_REPLY: usize = 4 * 1024 * 1024;
const MAX_MESSAGES: usize = 100;

/// The reason of every object after a request that failed once it was sent: nothing more is sent.
const NOT_SENT: &str = "not checked: the connection failed";
/// Reported on the current file when a group search stops the run.
const GROUP_SEARCH_FAILED: &str = "the check failed: the function group search failed";
/// Reported on the current file when an include lookup stops the run.
const INCLUDE_LOOKUP_FAILED: &str = "the check failed: the include lookup failed";

/// How a failed include lookup ends: returned for the route, unchecked with the run going on, or
/// a stop of the run for this object and every later one.
enum LookupFailure {
    Route(TransportError),
    Unchecked(String),
    Failed(String),
}

fn lookup_failure(error: ResolveError, answered: bool) -> LookupFailure {
    match error {
        ResolveError::Transport(error) => {
            let failure = Failure::from(&error);
            let unsent = matches!(error, TransportError::PreSendConnectivity(_));

            if !answered && (unsent || failure == Failure::Authorization) {
                LookupFailure::Route(error)
            } else if failure == Failure::Authorization {
                LookupFailure::Failed(format!("the check failed: {NOT_AUTHORIZED}"))
            } else {
                LookupFailure::Failed(INCLUDE_LOOKUP_FAILED.to_owned())
            }
        }
        ResolveError::Status { what, status } => {
            LookupFailure::Unchecked(format!("{what}: HTTP {status}"))
        }
        ResolveError::Stop(message) => LookupFailure::Unchecked(message),
    }
}

type Checked = Vec<(String, FileResult)>;

/// Returns the finished outcome when no object needs a request, such as a plan of namespaced
/// classes only, so the command opens no connection; `None` when an object goes to the server.
pub fn offline(plan: &Plan) -> Option<Outcome> {
    let mut checked = Vec::new();

    for object in &plan.objects {
        if let Some(reason) = namespaced_func(object) {
            checked.extend(unchecked(object, &reason));
            continue;
        }

        if let Some(reason) = namespaced_include(object) {
            checked.extend(unchecked(object, &reason));
            continue;
        }

        if object.kind == ObjectKind::Func {
            return None;
        }

        match uris(object, None) {
            Ok(_) => return None,
            Err(reason) => checked.extend(unchecked(object, &reason)),
        }
    }

    Some(finish(plan, checked))
}

/// Checks every object of `plan`, one checkrun each. A first request that fails unsent is
/// returned for the route; any later failure leaves the rest `UNCHECKED`, with no retry.
pub fn run(transport: &mut dyn SadtTransport, plan: &Plan) -> Result<Outcome, QualityError> {
    let mut checked = Vec::new();
    let (mut answered, mut failed) = (false, false);

    for object in &plan.objects {
        if let Some(reason) = namespaced_func(object) {
            checked.extend(unchecked(object, &reason));
            continue;
        }

        if let Some(reason) = namespaced_include(object) {
            checked.extend(unchecked(object, &reason));
            continue;
        }

        let mut include_main: Option<String> = None;
        let mut include_group: Option<String> = None;
        let group = if object.kind == ObjectKind::Func {
            if failed {
                checked.extend(unchecked(object, NOT_SENT));
                continue;
            }

            match resolve_group(transport, &object.name, None) {
                Ok(group) => {
                    answered = true;

                    if let Some(file_group) = file_group(&object.files[0].path) {
                        let resolved = group.replace("%2F", "/");

                        if file_group != resolved {
                            let reason = format!(
                                "the file name says function group {file_group}, but {} is in {resolved}",
                                object.name
                            );
                            checked.extend(unchecked(object, &reason));
                            continue;
                        }
                    }

                    Some(group)
                }
                Err(error) if error.failure == Failure::Validation => {
                    answered = true;
                    checked.extend(unchecked(object, &error.message));
                    continue;
                }
                Err(error)
                    if !answered
                        && matches!(
                            error.failure,
                            Failure::PreSendConnectivity | Failure::Authorization
                        ) =>
                {
                    return Err(QualityError::Failed {
                        failure: error.failure,
                        message: error.message,
                    });
                }
                Err(error) => {
                    failed = true;
                    let reason = if error.failure == Failure::Authorization {
                        format!("the check failed: {NOT_AUTHORIZED}")
                    } else {
                        GROUP_SEARCH_FAILED.to_owned()
                    };
                    checked.extend(unchecked(object, &reason));
                    continue;
                }
            }
        } else {
            if object.kind == ObjectKind::Prog && !is_program_source(object) {
                if failed {
                    checked.extend(unchecked(object, NOT_SENT));
                    continue;
                }

                let context = locate(transport, &object.name).and_then(|located| match located {
                    Located::Found(target) if target.is_include() => {
                        check_context(transport, &object.name).map(Some)
                    }
                    _ => Ok(None),
                });

                match context {
                    Ok(Some(CheckContext::Main(main))) => {
                        answered = true;
                        include_main = Some(main);
                    }
                    Ok(Some(CheckContext::Group(group))) => {
                        answered = true;
                        include_group = Some(group);
                    }
                    Ok(Some(CheckContext::NoReference)) => {
                        answered = true;
                        checked.extend(unchecked(object, "the include has no main program"));
                        continue;
                    }
                    Ok(Some(CheckContext::NoUsableReference)) => {
                        answered = true;
                        checked.extend(unchecked(object, "the include has no usable main program"));
                        continue;
                    }
                    Ok(Some(CheckContext::Unreadable)) => {
                        answered = true;
                        checked.extend(unchecked(object, UNREADABLE_REPLY));
                        continue;
                    }
                    Ok(None) => {
                        answered = true;
                    }
                    Err(error) => match lookup_failure(error, answered) {
                        LookupFailure::Route(error) => {
                            return Err(QualityError::from_transport(&error));
                        }
                        LookupFailure::Unchecked(reason) => {
                            answered = true;
                            checked.extend(unchecked(object, &reason));
                            continue;
                        }
                        LookupFailure::Failed(reason) => {
                            failed = true;
                            checked.extend(unchecked(object, &reason));
                            continue;
                        }
                    },
                }
            }

            None
        };

        let (uri, sources) = if let Some(main) = include_main.as_deref() {
            (
                context_uri(&object.name, main),
                vec![ProgTarget::include(&object.name).source_uri()],
            )
        } else if let Some(group) = include_group.as_deref() {
            (
                group_context_uri(&object.name, group),
                vec![ProgTarget::include(&object.name).source_uri()],
            )
        } else {
            match uris(object, group.as_deref()) {
                Ok(uris) => uris,
                Err(reason) => {
                    checked.extend(unchecked(object, &reason));
                    continue;
                }
            }
        };

        if failed {
            checked.extend(unchecked(object, NOT_SENT));
            continue;
        }

        match transport.request(checkrun_request(object, &uri, &sources)) {
            Ok(response) => {
                answered = true;
                checked.extend(results(
                    object,
                    &sources,
                    include_main.is_some() || include_group.is_some(),
                    response.status,
                    &response.body,
                ));
            }
            Err(error) if !answered && !error.was_sent() => {
                return Err(QualityError::from_transport(&error));
            }
            Err(error) => {
                failed = true;
                checked.extend(unchecked(
                    object,
                    &format!("the check failed: {}", reason_of(&error)),
                ));
            }
        }
    }

    Ok(finish(plan, checked))
}

/// Whether the source declares a program (`REPORT` or `PROGRAM`), which keeps today's program
/// path, rather than an include the server must locate.
fn is_program_source(object: &CheckObject) -> bool {
    object
        .files
        .first()
        .is_some_and(|file| matches!(detect_object(&file.lines), Ok((ObjectKind::Prog, _))))
}

/// A namespaced function module has no verified path; the refusal text is the object contract's.
fn namespaced_func(object: &CheckObject) -> Option<String> {
    if object.kind != ObjectKind::Func || !object.name.starts_with('/') {
        return None;
    }

    object.kind.object_uri(&object.name, Some("")).err()
}

/// A namespaced program include has no verified source path; a program source keeps its path.
fn namespaced_include(object: &CheckObject) -> Option<String> {
    if object.kind != ObjectKind::Prog || !object.name.starts_with('/') || is_program_source(object)
    {
        return None;
    }

    Some(format!(
        "a namespaced include has no verified source path yet: {}",
        object.name
    ))
}

fn unchecked(object: &CheckObject, reason: &str) -> Checked {
    object
        .files
        .iter()
        .map(|file| {
            (
                file.path.clone(),
                FileResult::settled(Verdict::Unchecked, &file.path, reason),
            )
        })
        .collect()
}

/// Returns `text` with each control character, such as a decoded `&#10;` or a newline in a
/// directory name, and U+2028 and U+2029 turned into a space, so a printed line stays one line.
fn one_line(text: &str) -> String {
    text.replace(
        |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'),
        " ",
    )
}

/// Returns the object URI and the source URI of each file; `Err` is the reason no request is sent.
fn uris(object: &CheckObject, group: Option<&str>) -> Result<(String, Vec<String>), String> {
    let uri = object.kind.object_uri(&object.name, group)?;
    let sources = object
        .files
        .iter()
        .map(|file| object.kind.source_uri(&object.name, group, file.include))
        .collect::<Result<Vec<_>, _>>()?;

    Ok((uri, sources))
}

fn checkrun_request(object: &CheckObject, uri: &str, sources: &[String]) -> Request {
    let artifacts: Vec<(&str, &[String])> = sources
        .iter()
        .zip(&object.files)
        .map(|(source, file)| (source.as_str(), file.lines.as_slice()))
        .collect();
    let mut request = Request::post(
        "/sap/bc/adt/checkruns?reporters=abapCheckRun",
        checkrun_xml_artifacts(uri, &artifacts).into_bytes(),
    );

    for header in ["Content-Type", "Accept"] {
        request
            .headers
            .insert(header.to_owned(), "application/*".to_owned());
    }

    request
}

/// Maps one answered checkrun to the results of its files; an include only shows its own
/// messages and the errors of other objects, each named after the object before `/source/main`.
fn results(
    object: &CheckObject,
    sources: &[String],
    include: bool,
    status: u16,
    body: &[u8],
) -> Checked {
    if status != 200 {
        return unchecked(object, &format!("the check answered HTTP {status}"));
    }

    if body.len() > MAX_REPLY {
        return unchecked(
            object,
            &format!("the reply is larger than {MAX_REPLY} bytes"),
        );
    }

    let Ok(reply) = check_reply(body) else {
        return unchecked(object, UNREADABLE_REPLY);
    };

    if let Some((_, text)) = reply
        .reports
        .iter()
        .find(|(status, _)| status == "notProcessed")
    {
        // A missing class answers "Resource CLASS <name> does not exist." (probe T-172).
        return if text.contains("does not exist") {
            unchecked(object, MISSING)
        } else {
            unchecked(object, &format!("not processed: {text}"))
        };
    }

    // A message goes to the file whose source URI its location starts with; any other one to
    // the main source, or to the first file of an object without it.
    let fallback = object
        .files
        .iter()
        .position(|file| file.include.is_none())
        .unwrap_or(0);
    let mut lines: Vec<Vec<String>> = vec![Vec::new(); object.files.len()];
    let mut dropped = vec![0usize; object.files.len()];
    let mut errors = vec![false; object.files.len()];

    for (location, message) in reply.messages {
        let path = location.split(['?', '#']).next().unwrap_or_default();
        let foreign = if include && !is_own_include_path(path, &object.name) {
            include_object_of(path)
        } else {
            None
        };

        if foreign.is_some() && !message.is_error() {
            continue;
        }

        let index = if include {
            fallback
        } else {
            let location = location.to_ascii_lowercase();

            sources
                .iter()
                .position(|source| location.starts_with(&source.to_ascii_lowercase()))
                .unwrap_or(fallback)
        };

        errors[index] |= message.is_error();

        let rendered = match foreign {
            Some(object) => format!("E {object} row {}: {}", message.row, message.text),
            None => message.render(),
        };

        if lines[index].len() < MAX_MESSAGES {
            lines[index].push(one_line(&rendered));
        } else {
            dropped[index] += 1;
        }
    }

    object
        .files
        .iter()
        .zip(lines.into_iter().zip(dropped.into_iter().zip(errors)))
        .map(|(file, (mut lines, (dropped, error)))| {
            let verdict = if error { Verdict::Error } else { Verdict::Ok };

            if dropped > 0 {
                lines.push(format!("... {dropped} more messages not shown"));
            }

            lines.push(one_line(&format!(
                "{} {}",
                if error { "ERROR" } else { "OK" },
                file.path
            )));
            (file.path.clone(), FileResult { verdict, lines })
        })
        .collect()
}

/// Whether `path` ends in `/includes/<include>/source/main`, in the program form or the
/// function group form, any case.
fn is_own_include_path(path: &str, include: &str) -> bool {
    let path = path.to_ascii_lowercase();
    let name = include.to_ascii_lowercase();
    let encoded = name.replace('/', "%2f");

    path.ends_with(&format!("/includes/{name}/source/main"))
        || path.ends_with(&format!("/includes/{encoded}/source/main"))
}

/// The path segment before `/source/main`, upper case and `%2f` read as `/`; `None` when the
/// path holds no `/source/main`.
fn include_object_of(path: &str) -> Option<String> {
    let lower = path.to_ascii_lowercase();
    let (start, _) = lower.match_indices("/source/main").find(|(start, _)| {
        let end = start + "/source/main".len();

        lower[end..].is_empty() || lower[end..].starts_with('/')
    })?;
    let segment = path.get(..start)?.rsplit('/').next().unwrap_or_default();

    Some(
        segment
            .replace("%2f", "/")
            .replace("%2F", "/")
            .to_ascii_uppercase(),
    )
}

/// Returns the settled and the checked files in display path order, the `SUMMARY:` line and the
/// exit code: 1 with any error, else 2 with any unchecked file, else 0.
pub fn finish(plan: &Plan, checked: Checked) -> Outcome {
    let mut results: Vec<(String, FileResult)> = plan
        .settled
        .iter()
        .map(|(path, result)| (path.display().to_owned(), result.clone()))
        .chain(checked)
        .collect();

    // Stable: two settled files with one lossy display path keep their OS path order.
    results.sort_by(|left, right| left.0.cmp(&right.0));

    let count = |verdict| {
        results
            .iter()
            .filter(|(_, result)| result.verdict == verdict)
            .count()
    };
    let (errors, unchecked) = (count(Verdict::Error), count(Verdict::Unchecked));
    let mut stdout: Vec<String> = results
        .iter()
        .flat_map(|(_, result)| result.lines.iter().cloned())
        .collect();

    stdout.push(format!(
        "SUMMARY: {} files, {errors} with errors, {unchecked} unchecked",
        results.len()
    ));

    Outcome {
        status: None,
        exit: if errors > 0 {
            1
        } else if unchecked > 0 {
            2
        } else {
            0
        },
        stdout: stdout.join("\n"),
        stderr: String::new(),
    }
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
