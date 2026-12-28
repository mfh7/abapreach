//! Creating an empty message class: one POST of the create body, then a read back in a fresh
//! session that decides the result; an uncertain POST is settled by that one read.
use crate::adt::{MessageClass, parse_message_class};
use crate::app::{Attempt, Exit, Factories, Opened, end_session, route, stop};
use crate::backend::{BackendKind, Failure, OperationKind, Selection, SelectionReason};
use crate::config::Connection;
use crate::domain::{Outcome, Status};
use crate::object::check_package_scope;
use crate::operation::create::End;
use crate::operation::deploy::{CancelFlag, INTERRUPT_EXIT_CODE, leaf_texts};
use crate::operation::dictionary::PreviewError;
use crate::operation::msag::{holds_raw_secret, read_message_class};
use crate::operation::msag_deploy::{Recording, RecordingTarget, check_recording};
use crate::operation::msag_put::create_body;
use crate::operation::text::squeeze;
use crate::operation::transport_request::check_open_request;
use crate::policy::Policies;
use crate::transport::{Request, Response, SadtTransport, TransportError};
const CONTENT_TYPE: &str = "application/vnd.sap.adt.mc.messageclass+xml";
const CANCELED_BEFORE: &str = "CANCELED: interrupted before the create POST: nothing was written";
const CANCELED_AFTER: &str = "CANCELED: interrupted during the create POST; result follows";
const STATELESS_PINNED: &str = "ADT HTTP on this system keeps no stateful session (no sap-contextid), so a create there leaves objects that cannot be changed or deleted; use --backend rfc";
struct Params<'a> {
    name: &'a str,
    description: &'a str,
    body: &'a str,
    package: &'a str,
    tr: Option<&'a str>,
    simulate: bool,
    language: &'a str,
    user: &'a str,
    policies: &'a Policies,
    connection: &'a Connection,
    redact_secrets: bool,
}
/// What a create leaves for a caller that needs more than the command line: the exit, the status
/// of the attempt and the backend it ended on.
pub struct Created {
    pub exit: Exit,
    pub status: Option<Status>,
    pub backend: Option<BackendKind>,
}
/// Checks the arguments of a create before anything is sent: the body rules, the description's
/// last character and the package and request rule.
pub fn check(
    conn: &Connection,
    name: &str,
    description: &str,
    package: &str,
    tr: Option<&str>,
) -> Result<(), String> {
    prepare(conn, name, description, package, tr).map(drop)
}
fn prepare(
    conn: &Connection,
    name: &str,
    description: &str,
    package: &str,
    tr: Option<&str>,
) -> Result<String, String> {
    let name = name.to_ascii_uppercase();
    let package = package.to_ascii_uppercase();
    let tr = tr.map(str::to_ascii_uppercase);
    let body = create_body(&name, description, &conn.lang, &package)?;
    if description.ends_with(' ') {
        return Err("the description ends with a blank".to_owned());
    }
    check_package_scope(Some(&package), tr.as_deref())?;
    Ok(body)
}
/// Creates an empty message class in `package` and reads it back in a new session. The write is
/// one POST that is never repeated.
#[allow(clippy::too_many_arguments)]
pub fn create(
    conn: &Connection,
    factories: &mut dyn Factories,
    backend: Option<BackendKind>,
    name: &str,
    description: &str,
    package: &str,
    tr: Option<&str>,
    simulate: bool,
) -> Exit {
    create_with_status(
        conn,
        factories,
        backend,
        name,
        description,
        package,
        tr,
        simulate,
        false,
    )
    .exit
}
/// [`create`] with the status and backend of the attempt that ended it, for the MCP tool.
#[allow(clippy::too_many_arguments)]
pub fn create_with_status(
    conn: &Connection,
    factories: &mut dyn Factories,
    backend: Option<BackendKind>,
    name: &str,
    description: &str,
    package: &str,
    tr: Option<&str>,
    simulate: bool,
    redact_secrets: bool,
) -> Created {
    let name = name.to_ascii_uppercase();
    let package = package.to_ascii_uppercase();
    let tr = tr.map(str::to_ascii_uppercase);
    let language = conn.lang.clone();
    let body = match prepare(conn, &name, description, &package, tr.as_deref()) {
        Ok(body) => body,
        Err(reason) => {
            return Created {
                exit: stop(reason),
                status: None,
                backend: None,
            };
        }
    };
    let mut connection = conn.clone();
    connection.lang = language.clone();
    connection.http_language = Some(language.clone());
    let params = Params {
        name: &name,
        description,
        body: &body,
        package: &package,
        tr: tr.as_deref(),
        simulate,
        language: &language,
        user: &conn.user,
        policies: &connection.policies,
        connection: &connection,
        redact_secrets,
    };
    let mut status = None;
    let mut selected = None;
    let exit = route(
        OperationKind::CreateMsag,
        backend,
        false,
        &connection,
        factories,
        |transport, selection, cancel, fresh| {
            let done = attempt(transport, selection, cancel, fresh, &params);
            status = done.outcome.status;
            selected = Some(selection.backend);
            done
        },
    );
    Created {
        exit,
        status,
        backend: selected,
    }
}
fn attempt(
    transport: &mut dyn SadtTransport,
    selection: &Selection,
    cancel: &CancelFlag,
    fresh: &mut dyn FnMut() -> Opened,
    params: &Params<'_>,
) -> Attempt {
    let end = flow(transport, selection, cancel, fresh, params);
    let mut stdout = vec![
        format!("backend: {}", selection.backend.token()),
        format!("reason: {}", selection.reason),
    ];
    stdout.extend(end.stdout);
    Attempt {
        outcome: Outcome {
            status: end.status,
            exit: end.exit,
            stdout: stdout.join("\n"),
            stderr: end.stderr.unwrap_or_default(),
        },
        failure: end.failure,
        fallback_allowed: end.fallback_allowed,
        detail: end.detail,
    }
}
fn flow(
    transport: &mut dyn SadtTransport,
    selection: &Selection,
    cancel: &CancelFlag,
    fresh: &mut dyn FnMut() -> Opened,
    params: &Params<'_>,
) -> End {
    match read_message_class(transport, params.name) {
        Ok(_) => {
            let end = End::rejected(format!("MSAG {} already exists", params.name));
            return closed(transport, end);
        }
        Err(PreviewError::Rejected(_)) => {}
        Err(PreviewError::Failed { failure, message }) => {
            let fallback = failure == Failure::PreSendConnectivity;
            return closed(transport, error_end(&message, failure, fallback));
        }
        Err(PreviewError::Refused(message)) => return closed(transport, End::stop(message)),
    }
    if selection.backend == BackendKind::AdtHttp && transport.stateful_supported().is_none() {
        let probe = Request::get("/sap/bc/adt/discovery");
        let response = match transport.request(probe) {
            Ok(response) => response,
            Err(error) => return closed(transport, End::error(&error, true)),
        };
        if let Some(error) = response.authorization_failure() {
            return closed(transport, End::error(&error, false));
        }
        if !(200..=299).contains(&response.status) {
            let error = TransportError::Http {
                status: response.status,
                message: String::new(),
            };
            return closed(transport, End::error(&error, true));
        }
    }
    if transport.stateful_supported() == Some(false) {
        let end = if selection.reason == SelectionReason::ExplicitBackend {
            End::stop(STATELESS_PINNED)
        } else {
            End::stateful_unavailable()
        };
        return closed(transport, end);
    }
    if let Some(tr) = params.tr
        && let Err(reason) = check_open_request(transport, tr, params.user)
    {
        return closed(transport, End::stop(reason));
    }
    if params.simulate {
        let mut end = End::with(
            Status::SimulatedOk,
            "CREATE_SIM: SIMULATED_OK",
            "validated; nothing was written",
        );
        let request = params
            .tr
            .map(|tr| format!(" (request {tr})"))
            .unwrap_or_default();
        let line = format!(
            "WILL CREATE MSAG {} in package {}{request}",
            params.name, params.package
        );
        end.stdout.insert(0, line);
        return closed(transport, end);
    }
    let _write = cancel.hold_write();
    if cancel.is_set() {
        return closed(transport, cancel_before());
    }
    let uri = match params.tr {
        Some(tr) => format!("/sap/bc/adt/messageclass?corrNr={tr}"),
        None => "/sap/bc/adt/messageclass".to_owned(),
    };
    let mut request = Request::post(uri, params.body.as_bytes().to_vec());
    request
        .headers
        .insert("Content-Type".to_owned(), CONTENT_TYPE.to_owned());
    let response = match transport.request(request) {
        Ok(response) => response,
        Err(error) if error.was_sent() => {
            let cause = format!("the create POST got no reply: {error}");
            return settle_after_post(transport, cancel, fresh, params, cause);
        }
        Err(error) => return finish_post(transport, cancel, End::error(&error, true)),
    };
    if let Some(stop) = post_end(&response) {
        return match stop {
            PostStop::Uncertain(cause) => {
                settle_after_post(transport, cancel, fresh, params, cause)
            }
            PostStop::Final(end) => finish_post(transport, cancel, end),
        };
    }
    let close_note = end_session(transport);
    let back = read_back(fresh, params);
    let end = match back.class {
        Ok(Some(class)) => compare(&class, params, back.recording),
        Ok(None) => End::rejected(format!(
            "MSAG {} was not found at read back; verify before repeating",
            params.name
        )),
        Err(reason) => unreadable(reason, params.name),
    };
    canceled_after_post(cancel, with_notes(end, [close_note, back.note]))
}
fn settle_after_post(
    transport: &mut dyn SadtTransport,
    cancel: &CancelFlag,
    fresh: &mut dyn FnMut() -> Opened,
    params: &Params<'_>,
    cause: String,
) -> End {
    let close_note = end_session(transport);
    let back = read_back(fresh, params);
    let end = match back.class {
        Ok(Some(class)) => found_after_uncertain(&class, params, &cause, back.recording),
        Ok(None) => End::rejected(format!(
            "{cause}; MSAG {} was not found at read back; verify before repeating",
            params.name
        )),
        Err(reason) => unreadable(format!("{cause}; {reason}"), params.name),
    };
    canceled_after_post(cancel, with_notes(end, [close_note, back.note]))
}
fn with_notes(mut end: End, notes: [Option<String>; 2]) -> End {
    for note in notes.into_iter().flatten() {
        end.warn(note);
    }
    end
}
struct ReadBack {
    class: Result<Option<MessageClass>, String>,
    recording: Option<Recording>,
    note: Option<String>,
}
fn read_back(fresh: &mut dyn FnMut() -> Opened, params: &Params<'_>) -> ReadBack {
    let mut transport = match fresh() {
        Ok(transport) => transport,
        Err(error) => {
            let cause = format!("the read back session could not open: {error}");
            return ReadBack {
                class: Err(cause),
                recording: None,
                note: None,
            };
        }
    };
    let class = match read_message_class(&mut *transport, params.name) {
        Ok(body) => parse_back(body),
        Err(PreviewError::Rejected(_)) => Ok(None),
        Err(PreviewError::Failed { message, .. }) => {
            Err(format!("the read back failed: {message}"))
        }
        Err(PreviewError::Refused(message)) => Err(format!("the read back was refused: {message}")),
    };
    let recording = match (&class, params.tr) {
        (Ok(Some(class)), Some(tr)) if differences(class, params).is_empty() => {
            Some(check_recording(
                &mut *transport,
                tr,
                params.name,
                RecordingTarget::Class,
                params.policies,
            ))
        }
        _ => None,
    };
    ReadBack {
        class,
        recording,
        note: end_session(&mut *transport),
    }
}
fn parse_back(body: Vec<u8>) -> Result<Option<MessageClass>, String> {
    let xml =
        String::from_utf8(body).map_err(|e| format!("the read back reply is not UTF-8: {e}"))?;
    let class = parse_message_class(&xml)
        .map_err(|m| format!("the read back reply could not be read: {}", squeeze(&m)))?;
    Ok(Some(class))
}
fn difference(label: &str, sent: &str, got: &str, params: &Params<'_>) -> String {
    if params.redact_secrets && holds_raw_secret(params.connection, [sent, got]) {
        format!("{label}: differs from the one sent (value not shown)")
    } else {
        format!("{label}: sent {sent:?}, read back {got:?}")
    }
}
fn differences(class: &MessageClass, params: &Params<'_>) -> Vec<String> {
    let language = params.language.trim().to_ascii_uppercase();
    let package = params.package.to_ascii_uppercase();
    let mut differs = Vec::new();
    if class.description != params.description {
        let (d, g) = (params.description, class.description.as_str());
        differs.push(difference("description", d, g, params));
    }
    if !class.master_language.trim().eq_ignore_ascii_case(&language) {
        let g = class.master_language.as_str();
        differs.push(difference("master language", &language, g, params));
    }
    let got = class.package.as_deref().unwrap_or("");
    if !got.eq_ignore_ascii_case(&package) {
        differs.push(difference("package", &package, got, params));
    }
    differs
}
fn compare(class: &MessageClass, params: &Params<'_>, recording: Option<Recording>) -> End {
    let differs = differences(class, params);
    if !differs.is_empty() {
        return End::partial(format!(
            "the read back differs from the create: {}",
            differs.join("; ")
        ));
    }
    let mut end = End::with(
        Status::Active,
        "CREATE: ACTIVE",
        format!("MSAG {} created", params.name),
    );
    match recording {
        None | Some(Recording::Recorded) => end,
        Some(Recording::Missing(line)) => End::partial(line),
        Some(Recording::NotChecked(line)) => {
            end.warn(line);
            end.exit = 1;
            end
        }
    }
}
fn found_after_uncertain(
    class: &MessageClass,
    params: &Params<'_>,
    cause: &str,
    recording: Option<Recording>,
) -> End {
    let differs = differences(class, params);
    let read_back = if differs.is_empty() {
        String::new()
    } else {
        format!(
            "; the read back differs from the create: {}",
            differs.join("; ")
        )
    };
    let mut reason = format!(
        "{cause}; MSAG {} exists; the create is not repeated{read_back}",
        params.name
    );
    let mut warning = None;
    match recording {
        None | Some(Recording::Recorded) => {}
        Some(Recording::Missing(line)) => {
            reason.push_str("; ");
            reason.push_str(&line);
        }
        Some(Recording::NotChecked(line)) => warning = Some(line),
    }
    let mut end = End::partial(reason);
    if let Some(line) = warning {
        end.warn(line);
        end.exit = 1;
    }
    end
}
enum PostStop {
    Final(End),
    Uncertain(String),
}
fn post_end(response: &Response) -> Option<PostStop> {
    if let Some(error) = response.authorization_failure() {
        return Some(PostStop::Final(End::error(&error, false)));
    }
    match response.status {
        200..=299 => None,
        status @ 500..=599 => Some(PostStop::Uncertain(format!(
            "the create POST answered HTTP {status}"
        ))),
        status => {
            let body = String::from_utf8_lossy(&response.body);
            let reason = detail(&body).map_or_else(
                || format!("HTTP {status}"),
                |d| format!("HTTP {status}: {d}"),
            );
            Some(PostStop::Final(End::rejected(reason)))
        }
    }
}
fn detail(body: &str) -> Option<String> {
    let fields = leaf_texts(body).ok()?;
    fields
        .get("localizedMessage")
        .or_else(|| fields.get("message"))
        .map(|t| t.trim().to_owned())
        .filter(|t| !t.is_empty())
}
fn finish_post(transport: &mut dyn SadtTransport, cancel: &CancelFlag, end: End) -> End {
    canceled_after_post(cancel, closed(transport, end))
}
fn closed(transport: &mut dyn SadtTransport, mut end: End) -> End {
    if let Some(note) = end_session(transport) {
        end.warn(note);
    }
    end
}
fn error_end(message: &str, failure: Failure, fallback_allowed: bool) -> End {
    End {
        stderr: Some(format!("ERROR: {message}")),
        failure: Some(failure),
        fallback_allowed,
        detail: Some(message.to_owned()),
        ..End::new(None, 1)
    }
}
fn unreadable(reason: String, name: &str) -> End {
    End::partial(format!(
        "{reason}; check whether message class {name} exists before repeating"
    ))
}
fn cancel_before() -> End {
    End {
        stderr: Some(CANCELED_BEFORE.to_owned()),
        ..End::new(None, INTERRUPT_EXIT_CODE)
    }
}
fn canceled_after_post(cancel: &CancelFlag, mut end: End) -> End {
    if cancel.is_set() {
        end.exit = INTERRUPT_EXIT_CODE;
        end.warn_first(CANCELED_AFTER.to_owned());
    }
    end
}
