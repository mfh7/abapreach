use crate::cli::{CreateKind, ObjectKind};
use crate::transport::TransportError;
use std::fmt;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BackendKind {
    AdtHttp,
    RfcSadt,
}

impl fmt::Display for BackendKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AdtHttp => write!(formatter, "ADT HTTP"),
            Self::RfcSadt => write!(formatter, "RFC SADT"),
        }
    }
}

impl BackendKind {
    /// Short token used by the report that simulate and deploy print.
    pub fn token(self) -> &'static str {
        match self {
            Self::AdtHttp => "adt",
            Self::RfcSadt => "rfc",
        }
    }
}

/// Why the router picked the backend an operation runs on.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum SelectionReason {
    /// `--backend` named it.
    ExplicitBackend,
    /// No `--backend`: ADT is tried first.
    DefaultAdt,
    /// No `--backend` and no ADT endpoint in the config, so the connection runs on RFC only.
    RfcOnly,
    /// The first backend failed before it sent a write request; the string is that failure.
    Fallback(String),
}

impl fmt::Display for SelectionReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ExplicitBackend => write!(formatter, "explicit --backend"),
            Self::DefaultAdt => write!(formatter, "default ADT"),
            Self::RfcOnly => write!(formatter, "RFC-only connection (ADT not configured)"),
            Self::Fallback(failure) => write!(formatter, "fallback to RFC: {failure}"),
        }
    }
}

/// The router's decision: the backend that runs the operation and why it was chosen.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Selection {
    pub backend: BackendKind,
    pub reason: SelectionReason,
}

impl Selection {
    pub fn new(backend: BackendKind, reason: SelectionReason) -> Self {
        Self { backend, reason }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OperationKind {
    Read(ObjectKind),
    ReadMsag,
    SimulateMsag,
    DeployMsag,
    CreateMsag,
    Deploy(ObjectKind),
    Create(CreateKind),
    ReadTable,
    Sql,
    Search,
    Versions,
    Dumps,
    Dump,
    WhereUsed,
    TransportLog,
    Gate,
    GateRun,
    Status,
    Fields,
    Delete,
    /// `unlock`: removes the planned SM12 locks with one snippet run.
    Unlock,
    /// `run`: the class, report or snippet an operation executes.
    Run,
    Doctor,
    Ping,
    Inactive,
    Activate,
    Aunit,
    Atc,
    Check,
    Export,
    Drift,
}

impl fmt::Display for OperationKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read(kind) => write!(formatter, "read {}", kind.token()),
            Self::ReadMsag => write!(formatter, "read MSAG"),
            Self::SimulateMsag => write!(formatter, "simulate MSAG"),
            Self::DeployMsag => write!(formatter, "deploy MSAG"),
            Self::CreateMsag => write!(formatter, "create MSAG"),
            Self::Deploy(kind) => write!(formatter, "deploy {}", kind.token()),
            Self::Create(kind) => write!(formatter, "create {}", kind.token()),
            Self::ReadTable => write!(formatter, "read-table"),
            Self::Sql => write!(formatter, "sql"),
            Self::Search => write!(formatter, "search"),
            Self::Versions => write!(formatter, "versions"),
            Self::Dumps => write!(formatter, "dumps"),
            Self::Dump => write!(formatter, "dump"),
            Self::WhereUsed => write!(formatter, "where-used"),
            Self::TransportLog => write!(formatter, "transport-log"),
            Self::Gate => write!(formatter, "gate"),
            Self::GateRun => write!(formatter, "gate"),
            Self::Status => write!(formatter, "status"),
            Self::Fields => write!(formatter, "fields"),
            Self::Delete => write!(formatter, "delete"),
            Self::Unlock => write!(formatter, "unlock"),
            Self::Run => write!(formatter, "run"),
            Self::Doctor => write!(formatter, "doctor"),
            Self::Ping => write!(formatter, "ping"),
            Self::Inactive => write!(formatter, "inactive"),
            Self::Activate => write!(formatter, "activate"),
            Self::Aunit => write!(formatter, "aunit"),
            Self::Atc => write!(formatter, "atc"),
            Self::Check => write!(formatter, "check"),
            Self::Export => write!(formatter, "export"),
            Self::Drift => write!(formatter, "drift"),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Failure {
    Initial,
    PreSendConnectivity,
    CapabilityUnavailable,
    Authorization,
    Conflict,
    Validation,
    PostSendUncertain,
}

impl fmt::Display for Failure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Initial => write!(formatter, "initial selection"),
            Self::PreSendConnectivity => write!(formatter, "pre-send connectivity"),
            Self::CapabilityUnavailable => write!(formatter, "capability unavailable"),
            Self::Authorization => write!(formatter, "authorization"),
            Self::Conflict => write!(formatter, "conflict"),
            Self::Validation => write!(formatter, "validation"),
            Self::PostSendUncertain => write!(formatter, "post-send uncertainty"),
        }
    }
}

impl From<&TransportError> for Failure {
    fn from(error: &TransportError) -> Self {
        match error {
            TransportError::PreSendConnectivity(_) | TransportError::NoResponse(_) => {
                Self::PreSendConnectivity
            }
            TransportError::PostSendUncertain(_) => Self::PostSendUncertain,
            TransportError::Sent(error) => Self::from(error.as_ref()),
            TransportError::Authorization(_) | TransportError::CsrfRequired => Self::Authorization,
            TransportError::Http { status, .. } => match status {
                401 => Self::Authorization,
                409 | 423 => Self::Conflict,
                _ => Self::Validation,
            },
            TransportError::Protocol(_) | TransportError::RequestNotAllowed(_) => Self::Validation,
        }
    }
}

/// Chooses a backend. ADT is always tried first, so a fallback means RFC; the caller never
/// asks again after the RFC backend itself failed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Router {
    adt_http: bool,
    rfc_sadt: bool,
}

impl Router {
    pub fn new(adt_http: bool, rfc_sadt: bool) -> Self {
        Self { adt_http, rfc_sadt }
    }

    pub fn both() -> Self {
        Self::new(true, true)
    }

    /// `base_given` is true for a deploy with `--base`; like `--backend`, it pins the backend.
    pub fn select(
        &self,
        operation: OperationKind,
        explicit: Option<BackendKind>,
        base_given: bool,
        failure: Failure,
    ) -> Result<BackendKind, String> {
        if failure == Failure::Initial {
            return match explicit {
                Some(backend) => self.require(operation, backend),
                None if self.adt_http => Ok(BackendKind::AdtHttp),
                None => self.require(operation, BackendKind::RfcSadt),
            };
        }

        if explicit.is_some() || base_given {
            let pin = if explicit.is_some() {
                "--backend"
            } else {
                "--base"
            };

            return Err(format!(
                "{operation} cannot fall back after {failure}: {pin} pins the backend"
            ));
        }

        match failure {
            Failure::PreSendConnectivity | Failure::CapabilityUnavailable => {
                self.require(operation, BackendKind::RfcSadt)
            }
            _ => Err(format!("{operation} cannot fall back after {failure}")),
        }
    }

    fn require(
        &self,
        operation: OperationKind,
        backend: BackendKind,
    ) -> Result<BackendKind, String> {
        let available = match backend {
            BackendKind::AdtHttp => self.adt_http,
            BackendKind::RfcSadt => self.rfc_sadt,
        };

        if available {
            Ok(backend)
        } else {
            Err(format!("{backend} is not available for {operation}"))
        }
    }
}
