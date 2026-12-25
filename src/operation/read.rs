//! Reading the active source of one object: PROG, FUNC, CLAS (main or one local include) and
//! INTF. The read is descriptor-based: the object contract supplies the source URI and the
//! parent identity, so every kind follows the same overwrite, normalization, hash and
//! classification rules.

use crate::adt::{function_group_of, function_group_search_uri, package_of};
use crate::backend::Failure;
use crate::cli::{IncludeKind, LineRange, ObjectKind, Owner};
use crate::config::{Connection, tls_warning};
use crate::domain::{Outcome, Status};
use crate::hash::{normalize, source_hash, validate_name_within};
use crate::object::{check_group_match, class_read_uri};
use crate::operation::include::{ResolveError, locate_properties, resolve_main};
use crate::operation::read_table::{ReadTableError, TableData, fetch};
use crate::operation::text::squeeze;
use crate::transport::{Request, Response, SadtTransport, TransportError};
use std::fs;
use std::path::Path;

const SEARCH_ACCEPT: &str = "application/*";

pub(crate) type PackageResult = Result<String, String>;
fn insert_before_hash(stdout: &str, line: &str) -> String {
    match stdout.rfind("\nhash ") {
        Some(index) => format!("{}\n{line}\n{}", &stdout[..index], &stdout[index + 1..]),
        None => format!("{stdout}\n{line}"),
    }
}
/// The `W:` line of a package that could not be read.
pub(crate) fn package_warning(reason: &str) -> String {
    format!("W: package not read: {}", squeeze(reason))
}
pub(crate) fn stamp_package(stdout: &str, package: PackageResult) -> (String, Option<String>) {
    match package {
        Ok(value) => (
            insert_before_hash(stdout, &format!("package {value}")),
            None,
        ),
        Err(reason) => (stdout.to_owned(), Some(package_warning(&reason))),
    }
}
pub(crate) fn with_package(mut outcome: Outcome, package: PackageResult) -> Outcome {
    let (stdout, warning) = stamp_package(&outcome.stdout, package);
    outcome.stdout = stdout;
    if let Some(warning) = warning {
        if !outcome.stderr.is_empty() {
            outcome.stderr.push('\n');
        }
        outcome.stderr.push_str(&warning);
    }
    outcome
}
pub(crate) fn package_value(raw: &str) -> PackageResult {
    let value = squeeze(raw);
    if value.is_empty() {
        Err("the package value is empty".to_owned())
    } else {
        Ok(value)
    }
}
fn preview_tadir(
    transport: &mut dyn SadtTransport,
    condition: &str,
    rows: u32,
) -> Result<TableData, String> {
    let body = format!("SELECT DEVCLASS FROM TADIR WHERE {condition}");
    match fetch(transport, "TADIR", &body, rows) {
        Ok(data) => Ok(data),
        Err(ReadTableError::Rejected(message) | ReadTableError::Failed { message, .. }) => {
            Err(message)
        }
    }
}
fn tadir_query(
    transport: &mut dyn SadtTransport,
    object: &str,
    name: &str,
    rows: u32,
) -> Result<TableData, String> {
    let name = name.to_ascii_uppercase();
    validate_name_within(&name, 40).map_err(|error| format!("cannot query TADIR: {error}"))?;
    preview_tadir(
        transport,
        &format!("PGMID = 'R3TR' AND {object} AND OBJ_NAME = '{name}'"),
        rows,
    )
}
pub(crate) fn tadir_package(
    transport: &mut dyn SadtTransport,
    object: &str,
    name: &str,
) -> PackageResult {
    let data = tadir_query(transport, &format!("OBJECT = '{object}'"), name, 1)?;
    let Some(value) = data.rows.first().and_then(|row| row.first()) else {
        return Err(if data.rows.is_empty() {
            "no TADIR row"
        } else {
            "TADIR returned no DEVCLASS"
        }
        .to_owned());
    };
    package_value(value)
}
pub(crate) fn tadir_text_package(
    transport: &mut dyn SadtTransport,
    name: &str,
    owner: Option<Owner>,
) -> PackageResult {
    let object = match owner {
        Some(owner) => format!("OBJECT = '{}'", owner.token()),
        None => "OBJECT IN ( 'PROG', 'CLAS', 'FUGR' )".to_owned(),
    };
    let data = tadir_query(transport, &object, name, 2)?;
    match data.rows.as_slice() {
        [row] => match row.first() {
            Some(value) => package_value(value),
            None => Err("TADIR returned no DEVCLASS".to_owned()),
        },
        [] => Err("no TADIR row".to_owned()),
        _ => Err("more than one TADIR row".to_owned()),
    }
}
fn include_package_of(body: &[u8]) -> Option<String> {
    package_of(std::str::from_utf8(body).ok()?).ok().flatten()
}
/// The class-state probe of a freshly created class: its source and metadata answer HTTP 500
/// until the first PUT, while `objectstructure` answers 200 in that state.
pub(crate) const OBJECT_STRUCTURE: &str =
    "objectstructure?version=active&withShortDescriptions=true";

/// A failed read with the routing class that decides whether a fallback is allowed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReadError {
    pub failure: Failure,
    pub message: String,
    /// A local rule rejected the command: exit 2 with `STOP:`, not a failed read.
    pub stop: bool,
}

impl ReadError {
    fn validation(message: String) -> Self {
        Self {
            failure: Failure::Validation,
            message,
            stop: false,
        }
    }

    /// A rule of the object contract that only the server resolution can break, such as a
    /// `--fugr` that names another group than the module's.
    fn stop(message: String) -> Self {
        Self {
            stop: true,
            ..Self::validation(message)
        }
    }

    fn from_transport(error: &TransportError) -> Self {
        Self {
            failure: Failure::from(error),
            message: error.to_string(),
            stop: false,
        }
    }
}

/// What to read: the kind, its name, the function group of a FUNC, the class include, the
/// optional line interval, and the `--main` program of a `PROG` include.
#[derive(Clone, Copy, Debug)]
pub struct ReadTarget<'a> {
    pub kind: ObjectKind,
    pub name: &'a str,
    pub group: Option<&'a str>,
    pub include: Option<IncludeKind>,
    pub lines: Option<LineRange>,
    pub main: Option<&'a str>,
}

impl<'a> ReadTarget<'a> {
    pub fn new(kind: ObjectKind, name: &'a str) -> Self {
        Self {
            kind,
            name,
            group: None,
            include: None,
            lines: None,
            main: None,
        }
    }

    pub fn group(mut self, group: Option<&'a str>) -> Self {
        self.group = group;

        self
    }

    pub fn include(mut self, include: Option<IncludeKind>) -> Self {
        self.include = include;

        self
    }

    pub fn lines(mut self, lines: Option<LineRange>) -> Self {
        self.lines = lines;

        self
    }

    pub fn main(mut self, main: Option<&'a str>) -> Self {
        self.main = main;

        self
    }
}

/// `A-B`, one-based and inclusive, of the whole source. An interval past the end returns the
/// remainder, which may be empty: a partial file is never a deployable source.
pub fn project_lines(lines: &[String], range: Option<LineRange>) -> Vec<String> {
    let Some(range) = range else {
        return lines.to_vec();
    };
    let start = range.start - 1;

    if start >= lines.len() {
        return Vec::new();
    }

    let end = range.end.min(lines.len());

    lines[start..end].to_vec()
}

pub struct ReadProg;

impl ReadProg {
    /// A PROG read, with the message-only result the M1 callers use.
    pub fn run(
        transport: &mut dyn SadtTransport,
        name: &str,
        output: &Path,
        force: bool,
        connection: Option<&Connection>,
    ) -> Result<Outcome, String> {
        let target = ReadTarget::new(ObjectKind::Prog, name);

        Self::run_target_classified(transport, target, output, force, connection)
            .map_err(|error| error.message)
    }

    /// A PROG read with the routing class of a failure.
    pub fn run_classified(
        transport: &mut dyn SadtTransport,
        name: &str,
        output: &Path,
        force: bool,
        connection: Option<&Connection>,
    ) -> Result<Outcome, ReadError> {
        let target = ReadTarget::new(ObjectKind::Prog, name);

        Self::run_target_classified(transport, target, output, force, connection)
    }

    pub fn run_target(
        transport: &mut dyn SadtTransport,
        target: ReadTarget<'_>,
        output: &Path,
        force: bool,
        connection: Option<&Connection>,
    ) -> Result<Outcome, String> {
        Self::run_target_classified(transport, target, output, force, connection)
            .map_err(|error| error.message)
    }

    /// The normalized active source of the target; `target.lines` is not applied. It sends no
    /// package preview: `--version` and `dump` read through it.
    pub fn fetch_lines(
        transport: &mut dyn SadtTransport,
        target: ReadTarget<'_>,
    ) -> Result<Vec<String>, ReadError> {
        Ok(fetch_target(transport, target)?.0)
    }

    pub fn run_target_classified(
        transport: &mut dyn SadtTransport,
        target: ReadTarget<'_>,
        output: &Path,
        force: bool,
        connection: Option<&Connection>,
    ) -> Result<Outcome, ReadError> {
        // A partial file must never be deployed as the full source.
        let to_stdout = target.lines.is_some();

        if to_stdout && output != Path::new("-") {
            return Err(ReadError::validation(
                "--lines requires OUT to be '-' (stdout)".to_owned(),
            ));
        }

        if !to_stdout && output.exists() && !force {
            return Err(ReadError::validation(format!(
                "{} already exists; use --force to overwrite",
                output.display()
            )));
        }

        let (lines, package) = fetch_and_package(transport, target)?;
        let outcome = emit_lines(&lines, target.lines, output, connection)?;

        Ok(with_package(outcome, package))
    }
}

/// The normalized source and its package, read on the same transport; a package failure is a
/// value for the caller to report, never a failed read.
pub(crate) fn fetch_and_package(
    transport: &mut dyn SadtTransport,
    target: ReadTarget<'_>,
) -> Result<(Vec<String>, PackageResult), ReadError> {
    let (lines, source) = fetch_target(transport, target)?;
    let package = match source {
        PackageSource::Known(package) => package,
        PackageSource::Tadir { object, name } => tadir_package(transport, object, &name),
    };

    Ok((lines, package))
}

/// Where the package of a fetched source comes from: a value already known, or a TADIR lookup.
enum PackageSource {
    Known(PackageResult),
    Tadir { object: &'static str, name: String },
}

fn fetch_target(
    transport: &mut dyn SadtTransport,
    target: ReadTarget<'_>,
) -> Result<(Vec<String>, PackageSource), ReadError> {
    let name = target.name;
    let group = match target.kind {
        ObjectKind::Func => Some(resolve_group(transport, name, target.group)?),
        _ => None,
    };
    let uri = target
        .kind
        .source_uri(name, group.as_deref(), target.include)
        .map_err(ReadError::validation)?;

    if target.kind == ObjectKind::Prog {
        let (response, include_package) = read_prog(transport, &uri, name, target.main)?;
        let lines = normalize_of(response, target.kind, name, target.include)?;
        let source = match include_package {
            Some(package) => PackageSource::Known(package_value(&package)),
            None => PackageSource::Tadir {
                object: "PROG",
                name: name.to_owned(),
            },
        };

        return Ok((lines, source));
    }

    let kind = target.kind;
    let response = read_source(transport, &uri, kind, name, target.include)?;
    let lines = normalize_of(response, kind, name, target.include)?;
    let source = match kind {
        ObjectKind::Func => PackageSource::Tadir {
            object: "FUGR",
            name: group.as_deref().unwrap_or(name).to_owned(),
        },
        ObjectKind::Clas => PackageSource::Tadir {
            object: "CLAS",
            name: name.to_owned(),
        },
        ObjectKind::Intf => PackageSource::Tadir {
            object: "INTF",
            name: name.to_owned(),
        },
        ObjectKind::Prog => unreachable!("the PROG branch returned above"),
    };

    Ok((lines, source))
}

/// Writes the source to `output`, or for a line interval prints it, and reports lines and hash.
pub fn emit_lines(
    lines: &[String],
    range: Option<LineRange>,
    output: &Path,
    connection: Option<&Connection>,
) -> Result<Outcome, ReadError> {
    let to_stdout = range.is_some();
    let projected = project_lines(lines, range);

    if !to_stdout {
        write_source(output, &projected)?;
    }

    let mut report = match range {
        Some(range) => format!(
            "{} lines -> - (lines {}-{})",
            projected.len(),
            range.start,
            range.end
        ),
        None => format!("{} lines -> {}", projected.len(), output.display()),
    };

    report.push_str(&format!("\nhash {}", source_hash(lines)));

    // The partial source is printed instead of written: a projected file could be deployed
    // as if it were the whole source.
    let mut stdout = if to_stdout {
        let mut block = projected.join("\n");

        if !block.is_empty() {
            block.push('\n');
        }

        report.insert_str(0, &block);
        report
    } else {
        report
    };

    if let Some(warning) = connection.and_then(tls_warning) {
        stdout = format!("{warning}\n{stdout}");
    }

    Ok(Outcome {
        status: Some(Status::Active),
        exit: 0,
        stdout,
        stderr: String::new(),
    })
}

/// The function group of a FUNC: `--fugr` when it was supplied, otherwise the server resolution.
/// A supplied group that differs from the resolved one is a `STOP`, never a fallback.
pub(crate) fn resolve_group(
    transport: &mut dyn SadtTransport,
    name: &str,
    supplied: Option<&str>,
) -> Result<String, ReadError> {
    let mut request = Request::get(function_group_search_uri(name));
    request
        .headers
        .insert("Accept".to_owned(), SEARCH_ACCEPT.to_owned());
    let response = transport
        .request(request)
        .map_err(|error| ReadError::from_transport(&error))?;

    if let Some(error) = response.authorization_failure() {
        return Err(ReadError::from_transport(&error));
    }

    if response.status != 200 {
        return Err(ReadError::validation(format!(
            "cannot resolve the function group of {name}: HTTP {}",
            response.status
        )));
    }

    let xml = String::from_utf8(response.body)
        .map_err(|error| ReadError::validation(format!("search response is not UTF-8: {error}")))?;
    let resolved = function_group_of(&xml, name)
        .map_err(|error| {
            ReadError::validation(format!("cannot parse the search response: {error}"))
        })?
        .ok_or_else(|| {
            ReadError::validation(format!(
                "cannot resolve the function group of {name}: the search returned no reference"
            ))
        })?;

    check_group_match(supplied, &resolved).map_err(ReadError::stop)?;

    Ok(resolved)
}

/// The active source of a `PROG`. It is a program until the server says otherwise: only a 404
/// asks whether the name is an include, which is then read from its own URI. `--main` is for an
/// include only and is checked against the server the way a deploy checks it.
fn read_prog(
    transport: &mut dyn SadtTransport,
    program_source: &str,
    name: &str,
    main: Option<&str>,
) -> Result<(Response, Option<String>), ReadError> {
    let mut source = program_source.to_owned();
    let mut response = fetch_source(transport, &source)?;
    let mut include = false;
    let mut include_package = None;

    if response.status == 404 {
        match locate_properties(transport, name).map_err(resolve_failure)? {
            None => {
                return Err(ReadError::validation(format!(
                    "read PROG {}: NOT_FOUND (no program or include of that name)",
                    name.to_ascii_uppercase()
                )));
            }
            Some((target, properties)) if target.is_include() => {
                source = target.source_uri();
                include = true;
                include_package = include_package_of(&properties.body);
                response = fetch_source(transport, &source)?;
            }
            Some(_) => {}
        }
    }

    if let Some(main) = main {
        if include {
            resolve_main(transport, name, Some(main)).map_err(resolve_failure)?;
        } else if response.status == 200 {
            return Err(ReadError::stop(format!(
                "--main is only valid for an include; PROG {} is a program",
                name.to_ascii_uppercase()
            )));
        }
    }

    let response = accept_source(transport, response, ObjectKind::Prog, name, None)?;

    Ok((response, include_package))
}

fn resolve_failure(error: ResolveError) -> ReadError {
    match error {
        ResolveError::Transport(error) => ReadError::from_transport(&error),
        ResolveError::Status { what, status } => {
            ReadError::validation(format!("{what}: HTTP {status}"))
        }
        ResolveError::Stop(message) => ReadError::stop(message),
    }
}

/// `GET <source>?version=active`. A fresh class answers 500 for its source and metadata; that is
/// an unreadable created state, not an absent object.
fn read_source(
    transport: &mut dyn SadtTransport,
    uri: &str,
    kind: ObjectKind,
    name: &str,
    include: Option<IncludeKind>,
) -> Result<Response, ReadError> {
    let response = fetch_source(transport, uri)?;

    accept_source(transport, response, kind, name, include)
}

fn fetch_source(transport: &mut dyn SadtTransport, uri: &str) -> Result<Response, ReadError> {
    let mut request = Request::get(format!("{uri}?version=active"));
    request
        .headers
        .insert("Accept".to_owned(), "text/plain".to_owned());
    let response = transport
        .request(request)
        .map_err(|error| ReadError::from_transport(&error))?;

    // The logon was refused, not the read: report it the way the RFC backend does, never as a
    // stop and never with another attempt.
    if let Some(error) = response.authorization_failure() {
        return Err(ReadError::from_transport(&error));
    }

    Ok(response)
}

fn accept_source(
    transport: &mut dyn SadtTransport,
    response: Response,
    kind: ObjectKind,
    name: &str,
    include: Option<IncludeKind>,
) -> Result<Response, ReadError> {
    if response.status == 200 {
        return Ok(response);
    }

    if kind == ObjectKind::Clas && response.status == 500 {
        return Err(unreadable_class(transport, name, include, response.status));
    }

    let error = TransportError::Http {
        status: response.status,
        message: String::new(),
    };

    Err(ReadError {
        failure: Failure::from(&error),
        message: format!(
            "read {} {name}{}: HTTP {}",
            kind.token(),
            include_suffix(include),
            response.status
        ),
        stop: false,
    })
}

/// A class whose source cannot be read: probe its structure, which answers 200 for a class that
/// exists but has no readable source yet. The probe is read-only and decides nothing else.
fn unreadable_class(
    transport: &mut dyn SadtTransport,
    name: &str,
    include: Option<IncludeKind>,
    status: u16,
) -> ReadError {
    let unreadable = format!(
        "read CLAS {name}{}: source unavailable (HTTP {status})",
        include_suffix(include)
    );
    let uri = match class_read_uri(name) {
        Ok(uri) => uri,
        Err(message) => return ReadError::validation(message),
    };
    let outcome = transport.request(Request::get(format!("{uri}/{OBJECT_STRUCTURE}")));

    match outcome {
        Err(error) => ReadError::from_transport(&error),
        Ok(response) => match response.authorization_failure() {
            Some(error) => ReadError::from_transport(&error),
            None if response.status == 200 => ReadError::validation(format!(
                "{unreadable}; the class exists but has no readable source yet (structure read: 200)"
            )),
            None => ReadError::validation(format!(
                "read CLAS {name}: object not found (source {status}, structure {})",
                response.status
            )),
        },
    }
}

fn include_suffix(include: Option<IncludeKind>) -> String {
    include.map_or_else(String::new, |include| format!(" {}", include.token()))
}

fn normalize_of(
    response: Response,
    kind: ObjectKind,
    name: &str,
    include: Option<IncludeKind>,
) -> Result<Vec<String>, ReadError> {
    let source = String::from_utf8(response.body).map_err(|error| {
        ReadError::validation(format!(
            "read {} {name}{}: response is not UTF-8: {error}",
            kind.token(),
            include_suffix(include)
        ))
    })?;

    Ok(normalize(source.split('\n').map(str::to_owned).collect()))
}

/// The active source of one local include of a class. An include the class does not have answers
/// HTTP 404; that is `Ok(None)`, decided on the status alone.
pub(crate) fn fetch_class_include(
    transport: &mut dyn SadtTransport,
    name: &str,
    include: IncludeKind,
) -> Result<Option<Vec<String>>, ReadError> {
    let uri = ObjectKind::Clas
        .source_uri(name, None, Some(include))
        .map_err(ReadError::validation)?;
    let response = fetch_source(transport, &uri)?;

    if response.status == 404 {
        return Ok(None);
    }

    let response = accept_source(transport, response, ObjectKind::Clas, name, Some(include))?;

    Ok(Some(normalize_of(
        response,
        ObjectKind::Clas,
        name,
        Some(include),
    )?))
}

fn write_source(output: &Path, lines: &[String]) -> Result<(), ReadError> {
    let mut written = lines.join("\n");

    if !written.is_empty() {
        written.push('\n');
    }

    if let Some(parent) = output
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent).map_err(|error| {
            ReadError::validation(format!(
                "cannot create directory {}: {error}",
                parent.display()
            ))
        })?;
    }

    fs::write(output, written).map_err(|error| {
        ReadError::validation(format!("cannot write {}: {error}", output.display()))
    })
}
