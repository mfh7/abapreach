//! Creating a transport request (`create TR`, issue #23, design note D v3).
//!
//! One POST, sent once by this function; only the HTTP transport's CSRF refresh sends it again,
//! and only after a send that created nothing. The reply may be empty (measured on 7.58), so the
//! number is never taken from it: it is the single new request of the logon user that an
//! `E070`/`E07T` read before and after the POST finds.

use crate::app::{Exit, Factories, stop};
use crate::backend::{BackendKind, Failure};
use crate::config::Connection;
use crate::operation::deploy::leaf_texts;
use crate::operation::dumps;
use crate::operation::read_table::{ReadTableError, fetch};
use crate::operation::runner_route::{Routed, route};
use crate::transport::{Request, Response, SadtTransport};
use quick_xml::escape::escape;
use std::collections::BTreeSet;
use std::ops::DerefMut;

/// The create collection of a workbench request (measured on 7.58).
pub const PATH_WORKBENCH: &str = "/sap/bc/adt/cts/transports";
pub const TYPE_WORKBENCH: &str =
    "application/vnd.sap.as+xml; charset=UTF-8; dataname=com.sap.ADT.CreateCorrectionRequest";
pub const ACCEPT_WORKBENCH: &str = "text/plain";
/// The organizer collection a customizing request goes to (unmeasured, design note D v3).
pub const PATH_CUSTOMIZING: &str = "/sap/bc/adt/cts/transportrequests";
pub const TYPE_CUSTOMIZING: &str = "text/plain";
pub const ACCEPT_CUSTOMIZING: &str = "application/vnd.sap.adt.transportorganizer.v1+xml";

/// `AS4TEXT` of `E07T` is 60 characters.
const TEXT_MAX: usize = 60;
const USER_MAX: usize = 12;
const PACKAGE_MAX: usize = 30;
/// The read before the POST stops here: past it a new request cannot be proved.
const ROW_BOUND: u32 = 1000;
/// The `E07T` rows read for the new requests: a text exists in several languages.
const TEXT_ROWS: u32 = 200;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RequestType {
    Workbench,
    Customizing,
}

impl RequestType {
    /// `TRFUNCTION` of `E070`.
    pub fn function(self) -> &'static str {
        match self {
            Self::Workbench => "K",
            Self::Customizing => "W",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Workbench => "workbench",
            Self::Customizing => "customizing",
        }
    }
}

#[derive(Clone, Debug)]
pub struct CreateInput {
    pub kind: RequestType,
    pub text: String,
    /// `DEVCLASS` of a workbench request; absent, the body names no package.
    pub package: Option<String>,
    /// The logon user, owner of the request.
    pub user: String,
    /// `YYYYMMDD`: the earliest `AS4DATE` the before and after reads look at.
    pub since: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Verdict {
    /// The one new request that matches.
    Created(String),
    /// A complete refusal and no new request.
    Rejected(String),
    /// Not provable: every matching number is listed, none is chosen.
    Unknown {
        reason: String,
        numbers: Vec<String>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Outcome {
    pub verdict: Verdict,
    /// What the reply carried, for the evidence of the rc matrix.
    pub reply: String,
    /// The kind of request that was asked, for the printed line.
    pub kind: RequestType,
}

impl Outcome {
    fn kind_label(&self) -> &'static str {
        match self.kind {
            RequestType::Workbench => "workbench",
            RequestType::Customizing => "customizing",
        }
    }
}

fn name(value: &str, longest: usize) -> Option<String> {
    let value = value.to_ascii_uppercase();
    let plain =
        |byte: u8| byte.is_ascii_uppercase() || byte.is_ascii_digit() || b"_/".contains(&byte);

    (!value.is_empty() && value.len() <= longest && value.bytes().all(plain)).then_some(value)
}

/// A control character, or one of the two non-characters XML 1.0 forbids (`U+FFFE`, `U+FFFF`); a
/// Rust `str` holds no surrogate. The user and the package are ASCII by `name`, so they cannot
/// carry either.
fn not_xml_text(c: char) -> bool {
    c.is_control() || matches!(c, '\u{FFFE}' | '\u{FFFF}')
}

/// The checks that run before any request: `Err` is a STOP and nothing was sent.
fn checked(input: &CreateInput) -> Result<(String, Option<String>), String> {
    let text = input.text.as_str();

    if text.trim().is_empty() || text.chars().count() > TEXT_MAX || text.chars().any(not_xml_text) {
        return Err(format!(
            "the description must be 1 to {TEXT_MAX} characters without control characters or U+FFFE and U+FFFF"
        ));
    }

    let user = name(&input.user, USER_MAX).ok_or_else(|| {
        format!(
            "the logon user {:?} cannot be used in a request",
            input.user
        )
    })?;
    let package = match (&input.package, input.kind) {
        (Some(_), RequestType::Customizing) => {
            return Err("--package applies to a workbench request only".to_owned());
        }
        (Some(package), _) => Some(
            name(package, PACKAGE_MAX).ok_or_else(|| format!("invalid --package: {package}"))?,
        ),
        (None, RequestType::Workbench) => {
            return Err("a workbench request needs --package <package>".to_owned());
        }
        (None, _) => None,
    };

    if input.since.len() != 8 || !input.since.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(format!("the date {:?} is not YYYYMMDD", input.since));
    }

    Ok((user, package))
}

fn post(input: &CreateInput, user: &str, package: Option<&str>) -> Request {
    let text = escape(input.text.as_str());
    let (path, content_type, accept, body) = match input.kind {
        RequestType::Workbench => (
            PATH_WORKBENCH,
            TYPE_WORKBENCH,
            ACCEPT_WORKBENCH,
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
                 <asx:abap xmlns:asx=\"http://www.sap.com/abapxml\" version=\"1.0\">\
                 <asx:values><DATA>{}<REQUEST_TEXT>{text}</REQUEST_TEXT><REF></REF>\
                 <OPERATION>I</OPERATION></DATA></asx:values></asx:abap>",
                package.map_or_else(String::new, |package| format!(
                    "<DEVCLASS>{package}</DEVCLASS>"
                ))
            ),
        ),
        RequestType::Customizing => (
            PATH_CUSTOMIZING,
            TYPE_CUSTOMIZING,
            ACCEPT_CUSTOMIZING,
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
                 <tm:root xmlns:tm=\"http://www.sap.com/cts/adt/tm\" tm:useraction=\"newrequest\">\
                 <tm:request tm:desc=\"{text}\" tm:type=\"W\" tm:cts_project=\"\">\
                 <tm:task tm:owner=\"{user}\"/></tm:request></tm:root>"
            ),
        ),
    };
    let mut request = Request::post(path, body.into_bytes());

    request
        .headers
        .insert("Content-Type".to_owned(), content_type.to_owned());
    request
        .headers
        .insert("Accept".to_owned(), accept.to_owned());

    request
}

/// No request is sent.
pub fn create_request(input: &CreateInput) -> Result<Request, String> {
    let (user, package) = checked(input)?;

    Ok(post(input, &user, package.as_deref()))
}

/// `(number, status)` of the requests of `user` and the asked type since the date; a task
/// (`STRKORR` set) is never one.
fn requests(
    transport: &mut dyn SadtTransport,
    input: &CreateInput,
    user: &str,
) -> Result<Vec<(String, String)>, String> {
    let body = format!(
        "SELECT TRKORR, STRKORR, TRFUNCTION, TRSTATUS, AS4USER FROM E070 WHERE AS4USER IN ( '{user}' ) \
         AND TRFUNCTION IN ( '{}' ) AND AS4DATE >= '{}'",
        input.kind.function(),
        input.since
    );
    let data = fetch(transport, "E070", &body, ROW_BOUND).map_err(message)?;

    if data.rows.len() >= ROW_BOUND as usize {
        return Err(format!(
            "cannot prove a new request among {ROW_BOUND} requests of {user} since {}",
            input.since
        ));
    }

    let column = |label: &str| data.columns.iter().position(|column| column == label);
    let (Some(number), Some(owner), Some(function), Some(status), Some(task)) = (
        column("TRKORR"),
        column("AS4USER"),
        column("TRFUNCTION"),
        column("TRSTATUS"),
        column("STRKORR"),
    ) else {
        return Err("the E070 read did not return the columns asked for".to_owned());
    };

    data.rows
        .iter()
        .map(|row| row.iter().map(|value| value.trim()).collect::<Vec<_>>())
        .filter(|row| {
            row[task].is_empty()
                && row[owner].eq_ignore_ascii_case(user)
                && row[function] == input.kind.function()
        })
        .map(|row| {
            let key = request_number(row[number]).ok_or_else(|| {
                format!(
                    "an E070 row has a blank or malformed TRKORR {:?}",
                    row[number]
                )
            })?;

            Ok((key, row[status].to_owned()))
        })
        .collect()
}

/// A request number as SAP numbers it, `<SID>K<6 digits>`, upper-cased.
fn request_number(value: &str) -> Option<String> {
    let value = value.trim();
    let bytes = value.as_bytes();

    (bytes.len() == 10
        && bytes[..3].iter().all(u8::is_ascii_alphanumeric)
        && bytes[3].eq_ignore_ascii_case(&b'K')
        && bytes[4..].iter().all(u8::is_ascii_digit))
    .then(|| value.to_ascii_uppercase())
}

fn message(error: ReadTableError) -> String {
    match error {
        ReadTableError::Rejected(message) | ReadTableError::Failed { message, .. } => message,
    }
}

/// The new requests in status `D` whose `E07T` text, trimmed, equals `text` as asked (the
/// description is never trimmed), numbers sorted.
fn matches(
    transport: &mut dyn SadtTransport,
    text: &str,
    fresh: &[(String, String)],
) -> Result<Vec<String>, String> {
    let list = fresh
        .iter()
        .map(|(number, _)| format!("'{number}'"))
        .collect::<Vec<_>>()
        .join(", ");
    let body = format!("SELECT TRKORR, AS4TEXT FROM E07T WHERE TRKORR IN ( {list} )");
    let data = fetch(transport, "E07T", &body, TEXT_ROWS).map_err(message)?;

    if data.rows.len() >= TEXT_ROWS as usize {
        return Err(format!("the E07T read reached its {TEXT_ROWS} row cap"));
    }

    let (Some(number), Some(label)) = (
        data.columns.iter().position(|column| column == "TRKORR"),
        data.columns.iter().position(|column| column == "AS4TEXT"),
    ) else {
        return Err("the E07T read did not return the columns asked for".to_owned());
    };
    let found: BTreeSet<String> = data
        .rows
        .iter()
        .filter(|row| row[label].trim() == text)
        .map(|row| row[number].trim().to_ascii_uppercase())
        .collect();

    let mut numbers: Vec<String> = fresh
        .iter()
        .filter(|(number, status)| status == "D" && found.contains(number))
        .map(|(number, _)| number.clone())
        .collect();

    numbers.sort();

    Ok(numbers)
}

fn location(response: &Response) -> Option<&str> {
    response
        .headers
        .iter()
        .find(|(header, _)| header.eq_ignore_ascii_case("location"))
        .map(|(_, value)| value.as_str())
        .filter(|value| !value.is_empty())
}

/// The number at the end of a `Location` value: the segment after the last `/`, with a query
/// or a fragment (`?` or `#`, and everything after it) dropped before the shape is checked.
fn number_at_end(value: &str) -> Option<String> {
    let path = value.split(['?', '#']).next().unwrap_or("");

    // A host is not a request number, so an authority is skipped when it is at the start.
    let path = after_authority(path).unwrap_or(path);

    let segment = path.rsplit('/').next().unwrap_or("");

    request_number(segment)
}

/// The path after the authority, when the value starts with a scheme (`letters` then `://`)
/// or with the protocol-relative `//`; an authority-only URL has an empty path.
fn after_authority(value: &str) -> Option<&str> {
    let rest = value.strip_prefix("//").or_else(|| {
        value
            .split_once("://")
            .filter(|(head, _)| is_scheme(head))
            .map(|(_, tail)| tail)
    })?;

    Some(rest.split_once('/').map_or("", |(_, tail)| tail))
}

/// Whether the text is a URL scheme: a first letter and then only letters, digits and
/// `+`, `-` or `.`.
fn is_scheme(head: &str) -> bool {
    head.starts_with(|c: char| c.is_ascii_alphabetic())
        && head
            .chars()
            .skip(1)
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// A number in the reply: one of `Location` and the body, whichever names one.
fn reply_number(response: &Response) -> Option<String> {
    let body = String::from_utf8_lossy(&response.body);

    [
        location(response).and_then(number_at_end).as_deref(),
        Some(body.as_ref()),
    ]
    .into_iter()
    .flatten()
    .find_map(|value| request_number(value.rsplit('/').next().unwrap_or("")))
}

/// A number named by `Location` and by the body; the guard checks each so one source cannot
/// mask a conflict in the other.
fn reply_numbers(response: &Response) -> (Option<String>, Option<String>) {
    let from_location = location(response).and_then(number_at_end);

    let from_body = {
        let body = String::from_utf8_lossy(&response.body);

        body.rsplit('/').next().and_then(request_number)
    };

    (from_location, from_body)
}

fn reply_line(response: &Response, number: Option<&str>) -> String {
    let location = location(response).map(|value| {
        value
            .chars()
            .filter(|c| !c.is_control())
            .take(100)
            .collect::<String>()
    });

    format!(
        "reply: HTTP {}, {} bytes, number {}, Location {}",
        response.status,
        response.body.len(),
        number.unwrap_or("none"),
        location.as_deref().unwrap_or("none")
    )
}

pub(crate) fn refusal(response: &Response) -> String {
    let body = String::from_utf8_lossy(&response.body);

    let text = leaf_texts(&body).ok().and_then(|fields| {
        ["localizedMessage", "message"]
            .iter()
            .filter_map(|key| fields.get(*key))
            .map(|text| text.trim())
            .find(|text| !text.is_empty())
            .map(str::to_owned)
    });

    text.map_or_else(
        || format!("HTTP {}", response.status),
        |text| format!("HTTP {}: {text}", response.status),
    )
}

/// Creates the request and finds its number by read-back. `Err` is a STOP or a failure before
/// the POST: nothing was sent. This function sends the POST once and reads a lost reply back
/// rather than resending it; the only resend is the HTTP transport's CSRF refresh, after a send
/// that created nothing.
pub fn create(transport: &mut dyn SadtTransport, input: &CreateInput) -> Result<Outcome, String> {
    let (user, package) = checked(input)?;
    let before: BTreeSet<String> = requests(transport, input, &user)?
        .into_iter()
        .map(|(number, _)| number)
        .collect();
    let (response, lost) = match transport.request(post(input, &user, package.as_deref())) {
        Ok(response) => (Some(response), None),
        Err(error) if error.was_sent() => (None, Some(error.to_string())),
        Err(error) => return Err(format!("the create POST was not sent: {error}")),
    };
    let unknown = |reason: String, numbers: Vec<String>, reply: String| Outcome {
        verdict: Verdict::Unknown { reason, numbers },
        reply,
        kind: input.kind,
    };
    let reply = match (&response, &lost) {
        (Some(response), _) => reply_line(response, reply_number(response).as_deref()),
        (None, lost) => format!("reply: none ({})", lost.as_deref().unwrap_or("lost")),
    };
    let status = response.as_ref().map(|response| response.status);
    let failed = |reason: String| {
        Ok(unknown(
            format!("the read-back failed: {reason}"),
            Vec::new(),
            reply.clone(),
        ))
    };
    let fresh: Vec<_> = match requests(transport, input, &user) {
        Ok(after) => after
            .into_iter()
            .filter(|(number, _)| !before.contains(number))
            .collect(),
        Err(reason) => return failed(reason),
    };
    let found = if fresh.is_empty() {
        Vec::new()
    } else {
        match matches(transport, &input.text, &fresh) {
            Ok(found) => found,
            Err(reason) => return failed(reason),
        }
    };
    let refused = status.is_some_and(|status| !(200..300).contains(&status));
    let verdict = match (found.as_slice(), refused) {
        ([], true) => Verdict::Rejected(response.as_ref().map(refusal).unwrap_or_default()),
        ([], false) => Verdict::Unknown {
            reason: "SAP did not refuse, but no new request of the logon user with this text is visible; check SE09".to_owned(),
            numbers: Vec::new(),
        },
        ([number], false) => {
            let (from_location, from_body) = response
                .as_ref()
                .map_or((None, None), reply_numbers);

            let answered = [from_location, from_body]
                .into_iter()
                .flatten()
                .find(|answered| answered != number);

            match answered {
                Some(answered) => Verdict::Unknown {
                    reason: format!("the reply names {answered} but the read-back found {number}"),
                    numbers: vec![number.clone()],
                },
                None => Verdict::Created(number.clone()),
            }
        }
        ([number], true) => Verdict::Unknown {
            reason: "SAP refused the create but a matching request appeared".to_owned(),
            numbers: vec![number.clone()],
        },
        (several, _) => Verdict::Unknown {
            reason: "several new requests match; none is chosen".to_owned(),
            numbers: several.to_vec(),
        },
    };

    Ok(Outcome {
        verdict,
        reply,
        kind: input.kind,
    })
}

/// What the command line passes to `create TR`.
pub struct CreateTrCli<'a> {
    /// A customizing request (W) instead of a workbench request (K).
    pub customizing: bool,
    pub text: &'a str,
    pub package: Option<&'a str>,
    pub tr: Option<&'a str>,
    pub simulate: bool,
}

/// `create TR` from the command line: checks the arguments, then runs [`create`] on the backend
/// the connection allows and prints the verdict.
pub fn create_command(
    connection: &Connection,
    explicit: Option<BackendKind>,
    cli: &CreateTrCli<'_>,
    factories: &mut dyn Factories,
) -> Exit {
    create_command_with(connection, explicit, cli, factories, &mut SystemTimeSource)
}

/// [`create_command`] with a replaceable clock, so tests fix the date.
pub fn create_command_with(
    connection: &Connection,
    explicit: Option<BackendKind>,
    cli: &CreateTrCli<'_>,
    factories: &mut dyn Factories,
    clock: &mut dyn DateSource,
) -> Exit {
    if let Some(tr) = cli.tr {
        return stop(format!("--tr does not apply to create TR: {tr}"));
    }

    if cli.customizing && cli.package.is_some() {
        return stop("--package applies to a workbench request");
    }

    let kind = if cli.customizing {
        RequestType::Customizing
    } else {
        RequestType::Workbench
    };

    let input = CreateInput {
        kind,
        text: cli.text.to_owned(),
        package: cli.package.map(str::to_owned),
        user: connection.user.to_ascii_uppercase(),
        since: clock.yesterday(),
    };

    if let Err(message) = checked(&input) {
        return stop(message);
    }

    if cli.simulate {
        let owner = connection.user.to_ascii_uppercase();

        return Exit {
            code: 0,
            stdout: format!(
                "WILL CREATE TR ({}, owner {owner}, text '{}')",
                if cli.customizing {
                    "customizing"
                } else {
                    "workbench"
                },
                cli.text,
            ),
            stderr: String::new(),
        };
    }

    route(
        "create TR",
        connection,
        explicit,
        factories,
        |_, open, _| {
            let mut transport = match open() {
                Ok(transport) => transport,
                Err(error) => {
                    return routed(
                        stop(error.to_string()),
                        Some((Failure::PreSendConnectivity, error.to_string())),
                    );
                }
            };

            let transport = transport.deref_mut();

            match create(transport, &input) {
                Ok(outcome) => routed(printed(&outcome), None),
                Err(message) => routed(
                    Exit {
                        code: 2,
                        stdout: String::new(),
                        stderr: format!("STOP: {message}"),
                    },
                    None,
                ),
            }
        },
    )
}

/// The exit of a finished create: the verdict on stdout, the reply evidence on stderr.
fn printed(outcome: &Outcome) -> Exit {
    let verdict = match &outcome.verdict {
        Verdict::Created(number) => (0, format!("CREATE: TR {number} ({})", outcome.kind_label())),
        Verdict::Rejected(reason) => (1, format!("CREATE: REJECTED: {reason}")),
        Verdict::Unknown { reason, numbers } => {
            let numbers = if numbers.is_empty() {
                String::new()
            } else {
                format!(" ({})", numbers.join(", "))
            };

            (1, format!("CREATE: UNKNOWN: {reason}{numbers}"))
        }
    };

    Exit {
        code: verdict.0,
        stdout: verdict.1,
        stderr: outcome.reply.clone(),
    }
}

/// One attempt's result as a `Routed`, carrying the fallback the caller names.
fn routed(exit: Exit, fallback: Option<(Failure, String)>) -> Routed {
    Routed {
        code: exit.code,
        stdout: exit.stdout,
        stderr: vec![exit.stderr],
        fallback,
    }
}

/// The local date of yesterday, `YYYYMMDD`: the lower bound of the read-back.
pub trait DateSource {
    fn yesterday(&mut self) -> String;
}

/// The wall clock date source.
pub struct SystemTimeSource;

impl DateSource for SystemTimeSource {
    fn yesterday(&mut self) -> String {
        dumps::yesterday()
    }
}
