//! Reads one message class for the export: its master language, a session in that language and
//! its rendered file.

use crate::adt::MessageClass;
use crate::app::end_session;
use crate::backend::{BackendKind, Failure};
use crate::operation::dictionary::PreviewError;
use crate::operation::export::{MasterLogon, fatal};
use crate::operation::msag::{self, MsagFile};
use crate::operation::read::ReadError;
use crate::operation::session_renewal::RenewingSession;
use crate::transport::TransportError;
use std::collections::BTreeMap;

pub(crate) enum MsagRead {
    File(MsagFile),
    Failed(String),
}

/// Reads one message class through the export session and, unless RFC SADT already uses its
/// master language, a session opened in that language.
pub(crate) fn read_msag(
    session: &mut RenewingSession<'_>,
    name: &str,
    logon: &mut MasterLogon<'_>,
    refused_languages: &mut BTreeMap<String, String>,
    warnings: &mut Vec<String>,
) -> Result<MsagRead, ReadError> {
    let first = msag::fetch(session, name);
    if let Some(error) = session.failed_open() {
        return Err(read_error(error));
    }
    let first = match first {
        Ok(class) => class,
        Err(error) => return preview_outcome(error),
    };
    let language = match msag::master_language(&first) {
        Ok(language) => language,
        Err(error) => return Ok(MsagRead::Failed(msag_reason(error))),
    };
    if logon.backend == BackendKind::RfcSadt
        && logon.language.trim().eq_ignore_ascii_case(&language)
    {
        return Ok(checked_render(&first, &language, logon.backend));
    }
    let key = language.to_ascii_uppercase();
    if let Some(reason) = refused_languages.get(&key) {
        return Ok(MsagRead::Failed(reason.clone()));
    }
    let mut transport = match (logon.open)(&language) {
        Ok(transport) => transport,
        Err(error) => {
            if Failure::from(&error) == Failure::Authorization {
                let reason = format!("logon in language {language} was refused: {error}");
                refused_languages.insert(key, reason.clone());
                return Ok(MsagRead::Failed(reason));
            }
            return Err(read_error(&error));
        }
    };
    let outcome = match msag::fetch(&mut *transport, name) {
        Ok(class) => Ok(checked_render(&class, &language, logon.backend)),
        Err(error) => preview_outcome(error),
    };
    if let Some(warning) = end_session(&mut *transport) {
        warnings.push(warning);
    }
    outcome
}

fn checked_render(class: &MessageClass, language: &str, backend: BackendKind) -> MsagRead {
    if let Err(error) = msag::check_language(class, language, backend) {
        return MsagRead::Failed(msag_reason(error));
    }
    match msag::render(class) {
        Ok(file) => MsagRead::File(file),
        Err(message) => MsagRead::Failed(format!("cannot render the message class: {message}")),
    }
}

fn preview_outcome(error: PreviewError) -> Result<MsagRead, ReadError> {
    let read = match error {
        PreviewError::Failed { failure, message } => ReadError {
            failure,
            message,
            stop: false,
        },
        error => return Ok(MsagRead::Failed(msag_reason(error))),
    };
    if fatal(&read) {
        Err(read)
    } else {
        Ok(MsagRead::Failed(read.message))
    }
}

fn msag_reason(error: PreviewError) -> String {
    match error {
        PreviewError::Refused(message) | PreviewError::Rejected(message) => message,
        PreviewError::Failed { message, .. } => message,
    }
}

fn read_error(error: &TransportError) -> ReadError {
    ReadError {
        failure: Failure::from(error),
        message: error.to_string(),
        stop: false,
    }
}
