//! Reading one object for the package export: its main source and, for a class, its local
//! includes. Each part carries its own failure, so one unreadable include leaves the other parts
//! in place.

use crate::backend::Failure;
use crate::cli::{IncludeKind, ObjectKind};
use crate::operation::read::{ReadError, ReadProg, ReadTarget, fetch_class_include};
use crate::transport::SadtTransport;

/// One part of an object's source: the main source (`include: None`) or a class include. A
/// failure carries the reason and does not end the read of the other parts.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Part {
    pub include: Option<IncludeKind>,
    pub source: Result<Vec<String>, String>,
}

const CLASS_INCLUDES: [IncludeKind; 4] = [
    IncludeKind::Ccdef,
    IncludeKind::Ccimp,
    IncludeKind::Ccmac,
    IncludeKind::Ccau,
];

/// Reads `kind` `name` and, for a class with a readable main source, its local includes. It
/// opens nothing; the later command wraps the transport in a renewing session
/// (`RenewingSession`). A refused logon, a connection failure or an uncertain send ends the read
/// with `Err`; every other failure becomes the reason of its part.
pub fn read_object(
    transport: &mut dyn SadtTransport,
    kind: ObjectKind,
    name: &str,
    group: Option<&str>,
) -> Result<Vec<Part>, ReadError> {
    let target = ReadTarget::new(kind, name).group(group);
    let main = match ReadProg::fetch_lines(transport, target) {
        Ok(lines) => Ok(lines),
        Err(error) if fatal(&error) => return Err(error),
        Err(error) => Err(error.message),
    };
    let main_failed = main.is_err();
    let mut parts = vec![Part {
        include: None,
        source: main,
    }];

    if kind != ObjectKind::Clas || main_failed {
        return Ok(parts);
    }

    for include in CLASS_INCLUDES {
        match fetch_class_include(transport, name, include) {
            Ok(None) => {}
            Ok(Some(lines)) => parts.push(Part {
                include: Some(include),
                source: Ok(lines),
            }),
            Err(error) if fatal(&error) => return Err(error),
            Err(error) => parts.push(Part {
                include: Some(include),
                source: Err(error.message),
            }),
        }
    }

    Ok(parts)
}

/// The classes that end the whole read: a refused logon must not be retried, and a connection
/// failure or an uncertain send makes every later request pointless.
fn fatal(error: &ReadError) -> bool {
    matches!(
        error.failure,
        Failure::Authorization | Failure::PreSendConnectivity | Failure::PostSendUncertain
    )
}
