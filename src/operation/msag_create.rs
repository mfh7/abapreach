//! The checks before an empty message class is created, and the simulate of the create; nothing
//! here writes.
use crate::app::{Attempt, Exit, Factories, end_session, route, stop};
use crate::backend::{BackendKind, Failure, OperationKind, Selection, SelectionReason};
use crate::config::Connection;
use crate::domain::{Outcome, Status};
use crate::object::check_package_scope;
use crate::operation::create::End;
use crate::operation::dictionary::PreviewError;
use crate::operation::msag::read_message_class;
use crate::operation::msag_put::create_body;
use crate::operation::transport_request::check_open_request;
use crate::transport::{Request, SadtTransport, TransportError};
const STATELESS_PINNED: &str = "ADT HTTP on this system keeps no stateful session (no sap-contextid), so a create there leaves objects that cannot be changed or deleted; use --backend rfc";
struct Params<'a> {
    name: &'a str,
    package: &'a str,
    tr: Option<&'a str>,
    user: &'a str,
}
/// Runs every check of a create and says what the create would do. No POST is sent.
pub fn create_simulate(
    conn: &Connection,
    factories: &mut dyn Factories,
    backend: Option<BackendKind>,
    name: &str,
    description: &str,
    package: &str,
    tr: Option<&str>,
) -> Exit {
    let name = name.to_ascii_uppercase();
    let language = conn.lang.clone();
    if let Err(reason) = create_body(&name, description, &language, package) {
        return stop(reason);
    }
    if description.ends_with(' ') {
        return stop("the description ends with a blank");
    }
    if let Err(reason) = check_package_scope(Some(package), tr) {
        return stop(reason);
    }
    let mut connection = conn.clone();
    connection.lang = language.clone();
    connection.http_language = Some(language.clone());
    let params = Params {
        name: &name,
        package,
        tr,
        user: &conn.user,
    };
    route(
        OperationKind::CreateMsag,
        backend,
        false,
        &connection,
        factories,
        |transport, selection, _, _| attempt(transport, selection, &params),
    )
}
fn attempt(
    transport: &mut dyn SadtTransport,
    selection: &Selection,
    params: &Params<'_>,
) -> Attempt {
    let end = flow(transport, selection, params);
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
fn flow(transport: &mut dyn SadtTransport, selection: &Selection, params: &Params<'_>) -> End {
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
    closed(transport, end)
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
