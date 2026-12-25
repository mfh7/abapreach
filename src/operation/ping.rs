//! `ping`: the system and the application server instance that answered, and the time of the one
//! call that asked. `doctor` prints the instance of the same reading with its host masked.
//!
//! Over ADT HTTP the facts come from the Atom feed of `/system/information`; over RFC from the
//! typed `RFC_SYSTEM_INFO` call of the RFC transport. A release without the feed (7.40 answers
//! 404) has no instance to show: that is a reading with an unknown instance, not a failure.

use crate::adt::{SystemInformation, parse_system_information};
use crate::backend::{BackendKind, Failure};
use crate::config::scrub;
use crate::domain::Outcome;
use crate::operation::quality::QualityError;
use crate::operation::text::squeeze;
use crate::transport::rfc::SystemInfo;
use crate::transport::{Request, SadtTransport, TransportError};
use std::ops::Range;
use std::time::{Duration, Instant};

pub const SYSTEM_INFORMATION_URI: &str = "/sap/bc/adt/system/information";
/// The only `Accept` the request carries; the RFC SADT admission checks for the same value.
pub const SYSTEM_INFORMATION_ACCEPT: &str = "application/atom+xml;type=feed";
/// Why the instance is unknown on a release that has no `/system/information`.
pub const NO_ENDPOINT: &str = "no /system/information on this release";
/// The reasons an instance is unknown. They are fixed texts: no error text, host or reply content
/// ever reaches an instance line.
pub const REQUEST_FAILED: &str = "request failed";
pub const NO_ANSWER: &str = "no answer";
pub const NOT_AUTHORIZED: &str = "not authorized";
pub const UNREADABLE_REPLY: &str = "unreadable reply";
/// Why the SID is not checked when the reading knows the instance but no system id.
pub const NO_SYSTEM_ID: &str = "no system id in the reply";
/// The longest value a line prints; the server decides the text, so it is cut.
const VALUE_MAX: usize = 64;

/// The GET of the feed, as admission accepts it.
pub fn request() -> Request {
    let mut request = Request::get(SYSTEM_INFORMATION_URI);

    request
        .headers
        .insert("Accept".to_owned(), SYSTEM_INFORMATION_ACCEPT.to_owned());

    request
}

/// What one reading knows about the system. A field the backend does not report is `None` and
/// has no line. The host address and the database server are never kept.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SystemFacts {
    /// The instance name, or why it is unknown.
    pub instance: Result<String, String>,
    /// The system id of the instance line.
    pub system_id: Option<String>,
    /// The SID `check_sid` compares: read from the raw value, before any secret is scrubbed and
    /// before the cut, with only control and format characters dropped, in upper case; the
    /// printed name never feeds it. Never printed as it is.
    sid: Option<String>,
    pub release: Option<String>,
    pub kernel: Option<String>,
    pub database: Option<String>,
    pub os: Option<String>,
}

/// A value as printable text. The connection secrets go first, then the control and format
/// characters are dropped and the whitespace is squeezed, then the secrets go again (dropping a
/// character can join the halves of one), and only then the value is cut at [`VALUE_MAX`], so the
/// cut never leaves part of a secret. `None` when nothing is left.
fn clean(text: &str, secrets: &[String]) -> Option<String> {
    let squeezed = scrub(squeeze(&scrub(text, secrets)), secrets);
    let cut: String = squeezed.chars().take(VALUE_MAX).collect();

    (!cut.is_empty()).then_some(cut)
}

/// The fixed reason of a failed call; never the text of the error.
pub(crate) fn reason_of(error: &TransportError) -> String {
    match error {
        TransportError::Authorization(_) => NOT_AUTHORIZED.to_owned(),
        TransportError::Http { status, .. } => format!("HTTP {status}"),
        TransportError::NoResponse(_) | TransportError::PostSendUncertain(_) => {
            NO_ANSWER.to_owned()
        }
        TransportError::Sent(inner) => reason_of(inner),
        TransportError::PreSendConnectivity(_)
        | TransportError::CsrfRequired
        | TransportError::RequestNotAllowed(_)
        | TransportError::Protocol(_) => REQUEST_FAILED.to_owned(),
    }
}

/// A reading that failed: the usual failure of its class, and the fixed reason an instance line
/// of `doctor` gives for it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReadFailure {
    pub error: QualityError,
    pub reason: String,
}

impl ReadFailure {
    fn transport(error: &TransportError) -> Self {
        Self {
            error: QualityError::from_transport(error),
            reason: reason_of(error),
        }
    }
}

/// An instance name `<host>_<SID>_<NN>` split into its parts: a host (it may hold underscores), three
/// letters or digits (upper case only when `upper`), and a two-digit instance number. A name of
/// another shape has no parts.
fn split_instance(instance: &str, upper: bool) -> Option<(&str, &str, &str)> {
    let (rest, number) = instance.rsplit_once('_')?;
    let (host, system) = rest.rsplit_once('_')?;

    (!host.is_empty()
        && number.len() == 2
        && number.bytes().all(|byte| byte.is_ascii_digit())
        && system.len() == 3
        && system.bytes().all(|byte| {
            byte.is_ascii_digit()
                || byte.is_ascii_uppercase()
                || (!upper && byte.is_ascii_lowercase())
        }))
    .then_some((host, system, number))
}

/// The system id inside an instance name, when it has the `<host>_<SID>_<NN>` shape.
fn system_id_of(instance: &str) -> Option<String> {
    split_instance(instance, true).map(|(_, system, _)| system.to_owned())
}

impl SystemFacts {
    /// Nothing is known but why the instance is not.
    fn unknown(reason: &str) -> Self {
        Self {
            instance: Err(reason.to_owned()),
            system_id: None,
            sid: None,
            release: None,
            kernel: None,
            database: None,
            os: None,
        }
    }

    /// The facts of the ADT feed. It has no SAP release, and its `SAPSystemID` is a platform
    /// number, so the system id is read from the instance name.
    fn from_feed(info: SystemInformation, secrets: &[String]) -> Self {
        let shown = |text: &str| shown(text, secrets);
        let raw = info.application_server.as_deref();
        let system_id = raw
            .and_then(|name| clean(name, secrets))
            .as_deref()
            .and_then(system_id_of)
            .and_then(|sid| shown(&sid));
        let sid = raw.map(squeeze).as_deref().and_then(system_id_of);

        Self {
            instance: raw
                .and_then(|name| shown_instance(name, secrets))
                .ok_or_else(|| UNREADABLE_REPLY.to_owned()),
            system_id,
            sid,
            release: None,
            kernel: info.kernel_release.as_deref().and_then(shown),
            database: info.database_system.as_deref().and_then(shown),
            os: info.os_name.as_deref().and_then(shown),
        }
    }

    /// The facts of `RFC_SYSTEM_INFO`. It reports no operating system here.
    fn from_rfc(info: &SystemInfo, secrets: &[String]) -> Self {
        let shown = |text: &str| shown(text, secrets);
        let sid = squeeze(&info.system_id).to_ascii_uppercase();

        Self {
            instance: shown_instance(&info.instance, secrets)
                .ok_or_else(|| UNREADABLE_REPLY.to_owned()),
            system_id: shown(&info.system_id),
            sid: (!sid.is_empty()).then_some(sid),
            release: shown(&info.release),
            kernel: shown(&info.kernel),
            database: shown(&info.database),
            os: None,
        }
    }

    /// The instance line `doctor` prints: the host part of the name is always `***`, so the line is
    /// `instance ***_<SID>_<NN>`. A name that does not have that shape is `instance ***`, never the
    /// raw value. An unknown instance keeps its reason.
    pub fn masked_instance_line(&self) -> String {
        match &self.instance {
            Ok(name) => match split_instance(name, true) {
                Some((_, system, number)) => format!("instance ***_{system}_{number}"),
                None => "instance ***".to_owned(),
            },
            Err(reason) => format!("instance unknown ({reason})"),
        }
    }

    /// The instance line `ping` prints: the name exactly as SAP reports it (cleaned for a line).
    pub fn instance_line(&self) -> String {
        match &self.instance {
            Ok(name) => format!("instance {name}"),
            Err(reason) => format!("instance unknown ({reason})"),
        }
    }

    /// The lines of `ping`: the instance, then every known field.
    fn lines(&self) -> Vec<String> {
        let fields = [
            ("system id", &self.system_id),
            ("release", &self.release),
            ("kernel", &self.kernel),
            ("database", &self.database),
            ("os", &self.os),
        ];

        std::iter::once(self.instance_line())
            .chain(
                fields
                    .into_iter()
                    .filter_map(|(label, value)| value.as_ref().map(|v| format!("{label} {v}"))),
            )
            .collect()
    }
}

/// The configured `systemId` against the SID a reading reports (`ping` and `doctor` only).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SidCheck {
    Same,
    /// The line `ERROR: systemId <configured> but the system answers <real>`.
    Mismatch(String),
    /// The line `W: SID not checked: <reason>`: the reading has no system id.
    Unchecked(String),
}

impl SystemFacts {
    /// Compares `configured` with the reported SID before any secret is scrubbed; secrets only
    /// shape how each SID is printed.
    pub fn check_sid(&self, configured: &str, secrets: &[String]) -> SidCheck {
        match (&self.sid, &self.instance) {
            (Some(real), _) if *real == squeeze(configured).to_ascii_uppercase() => SidCheck::Same,
            (Some(real), _) => SidCheck::Mismatch(format!(
                "ERROR: systemId {} but the system answers {}",
                shown_sid(configured, secrets),
                shown_sid(real, secrets)
            )),
            (None, Err(reason)) => SidCheck::Unchecked(format!("W: SID not checked: {reason}")),
            (None, Ok(_)) => SidCheck::Unchecked(format!("W: SID not checked: {NO_SYSTEM_ID}")),
        }
    }
}

/// Whether any non-empty secret, raw or squeezed, contains one of `parts` (ASCII case ignored).
/// Scrubbing alone can leave a fragment of a secret, as `***D1` for secrets `H` and `t_HD1`.
fn held(parts: &[&str], secrets: &[String]) -> bool {
    let parts: Vec<String> = parts.iter().map(|part| part.to_ascii_lowercase()).collect();

    secrets
        .iter()
        .filter(|secret| !secret.is_empty())
        .flat_map(|secret| [secret.clone(), squeeze(secret)])
        .map(|secret| secret.to_ascii_lowercase())
        .any(|secret| parts.iter().any(|part| secret.contains(part.as_str())))
}

/// A value as every line, the doctor and the MCP structure print it: [`clean`] on its own, and `***`
/// when the raw value, its squeezed form or the printed value is part of a secret (see [`held`]).
/// `None` when nothing is left to print.
fn shown(text: &str, secrets: &[String]) -> Option<String> {
    let shown = clean(text, secrets)?;

    Some(if held(&[text, &squeeze(text), &shown], secrets) {
        "***".to_owned()
    } else {
        shown
    })
}

/// A SID as the ERROR line prints it: [`shown`], and `***` when there is nothing to show.
fn shown_sid(sid: &str, secrets: &[String]) -> String {
    shown(sid, secrets).unwrap_or_else(|| "***".to_owned())
}

/// The byte ranges of `text` where a non-empty secret, raw or squeezed, occurs (ASCII case ignored).
fn secret_ranges(text: &str, secrets: &[String]) -> Vec<Range<usize>> {
    let text = text.to_ascii_lowercase();

    secrets
        .iter()
        .filter(|secret| !secret.is_empty())
        .flat_map(|secret| [secret.clone(), squeeze(secret)])
        .map(|secret| secret.to_ascii_lowercase())
        .filter(|secret| !secret.is_empty())
        .flat_map(|secret| {
            (0..text.len())
                .filter(|start| {
                    text.is_char_boundary(*start) && text[*start..].starts_with(&secret)
                })
                .map(|start| start..start + secret.len())
                .collect::<Vec<_>>()
        })
        .collect()
}

/// An instance name as it is printed. The squeezed raw name is split (the scrub can break the shape):
/// a host or a SID of the `<host>_<SID>_<NN>` shape prints `***` when a secret holds it, as the cut
/// leaves it, or when it overlaps an occurrence of a secret in the name, so no part of a secret
/// stays beside a masked part. With a part masked, the parts and the number are joined, then
/// scrubbed and cut last, so the cut never hides the shape; with none masked the name prints as
/// [`clean`] prints it. A name without the shape gets [`shown`] as a whole.
fn shown_instance(name: &str, secrets: &[String]) -> Option<String> {
    let squeezed = squeeze(name);

    let Some((host, system, number)) = split_instance(&squeezed, false) else {
        return shown(name, secrets);
    };

    let ranges = secret_ranges(&squeezed, secrets);
    // The cut runs last, so a part is tested as the characters it still prints: the 64 characters of
    // `x` + 64 `h` + `y` are all of the 65 `h` host that prints, and a host that long leaves the SID
    // two characters or none. `***` is three characters, the length of a SID, so masking a part does
    // not change what the other one prints.
    let printed = |part: &str, start: usize| -> String {
        part.chars()
            .take(VALUE_MAX.saturating_sub(start))
            .collect::<String>()
            .trim()
            .to_owned()
    };
    let masked = |texts: &[&str], start: usize, len: usize| {
        let texts: Vec<&str> = texts
            .iter()
            .copied()
            .filter(|text| !text.is_empty())
            .collect();

        held(&texts, secrets)
            || ranges
                .iter()
                .any(|range| range.start < start + len && start < range.end)
    };
    let host_printed = printed(host, 0);
    let system_printed = printed(system, host.chars().count() + 1);
    let (host_masked, system_masked) = (
        masked(&[host.trim(), &host_printed], 0, host.len()),
        masked(
            &[system.trim(), &system_printed],
            host.len() + 1,
            system.len(),
        ),
    );

    if !host_masked && !system_masked {
        return clean(name, secrets);
    }

    // The number is never tested, but the scrub still runs last: when the number is itself a whole
    // secret it prints `***`, as any other value does.
    clean(
        &format!(
            "{}_{}_{number}",
            if host_masked { "***" } else { host },
            if system_masked { "***" } else { system }
        ),
        secrets,
    )
}

/// A reading with the backend that answered it: what `ping` prints and what the MCP tool returns.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Pinged {
    pub backend: BackendKind,
    pub reading: Reading,
}

impl Pinged {
    /// The text of `ping`.
    pub fn text(&self) -> String {
        self.reading.outcome(self.backend).stdout
    }
}

/// One answered reading: the facts and the time of the call that fetched them.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Reading {
    pub facts: SystemFacts,
    pub round_trip: Duration,
    /// Whether `round_trip` also holds the logon of the session. Over ADT HTTP the GET is the
    /// first request, so the TLS connect and the authentication cannot be timed apart from it.
    /// Over RFC the transport times the invoke alone, after the logon and the function
    /// description.
    pub includes_logon: bool,
}

impl Reading {
    /// The `ping` output: the backend, the facts and `round trip <ms> ms`.
    pub fn outcome(&self, backend: BackendKind) -> Outcome {
        let mut lines = vec![format!("backend {backend}")];

        lines.extend(self.facts.lines());
        lines.push(format!(
            "round trip {} ms{}",
            self.round_trip.as_millis(),
            if self.includes_logon {
                " (includes logon)"
            } else {
                ""
            }
        ));

        Outcome {
            status: None,
            exit: 0,
            stdout: lines.join("\n"),
            stderr: String::new(),
        }
    }
}

/// One reading on `transport`, which is a session of `backend`: a GET of the feed over ADT HTTP,
/// the typed `RFC_SYSTEM_INFO` call over RFC. Every printed value is scrubbed of `secrets` (see
/// [`clean`]). A failed call is the usual failure of its class.
pub fn read(
    transport: &mut dyn SadtTransport,
    backend: BackendKind,
    secrets: &[String],
) -> Result<Reading, ReadFailure> {
    let started = Instant::now();

    match backend {
        BackendKind::AdtHttp => {
            let response = transport.request(request());
            let round_trip = started.elapsed();
            let response = response.map_err(|error| ReadFailure::transport(&error))?;

            if let Some(error) = response.authorization_failure() {
                return Err(ReadFailure::transport(&error));
            }

            let facts = match response.status {
                200 => {
                    let feed = String::from_utf8_lossy(&response.body);
                    // The parser's message may quote the reply, so it is not kept.
                    let info = parse_system_information(&feed).map_err(|_| ReadFailure {
                        error: QualityError::rejected("cannot read the system information reply"),
                        reason: UNREADABLE_REPLY.to_owned(),
                    })?;

                    SystemFacts::from_feed(info, secrets)
                }
                404 => SystemFacts::unknown(NO_ENDPOINT),
                // The release does not serve the feed as Atom: no system information, no failure.
                406 => SystemFacts::unknown("HTTP 406"),
                status => {
                    let error = TransportError::Http {
                        status,
                        message: String::new(),
                    };

                    return Err(ReadFailure {
                        error: QualityError::Failed {
                            failure: Failure::from(&error),
                            message: format!("the system information answered HTTP {status}"),
                        },
                        reason: reason_of(&error),
                    });
                }
            };

            Ok(Reading {
                facts,
                round_trip,
                includes_logon: true,
            })
        }
        BackendKind::RfcSadt => {
            let info = transport.system_info();
            let outer = started.elapsed();
            let info = info.map_err(|error| ReadFailure::transport(&error))?;
            // A transport that cannot time the invoke alone gives the whole call, logon included.
            let invoke = info.invoke_time;

            Ok(Reading {
                facts: SystemFacts::from_rfc(&info, secrets),
                round_trip: invoke.unwrap_or(outer),
                includes_logon: invoke.is_none(),
            })
        }
    }
}
