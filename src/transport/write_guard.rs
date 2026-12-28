//! The `write: off` boundary of a transport: the allow-list of requests a connection that must
//! not write may send. It is pure, so every request is judged before any logon, connection open or
//! CSRF fetch can happen.

use super::admission::{is_class_name, reaches_classrun, split_query};
use super::{Request, TransportError};
use crate::operation::runner::is_runner_class;

const CLASSRUN: &str = "/sap/bc/adt/oo/classrun";

/// The paths of the reads and check runs `src` sends as a `POST`. Anything else is refused.
const READ_POSTS: [&str; 11] = [
    "/sap/bc/adt/abapunit/testruns",
    "/sap/bc/adt/atc/runs",
    "/sap/bc/adt/atc/worklists",
    "/sap/bc/adt/checkruns",
    "/sap/bc/adt/datapreview/ddic",
    "/sap/bc/adt/datapreview/freestyle",
    "/sap/bc/adt/functions/validation",
    "/sap/bc/adt/oo/validation/objectname",
    "/sap/bc/adt/programs/validation",
    "/sap/bc/adt/repository/informationsystem/usageReferences",
    "/sap/bc/adt/repository/nodestructure",
];

/// Whether `request` may leave a transport whose `write: off` guard is on with `runner_prefix`.
/// `GET` is always a read. A `POST` passes only for the listed reads and check runs or the
/// classrun of an existing class that is not a temporary runner class; every other method is
/// refused. The refusal names the method and the path without its query.
pub(super) fn check(request: &Request, runner_prefix: &str) -> Result<(), TransportError> {
    let (path, _) = split_query(&request.uri);

    let allowed = match request.method.as_str() {
        "GET" => true,
        "POST" if reaches_classrun(&request.uri) => path
            .strip_prefix(CLASSRUN)
            .and_then(|rest| rest.strip_prefix('/'))
            .is_some_and(|name| is_class_name(name) && !is_runner_class(name, runner_prefix)),
        "POST" => READ_POSTS.contains(&path),
        _ => false,
    };

    if allowed {
        Ok(())
    } else {
        Err(TransportError::RequestNotAllowed(format!(
            "write: off: {} {path}",
            request.method
        )))
    }
}
