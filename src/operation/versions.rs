//! `versions`: the version history of one object through `GET <source>/versions`, and
//! `read --version`: the source of one entry of that history.
//!
//! The feed order is SAP's and is printed as it comes: the newest version first on every probed
//! release. A `FUNC` resolves its function group first, so the feed URI has the group the search
//! answered; a class reads the feed of its include, `main` by default.

use crate::adt::{INACTIVE_VERSION_ID, VersionEntry, parse_version_feed};
use crate::backend::Failure;
use crate::cli::{IncludeKind, ObjectKind};
use crate::domain::Outcome;
use crate::hash::normalize;
use crate::operation::deploy::VERSIONS_ACCEPT;
use crate::operation::read::{ReadError, ReadProg, ReadTarget, emit_lines, resolve_group};
use crate::operation::text::squeeze;
use crate::transport::{Request, SadtTransport, TransportError};
use similar::TextDiff;
use std::path::Path;

/// The warning of `read --version 99999`: the marker goes to stderr, never into the file.
pub const INACTIVE_WARNING: &str = "W: version 99999 is the inactive version (not activated yet)";

/// One `read --version`: the object as `versions` names it, the five-digit version and the file.
#[derive(Clone, Copy, Debug)]
pub struct VersionRead<'a> {
    pub kind: ObjectKind,
    pub name: &'a str,
    pub group: Option<&'a str>,
    pub include: Option<IncludeKind>,
    pub version: &'a str,
    pub out: &'a Path,
    pub diff: bool,
}

fn feed(
    transport: &mut dyn SadtTransport,
    kind: ObjectKind,
    name: &str,
    group: Option<&str>,
    include: Option<IncludeKind>,
) -> Result<(String, Vec<VersionEntry>), ReadError> {
    let group = match kind {
        ObjectKind::Func => Some(resolve_group(transport, name, group)?),
        _ => None,
    };
    let uri = kind
        .versions_uri(name, group.as_deref(), include)
        .map_err(validation)?;
    let mut request = Request::get(uri.clone());
    request
        .headers
        .insert("Accept".to_owned(), VERSIONS_ACCEPT.to_owned());
    let response = transport.request(request).map_err(|error| ReadError {
        failure: Failure::from(&error),
        message: error.to_string(),
        stop: false,
    })?;

    if response.status != 200 {
        return Err(validation(match response.status {
            404 => format!("{} {name} not found", kind.token()),
            status => format!("the version list answered HTTP {status}"),
        }));
    }

    let body = String::from_utf8(response.body).map_err(|error| {
        validation(format!(
            "cannot read the version list: the reply is not UTF-8: {error}"
        ))
    })?;
    let entries = parse_version_feed(&body)
        .map_err(|message| validation(format!("cannot read the version list: {message}")))?;

    Ok((uri, entries))
}

/// The version history of one object: one `VERSION` line per entry that has an id, then
/// `VERSIONS: <n>` with the number of printed entries. An entry without an id is skipped and
/// counted in one `W:` line, so an empty `<atom:entry/>` never becomes a blank line.
pub fn list(
    transport: &mut dyn SadtTransport,
    kind: ObjectKind,
    name: &str,
    group: Option<&str>,
    include: Option<IncludeKind>,
) -> Result<Outcome, ReadError> {
    let (_, entries) = feed(transport, kind, name, group, include)?;

    let mut stdout = String::new();
    let mut listed = 0usize;
    let mut skipped = 0usize;

    for entry in entries {
        let id = squeeze(&entry.id);

        if id.is_empty() {
            skipped += 1;
            continue;
        }

        let updated = or_dash(squeeze(&entry.updated));
        let author = or_dash(squeeze(&entry.author));
        let request = or_dash(squeeze(&entry.request));
        let request_text = squeeze(&entry.request_text);
        let mut line = format!("VERSION {id} {updated} {author} {request}");

        if !request_text.is_empty() {
            line.push(' ');
            line.push_str(&request_text);
        }

        // SAP's version management marks the version that is not activated yet; so does the list.
        if id == INACTIVE_VERSION_ID {
            line.push_str(" inactive");
        }

        stdout.push_str(&line);
        stdout.push('\n');
        listed += 1;
    }

    stdout.push_str(&format!("VERSIONS: {listed}\n"));
    let stderr = if skipped == 0 {
        String::new()
    } else {
        format!("W: {skipped} version entries without an id skipped")
    };

    Ok(Outcome {
        status: None,
        exit: 0,
        stdout,
        stderr,
    })
}

/// The source of one version: the feed gives the entry, `GET <entry content>` the source, which
/// is written like an active read. With `diff` the active source is read before OUT is written, so
/// a failed active read leaves OUT untouched. Version 99999 adds [`INACTIVE_WARNING`] on stderr.
pub fn read(
    transport: &mut dyn SadtTransport,
    request: &VersionRead<'_>,
) -> Result<Outcome, ReadError> {
    let VersionRead {
        kind,
        name,
        group,
        include,
        version,
        out,
        diff,
    } = *request;
    let label = format!(
        "{} {name}{}",
        kind.token(),
        include.map_or_else(String::new, |include| format!(" {}", include.token()))
    );
    let (uri, entries) = feed(transport, kind, name, group, include)?;
    let entry = entries
        .iter()
        .find(|entry| squeeze(&entry.id) == version)
        .ok_or_else(|| {
            validation(format!(
                "version {version} is not in the version list of {label}"
            ))
        })?;
    let content = content_uri(&uri, entry).ok_or_else(|| {
        validation(format!(
            "the version list gives no readable source for version {version} of {label}"
        ))
    })?;
    let mut get = Request::get(content);
    get.headers
        .insert("Accept".to_owned(), "text/plain".to_owned());
    let response = transport
        .request(get)
        .map_err(|error| transport_error(&error))?;

    if let Some(error) = response.authorization_failure() {
        return Err(transport_error(&error));
    }

    if response.status != 200 {
        let error = TransportError::Http {
            status: response.status,
            message: String::new(),
        };

        return Err(ReadError {
            failure: Failure::from(&error),
            message: format!("read {label} version {version}: HTTP {}", response.status),
            stop: false,
        });
    }

    let source = String::from_utf8(response.body).map_err(|error| {
        validation(format!(
            "read {label} version {version}: response is not UTF-8: {error}"
        ))
    })?;
    let lines = normalize(source.split('\n').map(str::to_owned).collect());
    let active = if diff {
        Some(ReadProg::fetch_lines(
            transport,
            ReadTarget::new(kind, name).group(group).include(include),
        )?)
    } else {
        None
    };
    let mut outcome = emit_lines(&lines, None, out, None)?;

    if let Some(active) = active {
        outcome.stdout.push('\n');
        outcome
            .stdout
            .push_str(&diff_text(version, &lines, &active));
    }

    if version == INACTIVE_VERSION_ID {
        outcome.stderr = INACTIVE_WARNING.to_owned();
    }

    Ok(outcome)
}

/// `DIFF: none` compares the normalized lines, so a CRLF or trailing-blank difference is equal.
/// Only line feeds at the end go: a blank context line is one space and must stay.
fn diff_text(version: &str, version_lines: &[String], active_lines: &[String]) -> String {
    if version_lines == active_lines {
        return "DIFF: none".to_owned();
    }

    let header = format!("version {version}");
    let diff = TextDiff::from_lines(join(version_lines), join(active_lines))
        .unified_diff()
        .context_radius(3)
        .header(&header, "active")
        .to_string();

    diff.trim_end_matches('\n').to_owned()
}

fn join(lines: &[String]) -> String {
    let mut text = lines.join("\n");

    if !text.is_empty() {
        text.push('\n');
    }

    text
}

/// The source URI of an entry when it has the one shape every probed release sends:
/// `<feed>/<yyyymmddhhmmss>/<version>/content` with the entry's own version. Any other value is
/// never sent, so the feed cannot point the read elsewhere.
fn content_uri<'a>(feed: &str, entry: &'a VersionEntry) -> Option<&'a str> {
    let rest = entry.content.strip_prefix(feed)?.strip_prefix('/')?;
    let (stamp, rest) = rest.split_once('/')?;
    let (id, tail) = rest.split_once('/')?;
    let digits = |text: &str, len: usize| {
        text.len() == len && text.bytes().all(|byte| byte.is_ascii_digit())
    };

    (digits(stamp, 14) && id == entry.id && tail == "content").then_some(entry.content.as_str())
}

fn transport_error(error: &TransportError) -> ReadError {
    ReadError {
        failure: Failure::from(error),
        message: error.to_string(),
        stop: false,
    }
}

fn validation(message: String) -> ReadError {
    ReadError {
        failure: Failure::Validation,
        message,
        stop: false,
    }
}

/// A field a line cannot leave blank: an empty value prints as `-`, so the columns stay apart.
fn or_dash(value: String) -> String {
    if value.is_empty() {
        "-".to_owned()
    } else {
        value
    }
}
