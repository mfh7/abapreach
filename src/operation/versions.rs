//! `versions`: the version history of one object through `GET <source>/versions`.
//!
//! The feed order is SAP's and is printed as it comes: the newest version first on every probed
//! release. A `FUNC` resolves its function group first, so the feed URI has the group the search
//! answered; a class reads the feed of its include, `main` by default.

use crate::adt::parse_version_feed;
use crate::backend::Failure;
use crate::cli::{IncludeKind, ObjectKind};
use crate::domain::Outcome;
use crate::operation::deploy::VERSIONS_ACCEPT;
use crate::operation::read::{ReadError, resolve_group};
use crate::operation::text::squeeze;
use crate::transport::{Request, SadtTransport};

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
    let group = match kind {
        ObjectKind::Func => Some(resolve_group(transport, name, group)?),
        _ => None,
    };
    let uri = kind
        .versions_uri(name, group.as_deref(), include)
        .map_err(validation)?;
    let mut request = Request::get(uri);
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
