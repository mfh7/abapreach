use crate::backend::{BackendKind, Failure, OperationKind, Router, Selection, SelectionReason};
use crate::cli::{
    Backend, Command, CreateKind, DeleteKind, DeleteTarget, JobCommand, LineRange, ObjectKind,
    Owner, RunKind, Subc, TypeArg,
};
use crate::config::{
    Config, ConfigPaths, Connection, LocalCredentialsPermission, local_credentials_permission,
    scrub, tls_warning,
};
use crate::domain::{Origin, Outcome, Status};
use crate::extension::{
    CreateRequest, ExtensionDelete, ExtensionKind, ExtensionOp, ExtensionOptions, MixedDelete,
    ReadRequest, Registry, RunContext, SharedFactories, adt_label, adt_pin,
};
use crate::hash::local_source_lines;
use crate::mcp::{Server, serve_with};
use crate::mcp_read::ReadTools;
use crate::mcp_write::{McpTools, TokenGate};
use crate::object::{
    check_create, check_create_extension, check_deploy_options, check_deploy_source, check_read,
    check_read_extension, check_versions,
};
use crate::operation::activate::{self, ActivateInput};
use crate::operation::atc;
use crate::operation::aunit::{self, Scope};
use crate::operation::call;
use crate::operation::check;
use crate::operation::create::{CreateInput, CreateProg};
use crate::operation::create_ddic::{self, DdicCreate};
use crate::operation::create_tr::{self, CreateTrCli};
use crate::operation::ddic_reader::ExportReader;
use crate::operation::delete::{self, Context};
use crate::operation::delete_adt::{AdtDelete, NO_STATEFUL_SESSION};
use crate::operation::delete_ddic::{DdicDelete, DdicEnv, RunnerBatch, batch_unsent_failure};
use crate::operation::delete_remains::{self, RemainsEnv};
use crate::operation::delete_tr;
use crate::operation::deploy::{CancelFlag, DeployInput, DeployProg, DeployScope, DeploySource};
use crate::operation::deploy_ddic::{self, DdicDeploy};
use crate::operation::dictionary::PreviewError;
use crate::operation::doctor::Doctor;
use crate::operation::drift;
use crate::operation::dumps::{self, DumpQuery, ListOptions, ListQuery};
use crate::operation::export::{self, CollectError, ExportError, MasterLogon};
use crate::operation::export_report;
use crate::operation::fields::{self, FieldsError};
use crate::operation::gate;
use crate::operation::inactive;
use crate::operation::job;
use crate::operation::locks;
use crate::operation::mirror;
use crate::operation::msag;
use crate::operation::msag_create;
use crate::operation::msag_delete::MsagDelete;
use crate::operation::msag_deploy;
use crate::operation::msag_plan;
use crate::operation::msag_simulate;
use crate::operation::payload::Kind;
use crate::operation::ping;
use crate::operation::quality;
use crate::operation::read::{ReadError, ReadProg, ReadTarget, emit_lines};
use crate::operation::read_ddic::{self, DdicRead};
use crate::operation::read_table::{
    CLI_MAX_ROWS, MAX_OUTPUT_BYTES, Query, ReadTable, ReadTableRequest, TableData, identifier,
};
use crate::operation::run::{DEFAULT_TIMEOUT_SECS, RunResult};
use crate::operation::run_plan::{RawArgs, RunArgs};
use crate::operation::run_runner::{DEFAULT_MAX_OUTPUT, RunCall, RunSettings, unix_now};
use crate::operation::runner_reconcile::SystemClock;
use crate::operation::runner_route::random_nonce;
use crate::operation::runner_tran::{self, TranCreate, TranRead};
use crate::operation::search::{self, Query as SearchQuery};
use crate::operation::session_renewal::RenewingSession;
use crate::operation::simulate_ddic::{self, DdicSimulate, Simulation};
use crate::operation::sql::{self, Query as SqlQuery, TEXT_MAX};
use crate::operation::status;
use crate::operation::tran_preview;
use crate::operation::transport_check::CheckError;
use crate::operation::transport_log;
use crate::operation::unlock;
use crate::operation::versions::{self, VersionRead};
use crate::operation::where_used::{self, Query as WhereUsedQuery};
use crate::policy::{Confirmer, RunPolicy, Terminal, WritePolicy};
use crate::runner_cli::{self, CreateOptions, SourceOptions};
use crate::transport::http::{HttpConfig, HttpTransport};
use crate::transport::rfc::{
    DynamicRfcApi, Env, FunctionApi, RfcApi, RfcLibrary, RfcTransport, connection_parameters,
};
use crate::transport::{Request, Response, SadtTransport, TransportError};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const HTTP_TIMEOUT: Duration = Duration::from_secs(60);

/// What the process prints and returns; `main` only writes it out.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Exit {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

pub type Opened = Result<Box<dyn SadtTransport>, TransportError>;

/// The RFC library a probe found: its identity and the discovery notes behind the choice.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RfcLibraryInfo {
    pub identity: RfcLibraryIdentity,
    /// Discovery decisions the doctor prints, such as a SAP GUI location it skipped.
    pub notes: Vec<String>,
}

/// The doctor-facing library identity: path, version, architecture, family, and source.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RfcLibraryIdentity {
    pub path: String,
    pub version: String,
    pub architecture: String,
    pub family: String,
    pub source: String,
    /// The character size the library reads: `UTF-16` or `single-byte`.
    pub chars: String,
}

/// What an RFC probe found: the ping result and, after a passed ping, the logon behind it. The
/// doctor and the DDIC read keep the handle only after a passed ping.
pub struct RfcProbe {
    pub ping: Result<(), TransportError>,
    /// `Some` only after a passed ping; an `Err` keeps the open error of that logon.
    pub function: Option<Result<Box<dyn FunctionApi>, TransportError>>,
}

/// Opens the transports; tests replace it so no network is touched. A failed open must be a
/// pre-send failure (nothing was sent yet).
pub trait Factories {
    fn adt(&mut self, connection: &Connection) -> Opened;

    fn rfc(&mut self, connection: &Connection) -> Opened;

    /// Loads the RFC library without opening a connection; used by the doctor probe.
    fn rfc_library(&mut self, connection: &Connection) -> Result<RfcLibraryInfo, String>;

    /// One `RfcPing`: a probe's only logon on RFC.
    fn rfc_ping(&mut self, connection: &Connection) -> Result<(), TransportError>;

    /// The RFC probe of the doctor and the DDIC read: one ping and, only when it passed, the
    /// generic function-call layer on that same logon, so a probe run never logs on twice. A failed
    /// ping opens nothing more. The default belongs to test doubles that count `rfc_ping` and
    /// `function_api` separately.
    fn rfc_probe(&mut self, connection: &Connection) -> RfcProbe {
        let ping = self.rfc_ping(connection);
        let function = ping.is_ok().then(|| self.function_api(connection));

        RfcProbe { ping, function }
    }

    /// An RFC logon for generic function-module calls. The default belongs to factories that carry
    /// no RFC (a test double); the real ones override.
    fn function_api(&mut self, _: &Connection) -> Result<Box<dyn FunctionApi>, TransportError> {
        Err(TransportError::PreSendConnectivity(
            "function calls are not available from these factories".to_owned(),
        ))
    }

    /// A NEW logon for the read-only reconciliation of an uncertain write.
    fn function_api_fresh(
        &mut self,
        connection: &Connection,
    ) -> Result<Box<dyn FunctionApi>, TransportError> {
        self.function_api(connection)
    }

    fn cancel(&self) -> CancelFlag {
        CancelFlag::new()
    }
}

pub struct RealFactories {
    cancel: CancelFlag,
}

impl RealFactories {
    pub fn new(cancel: CancelFlag) -> Self {
        Self { cancel }
    }

    fn rfc_api(connection: &Connection) -> Result<DynamicRfcApi, TransportError> {
        let parameters =
            connection_parameters(connection).map_err(TransportError::PreSendConnectivity)?;

        RfcLibrary::load(&Env::current())
            .and_then(|library| DynamicRfcApi::load(library, parameters))
            .map_err(TransportError::PreSendConnectivity)
    }

    fn rfc_transport<A: RfcApi>(api: A, connection: &Connection) -> RfcTransport<A> {
        let mut transport = RfcTransport::new(api);

        if connection.policies.write == WritePolicy::Off {
            transport.set_write_off(&connection.runner_prefix);
        }

        transport
    }
}

impl Factories for RealFactories {
    fn adt(&mut self, connection: &Connection) -> Opened {
        let adt = connection.adt.as_ref().ok_or_else(|| {
            TransportError::PreSendConnectivity(format!(
                "ADT not configured for connection {}",
                connection.id
            ))
        })?;
        let mut transport = HttpTransport::connect(HttpConfig {
            base_url: format!("{}://{}:{}", adt.scheme, adt.host, adt.port),
            client: connection.client.clone(),
            username: connection.user.clone(),
            password: connection.password.clone(),
            language: connection.http_language.clone(),
            ca_file: adt.ca_file.clone(),
            insecure: adt.insecure,
            timeout: HTTP_TIMEOUT,
        })?;

        if connection.policies.write == WritePolicy::Off {
            transport.set_write_off(&connection.runner_prefix);
        }

        Ok(Box::new(transport))
    }

    fn rfc(&mut self, connection: &Connection) -> Opened {
        let api = Self::rfc_api(connection)?;

        Ok(Box::new(Self::rfc_transport(api, connection)))
    }

    fn rfc_library(&mut self, _: &Connection) -> Result<RfcLibraryInfo, String> {
        let env = Env::current();
        let library = RfcLibrary::load(&env)?;
        let identity = library.identity()?;
        let mut notes = env.notes().to_vec();

        notes.extend(library.notes().iter().cloned());
        notes.push(library.trace_target().label());

        Ok(RfcLibraryInfo {
            identity: RfcLibraryIdentity {
                path: identity.path().display().to_string(),
                version: identity.version().to_owned(),
                architecture: identity.arch().label().to_owned(),
                family: identity.family().label().to_owned(),
                source: identity.source().label().to_owned(),
                chars: identity.width().label().to_owned(),
            },
            notes,
        })
    }

    fn rfc_ping(&mut self, connection: &Connection) -> Result<(), TransportError> {
        let mut api = Self::rfc_api(connection)?;
        let result = api.ping();

        api.close();
        result
    }

    fn rfc_probe(&mut self, connection: &Connection) -> RfcProbe {
        let mut api = match Self::rfc_api(connection) {
            Ok(api) => api,
            Err(error) => {
                return RfcProbe {
                    ping: Err(error),
                    function: None,
                };
            }
        };
        let ping = api.ping();

        if ping.is_err() {
            api.close();

            return RfcProbe {
                ping,
                function: None,
            };
        }

        // The probe keeps the pinged logon; dropping it logs off.
        RfcProbe {
            ping,
            function: Some(Ok(Box::new(api))),
        }
    }

    fn function_api(
        &mut self,
        connection: &Connection,
    ) -> Result<Box<dyn FunctionApi>, TransportError> {
        Ok(Box::new(Self::rfc_api(connection)?))
    }

    fn cancel(&self) -> CancelFlag {
        self.cancel.clone()
    }
}

pub fn run(
    args: Vec<String>,
    env: BTreeMap<String, String>,
    factories: &mut dyn Factories,
) -> Exit {
    run_registered(args, env, factories, &Registry::new())
}

/// [`run`] with a confirmer other than the terminal; tests answer without one.
pub fn run_with_confirmer(
    args: Vec<String>,
    env: BTreeMap<String, String>,
    factories: &mut dyn Factories,
    confirmer: &dyn Confirmer,
) -> Exit {
    run_registered_with_confirmer(args, env, factories, &Registry::new(), confirmer)
}

/// [`run`] with the registry of the process; `extension::run_with` is the public name.
pub(crate) fn run_registered(
    args: Vec<String>,
    env: BTreeMap<String, String>,
    factories: &mut dyn Factories,
    registry: &Registry,
) -> Exit {
    run_registered_with_confirmer(args, env, factories, registry, &Terminal)
}

fn run_registered_with_confirmer(
    args: Vec<String>,
    env: BTreeMap<String, String>,
    factories: &mut dyn Factories,
    registry: &Registry,
    confirmer: &dyn Confirmer,
) -> Exit {
    // Test-only: an unknown value stops the command before any connection is opened.
    #[cfg(feature = "fault-injection")]
    let warning = match crate::fault::Fault::from_lookup_with(
        env.get(crate::fault::ENV).map(String::as_str),
        &registry.fault_targets(),
    ) {
        Ok(faults) => crate::fault::Fault::warning(&faults),
        Err(message) => return stop(message),
    };
    #[cfg(not(feature = "fault-injection"))]
    let warning: Option<String> = None;
    let (cli, options) = match crate::cli::parse(args, registry) {
        Ok(parsed) => parsed,
        Err(error) if error.use_stderr() => {
            return with_warning(
                stop(error.render().to_string().trim_end()),
                warning.as_deref(),
            );
        }
        Err(error) => {
            return with_warning(
                Exit {
                    code: error.exit_code(),
                    stdout: error.render().to_string().trim_end().to_owned(),
                    stderr: String::new(),
                },
                warning.as_deref(),
            );
        }
    };
    // `ping` prints the instance name as SAP reports it; only the doctor also masks the hosts.
    let masks_hosts = matches!(cli.command, Command::Doctor { .. });
    let Some(conn) = connection_id(&cli.command) else {
        return with_warning(mcp(env, factories, registry), warning.as_deref());
    };
    let (connection, local_credentials) = match resolve(conn, &env) {
        Ok(resolved) => resolved,
        Err(message) => return with_warning(stop(message), warning.as_deref()),
    };
    // A `--remains` delete refused by the run policy opens no session, so the warning about an
    // insecure connection must not join its STOP; every other command keeps the warning.
    let refused_remains = connection.policies.run == RunPolicy::Off
        && matches!(&cli.command, Command::Delete { remains: true, .. });
    let tls_warning_on_stderr = matches!(
        &cli.command,
        Command::Call {
            describe: false,
            simulate: false,
            ..
        } | Command::Job { .. }
    );
    let exit = with_warning(
        execute(
            cli.command,
            &connection,
            local_credentials,
            factories,
            registry,
            &options,
            confirmer,
        ),
        warning.as_deref(),
    );
    let mut stdout = exit.stdout;
    let mut stderr = exit.stderr;

    if let Some(warning) = tls_warning(&connection)
        && !refused_remains
    {
        if tls_warning_on_stderr {
            if !stderr.lines().any(|line| line == warning) {
                stderr = if stderr.is_empty() {
                    warning
                } else {
                    format!("{warning}\n{stderr}")
                };
            }
        } else if !stdout.lines().any(|line| line == warning) {
            stdout = if stdout.is_empty() {
                warning
            } else {
                format!("{warning}\n{stdout}")
            };
        }
    }

    let mut secrets = connection.secrets();

    if masks_hosts {
        secrets.extend(connection.hosts());
        secrets.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
    }

    Exit {
        code: exit.code,
        stdout: scrub(stdout, &secrets),
        stderr: scrub(stderr, &secrets),
    }
}

fn with_warning(mut exit: Exit, warning: Option<&str>) -> Exit {
    if let Some(warning) = warning
        && !exit.stderr.lines().any(|line| line == warning)
    {
        exit.stderr = if exit.stderr.is_empty() {
            warning.to_owned()
        } else {
            format!("{warning}\n{}", exit.stderr)
        };
    }

    exit
}

pub(crate) fn stop(message: impl std::fmt::Display) -> Exit {
    Exit {
        code: 2,
        stdout: String::new(),
        stderr: format!("STOP: {message}"),
    }
}

/// The ERROR of a failed RFC logon or call of the `locks` command.
fn locks_error(error: TransportError) -> Exit {
    Exit {
        code: 1,
        stdout: String::new(),
        stderr: format!("ERROR: {error}"),
    }
}

/// `locks`: the logon user's own SM12 entries. The CLI command and the `abap_locks` MCP tool both
/// call this, so the checks and the STOP and ERROR texts are the same; `found` receives the
/// entries.
pub(crate) fn run_locks(
    connection: &Connection,
    name: Option<&str>,
    factories: &mut dyn Factories,
    found: &mut Option<Vec<locks::LockEntry>>,
) -> Exit {
    if connection.rfc.is_none() {
        return stop(format!(
            "locks needs an RFC connection; connection {} has none",
            connection.id
        ));
    }

    if let Err(reason) = factories.rfc_library(connection) {
        return stop(format!("locks needs the SAP RFC library: {reason}"));
    }

    let mut api = match factories.function_api(connection) {
        Ok(api) => api,
        Err(error) => return locks_error(error),
    };
    let entries = match locks::list(&mut *api, name) {
        Ok(entries) => entries,
        Err(error) => return locks_error(error),
    };

    let stdout = if entries.is_empty() {
        "NO LOCKS".to_owned()
    } else {
        entries
            .iter()
            .map(locks::LockEntry::line)
            .collect::<Vec<_>>()
            .join("\n")
    };

    *found = Some(entries);

    Exit {
        code: 0,
        stdout,
        stderr: String::new(),
    }
}

/// `unlock`: `--simulate` reads the logon user's own SM12 entries over RFC, plans the matching
/// rows and writes the plan file. Without it the plan file is the approval and the run removes
/// the planned rows with one snippet run; no RFC function call is made.
fn run_unlock(
    connection: &Connection,
    name: &str,
    simulate: bool,
    plan_path: &Path,
    factories: &mut dyn Factories,
) -> Exit {
    if let Err(message) = unlock::check_name(name) {
        return stop(message);
    }

    if simulate {
        return unlock_simulate(connection, name, plan_path, factories);
    }

    let plan = match unlock::UnlockPlan::load(plan_path, &connection.id, name) {
        Ok(plan) => plan,
        Err(message) => return stop(message),
    };

    if plan.rows.is_empty() {
        return Exit {
            code: 0,
            stdout: "NO LOCKS".to_owned(),
            stderr: String::new(),
        };
    }

    let text = match unlock::snippet(&plan) {
        Ok(text) => text,
        Err(message) => return stop(message),
    };

    let exit = route(
        OperationKind::Unlock,
        None,
        false,
        connection,
        factories,
        |transport, selection, cancel, fresh| {
            unlock_attempt(
                transport, selection, cancel, fresh, connection, &plan, &text,
            )
        },
    );

    with_warning(exit, Some(unlock::WARNING))
}

/// `unlock --simulate`: needs RFC for the planning read; it opens no ADT or RFC-SADT session and
/// removes nothing.
fn unlock_simulate(
    connection: &Connection,
    name: &str,
    plan_path: &Path,
    factories: &mut dyn Factories,
) -> Exit {
    if connection.rfc.is_none() {
        return stop(format!(
            "unlock needs an RFC connection; connection {} has none",
            connection.id
        ));
    }

    if let Err(reason) = factories.rfc_library(connection) {
        return stop(format!("unlock needs the SAP RFC library: {reason}"));
    }

    let mut api = match factories.function_api(connection) {
        Ok(api) => api,
        Err(error) => return locks_error(error),
    };
    let rows = match locks::list_own(&mut *api) {
        Ok(rows) => rows,
        Err(error) => return locks_error(error),
    };
    let result = match unlock::plan(&connection.id, name, rows) {
        Ok(result) => result,
        Err(message) => return stop(message),
    };

    if let Err(message) = result.plan.save(plan_path) {
        return Exit {
            code: 1,
            stdout: String::new(),
            stderr: format!("ERROR: {message}"),
        };
    }

    let stdout = format!("{}\nplan -> {}", result.text, plan_path.display());
    let mut stderr = result.errors.join("\n");

    if !stderr.is_empty() {
        stderr.push('\n');
    }

    stderr.push_str(result.warning);

    Exit {
        code: result.exit_code,
        stdout,
        stderr,
    }
}

/// One attempt of the unlock run: the plan's snippet runs once, with no run plan. A session
/// without state leaves before anything is written; the run itself allows a fallback only before
/// the POST and without a leftover class, so a sent run has no fallback and no second run.
fn unlock_attempt(
    transport: &mut dyn SadtTransport,
    selection: &Selection,
    cancel: &CancelFlag,
    fresh: &mut dyn FnMut() -> Opened,
    connection: &Connection,
    plan: &unlock::UnlockPlan,
    text: &str,
) -> Attempt {
    if transport.stateful_supported() == Some(false) {
        let note = end_session(transport);

        return Attempt {
            fallback_allowed: true,
            ..Attempt::failed(
                NO_STATEFUL_SESSION.to_owned(),
                Failure::CapabilityUnavailable,
            )
        }
        .noted(note);
    }

    let raw = RawArgs {
        kind: RunKind::Snippet,
        target: "SNIPPET",
        params: &[],
        variant: None,
        alv: None,
        alv_columns: None,
        max_output: None,
    };
    let result = match RunArgs::parse(&raw, Some(text)) {
        Ok(args) => {
            let nonce = random_nonce();
            let settings = RunSettings {
                connection,
                args: &args,
                backend: selection.backend,
                timeout: DEFAULT_TIMEOUT_SECS,
                cancel,
                max_output: DEFAULT_MAX_OUTPUT,
                nonce: &nonce,
                now_unix: unix_now(),
            };

            RunCall::new(&settings).execute(&mut *transport, None, fresh)
        }
        Err(reason) => RunResult::stopped(reason),
    };
    let run = unlock::outcome(plan, &result);
    let mut stderr = run.outcome.stderr;

    for note in &run.notes {
        if !stderr.is_empty() {
            stderr.push('\n');
        }

        stderr.push_str(note);
    }

    // The run reports whether another backend may still take it: only before the POST and
    // without a leftover class, so a sent run has no fallback and no second run.
    let note = end_session(transport);

    Attempt {
        outcome: Outcome {
            status: run.outcome.status,
            exit: run.outcome.exit,
            stdout: run.outcome.stdout,
            stderr,
        },
        failure: result.failure,
        fallback_allowed: result.fallback_allowed,
        detail: result.detail,
    }
    .noted(note)
}

/// `status`: the lock holders, the inactive entry and the last change of one object. The object
/// is read first through the router; the lock read runs once after it answered, over RFC whenever
/// the connection has one.
pub(crate) fn run_status(
    connection: &Connection,
    kind: status::Kind,
    name: &str,
    backend: Option<BackendKind>,
    factories: &mut dyn Factories,
) -> Exit {
    let mut state = None;
    let mut exit = route(
        OperationKind::Status,
        backend,
        false,
        connection,
        factories,
        |transport, _, _, _| {
            let read = status::object_state(transport, kind, name, &connection.policies);
            let note = end_session(transport);
            let attempt = match read {
                Ok(object) => {
                    state = Some(object);
                    text_attempt(Ok(String::new()))
                }
                Err(error) => preview_error_attempt(error),
            };

            attempt.noted(note)
        },
    );
    let Some(state) = state else {
        return exit;
    };
    let lock = read_all_locks(connection, name, factories);
    let report = status::report(&lock, &state);

    exit.code = i32::from(status::has_unknown(&report));
    exit.stdout = report.join("\n");

    exit
}

/// The `LOCK:` lines of the lock read of `status`: the entries of every user, one line each, or
/// the one line that says why the read could not answer.
fn read_all_locks(
    connection: &Connection,
    name: &str,
    factories: &mut dyn Factories,
) -> Vec<String> {
    let unknown = |reason: String| vec![status::lock_unknown(&reason)];
    if connection.rfc.is_none() {
        return unknown(format!(
            "connection {} has no RFC connection",
            connection.id
        ));
    }
    if let Err(reason) = factories.rfc_library(connection) {
        return unknown(format!("the SAP RFC library is not available: {reason}"));
    }
    let mut api = match factories.function_api(connection) {
        Ok(api) => api,
        Err(error) => return unknown(error.to_string()),
    };
    match locks::list_all(&mut *api, name) {
        Ok(locks) => status::lock_lines(&locks),
        Err(error) => unknown(error.to_string()),
    }
}

/// `transport-log`: the request line and the log action lines of one transport request. The CLI
/// command and the `abap_transport_log` MCP tool both call this, so the request check, the
/// routing, the RFC fallback and the STOP and ERROR texts are the same. `trkorr` is checked
/// before any logon.
pub(crate) fn run_transport_log(
    connection: &Connection,
    trkorr: &str,
    backend: Option<BackendKind>,
    factories: &mut dyn Factories,
) -> Exit {
    let request = match transport_log::normalize_request(trkorr) {
        Ok(request) => request,
        Err(message) => return stop(message),
    };

    route(
        OperationKind::TransportLog,
        backend,
        false,
        connection,
        factories,
        |transport, selection, cancel, fresh| {
            let mut open = || fresh();
            let read = transport_log::run(
                transport,
                &mut open,
                connection,
                &request,
                selection.backend,
                cancel,
            );
            let attempt = match read {
                Ok(read) => Attempt {
                    outcome: read.outcome,
                    failure: read.failure,
                    fallback_allowed: read.fallback_allowed
                        && backend.is_none()
                        && selection.backend == BackendKind::AdtHttp
                        && connection.rfc.is_some(),
                    detail: read.detail,
                },
                Err(error) => preview_error_attempt(error),
            };
            attempt.noted(end_session(transport))
        },
    )
}

/// The last stdout line of a gate run that failed without a report. A script that reads the last
/// stdout line must see a FAIL, even after the backend and reason lines of an RFC run.
const GATE_INCOMPLETE: &str = "GATE: FAIL transport=incomplete atc=skipped aunit=skipped";

/// `gate`: the transport report and its verdict. The request number and the run policy are
/// checked before any logon.
pub(crate) fn run_gate(
    connection: &Connection,
    trkorr: &str,
    no_atc: bool,
    no_aunit: bool,
    variant: Option<&str>,
    backend: Option<BackendKind>,
    factories: &mut dyn Factories,
) -> Exit {
    let runs = gate::Runs {
        atc: !no_atc,
        aunit: !no_aunit,
    };
    if (runs.atc || runs.aunit) && connection.policies.run == RunPolicy::Off {
        return stop(format!(
            "gate cannot run ATC or ABAP Unit: run is off for {} (policy run); use --no-atc --no-aunit",
            connection.id
        ));
    }
    let number = match delete_tr::normalize_request(trkorr) {
        Ok(number) => number,
        Err(message) => return stop(message),
    };

    let operation = if runs.atc || runs.aunit {
        OperationKind::GateRun
    } else {
        OperationKind::Gate
    };
    let exit = route(
        operation,
        backend,
        false,
        connection,
        factories,
        |transport, _, _, fresh| {
            let mut open = || fresh();
            let first = {
                let mut session = RenewingSession::new(transport, &mut open);

                if !runs.atc && !runs.aunit {
                    let read = gate::transport_gate(&mut session, &number, &connection.policies);
                    // A read holds no lock, so a failed session end is only a note.
                    let warnings: Vec<String> = session.warnings().to_vec();
                    let note = end_session(&mut session);
                    let attempt = match read {
                        Ok(report) => gate_report_attempt(report),
                        Err(error) => gate_transport_error(error),
                    };

                    return with_session_notes(attempt, warnings, note);
                }

                if let Err(error) = quality::check_client(&mut session, &connection.client) {
                    let warnings: Vec<String> = session.warnings().to_vec();
                    let note = end_session(&mut session);

                    return with_session_notes(quality::attempt(Err(error), None), warnings, note);
                }

                let transport_report =
                    match gate::transport_gate(&mut session, &number, &connection.policies) {
                        Ok(report) => report,
                        Err(error) => {
                            let warnings: Vec<String> = session.warnings().to_vec();
                            let note = end_session(&mut session);

                            return with_session_notes(gate_transport_error(error), warnings, note);
                        }
                    };
                let planned = gate::plan_checks(&mut session, &number, variant, runs);
                let warnings: Vec<String> = session.warnings().to_vec();
                let note = end_session(&mut session);
                let plan = match planned {
                    Ok(plan) => plan,
                    Err(error) => {
                        return with_session_notes(
                            quality::attempt(Err(error), None),
                            warnings,
                            note,
                        );
                    }
                };

                if plan.targets.is_empty() {
                    let report = gate::run_checks(&mut session, &transport_report, &plan);

                    return with_session_notes(gate_report_attempt(report), warnings, note);
                }

                (transport_report, plan, warnings, note)
            };
            let (transport_report, plan, warnings, note) = first;

            match open() {
                Ok(mut second) => {
                    let report = gate::run_checks(&mut *second, &transport_report, &plan);
                    let second_note = end_session(&mut *second);
                    let attempt = with_session_notes(gate_report_attempt(report), warnings, note);

                    with_session_notes(attempt, Vec::new(), second_note)
                }
                Err(error) => {
                    let report =
                        gate::run_checks_refused_open(&transport_report, &plan, &error.to_string());

                    with_session_notes(gate_report_attempt(report), warnings, note)
                }
            }
        },
    );

    if exit.code == 1 && !exit.stdout.lines().any(|line| line.starts_with("GATE: ")) {
        let stdout = if exit.stdout.is_empty() {
            GATE_INCOMPLETE.to_owned()
        } else {
            format!("{}\n{GATE_INCOMPLETE}", exit.stdout)
        };

        return Exit { stdout, ..exit };
    }

    exit
}

fn gate_report_attempt(report: gate::GateReport) -> Attempt {
    Attempt {
        outcome: Outcome {
            status: None,
            exit: if report.passed { 0 } else { 1 },
            stdout: report.text,
            stderr: String::new(),
        },
        failure: None,
        fallback_allowed: false,
        detail: None,
    }
}

fn gate_transport_error(error: CheckError) -> Attempt {
    match error {
        CheckError::Stop(message) => stop_attempt(&message),
        CheckError::Read(error) => preview_error_attempt(error),
        CheckError::Unusable(message) => Attempt::failed(message, Failure::Validation),
    }
}

/// The STOP of the rule a DDIC or transaction command broke; a command that passed its rules ran
/// before this is reached, so a passed check here is a bug that stops instead of panicking.
fn runner_exit(checked: Result<(), String>) -> Exit {
    let Err(message) = checked else {
        return stop(
            "internal error: a DDIC or transaction command passed its rules but did not run",
        );
    };

    stop(message)
}

/// The text of the XML FILE of a DDIC command.
fn read_xml(file: &Path) -> Result<String, Exit> {
    fs::read_to_string(file)
        .map_err(|error| stop(format!("cannot read {}: {error}", file.display())))
}

fn connection_id(command: &Command) -> Option<&str> {
    match command {
        Command::Read { conn, .. }
        | Command::Deploy { conn, .. }
        | Command::Create { conn, .. }
        | Command::Check { conn, .. }
        | Command::Export { conn, .. }
        | Command::Drift { conn, .. }
        | Command::ReadTable { conn, .. }
        | Command::Sql { conn, .. }
        | Command::Search { conn, .. }
        | Command::Versions { conn, .. }
        | Command::Dumps { conn, .. }
        | Command::Dump { conn, .. }
        | Command::WhereUsed { conn, .. }
        | Command::TransportLog { conn, .. }
        | Command::Gate { conn, .. }
        | Command::Locks { conn, .. }
        | Command::Unlock { conn, .. }
        | Command::Call { conn, .. }
        | Command::Status { conn, .. }
        | Command::Fields { conn, .. }
        | Command::Delete { conn, .. }
        | Command::Inactive { conn, .. }
        | Command::Activate { conn, .. }
        | Command::Aunit { conn, .. }
        | Command::Atc { conn, .. }
        | Command::Run { conn, .. }
        | Command::Doctor { conn }
        | Command::Ping { conn, .. } => Some(conn),
        Command::Job { action } => match action {
            JobCommand::Submit { conn, .. }
            | JobCommand::Status { conn, .. }
            | JobCommand::Log { conn, .. }
            | JobCommand::Spool { conn, .. } => Some(conn),
        },
        Command::Mcp => None,
    }
}

/// The statement of `--file`: at most `TEXT_MAX` bytes are read, so a large or endless file is
/// refused instead of loaded.
fn read_statement(file: &Path) -> Result<String, String> {
    let fail = |error: std::io::Error| format!("cannot read {}: {error}", file.display());
    let mut bytes = Vec::new();

    fs::File::open(file)
        .map_err(fail)?
        .take(TEXT_MAX as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(fail)?;

    if bytes.len() > TEXT_MAX {
        return Err(format!(
            "{} is longer than {TEXT_MAX} characters",
            file.display()
        ));
    }

    String::from_utf8(bytes).map_err(|_| format!("{} is not UTF-8 text", file.display()))
}

/// A successful data preview: the table, cut at `MAX_OUTPUT_BYTES` with a warning for the rows
/// left out.
fn table_attempt(data: &TableData) -> Attempt {
    let (stdout, omitted) = data.render(MAX_OUTPUT_BYTES);
    let stderr = if omitted == 0 {
        String::new()
    } else {
        format!("W: output cut at {MAX_OUTPUT_BYTES} bytes; {omitted} rows left out")
    };

    Attempt {
        outcome: Outcome {
            status: None,
            exit: 0,
            stdout,
            stderr,
        },
        failure: None,
        fallback_allowed: false,
        detail: None,
    }
}

/// A dictionary lookup that could not vouch for an entity: exit 1, no fallback.
fn rejected_attempt(message: &str) -> Attempt {
    Attempt {
        outcome: Outcome {
            status: None,
            exit: 1,
            stdout: String::new(),
            stderr: format!("REJECTED: {message}"),
        },
        failure: None,
        fallback_allowed: false,
        detail: None,
    }
}

/// The attempt of a read that holds no lock: an outcome, a `STOP` (exit 2) or a failure whose
/// class decides the fallback.
fn source_attempt(read: Result<Outcome, ReadError>) -> Attempt {
    match read {
        Ok(outcome) => Attempt {
            outcome,
            failure: None,
            fallback_allowed: false,
            detail: None,
        },
        Err(error) if error.stop => stop_attempt(&error.message),
        Err(error) => Attempt::failed(error.message, error.failure),
    }
}

/// `read --version`: the rules of `versions` plus those of a whole-file read, checked before any
/// connection, then the feed and the content of the version on the `versions` route.
fn read_version(
    request: &VersionRead<'_>,
    (force, lines, main): (bool, Option<LineRange>, Option<&str>),
    backend: Option<Backend>,
    connection: &Connection,
    factories: &mut dyn Factories,
) -> Exit {
    if let Err(message) = check_versions(request.kind, request.name, request.include, request.group)
    {
        return stop(message);
    }

    if lines.is_some() || main.is_some() {
        return stop("--version reads the whole source; it takes no --lines or --main");
    }

    if request.out.exists() && !force {
        return stop(format!(
            "{} already exists; use --force to overwrite",
            request.out.display()
        ));
    }

    route(
        OperationKind::Versions,
        backend.map(backend_kind),
        false,
        connection,
        factories,
        |transport, _, _, _| {
            let read = versions::read(transport, request);
            // A read holds no lock, so a failed session end is only a note.
            let note = end_session(transport);

            source_attempt(read).noted(note)
        },
    )
}

/// A rule the input broke: exit 2, no fallback.
fn stop_attempt(message: &str) -> Attempt {
    let exit = stop(message);

    Attempt {
        outcome: Outcome {
            status: None,
            exit: exit.code,
            stdout: exit.stdout,
            stderr: exit.stderr,
        },
        failure: None,
        fallback_allowed: false,
        detail: None,
    }
}

pub(crate) fn done() -> Attempt {
    Attempt {
        outcome: Outcome {
            status: Some(Status::Active),
            exit: 0,
            stdout: String::new(),
            stderr: String::new(),
        },
        failure: None,
        fallback_allowed: false,
        detail: None,
    }
}

/// The attempt of a `read-table` or `sql` run: a refusal is a STOP, a lookup that could not
/// answer is a rejection, and a failed backend keeps its routing class.
pub(crate) fn read_attempt(read: Result<TableData, PreviewError>) -> Attempt {
    match read {
        Ok(data) => table_attempt(&data),
        Err(error) => preview_error_attempt(error),
    }
}

/// The attempt of a run that reads through the data preview and prints its own outcome.
pub(crate) fn outcome_attempt(result: Result<Outcome, PreviewError>) -> Attempt {
    match result {
        Ok(outcome) => Attempt {
            outcome,
            failure: None,
            fallback_allowed: false,
            detail: None,
        },
        Err(error) => preview_error_attempt(error),
    }
}

pub(crate) fn preview_error_attempt(error: PreviewError) -> Attempt {
    match error {
        PreviewError::Refused(message) => stop_attempt(&message),
        PreviewError::Rejected(message) => rejected_attempt(&message),
        PreviewError::Failed { failure, message } => Attempt::failed(message, failure),
    }
}

/// The attempt of a `dumps` or `dump` run: the text it printed, or why it stopped, as for a
/// data preview read.
pub(crate) fn text_attempt(read: Result<String, PreviewError>) -> Attempt {
    match read {
        Ok(stdout) => Attempt {
            outcome: Outcome {
                status: None,
                exit: 0,
                stdout,
                stderr: String::new(),
            },
            failure: None,
            fallback_allowed: false,
            detail: None,
        },
        Err(PreviewError::Refused(message)) => stop_attempt(&message),
        Err(PreviewError::Rejected(message)) => rejected_attempt(&message),
        Err(PreviewError::Failed { failure, message }) => Attempt::failed(message, failure),
    }
}

/// The attempt of a `fields` run: the text without its last newline, a STOP, a failure that keeps
/// its routing class, or a reply that cannot give a complete field list.
fn fields_attempt(read: Result<String, FieldsError>) -> Attempt {
    match read {
        Ok(text) => Attempt {
            outcome: Outcome {
                status: None,
                exit: 0,
                stdout: text.strip_suffix('\n').unwrap_or(&text).to_owned(),
                stderr: String::new(),
            },
            failure: None,
            fallback_allowed: false,
            detail: None,
        },
        Err(FieldsError::Stop(message)) => stop_attempt(&message),
        Err(FieldsError::Read(error)) => preview_error_attempt(error),
        Err(FieldsError::Unusable(message)) => Attempt::failed(message, Failure::Validation),
    }
}

/// [`text_attempt`] of a run that may still move to RFC (`may_fall_back`): the refusal of `SNAP`
/// over ADT HTTP then lets the router go on, and the STOP with the hint stays for a run that
/// cannot.
fn snap_attempt(read: Result<String, PreviewError>, may_fall_back: bool) -> Attempt {
    match read {
        Err(error) if may_fall_back && dumps::is_preview_refusal(&error) => {
            let PreviewError::Refused(message) = error else {
                unreachable!("only a refusal is a preview refusal")
            };

            Attempt {
                fallback_allowed: true,
                ..Attempt::failed(message, Failure::CapabilityUnavailable)
            }
        }
        other => text_attempt(other),
    }
}

// ---- the read commands of 0.18.0, shared by the CLI and the MCP tools ----------------------------

/// `sql`: the statement through the freestyle data preview. `found` receives the rows of a run
/// that answered, so a caller that wants the data reads them there and not from the text.
pub(crate) fn run_sql(
    connection: &Connection,
    backend: Option<BackendKind>,
    factories: &mut dyn Factories,
    query: &SqlQuery,
    found: &mut Option<TableData>,
) -> Exit {
    route(
        OperationKind::Sql,
        backend,
        false,
        connection,
        factories,
        |transport, _, _, _| {
            let read = sql::run(transport, query.clone(), &connection.policies);

            // A read holds no lock, so a failed session end is only a note.
            let note = end_session(transport);
            let attempt = match read {
                Ok(data) => {
                    let attempt = table_attempt(&data);

                    *found = Some(data);

                    attempt
                }
                Err(error) => preview_error_attempt(error),
            };

            attempt.noted(note)
        },
    )
}

/// `search`: the objects whose name matches. `found` receives them.
pub(crate) fn run_search(
    connection: &Connection,
    backend: Option<BackendKind>,
    factories: &mut dyn Factories,
    query: &SearchQuery,
    found: &mut Option<search::Found>,
) -> Exit {
    route(
        OperationKind::Search,
        backend,
        false,
        connection,
        factories,
        |transport, _, _, _| {
            let result = search::list(transport, query).map(|list| {
                let outcome = list.outcome();

                *found = Some(list);

                outcome
            });

            // A read holds no lock, so a failed session end is only a note.
            quality::attempt(result, end_session(transport))
        },
    )
}

/// `where-used`: the objects that use one object. `found` receives them.
pub(crate) fn run_where_used(
    connection: &Connection,
    backend: Option<BackendKind>,
    factories: &mut dyn Factories,
    query: &WhereUsedQuery,
    found: &mut Option<where_used::Listing>,
) -> Exit {
    route(
        OperationKind::WhereUsed,
        backend,
        false,
        connection,
        factories,
        |transport, _, _, _| {
            let result = where_used::list(transport, query, &connection.policies).map(|list| {
                let outcome = list.outcome();

                *found = Some(list);

                outcome
            });

            // A read holds no lock, so a failed session end is only a note.
            let note = end_session(transport);

            outcome_attempt(result).noted(note)
        },
    )
}

/// `ping`: the system and the instance that answered. `found` receives the reading.
pub(crate) fn run_ping(
    connection: &Connection,
    backend: Option<BackendKind>,
    factories: &mut dyn Factories,
    found: &mut Option<ping::Pinged>,
) -> Exit {
    route(
        OperationKind::Ping,
        backend,
        false,
        connection,
        factories,
        |transport, selection, _, _| {
            let reading = ping::read(transport, selection.backend, &connection.secrets());
            let result = reading
                .map(|reading| {
                    let pinged = ping::Pinged {
                        backend: selection.backend,
                        reading,
                    };
                    let mut outcome = pinged.reading.outcome(pinged.backend);

                    match pinged
                        .reading
                        .facts
                        .check_sid(&connection.system_id, &connection.secrets())
                    {
                        ping::SidCheck::Same => {}
                        ping::SidCheck::Mismatch(line) => {
                            outcome.exit = 1;
                            outcome.stderr = line;
                        }
                        ping::SidCheck::Unchecked(line) => outcome.stderr = line,
                    }

                    *found = Some(pinged);

                    outcome
                })
                .map_err(|failure| failure.error);

            // A read holds no lock, so a failed session end is only a note.
            quality::attempt(result, end_session(transport))
        },
    )
}

/// `dumps`: the list of the short dumps. `found` receives the rows.
pub(crate) fn run_dumps(
    connection: &Connection,
    backend: Option<BackendKind>,
    factories: &mut dyn Factories,
    query: &ListQuery,
    found: &mut Option<dumps::Listing>,
) -> Exit {
    route(
        OperationKind::Dumps,
        backend,
        false,
        connection,
        factories,
        |transport, selection, _, _| {
            let list = dumps::run_list(transport, selection.backend, query, &connection.policies);
            let may_fall_back = backend.is_none()
                && selection.backend == BackendKind::AdtHttp
                && connection.rfc.is_some();

            // A read holds no lock, so a failed session end is only a note.
            let note = end_session(transport);
            let warning = list.as_ref().ok().and_then(|l| l.warning.clone());
            let attempt = match list {
                Ok(listing) => {
                    let attempt = text_attempt(Ok(listing.text.clone()));

                    *found = Some(listing);

                    attempt
                }
                Err(error) => snap_attempt(Err(error), may_fall_back),
            };

            attempt.noted(warning).noted(note)
        },
    )
}

/// `dump`: one short dump. `found` receives it.
pub(crate) fn run_dump(
    connection: &Connection,
    backend: Option<BackendKind>,
    factories: &mut dyn Factories,
    query: &DumpQuery,
    found: &mut Option<dumps::Dump>,
) -> Exit {
    route(
        OperationKind::Dump,
        backend,
        false,
        connection,
        factories,
        |transport, selection, _, _| {
            let shown = dumps::read_dump(
                transport,
                selection.backend,
                query,
                &connection.policies,
                &connection.lang,
            );
            let may_fall_back = backend.is_none()
                && selection.backend == BackendKind::AdtHttp
                && connection.rfc.is_some();

            // A read holds no lock, so a failed session end is only a note.
            let note = end_session(transport);
            let attempt = match shown {
                Ok(dump) => {
                    let attempt = text_attempt(Ok(dump.text()));

                    *found = Some(dump);

                    attempt
                }
                Err(error) => snap_attempt(Err(error), may_fall_back),
            };

            attempt.noted(note)
        },
    )
}

/// `mcp` loads every policy once, then serves stdio until EOF. Each tool call re-reads the
/// connection files to resolve its connection, but runs with the policies of the start. An invalid
/// policy stops the start with exit 2 before anything is written to stdout.
fn mcp(env: BTreeMap<String, String>, factories: &mut dyn Factories, registry: &Registry) -> Exit {
    let loaded = ConfigPaths::from_env(&env).and_then(|paths| {
        let config = Config::load(paths.clone(), &env)?;

        Ok((config, paths))
    });

    match loaded {
        Ok((config, paths)) => {
            let policies = config.mcp_policies();
            let writable = config.mcp_writable();
            let write_offered = policies.write_offered();
            let executing_offered = policies.executing_offered();
            let runnable = config.mcp_runnable();
            // The flag a signal handler sets: it ends the server once a write has settled.
            let cancel = factories.cancel();
            let tools = McpTools::new(
                ReadTools::new(config, env, factories).with_reload(paths),
                TokenGate::new(),
            )
            .with_registry(registry);
            let mut server = Server::new(tools, write_offered)
                .with_writable(writable)
                .with_executing(executing_offered)
                .with_runnable(runnable)
                .with_kinds(registry.kinds().collect())
                .with_version(registry.version_text());
            // Not the locked handles: the reader thread owns stdin, and stdout is shared.
            let served = serve_with(
                &mut server,
                std::io::BufReader::new(std::io::stdin()),
                std::io::stdout(),
                std::io::stderr().lock(),
                cancel,
            );

            match served {
                Ok(()) => Exit {
                    code: 0,
                    stdout: String::new(),
                    stderr: String::new(),
                },
                Err(error) => stop(format!("MCP stdio failed: {error}")),
            }
        }
        Err(message) => stop(message),
    }
}

fn resolve(
    connection_id: &str,
    env: &BTreeMap<String, String>,
) -> Result<(Connection, LocalCredentialsPermission), String> {
    let paths = ConfigPaths::from_env(env)?;
    // Read-only and metadata-only; the doctor line reports it, no command changes it.
    let local_credentials = local_credentials_permission(&paths.local);
    let connection = Config::load(paths, env)?.resolve(connection_id, env)?;

    Ok((connection, local_credentials))
}

/// One finished try on one backend: what to print and whether a switch is still allowed.
pub(crate) struct Attempt {
    pub(crate) outcome: Outcome,
    pub(crate) failure: Option<Failure>,
    pub(crate) fallback_allowed: bool,
    /// The failure message, quoted as the reason when the next backend is a fallback.
    pub(crate) detail: Option<String>,
}

impl Attempt {
    fn from_error(error: &TransportError) -> Self {
        Self::failed(error.to_string(), Failure::from(error))
    }

    /// Adds the `W:` note of a session end that failed; the verdict stays as it was.
    pub(crate) fn noted(mut self, note: Option<String>) -> Self {
        append_note(&mut self.outcome.stderr, note);

        self
    }

    pub(crate) fn failed(message: String, failure: Failure) -> Self {
        Self {
            outcome: Outcome {
                status: None,
                exit: 1,
                stdout: String::new(),
                stderr: format!("ERROR: {message}"),
            },
            failure: Some(failure),
            fallback_allowed: failure == Failure::PreSendConnectivity,
            detail: Some(message),
        }
    }
}

/// Ends the session of an operation whose lock, if any, is reported elsewhere. A failed logoff is
/// best effort: it is only this `W:` note, never another status or exit code.
pub(crate) fn end_session(transport: &mut dyn SadtTransport) -> Option<String> {
    transport
        .close()
        .err()
        .map(|error| format!("W: session close failed: {error}"))
}

pub(crate) fn append_note(stderr: &mut String, note: Option<String>) {
    if let Some(note) = note {
        if !stderr.is_empty() {
            stderr.push('\n');
        }

        stderr.push_str(&note);
    }
}

/// The refusal text of a connection with `write: off` for `command`: one wording for the command
/// line and MCP.
pub(crate) fn write_off_refusal_text(connection: &str, command: &str) -> String {
    format!("{command} is refused for {connection} (policy write: off)")
}

/// Whether `command` is the CLI `read` the RFC reader takes: a `DTEL`, `DOMA`, `TABL`, `TTYP` or
/// `TEXT` read on a connection with `rfc` and without `--backend adt`.
fn eligible_rfc_read(command: &Command, connection: &Connection) -> bool {
    let Command::Read {
        kind: TypeArg::Runner(kind),
        backend,
        ..
    } = command
    else {
        return false;
    };

    read_ddic::uses_rfc_reader(*kind, connection, backend.map(backend_kind))
}

/// The command name a connection with `write: off` refuses, or `None` when the command sends no
/// repository write. The match names every `Command` variant: a new command must be classified here
/// to compile.
fn write_off_refusal(command: &Command) -> Option<String> {
    match command {
        Command::Deploy {
            kind: TypeArg::Msag,
            simulate: true,
            ..
        } => None,
        Command::Deploy { .. } => Some("deploy".to_owned()),
        Command::Create { kind, simulate, .. } => {
            let writes = !*simulate || !matches!(kind, TypeArg::Standard(_) | TypeArg::Msag);

            writes.then(|| "create".to_owned())
        }
        Command::Delete {
            targets,
            simulate,
            remains,
            ..
        } => {
            if *remains
                || !*simulate
                || targets.iter().any(|target| {
                    matches!(
                        target.kind,
                        DeleteKind::Runner(_) | DeleteKind::Extension(_)
                    )
                })
            {
                Some("delete".to_owned())
            } else {
                None
            }
        }
        Command::Activate { simulate, .. } => (!*simulate).then(|| "activate".to_owned()),
        Command::TransportLog { .. } => Some("transport-log".to_owned()),
        Command::Read { kind, .. } => match kind {
            TypeArg::Standard(_) | TypeArg::Msag | TypeArg::Runner(Kind::Tran) => None,
            TypeArg::Runner(kind) => Some(format!("read {}", kind.token())),
            TypeArg::Extension(kind) => Some(format!("read {}", kind.token())),
        },
        Command::Run { kind, .. } => match kind {
            RunKind::Clas => None,
            RunKind::Prog | RunKind::Snippet => Some(format!("run {}", kind.token())),
        },
        Command::Call { .. } | Command::Job { .. } => None,
        Command::Unlock { .. } => Some("unlock".to_owned()),
        Command::Export { runner, .. } => runner.then(|| "export --runner".to_owned()),
        Command::Drift { runner, .. } => runner.then(|| "drift --runner".to_owned()),
        Command::Check { .. }
        | Command::ReadTable { .. }
        | Command::Sql { .. }
        | Command::Search { .. }
        | Command::Versions { .. }
        | Command::Dumps { .. }
        | Command::Dump { .. }
        | Command::WhereUsed { .. }
        | Command::Gate { .. }
        | Command::Locks { .. }
        | Command::Status { .. }
        | Command::Fields { .. }
        | Command::Inactive { .. }
        | Command::Aunit { .. }
        | Command::Atc { .. }
        | Command::Mcp
        | Command::Doctor { .. }
        | Command::Ping { .. } => None,
    }
}

fn execute(
    command: Command,
    connection: &Connection,
    local_credentials: LocalCredentialsPermission,
    factories: &mut dyn Factories,
    registry: &Registry,
    options: &ExtensionOptions,
    confirmer: &dyn Confirmer,
) -> Exit {
    // A `--remains` batch and an unlock run a generated snippet, so a connection with the run
    // policy off refuses them like the run command, simulate included; each keeps its plan file.
    if matches!(
        &command,
        Command::Delete { remains: true, .. } | Command::Unlock { .. }
    ) && connection.policies.run == RunPolicy::Off
    {
        return stop(format!("run is off for {} (policy run)", connection.id));
    }

    // A connection with `write: off` refuses every command that would send a repository write
    // before any connection and before its argument rules. The CLI `read` of DTEL, DOMA, TABL,
    // TTYP or TEXT over RFC is the exception: it reaches the reader first, and `read_cli` applies
    // the refusal only when the reader is unavailable.
    if connection.policies.write == WritePolicy::Off
        && !eligible_rfc_read(&command, connection)
        && let Some(refused) = write_off_refusal(&command)
    {
        return stop(write_off_refusal_text(&connection.id, &refused));
    }

    // A batch with an MSAG row holds MSAG rows only: a message class has a delete command of its
    // own, so a mixed batch stops before the TR, remains and extension routes and any connection.
    if let Command::Delete { targets, .. } = &command
        && let Err(message) = delete::check_msag_only(targets)
    {
        return stop(message);
    }

    // A TR target is the whole command: checked here, before the `--remains` and extension
    // routes, so a mixed batch never reaches them.
    if let Command::Delete {
        targets,
        simulate,
        tr,
        plan,
        owner,
        remains,
        backend,
        ..
    } = &command
        && targets.iter().any(|target| target.kind == DeleteKind::Tr)
    {
        let request = match delete_tr::check_command(targets, tr.as_deref(), *owner, *remains) {
            Ok(request) => request,
            Err(message) => return stop(message),
        };
        let plan_checked = if *simulate {
            None
        } else {
            let loaded = match delete::load_plan(plan) {
                Ok(plan) => plan,
                Err(message) => return stop(message),
            };
            if let Err(message) = delete_tr::check_plan(&loaded, &connection.id, &request) {
                return stop(message);
            }
            Some(loaded)
        };
        return route(
            OperationKind::Delete,
            backend.map(backend_kind),
            false,
            connection,
            factories,
            |transport, _, cancel, fresh| {
                let input = delete_tr::SimulateInput {
                    conn: &connection.id,
                    user: &connection.user,
                    tr: &request,
                    plan,
                };
                let result = match &plan_checked {
                    Some(plan) => delete_tr::execute(transport, &input, plan, cancel, fresh),
                    None => delete_tr::simulate(transport, &input),
                };
                let note = end_session(transport);
                outcome_attempt(result).noted(note)
            },
        );
    }

    // The option rules of a delete batch come first: the extension path below dispatches a batch
    // before the rows of the temporary class are checked.
    if let Command::Delete { targets, owner, .. } = &command
        && let Err(message) = runner_cli::check_delete_owner(targets, *owner)
    {
        return stop(message);
    }

    // `--remains` is an explicit mode: the whole batch goes to the remains backend, which answers
    // a row that is not CLAS itself; no other delete path may ignore the flag.
    if let Command::Delete {
        targets,
        simulate,
        tr,
        plan,
        remains: true,
        backend,
        ..
    } = &command
    {
        return route(
            OperationKind::Delete,
            backend.map(backend_kind),
            false,
            connection,
            factories,
            |transport, selection, cancel, fresh| {
                delete_remains_attempt(
                    transport,
                    selection,
                    cancel,
                    fresh,
                    connection,
                    targets,
                    tr.as_deref(),
                    *simulate,
                    plan,
                )
            },
        );
    }

    // An MSAG-only batch has a delete path of its own: the message class resolves its backends
    // and checks in the library, and a real delete holds the write guard until the report is out.
    if let Command::Delete {
        targets,
        simulate,
        tr,
        plan,
        remains: false,
        backend,
        ..
    } = &command
        && targets.iter().all(|target| target.kind == DeleteKind::Msag)
    {
        return delete_msag_attempt(
            connection,
            factories,
            targets,
            tr.as_deref(),
            *simulate,
            plan,
            backend.map(backend_kind),
        );
    }

    // A batch with an extension type is refused by the extension before the first object, and
    // before any connection; its rows never run over ADT.
    if let Command::Delete {
        targets,
        simulate,
        tr,
        plan,
        backend,
        ..
    } = &command
        && let Some(refusal) = extension_delete_refusal(targets, registry, connection, *backend)
    {
        return match refusal {
            Ok(()) => {
                // A text pool runs in the temporary class, which the extension path does not hold.
                if let Err(message) = runner_cli::check_delete_extension_batch(targets) {
                    return stop(message);
                }

                delete_with_extension(
                    targets,
                    *simulate,
                    tr.as_deref(),
                    plan,
                    *backend,
                    connection,
                    factories,
                    registry,
                )
            }
            Err(message) => stop(message),
        };
    }

    // A DDIC or transaction row is checked here before any connection.
    if let Command::Delete { targets, tr, .. } = &command
        && runner_cli::first_kind(targets).is_some()
        && let Err(message) = runner_cli::check_delete(targets, tr.as_deref())
    {
        return stop(message);
    }

    match command {
        Command::Doctor { .. } => {
            let report = Doctor::probe_with(connection, local_credentials, factories, registry);

            Exit {
                code: report.exit(),
                stdout: report.render(),
                stderr: String::new(),
            }
        }
        Command::Ping { backend, .. } => {
            run_ping(connection, backend.map(backend_kind), factories, &mut None)
        }
        Command::ReadTable {
            table,
            fields,
            where_clause,
            rows,
            backend,
            ..
        } => {
            let request = ReadTableRequest {
                table,
                fields,
                where_clause,
                rows,
            };
            let query = match Query::new(&request, CLI_MAX_ROWS, &connection.policies) {
                Ok(query) => query,
                Err(message) => return stop(message),
            };

            route(
                OperationKind::ReadTable,
                backend.map(backend_kind),
                false,
                connection,
                factories,
                |transport, _, _, _| {
                    let read = ReadTable::run(transport, &query, &connection.policies);

                    // A read holds no lock, so a failed session end is only a note.
                    let note = end_session(transport);
                    let attempt = read_attempt(read);

                    attempt.noted(note)
                },
            )
        }
        Command::Sql {
            query,
            file,
            rows,
            backend,
            ..
        } => {
            let text = match (query, file) {
                (Some(text), None) => text,
                (None, Some(file)) => match read_statement(&file) {
                    Ok(text) => text,
                    Err(message) => return stop(message),
                },
                _ => return stop("give either a statement or --file, not both"),
            };
            let query = match SqlQuery::new(&text, rows, CLI_MAX_ROWS, &connection.policies) {
                Ok(query) => query,
                Err(message) => return stop(message),
            };

            run_sql(
                connection,
                backend.map(backend_kind),
                factories,
                &query,
                &mut None,
            )
        }
        Command::Search {
            pattern,
            object_type,
            max,
            backend,
            ..
        } => {
            let query = match SearchQuery::new(&pattern, object_type.as_deref(), max) {
                Ok(query) => query,
                Err(message) => return stop(message),
            };

            run_search(
                connection,
                backend.map(backend_kind),
                factories,
                &query,
                &mut None,
            )
        }
        Command::Versions {
            kind,
            name,
            include,
            fugr,
            backend,
            ..
        } => {
            if let Err(message) = check_versions(kind, &name, include, fugr.as_deref()) {
                return stop(message);
            }

            route(
                OperationKind::Versions,
                backend.map(backend_kind),
                false,
                connection,
                factories,
                |transport, _, _, _| {
                    let listed = versions::list(transport, kind, &name, fugr.as_deref(), include);

                    // A read holds no lock, so a failed session end is only a note.
                    let note = end_session(transport);

                    source_attempt(listed).noted(note)
                },
            )
        }
        Command::Dumps {
            date,
            user,
            all,
            rows,
            backend,
            ..
        } => {
            let options = ListOptions {
                date: date.as_deref(),
                user: user.as_deref(),
                all,
                rows,
            };
            let query = match ListQuery::new(
                &options,
                &connection.user,
                &dumps::today(),
                &connection.policies,
            ) {
                Ok(query) => query,
                Err(message) => return stop(message),
            };

            run_dumps(
                connection,
                backend.map(backend_kind),
                factories,
                &query,
                &mut None,
            )
        }
        Command::Dump {
            id, all, backend, ..
        } => {
            let query = match DumpQuery::new(&id, all, &connection.user, &connection.policies) {
                Ok(query) => query,
                Err(message) => return stop(message),
            };

            run_dump(
                connection,
                backend.map(backend_kind),
                factories,
                &query,
                &mut None,
            )
        }
        Command::WhereUsed {
            object_type,
            name,
            max,
            message,
            backend,
            ..
        } => {
            let query =
                match WhereUsedQuery::with_message(&object_type, &name, max, message.as_deref()) {
                    Ok(query) => query,
                    Err(message) => return stop(message),
                };

            run_where_used(
                connection,
                backend.map(backend_kind),
                factories,
                &query,
                &mut None,
            )
        }
        Command::TransportLog {
            trkorr, backend, ..
        } => run_transport_log(connection, &trkorr, backend.map(backend_kind), factories),
        Command::Gate {
            trkorr,
            no_atc,
            no_aunit,
            variant,
            backend,
            ..
        } => run_gate(
            connection,
            &trkorr,
            no_atc,
            no_aunit,
            variant.as_deref(),
            backend.map(backend_kind),
            factories,
        ),
        Command::Export {
            package,
            dir,
            force,
            no_text,
            runner,
            backend,
            ..
        } => {
            if let Err(message) = mirror::folder(&dir, &package, force) {
                return stop(message);
            }

            let exported_at = dumps::utc_timestamp(
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |elapsed| elapsed.as_secs()),
            );
            let shared = SharedFactories::new(factories);
            let pinned = backend.is_some();

            let routed = if runner {
                connection.with_http_language()
            } else {
                connection.clone()
            };
            // One reader serves both attempts of the route, so a retry reuses its logon or its
            // stored failure. It starts its probe at the first DDIC or text read.
            let mut reader = (!runner && connection.rfc.is_some() && backend != Some(Backend::Adt))
                .then(|| {
                    ExportReader::new(&connection.lang, || shared.lend().rfc_probe(connection))
                });

            route(
                OperationKind::Export,
                backend.map(backend_kind),
                false,
                &routed,
                &mut shared.lend(),
                |transport, selection, cancel, fresh| {
                    if runner {
                        let shared_fresh = RefCell::new(fresh);
                        let mut open = || {
                            let mut guard = shared_fresh.borrow_mut();
                            (**guard)()
                        };
                        let mut runner_open = || {
                            let mut guard = shared_fresh.borrow_mut();
                            (**guard)()
                        };
                        let mut session = RenewingSession::new(transport, &mut open);
                        let result = with_master_logon(selection, connection, &shared, |logon| {
                            export::export_package_with_runner(
                                &mut session,
                                &package,
                                &dir,
                                force,
                                &connection.id,
                                &exported_at,
                                logon,
                                &connection.policies,
                                !no_text,
                                connection,
                                selection.backend,
                                &mut runner_open,
                                cancel,
                                announce_on_stderr,
                            )
                        });

                        // A failed close of the export session is only a note.
                        let warnings: Vec<String> = session.warnings().to_vec();
                        let note = end_session(&mut session);
                        let export::RunnerExport {
                            exported,
                            notes,
                            class_left,
                            interrupted,
                        } = result;
                        let attempt = runner_attempt(
                            exported,
                            notes,
                            class_left,
                            interrupted,
                            connection,
                            pinned,
                            |exported| {
                                let report = export_report::report(&exported);

                                Attempt {
                                    outcome: Outcome {
                                        status: None,
                                        exit: i32::from(!exported.passed),
                                        stdout: report.lines.join("\n"),
                                        stderr: report.warnings.join("\n"),
                                    },
                                    failure: None,
                                    fallback_allowed: false,
                                    detail: None,
                                }
                            },
                        );

                        return with_session_notes(attempt, warnings, note);
                    }

                    let mut open = || fresh();
                    let mut session = RenewingSession::new(transport, &mut open);
                    let read = with_master_logon(selection, connection, &shared, |logon| {
                        if let Some(reader) = reader.as_mut() {
                            export::export_package_with_reader(
                                &mut session,
                                &package,
                                &dir,
                                force,
                                &connection.id,
                                &exported_at,
                                logon,
                                &connection.policies,
                                !no_text,
                                reader,
                            )
                        } else {
                            export::export_package_with(
                                &mut session,
                                &package,
                                &dir,
                                force,
                                &connection.id,
                                &exported_at,
                                logon,
                                &connection.policies,
                                !no_text,
                                None,
                            )
                        }
                    });

                    // The export writes nothing in SAP, so a failed close is only a note.
                    let warnings: Vec<String> = session.warnings().to_vec();
                    let note = end_session(&mut session);
                    let attempt = match read {
                        Ok(exported) => {
                            let report = export_report::report(&exported);

                            Attempt {
                                outcome: Outcome {
                                    status: None,
                                    exit: if exported.passed { 0 } else { 1 },
                                    stdout: report.lines.join("\n"),
                                    stderr: report.warnings.join("\n"),
                                },
                                failure: None,
                                fallback_allowed: false,
                                detail: None,
                            }
                        }
                        Err(error) => export_error_attempt(error),
                    };

                    with_session_notes(attempt, warnings, note)
                },
            )
        }
        Command::Drift {
            dir,
            pull,
            runner,
            backend,
            ..
        } => {
            let manifest = match drift::load(&dir) {
                Ok(manifest) => manifest,
                Err(message) => return stop(message),
            };
            if manifest.conn != connection.id {
                return stop(format!(
                    "manifest is from connection {}, not {}",
                    manifest.conn, connection.id
                ));
            }
            let shared = SharedFactories::new(factories);
            let pinned = backend.is_some();

            let routed = if runner {
                connection.with_http_language()
            } else {
                connection.clone()
            };
            let use_reader = !runner && connection.rfc.is_some() && backend != Some(Backend::Adt);
            // One reader serves both attempts of the route, so a retry reuses its logon or its
            // stored failure. It starts its probe at the first DDIC or text read.
            let mut reader = use_reader.then(|| {
                ExportReader::new(&connection.lang, || shared.lend().rfc_probe(connection))
            });

            route(
                OperationKind::Drift,
                backend.map(backend_kind),
                false,
                &routed,
                &mut shared.lend(),
                |transport, selection, cancel, fresh| {
                    if runner {
                        let shared_fresh = RefCell::new(fresh);
                        let mut open = || {
                            let mut guard = shared_fresh.borrow_mut();
                            (**guard)()
                        };
                        let mut runner_open = || {
                            let mut guard = shared_fresh.borrow_mut();
                            (**guard)()
                        };
                        let mut session = RenewingSession::new(transport, &mut open);
                        let result = with_master_logon(selection, connection, &shared, |logon| {
                            drift::compare_with_runner(
                                &mut session,
                                &dir,
                                manifest.clone(),
                                logon,
                                &connection.policies,
                                connection,
                                selection.backend,
                                &mut runner_open,
                                cancel,
                                announce_on_stderr,
                            )
                        });

                        // A failed close of the drift session is only a note.
                        let warnings: Vec<String> = session.warnings().to_vec();
                        let note = end_session(&mut session);
                        let drift::RunnerCompare {
                            compared,
                            notes,
                            class_left,
                            interrupted,
                        } = result;
                        let attempt = runner_attempt(
                            compared.map_err(ExportError::Collect),
                            notes,
                            class_left,
                            interrupted,
                            connection,
                            pinned,
                            |mut compared| {
                                if pull && !interrupted {
                                    drift::pull(&dir, &mut compared);
                                }
                                let report = drift::report(
                                    &compared.manifest,
                                    &compared.rows,
                                    &compared.live.other,
                                    compared.live.groups,
                                );

                                Attempt {
                                    outcome: Outcome {
                                        status: None,
                                        exit: i32::from(!report.passed),
                                        stdout: report.lines.join("\n"),
                                        stderr: compared.live.warnings.join("\n"),
                                    },
                                    failure: None,
                                    fallback_allowed: false,
                                    detail: None,
                                }
                            },
                        );

                        return with_session_notes(attempt, warnings, note);
                    }

                    let mut open = || fresh();
                    let mut session = RenewingSession::new(transport, &mut open);
                    let read = with_master_logon(selection, connection, &shared, |logon| {
                        if let Some(reader) = reader.as_mut() {
                            drift::compare_with_reader(
                                &mut session,
                                &dir,
                                manifest.clone(),
                                logon,
                                &connection.policies,
                                reader,
                            )
                        } else {
                            drift::compare(
                                &mut session,
                                &dir,
                                manifest.clone(),
                                logon,
                                &connection.policies,
                            )
                        }
                    });

                    // The drift writes nothing in SAP, so a failed close is only a note.
                    let warnings: Vec<String> = session.warnings().to_vec();
                    let note = end_session(&mut session);
                    let attempt = match read {
                        Ok(mut compared) => {
                            if pull {
                                drift::pull(&dir, &mut compared);
                            }
                            let mut stderr = compared.live.warnings.clone();
                            if use_reader {
                                stderr.extend(drift::unchecked_notes(
                                    &compared.rows,
                                    &compared.live.skipped,
                                ));
                            }
                            let report = drift::report(
                                &compared.manifest,
                                &compared.rows,
                                &compared.live.other,
                                compared.live.groups,
                            );

                            Attempt {
                                outcome: Outcome {
                                    status: None,
                                    exit: if report.passed { 0 } else { 1 },
                                    stdout: report.lines.join("\n"),
                                    stderr: stderr.join("\n"),
                                },
                                failure: None,
                                fallback_allowed: false,
                                detail: None,
                            }
                        }
                        Err(error) => export_error_attempt(ExportError::Collect(error)),
                    };

                    with_session_notes(attempt, warnings, note)
                },
            )
        }
        Command::Locks { name, .. } => run_locks(connection, name.as_deref(), factories, &mut None),
        Command::Unlock {
            name,
            simulate,
            plan,
            ..
        } => run_unlock(connection, &name, simulate, &plan, factories),
        Command::Call {
            name,
            describe,
            simulate,
            args,
            plan,
            rows,
            ..
        } => {
            if describe {
                call::describe(connection, &name, factories)
            } else if simulate {
                call::simulate(
                    connection,
                    &name,
                    args.as_deref(),
                    plan.as_deref(),
                    factories,
                )
            } else {
                call::call_with_confirmer(
                    connection,
                    &name,
                    args.as_deref(),
                    plan.as_deref(),
                    rows as usize,
                    factories,
                    confirmer,
                )
            }
        }
        Command::Job { action } => match action {
            JobCommand::Submit {
                kind,
                name,
                variant,
                params,
                jobname,
                allow_standard,
                simulate,
                plan,
                ..
            } => job::submit_cli(
                connection,
                kind,
                &name,
                variant.as_deref(),
                &params,
                jobname.as_deref(),
                allow_standard,
                simulate,
                plan.as_deref(),
                factories,
                confirmer,
            ),
            JobCommand::Status {
                jobname, jobcount, ..
            } => job::read_job(
                connection,
                job::JobRead::Status,
                &jobname,
                &jobcount,
                factories,
            ),
            JobCommand::Log {
                jobname, jobcount, ..
            } => job::read_job(
                connection,
                job::JobRead::Log,
                &jobname,
                &jobcount,
                factories,
            ),
            JobCommand::Spool {
                jobname,
                jobcount,
                step,
                out,
                force,
                ..
            } => job::read_job(
                connection,
                job::JobRead::Spool { step, out, force },
                &jobname,
                &jobcount,
                factories,
            ),
        },
        Command::Status {
            kind,
            name,
            backend,
            ..
        } => run_status(
            connection,
            kind,
            &name,
            backend.map(backend_kind),
            factories,
        ),
        Command::Fields { name, backend, .. } => {
            let name = match identifier("table", &name) {
                Ok(name) => name,
                Err(message) => return stop(message),
            };

            route(
                OperationKind::Fields,
                backend.map(backend_kind),
                false,
                connection,
                factories,
                |transport, _, _, _| {
                    let read = fields::read(transport, &name, &connection.policies);

                    // A read holds no lock, so a failed session end is only a note.
                    let note = end_session(transport);

                    fields_attempt(read).noted(note)
                },
            )
        }
        Command::Delete {
            targets,
            simulate,
            tr,
            plan,
            owner,
            backend,
            ..
        } => {
            let routed = if runner_cli::first_kind(&targets).is_some() {
                connection.with_http_language()
            } else {
                connection.clone()
            };

            route(
                OperationKind::Delete,
                backend.map(backend_kind),
                false,
                &routed,
                factories,
                |transport, selection, cancel, fresh| {
                    if runner_cli::first_kind(&targets).is_some() {
                        return delete_runner_attempt(
                            transport,
                            selection,
                            cancel,
                            fresh,
                            connection,
                            &targets,
                            tr.as_deref(),
                            simulate,
                            &plan,
                            owner,
                        );
                    }

                    delete_attempt(
                        transport,
                        selection,
                        cancel,
                        fresh,
                        connection,
                        &targets,
                        tr.as_deref(),
                        simulate,
                        &plan,
                        None,
                    )
                },
            )
        }
        Command::Inactive { all, backend, .. } => route(
            OperationKind::Inactive,
            backend.map(backend_kind),
            false,
            connection,
            factories,
            |transport, _, _, _| {
                let result = inactive::run(transport, all, &connection.user);

                // A read holds no lock, so a failed session end is only a note.
                quality::attempt(result, end_session(transport))
            },
        ),
        Command::Activate {
            objects,
            simulate,
            backend,
            ..
        } => {
            if let Err(message) = activate::check_targets(&objects) {
                return stop(message);
            }

            route(
                OperationKind::Activate,
                backend.map(backend_kind),
                false,
                connection,
                factories,
                |transport, _, cancel, _| {
                    let input = ActivateInput {
                        targets: &objects,
                        client: &connection.client,
                        user: &connection.user,
                        simulate,
                    };
                    let result = activate::run(transport, &input, cancel);

                    quality::attempt(result, end_session(transport))
                },
            )
        }
        Command::Check {
            dir, backend, map, ..
        } => {
            let planned = match map {
                Some(map) => check::plan_with_map(&dir, &map),
                None => check::plan(&dir),
            };
            let plan = match planned {
                Ok(plan) => plan,
                Err(message) => return stop(message),
            };

            if let Some(outcome) = check::offline(&plan) {
                return exit_of_outcome(outcome);
            }

            let exit = route(
                OperationKind::Check,
                backend.map(backend_kind),
                false,
                connection,
                factories,
                |transport, _, _, _| {
                    quality::attempt(check::run(transport, &plan), end_session(transport))
                },
            );

            // A route that ends without a result (no `SUMMARY:` line) is a refusal, not a syntax error.
            if exit.code == 1 && !exit.stdout.lines().any(|line| line.starts_with("SUMMARY:")) {
                return Exit { code: 2, ..exit };
            }

            exit
        }
        Command::Aunit {
            kind,
            name,
            package,
            tr,
            backend,
            ..
        } => {
            if connection.policies.run == RunPolicy::Off {
                return stop(format!("aunit is off for {} (policy run)", connection.id));
            }

            let scope =
                match Scope::parse(kind.zip(name.as_deref()), package.as_deref(), tr.as_deref()) {
                    Ok(scope) => scope,
                    Err(message) => return stop(message),
                };

            route(
                OperationKind::Aunit,
                backend.map(backend_kind),
                false,
                connection,
                factories,
                |transport, _, _, _| {
                    let result = aunit::run(transport, &scope, &connection.client);

                    quality::attempt(result, end_session(transport))
                },
            )
        }
        Command::Atc {
            kind,
            name,
            package,
            tr,
            variant,
            backend,
            ..
        } => {
            if connection.policies.run == RunPolicy::Off {
                return stop(format!("atc is off for {} (policy run)", connection.id));
            }

            let scope =
                match Scope::parse(kind.zip(name.as_deref()), package.as_deref(), tr.as_deref()) {
                    Ok(scope) => scope,
                    Err(message) => return stop(message),
                };

            route(
                OperationKind::Atc,
                backend.map(backend_kind),
                false,
                connection,
                factories,
                |transport, _, _, _| {
                    let result =
                        atc::run(transport, &scope, variant.as_deref(), &connection.client);

                    quality::attempt(result, end_session(transport))
                },
            )
        }
        Command::Run {
            kind,
            target,
            simulate,
            plan,
            params,
            variant,
            alv,
            alv_columns,
            allow_standard,
            timeout,
            max_output,
            backend,
            ..
        } => crate::run_cli::execute(
            &crate::run_cli::RunCommand {
                kind,
                target: &target,
                simulate,
                plan: plan.as_deref(),
                params: &params,
                variant: variant.as_deref(),
                alv,
                alv_columns,
                allow_standard,
                timeout,
                max_output,
                backend,
            },
            connection,
            factories,
        ),
        Command::Mcp => stop("the MCP server needs no connection"),
        Command::Read {
            kind,
            name,
            out,
            force,
            include,
            fugr,
            lines,
            main,
            owner,
            version,
            diff,
            backend,
            no_write,
            ..
        } => {
            // Before the type split: standard, runner and extension types all refuse it.
            if owner.is_some() && !matches!(kind, TypeArg::Runner(Kind::Text)) {
                return stop("--owner applies only to TEXT");
            }

            if version.is_some() && !matches!(kind, TypeArg::Standard(_)) {
                return stop("--version applies only to PROG, FUNC, CLAS and INTF");
            }

            let kind = match kind {
                TypeArg::Standard(kind) => kind,
                TypeArg::Runner(kind) => {
                    let options = SourceOptions {
                        include,
                        fugr: fugr.as_deref(),
                        main: main.as_deref(),
                        create_include: false,
                    };

                    let checked = runner_cli::check_read(kind, &name, &out, force, lines, &options);

                    if kind == Kind::Tran && checked.is_ok() {
                        let request = TranRead {
                            name: &name,
                            out: &out,
                        };
                        let fallback = if connection.policies.write == WritePolicy::Off {
                            tran_preview::Fallback::WriteOff(&connection.id)
                        } else if no_write {
                            tran_preview::Fallback::NoWrite
                        } else {
                            tran_preview::Fallback::Class
                        };

                        return tran_preview::read(
                            connection,
                            backend.map(backend_kind),
                            &request,
                            factories,
                            fallback,
                        );
                    }

                    let eligible_rfc =
                        read_ddic::uses_rfc_reader(kind, connection, backend.map(backend_kind));

                    if no_write && !eligible_rfc && checked.is_ok() {
                        return stop(format!(
                            "read {} needs a temporary class in $TMP, which --no-write refuses",
                            kind.token()
                        ));
                    }

                    if kind != Kind::Tran && checked.is_ok() {
                        let fallback = if connection.policies.write == WritePolicy::Off {
                            read_ddic::Fallback::WriteOff(&connection.id)
                        } else if no_write {
                            read_ddic::Fallback::NoWrite
                        } else {
                            read_ddic::Fallback::Class
                        };
                        let request = DdicRead {
                            kind,
                            name: &name,
                            out: &out,
                            force,
                            owner,
                        };

                        return read_ddic::read_cli(
                            connection,
                            backend.map(backend_kind),
                            &request,
                            factories,
                            fallback,
                        );
                    }

                    return runner_exit(checked);
                }
                TypeArg::Msag => {
                    let name = match msag::prepare(
                        include,
                        fugr.as_deref(),
                        main.as_deref(),
                        lines,
                        &name,
                    ) {
                        Ok(name) => name,
                        Err(message) => return stop(message),
                    };
                    if out.exists() && !force {
                        return stop(format!(
                            "{} already exists; use --force to overwrite",
                            out.display()
                        ));
                    }
                    let mut found = None;
                    let exit = msag::read(
                        connection,
                        factories,
                        backend.map(backend_kind),
                        &name,
                        &mut found,
                    );
                    let Some(file) = found.filter(|_| exit.code == 0) else {
                        return exit;
                    };
                    let written = source_attempt(emit_lines(&file.lines, None, &out, None));

                    return exit_of(vec![exit.stderr], written.outcome);
                }
                TypeArg::Extension(kind) => {
                    if no_write {
                        return stop(format!(
                            "read {} is an extension type and may write, which --no-write refuses",
                            kind.token()
                        ));
                    }

                    let request = ReadRequest {
                        name: &name,
                        out: &out,
                        force,
                        lines,
                        options,
                    };

                    return read_with_extension(
                        kind,
                        &request,
                        (include, fugr.as_deref(), main.as_deref()),
                        backend,
                        connection,
                        factories,
                        registry,
                    );
                }
            };

            if let Some(version) = version.as_deref() {
                let request = VersionRead {
                    kind,
                    name: &name,
                    group: fugr.as_deref(),
                    include,
                    version,
                    out: &out,
                    diff,
                };

                return read_version(
                    &request,
                    (force, lines, main.as_deref()),
                    backend,
                    connection,
                    factories,
                );
            }

            if let Err(message) = check_read(
                kind,
                &name,
                &out,
                include,
                fugr.as_deref(),
                lines,
                main.as_deref(),
            ) {
                return stop(message);
            }

            // A local overwrite rule: it stops before the connection, like every other option rule.
            if lines.is_none() && out.exists() && !force {
                return stop(format!(
                    "{} already exists; use --force to overwrite",
                    out.display()
                ));
            }

            let target = ReadTarget::new(kind, &name)
                .group(fugr.as_deref())
                .include(include)
                .lines(lines)
                .main(main.as_deref());

            route(
                OperationKind::Read(kind),
                backend.map(backend_kind),
                false,
                connection,
                factories,
                |transport, _, _, _| {
                    let read =
                        ReadProg::run_target_classified(transport, target, &out, force, None);

                    // A read holds no lock, so a failed session end is only a note.
                    let note = end_session(transport);
                    let attempt = match read {
                        Ok(outcome) => Attempt {
                            outcome,
                            failure: None,
                            fallback_allowed: false,
                            detail: None,
                        },
                        Err(error) if error.stop => Attempt {
                            outcome: Outcome {
                                status: None,
                                exit: 2,
                                stdout: String::new(),
                                stderr: format!("STOP: {}", error.message),
                            },
                            failure: None,
                            fallback_allowed: false,
                            detail: None,
                        },
                        Err(error) => Attempt::failed(error.message, error.failure),
                    };

                    attempt.noted(note)
                },
            )
        }
        Command::Create {
            kind,
            name,
            file,
            text,
            package,
            customizing,
            fugr,
            prog,
            subc,
            tr,
            simulate,
            backend,
            owner,
            ..
        } => {
            if prog.is_some() && !matches!(kind, TypeArg::Runner(Kind::Tran)) {
                return stop(runner_cli::PROG_RULE);
            }

            if owner.is_some() && !matches!(kind, TypeArg::Runner(Kind::Text)) {
                return stop("--owner applies only to TEXT");
            }

            if customizing && !matches!(kind, TypeArg::Standard(CreateKind::Tr)) {
                return stop("--customizing only applies to TR");
            }

            // `create TR` has no object name: SAP numbers the request. The kind is a standard
            // one, so it arrives here and not in the runner branch below. Every object argument
            // is refused before the transport opens.
            if matches!(kind, TypeArg::Standard(CreateKind::Tr)) {
                if let Some(message) = option_misuse(None, options, registry) {
                    return stop(message);
                }

                if name.is_some() {
                    return stop("a name does not apply to TR: SAP numbers the request");
                }

                if file.is_some() {
                    return stop("FILE does not apply to TR");
                }

                if fugr.is_some() {
                    return stop("--fugr is only valid for FUNC");
                }

                if subc.is_some() {
                    return stop("--subc only applies to PROG");
                }

                let Some(text) = text.as_deref() else {
                    return stop("--text is required for TR");
                };

                return create_tr::create_command(
                    connection,
                    backend.map(backend_kind),
                    &CreateTrCli {
                        customizing,
                        text,
                        package: package.as_deref(),
                        tr: tr.as_deref(),
                        simulate,
                    },
                    factories,
                );
            }

            let name = match name {
                Some(name) => name,
                None => return stop("a name is required for this kind"),
            };

            let kind = match kind {
                TypeArg::Standard(kind) => kind,
                TypeArg::Runner(kind) => {
                    if let Some(message) = option_misuse(None, options, registry) {
                        return stop(message);
                    }

                    let options = CreateOptions {
                        text: text.as_deref(),
                        package: package.as_deref(),
                        tr: tr.as_deref(),
                        fugr: fugr.as_deref(),
                        subc,
                        prog: prog.as_deref(),
                        file: file.as_deref(),
                    };

                    let checked = runner_cli::check_create(kind, &name, &options);

                    // `check_create` makes `--prog` mandatory for a TRAN.
                    if let (Kind::Tran, Ok(()), Some(report)) = (kind, &checked, prog.as_deref()) {
                        let request = TranCreate {
                            name: &name,
                            report,
                            text: text.as_deref(),
                            package: package.as_deref(),
                            tr: tr.as_deref(),
                            simulate,
                        };

                        return runner_tran::create(
                            connection,
                            backend.map(backend_kind),
                            &request,
                            factories,
                        );
                    }

                    // `check_create` makes FILE mandatory for a DDIC type.
                    if let (Ok(()), Some(file)) = (&checked, file.as_deref()) {
                        let xml = match read_xml(file) {
                            Ok(xml) => xml,
                            Err(exit) => return exit,
                        };

                        if !simulate {
                            let request = DdicCreate {
                                kind,
                                name: &name,
                                xml: &xml,
                                package: package.as_deref(),
                                text: text.as_deref(),
                                tr: tr.as_deref(),
                                owner,
                            };

                            return create_ddic::create(
                                connection,
                                backend.map(backend_kind),
                                &request,
                                factories,
                            );
                        }

                        let request = DdicSimulate {
                            kind,
                            name: &name,
                            xml: &xml,
                            tr: tr.as_deref(),
                            simulation: Simulation::Create {
                                package: package.as_deref(),
                                text: text.as_deref(),
                            },
                            owner,
                        };

                        return simulate_ddic::simulate(
                            connection,
                            backend.map(backend_kind),
                            &request,
                            factories,
                        );
                    }

                    return runner_exit(checked);
                }
                TypeArg::Msag => {
                    if let Some(message) = option_misuse(None, options, registry) {
                        return stop(message);
                    }

                    let Some(package) = package.as_deref() else {
                        return stop("--package is required for MSAG");
                    };

                    if file.is_some() {
                        return stop("FILE does not apply to MSAG");
                    }

                    if fugr.is_some() {
                        return stop("--fugr is only valid for FUNC");
                    }

                    if subc.is_some() {
                        return stop("--subc only applies to PROG");
                    }

                    let Some(text) = text.as_deref() else {
                        return stop("--text is required for MSAG");
                    };

                    return msag_create::create(
                        connection,
                        factories,
                        backend.map(backend_kind),
                        &name,
                        text,
                        package,
                        tr.as_deref(),
                        simulate,
                    );
                }
                TypeArg::Extension(kind) => {
                    let text = text.unwrap_or_default();
                    let request = CreateRequest {
                        name: &name,
                        text: &text,
                        package: package.as_deref(),
                        tr: tr.as_deref(),
                        simulate,
                        options,
                    };

                    return create_with_extension(
                        kind,
                        &request,
                        (fugr.as_deref(), subc, file.as_deref()),
                        backend,
                        connection,
                        factories,
                        registry,
                    );
                }
            };

            let text = text.unwrap_or_default();

            if let Err(message) = check_create(
                kind,
                &name,
                &text,
                package.as_deref(),
                fugr.as_deref(),
                tr.as_deref(),
                subc,
                option_misuse(None, options, registry),
                file.as_deref(),
            ) {
                return stop(message);
            }

            // The FILE of a `PROG` create is read and checked before any connection, like a deploy
            // source; it is never written.
            let source = match file {
                Some(file) => {
                    let text = match fs::read_to_string(&file) {
                        Ok(text) => text,
                        Err(error) => {
                            return stop(format!("cannot read {}: {error}", file.display()));
                        }
                    };
                    let source = local_source_lines(&text);

                    if let Err(message) = check_deploy_source(ObjectKind::Prog, &name, &source) {
                        return stop(message);
                    }

                    Some(source)
                }
                None => None,
            };
            let input = CreateInput {
                kind,
                name,
                text,
                package,
                group: fugr,
                tr,
                simulate,
                subc: subc.unwrap_or(Subc::Program),
                source,
                origin: Origin::Cli,
            };

            route(
                OperationKind::Create(kind),
                backend.map(backend_kind),
                false,
                connection,
                factories,
                |transport, selection, cancel, _| {
                    let result = CreateProg::run_with_cancel(
                        transport,
                        input.clone(),
                        Some(selection),
                        Some(connection),
                        cancel,
                    );

                    Attempt {
                        outcome: result.outcome,
                        failure: result.failure,
                        fallback_allowed: result.fallback_allowed,
                        detail: result.detail,
                    }
                },
            )
        }
        Command::Deploy {
            kind,
            name,
            file,
            simulate,
            base,
            tr,
            backend,
            include,
            create_include,
            fugr,
            main,
            owner,
            ..
        } => {
            // Before the type split, as for `read`.
            if owner.is_some() && !matches!(kind, TypeArg::Runner(Kind::Text)) {
                return stop("--owner applies only to TEXT");
            }

            let kind = match kind {
                TypeArg::Standard(kind) => kind,
                TypeArg::Runner(kind) => {
                    let options = SourceOptions {
                        include,
                        fugr: fugr.as_deref(),
                        main: main.as_deref(),
                        create_include,
                    };

                    let checked = runner_cli::check_deploy(kind, &name, tr.as_deref(), &options);

                    if simulate && checked.is_ok() {
                        let xml = match read_xml(&file) {
                            Ok(xml) => xml,
                            Err(exit) => return exit,
                        };
                        let request = DdicSimulate {
                            kind,
                            name: &name,
                            xml: &xml,
                            tr: tr.as_deref(),
                            simulation: Simulation::Deploy {
                                base: base.as_deref(),
                                origin: Origin::Cli,
                            },
                            owner,
                        };

                        return simulate_ddic::simulate(
                            connection,
                            backend.map(backend_kind),
                            &request,
                            factories,
                        );
                    }

                    if checked.is_ok() {
                        let xml = match read_xml(&file) {
                            Ok(xml) => xml,
                            Err(exit) => return exit,
                        };
                        let request = DdicDeploy {
                            kind,
                            name: &name,
                            xml: &xml,
                            tr: tr.as_deref(),
                            base: base.as_deref(),
                            origin: Origin::Cli,
                            owner,
                        };

                        return deploy_ddic::deploy(
                            connection,
                            backend.map(backend_kind),
                            &request,
                            factories,
                            announce_on_stderr,
                        );
                    }

                    return runner_exit(checked);
                }
                TypeArg::Msag => {
                    if simulate && tr.is_some() {
                        return stop("--tr does not apply to MSAG");
                    }
                    if create_include {
                        return stop("--create-include requires CLAS with --include");
                    }
                    let name =
                        match msag::prepare(include, fugr.as_deref(), main.as_deref(), None, &name)
                        {
                            Ok(name) => name,
                            Err(message) => return stop(message),
                        };
                    let text = match read_xml(&file) {
                        Ok(text) => text,
                        Err(exit) => return exit,
                    };
                    let parsed = match msag_plan::parse_file(&text, &name) {
                        Ok(parsed) => parsed,
                        Err(message) => return stop(message),
                    };

                    if simulate {
                        return msag_simulate::simulate(
                            connection,
                            factories,
                            backend.map(backend_kind),
                            &name,
                            &parsed,
                            base.as_deref(),
                        );
                    }

                    return msag_deploy::deploy_with_runner(
                        connection,
                        factories,
                        backend.map(backend_kind),
                        &name,
                        &parsed,
                        base.as_deref(),
                        tr.as_deref(),
                        announce_on_stderr,
                        &mut SystemClock::new(),
                    );
                }
                // `deploy` parses an extension type only so that it can say why it stops.
                TypeArg::Extension(kind) => {
                    return stop(
                        kind.spec()
                            .deploy_refusal
                            .unwrap_or("deploy is not supported"),
                    );
                }
            };

            if let Err(message) = check_deploy_options(
                kind,
                &name,
                include,
                create_include,
                fugr.as_deref(),
                main.as_deref(),
            ) {
                return stop(message);
            }

            let text = match fs::read_to_string(&file) {
                Ok(text) => text,
                Err(error) => return stop(format!("cannot read {}: {error}", file.display())),
            };
            let source = local_source_lines(&text);

            if let Err(message) = check_deploy_source(kind, &name, &source) {
                return stop(message);
            }

            let base_given = base.is_some();
            let scope = DeployScope::new(kind)
                .group(fugr.as_deref())
                .include(include)
                .create_include(create_include)
                .main(main.as_deref());
            let input = DeployInput {
                name,
                source: DeploySource::Full(source),
                base,
                simulate,
                tr,
            };

            route(
                OperationKind::Deploy(kind),
                backend.map(backend_kind),
                base_given,
                connection,
                factories,
                |transport, selection, cancel, _| {
                    let result = DeployProg::run_scoped(
                        transport,
                        input.clone(),
                        scope.clone(),
                        Some(selection),
                        Some(connection),
                        cancel,
                    );

                    Attempt {
                        outcome: result.outcome,
                        failure: result.failure,
                        fallback_allowed: result.fallback_allowed,
                        detail: result.detail,
                    }
                },
            )
        }
    }
}

/// The `--backend` pin that names a backend, for an extension that reads the pin of a token.
pub(crate) fn pin_of(backend: BackendKind) -> Backend {
    match backend {
        BackendKind::AdtHttp => Backend::Adt,
        BackendKind::RfcSadt => Backend::Rfc,
    }
}

fn backend_kind(backend: Backend) -> BackendKind {
    match backend {
        Backend::Adt => BackendKind::AdtHttp,
        Backend::Rfc => BackendKind::RfcSadt,
    }
}

/// One attempt of a delete batch of message classes. The library resolves its own reads and
/// backends; a real delete holds the write guard around the run so a Ctrl-C is deferred until the
/// report is printed.
fn delete_msag_attempt(
    connection: &Connection,
    factories: &mut dyn Factories,
    targets: &[DeleteTarget],
    tr: Option<&str>,
    simulate: bool,
    plan: &Path,
    backend: Option<BackendKind>,
) -> Exit {
    let router = Router::new(connection.adt.is_some(), connection.rfc.is_some());

    if let Err(message) = router.select(OperationKind::Delete, backend, false, Failure::Initial) {
        return stop(message);
    }

    let cancel = factories.cancel();
    let context = Context {
        conn: &connection.id,
        user: &connection.user,
        policies: &connection.policies,
        confirmer: &Terminal,
    };
    let mut backend = MsagDelete::new(connection, backend, factories);
    let mut outcome = {
        let _write = (!simulate).then(|| cancel.hold_write());

        delete::run_until(
            &mut backend,
            &context,
            targets,
            tr,
            simulate,
            plan,
            &mut || cancel.is_set(),
        )
    };

    if !simulate && cancel.is_set() {
        outcome.exit = 130;
    }

    exit_of_outcome(outcome)
}

/// One attempt of a delete batch on the transport the router opened. `extension` is the backend
/// of the extension rows of a mixed batch: its rows run on it, the rest over `transport`.
#[allow(clippy::too_many_arguments)]
fn delete_attempt(
    transport: &mut dyn SadtTransport,
    selection: &Selection,
    cancel: &CancelFlag,
    fresh: &mut dyn FnMut() -> Opened,
    connection: &Connection,
    targets: &[DeleteTarget],
    tr: Option<&str>,
    simulate: bool,
    plan: &Path,
    mut extension: Option<&mut dyn ExtensionDelete>,
) -> Attempt {
    // The server would answer the LOCK and then refuse the DELETE, so nothing is sent
    // and the router may try RFC.
    if transport.stateful_supported() == Some(false) {
        let note = end_session(transport);

        return Attempt {
            fallback_allowed: true,
            ..Attempt::failed(
                NO_STATEFUL_SESSION.to_owned(),
                Failure::CapabilityUnavailable,
            )
        }
        .noted(note);
    }

    let _write = (!simulate).then(|| cancel.hold_write());
    let context = Context {
        conn: &connection.id,
        user: &connection.user,
        policies: &connection.policies,
        confirmer: &Terminal,
    };
    let (mut outcome, unsent, fresh_note) = {
        let mut backend =
            AdtDelete::with_cancel(&mut *transport, &connection.user, fresh, cancel.clone());
        let outcome = match extension.as_deref_mut() {
            Some(extension) => {
                let mut mixed =
                    MixedDelete::new(&mut backend, adt_label(selection.backend), extension);

                delete::run_until(
                    &mut mixed,
                    &context,
                    targets,
                    tr,
                    simulate,
                    plan,
                    &mut || cancel.is_set(),
                )
            }
            None => delete::run_until(
                &mut backend,
                &context,
                targets,
                tr,
                simulate,
                plan,
                &mut || cancel.is_set(),
            ),
        };

        (outcome, backend.unsent_failure(), backend.close_note())
    };

    // The batch is over and the lock, if any, is reported by the outcome; a failed
    // session end is only a note.
    let note = end_session(transport);

    if !simulate && cancel.is_set() {
        outcome.exit = 130;
    }

    // A read that never left the process and no delete request sent: the plan file of a batch
    // without an extension row pins no backend, so RFC may run the whole batch, unless Ctrl-C came
    // first. A batch with one is pinned by its plan, so the router refuses the fallback; an
    // extension delete that was sent still keeps its report, which the refused fallback would drop.
    let sent = extension
        .as_ref()
        .is_some_and(|extension| extension.wrote());

    if let Some((failure, message)) = unsent.filter(|_| !sent) {
        if !cancel.is_set() {
            return Attempt {
                fallback_allowed: true,
                ..Attempt::failed(message, failure)
            }
            .noted(fresh_note)
            .noted(note);
        }

        outcome.exit = 130;
    }

    Attempt {
        outcome,
        failure: None,
        fallback_allowed: false,
        detail: None,
    }
    .noted(fresh_note)
    .noted(note)
}

/// A failed write to stderr must not stop a batch that holds a temporary class, so the line is
/// printed on a best-effort basis, as the lines of the signal handler are.
fn announce_on_stderr(line: &str) {
    let _ = writeln!(std::io::stderr(), "{line}");
}

/// One attempt of a delete batch with DDIC rows: those rows run in their own temporary class, the
/// other rows over the ADT backend the router picked.
#[allow(clippy::too_many_arguments)]
fn delete_runner_attempt(
    transport: &mut dyn SadtTransport,
    selection: &Selection,
    cancel: &CancelFlag,
    fresh: &mut dyn FnMut() -> Opened,
    connection: &Connection,
    targets: &[DeleteTarget],
    tr: Option<&str>,
    simulate: bool,
    plan: &Path,
    owner: Option<Owner>,
) -> Attempt {
    // The ADT side needs a stateful session for its own rows and the runner cycle needs one on
    // ADT HTTP; a release without one runs the batch over RFC.
    if transport.stateful_supported() == Some(false) {
        let note = end_session(transport);

        return Attempt {
            fallback_allowed: true,
            ..Attempt::failed(
                NO_STATEFUL_SESSION.to_owned(),
                Failure::CapabilityUnavailable,
            )
        }
        .noted(note);
    }

    let _write = (!simulate && targets.len() >= 2).then(|| cancel.hold_write());

    let context = Context {
        conn: &connection.id,
        user: &connection.user,
        policies: &connection.policies,
        confirmer: &Terminal,
    };
    // Both sides open their new sessions from the one router closure.
    let shared = RefCell::new(fresh);
    let mut open_adt = || {
        let mut guard = shared.borrow_mut();

        (**guard)()
    };
    let mut open_runner = || {
        let mut guard = shared.borrow_mut();

        (**guard)()
    };
    let (mut outcome, unsent, fresh_note) = {
        let mut adt = AdtDelete::with_cancel(
            &mut *transport,
            &connection.user,
            &mut open_adt,
            cancel.clone(),
        );
        let mut runner = DdicDelete::new(
            DdicEnv::of(connection, selection.backend),
            &mut open_runner,
            cancel.clone(),
        )
        .with_class_reuse()
        .with_owner(owner)
        .with_announce(announce_on_stderr);
        let outcome = runner.guarded(targets, |runner| {
            let mut outcome = {
                let mut mixed = RunnerBatch::new(&mut adt, runner);

                delete::run_until(
                    &mut mixed,
                    &context,
                    targets,
                    tr,
                    simulate,
                    plan,
                    &mut || cancel.is_set(),
                )
            };

            runner.finish(&mut outcome);

            outcome
        });

        (
            outcome,
            batch_unsent_failure(&runner, &adt),
            adt.close_note(),
        )
    };
    let note = end_session(transport);

    // A Ctrl-C after the batch's last check, its logoff included, still ends 130.
    if cancel.is_set() {
        outcome.exit = 130;
    }

    if let Some((failure, message)) = unsent {
        if !cancel.is_set() {
            return Attempt {
                fallback_allowed: true,
                ..Attempt::failed(message, failure)
            }
            .noted(fresh_note)
            .noted(note);
        }

        outcome.exit = 130;
    }

    Attempt {
        outcome,
        failure: None,
        fallback_allowed: false,
        detail: None,
    }
    .noted(fresh_note)
    .noted(note)
}

/// One attempt of a `--remains` delete batch: the whole batch runs on the remains backend, with
/// the session opener the runner cycle and the read after the run use.
#[allow(clippy::too_many_arguments)]
fn delete_remains_attempt(
    transport: &mut dyn SadtTransport,
    selection: &Selection,
    cancel: &CancelFlag,
    fresh: &mut dyn FnMut() -> Opened,
    connection: &Connection,
    targets: &[DeleteTarget],
    tr: Option<&str>,
    simulate: bool,
    plan: &Path,
) -> Attempt {
    // The gate and the runner cycle need a stateful session on ADT HTTP; a release without one
    // runs the batch over RFC.
    if transport.stateful_supported() == Some(false) {
        let note = end_session(transport);

        return Attempt {
            fallback_allowed: true,
            ..Attempt::failed(
                NO_STATEFUL_SESSION.to_owned(),
                Failure::CapabilityUnavailable,
            )
        }
        .noted(note);
    }

    let context = Context {
        conn: &connection.id,
        user: &connection.user,
        policies: &connection.policies,
        confirmer: &Terminal,
    };
    let mut open = || fresh();
    let mut outcome = {
        let env = RemainsEnv::of(connection, selection.backend, cancel.clone());
        let mut backend =
            delete_remains::RemainsDelete::new(&mut *transport, env).with_open(&mut open);

        delete::run_until(
            &mut backend,
            &context,
            targets,
            tr,
            simulate,
            plan,
            &mut || cancel.is_set(),
        )
    };
    if !simulate && cancel.is_set() {
        outcome.exit = 130;
    }

    // The batch is over; a failed session end is only a note.
    let note = end_session(transport);

    Attempt {
        outcome,
        failure: None,
        fallback_allowed: false,
        detail: None,
    }
    .noted(note)
}

pub(crate) fn exit_of_outcome(outcome: Outcome) -> Exit {
    Exit {
        code: outcome.exit,
        stdout: outcome.stdout,
        stderr: outcome.stderr,
    }
}

/// The extension types of a delete batch, once each.
fn extension_kinds(targets: &[DeleteTarget]) -> Vec<ExtensionKind> {
    let mut kinds: Vec<ExtensionKind> = Vec::new();

    for target in targets {
        if let DeleteKind::Extension(kind) = target.kind
            && !kinds.contains(&kind)
        {
            kinds.push(kind);
        }
    }

    kinds
}

/// `None`: no extension row. `Some(Ok(()))`: every extension type of the batch passed its
/// preflight, so the batch goes to the extension path. `Some(Err(message))`: a STOP.
fn extension_delete_refusal(
    targets: &[DeleteTarget],
    registry: &Registry,
    connection: &Connection,
    backend: Option<Backend>,
) -> Option<Result<(), String>> {
    let kinds = extension_kinds(targets);

    if kinds.is_empty() {
        return None;
    }

    let Some(extension) = registry.extension() else {
        return Some(Err("no extension is registered for this type".to_owned()));
    };

    Some(
        kinds.into_iter().try_for_each(|kind| {
            extension.preflight(ExtensionOp::Delete, kind, connection, backend)
        }),
    )
}

/// The text of the extension option a command gave that the type does not declare: for a standard
/// type (`None`) every extension option, for an extension type the options of other types.
pub(crate) fn option_misuse(
    kind: Option<ExtensionKind>,
    options: &ExtensionOptions,
    registry: &Registry,
) -> Option<&'static str> {
    let declared = kind.map_or(&[][..], |kind| kind.spec().create_options);

    options.keys().find_map(|id| {
        if declared.iter().any(|option| option.id == *id) {
            return None;
        }

        registry
            .kinds()
            .flat_map(|kind| kind.spec().create_options)
            .find(|option| option.id == *id)
            .map(|option| option.misuse)
    })
}

/// `read` of an extension type: the common local rules, the extension's own, the refusals, the
/// overwrite rule, then the one read outside the router.
fn read_with_extension(
    kind: ExtensionKind,
    request: &ReadRequest<'_>,
    (include, fugr, main): (Option<crate::cli::IncludeKind>, Option<&str>, Option<&str>),
    backend: Option<Backend>,
    connection: &Connection,
    factories: &mut dyn Factories,
    registry: &Registry,
) -> Exit {
    let Some(extension) = registry.extension() else {
        return stop("no extension is registered for this type");
    };

    if let Err(message) = check_read_extension(
        kind.spec(),
        request.name,
        request.out,
        include,
        fugr,
        request.lines,
        main,
    )
    .and_then(|()| extension.check_read(kind, request))
    .and_then(|()| extension.preflight(ExtensionOp::Read, kind, connection, backend))
    {
        return stop(message);
    }

    // A local overwrite rule: it stops before the connection, like every other option rule.
    if request.lines.is_none() && request.out.exists() && !request.force {
        return stop(format!(
            "{} already exists; use --force to overwrite",
            request.out.display()
        ));
    }

    let cancel = factories.cancel();
    let shared = SharedFactories::new(factories);
    let run = RunContext {
        connection,
        cancel: &cancel,
        pin: backend,
        factories: &shared,
    };

    exit_of_outcome(extension.read(kind, request, run))
}

/// `create` of an extension type, like [`read_with_extension`].
fn create_with_extension(
    kind: ExtensionKind,
    request: &CreateRequest<'_>,
    (fugr, subc, file): (Option<&str>, Option<Subc>, Option<&Path>),
    backend: Option<Backend>,
    connection: &Connection,
    factories: &mut dyn Factories,
    registry: &Registry,
) -> Exit {
    let Some(extension) = registry.extension() else {
        return stop("no extension is registered for this type");
    };

    if let Err(message) = check_create_extension(
        kind.spec(),
        request.name,
        request.text,
        request.package,
        fugr,
        request.tr,
        subc,
        option_misuse(Some(kind), request.options, registry),
        &|| extension.check_create(kind, request),
        file,
    )
    .and_then(|()| extension.preflight(ExtensionOp::Create, kind, connection, backend))
    {
        return stop(message);
    }

    let cancel = factories.cancel();
    let shared = SharedFactories::new(factories);
    let run = RunContext {
        connection,
        cancel: &cancel,
        pin: backend,
        factories: &shared,
    };

    exit_of_outcome(extension.create(kind, request, run))
}

/// A delete batch with an extension type: its rows run on the extension's backend, the other
/// objects over the ADT backend the router picks, and the plan records the backend of every
/// object. A real delete is pinned to a named `--backend` before the backend its plan names, and a
/// mismatch stops at the plan check, so nothing falls back between simulate and delete.
#[allow(clippy::too_many_arguments)]
fn delete_with_extension(
    targets: &[DeleteTarget],
    simulate: bool,
    tr: Option<&str>,
    plan: &Path,
    pin: Option<Backend>,
    connection: &Connection,
    factories: &mut dyn Factories,
    registry: &Registry,
) -> Exit {
    let Some(extension) = registry.extension() else {
        return stop("no extension is registered for this type");
    };

    // The local rules of the batch run before any connection is opened.
    if let Err(message) = delete::prepare(targets, tr) {
        return stop(message);
    }

    let cancel = factories.cancel();
    let shared = SharedFactories::new(factories);
    let run = RunContext {
        connection,
        cancel: &cancel,
        pin,
        factories: &shared,
    };
    let mut backend = match extension.delete_backend(run) {
        Ok(backend) => backend,
        Err(outcome) => return exit_of_outcome(outcome),
    };

    if targets
        .iter()
        .all(|target| matches!(target.kind, DeleteKind::Extension(_)))
    {
        let context = Context {
            conn: &connection.id,
            user: &connection.user,
            policies: &connection.policies,
            confirmer: &Terminal,
        };
        let mut outcome = delete::run_until(
            &mut *backend,
            &context,
            targets,
            tr,
            simulate,
            plan,
            &mut || cancel.is_set(),
        );

        if !simulate && cancel.is_set() {
            outcome.exit = 130;
        }

        return exit_of_outcome(outcome);
    }

    // shortcut: a plan that names no backend leaves the router free; the batch then stops at the
    // plan check, before its first object, when the backend it picks is not the recorded one.
    let plan_pin = if simulate {
        None
    } else {
        delete::load_plan(plan).ok().as_ref().and_then(adt_pin)
    };
    let pin = pin.map(backend_kind).or(plan_pin);

    route(
        OperationKind::Delete,
        pin,
        false,
        connection,
        &mut shared.lend(),
        |transport, selection, cancel, fresh| {
            delete_attempt(
                transport,
                selection,
                cancel,
                fresh,
                connection,
                targets,
                tr,
                simulate,
                plan,
                Some(&mut *backend),
            )
        },
    )
}

/// Maps the error of an export or drift run to its attempt. A read stopped by a local rule keeps
/// its failure class here; the stateless retry of a stopped read belongs to the runner path.
fn export_error_attempt(error: ExportError) -> Attempt {
    match error {
        ExportError::Folder(message) => stop_attempt(&message),
        ExportError::Collect(CollectError::List(error)) => match error {
            CheckError::Stop(message) => stop_attempt(&message),
            CheckError::Read(error) => preview_error_attempt(error),
            CheckError::Unusable(message) => Attempt::failed(message, Failure::Validation),
        },
        ExportError::Collect(CollectError::Read(error)) => {
            Attempt::failed(error.message, error.failure)
        }
        ExportError::Write(message) => Attempt::failed(message, Failure::Validation),
    }
}

/// Adds the session warnings and then the close note to an attempt, in that order.
fn with_session_notes(attempt: Attempt, warnings: Vec<String>, note: Option<String>) -> Attempt {
    warnings
        .into_iter()
        .fold(attempt, |attempt, line| attempt.noted(Some(line)))
        .noted(note)
}

/// One attempt of a command that reads through the runner reader (`export --runner` and
/// `drift --runner`): the outcome built from a returned value or the failure mapping, then the
/// fallback gates, the `W:` notes of the reader and the exit order (130 after a signal, else 1
/// when a class stayed, else the outcome).
#[allow(clippy::too_many_arguments)]
fn runner_attempt<T>(
    result: Result<T, ExportError>,
    notes: Vec<String>,
    class_left: bool,
    interrupted: bool,
    connection: &Connection,
    pinned: bool,
    finish: impl FnOnce(T) -> Attempt,
) -> Attempt {
    let mut attempt = match result {
        Ok(value) => finish(value),
        Err(ExportError::Collect(CollectError::Read(error))) if error.stop => {
            let stateless = error.failure == Failure::CapabilityUnavailable
                && !pinned
                && connection.rfc.is_some()
                && !class_left
                && !interrupted;
            if stateless {
                Attempt {
                    fallback_allowed: true,
                    ..Attempt::failed(error.message, Failure::CapabilityUnavailable)
                }
            } else {
                stop_attempt(&error.message)
            }
        }
        Err(error) => export_error_attempt(error),
    };
    // A stayed class or a signal blocks the RFC fallback of a pre-send failure.
    if attempt.failure == Some(Failure::PreSendConnectivity) && (class_left || interrupted) {
        attempt.fallback_allowed = false;
    }
    for line in notes {
        attempt = attempt.noted(Some(line));
    }
    if interrupted {
        attempt.outcome.exit = 130;
    } else if class_left {
        attempt.outcome.exit = 1;
    }

    attempt
}

/// The master-language logon of an export or drift run: a second session on the backend that
/// answered, logged on in the language the message class asks for, through the shared factories.
fn with_master_logon<T>(
    selection: &Selection,
    connection: &Connection,
    shared: &SharedFactories<'_>,
    work: impl FnOnce(&mut MasterLogon<'_>) -> T,
) -> T {
    let mut language = |language: &str| {
        msag::open_language_session(selection.backend, language, connection, &mut shared.lend())
    };
    let mut logon = MasterLogon {
        backend: selection.backend,
        language: &connection.lang,
        open: &mut language,
    };

    work(&mut logon)
}

/// Runs the operation on the backend the router picks. A second backend is tried only when the
/// first one failed before it sent a write request and neither `--backend` nor `--base` pins it.
pub(crate) fn route(
    operation: OperationKind,
    explicit: Option<BackendKind>,
    base_given: bool,
    connection: &Connection,
    factories: &mut dyn Factories,
    mut attempt: impl FnMut(
        &mut dyn SadtTransport,
        &Selection,
        &CancelFlag,
        &mut dyn FnMut() -> Opened,
    ) -> Attempt,
) -> Exit {
    let router = Router::new(connection.adt.is_some(), connection.rfc.is_some());
    let cancel = factories.cancel();
    let mut failure = Failure::Initial;
    let mut earlier: Vec<String> = Vec::new();
    // Held back until the router agrees to the fallback, so a pinned backend never claims one.
    let mut fallback_note: Option<String> = None;
    let mut reason = match explicit {
        Some(_) => SelectionReason::ExplicitBackend,
        None if connection.adt.is_some() => SelectionReason::DefaultAdt,
        None => SelectionReason::RfcOnly,
    };

    loop {
        let backend = match router.select(operation, explicit, base_given, failure) {
            Ok(backend) => backend,
            Err(message) if earlier.is_empty() => return stop(message),
            Err(message) => {
                earlier.push(format!("NOTE: {message}"));

                return exit_of(
                    earlier,
                    Outcome {
                        status: None,
                        exit: 1,
                        stdout: String::new(),
                        stderr: String::new(),
                    },
                );
            }
        };
        if let Some(note) = fallback_note.take() {
            earlier.push(note);
        }
        let selection = Selection::new(backend, reason);
        let opened = match backend {
            BackendKind::AdtHttp => factories.adt(connection),
            BackendKind::RfcSadt => factories.rfc(connection),
        };
        let mut done = match opened {
            Ok(mut transport) => {
                // A new session of the same backend, for the read that settles a lost reply.
                let mut fresh = || match backend {
                    BackendKind::AdtHttp => factories.adt(connection),
                    BackendKind::RfcSadt => factories.rfc(connection),
                };

                if backend == BackendKind::AdtHttp
                    && explicit.is_none()
                    && connection.rfc.is_some()
                    && probes_stateless(operation)
                {
                    let mut gate = StatelessGate::new(&mut *transport);
                    let done = attempt(&mut gate, &selection, &cancel, &mut fresh);

                    // Nothing was written: the first reply showed a session that keeps no state,
                    // so its reads cannot be trusted (an existing object may answer 404) and
                    // the RFC path takes the command.
                    if gate.tripped {
                        Attempt {
                            fallback_allowed: true,
                            ..Attempt::failed(
                                quality::STATELESS_HTTP.to_owned(),
                                Failure::CapabilityUnavailable,
                            )
                        }
                    } else {
                        done
                    }
                } else {
                    attempt(&mut *transport, &selection, &cancel, &mut fresh)
                }
            }
            Err(error) => Attempt::from_error(&error),
        };

        if backend == BackendKind::RfcSadt && probes_stateless(operation) {
            done.outcome.stdout = selection_lines(&selection, &done.outcome.stdout);
        }

        if backend == BackendKind::RfcSadt || !done.fallback_allowed {
            return exit_of(earlier, done.outcome);
        }

        failure = done.failure.unwrap_or(Failure::Initial);
        reason = SelectionReason::Fallback(done.detail.unwrap_or_else(|| failure.to_string()));
        earlier.push(done.outcome.stderr);
        fallback_note = Some(format!(
            "NOTE: {backend} failed before anything was written; falling back to RFC SADT"
        ));
    }
}

/// The commands whose reads over ADT HTTP need a session that keeps state: the ones that read
/// the repository without a backend report of their own.
fn probes_stateless(operation: OperationKind) -> bool {
    matches!(
        operation,
        OperationKind::Inactive
            | OperationKind::Activate
            | OperationKind::Aunit
            | OperationKind::Atc
            | OperationKind::GateRun
    )
}

/// The ADT HTTP transport of a command that reads before it writes anything: the first reply that
/// shows a session without state ends the command, and every request after it is refused unsent.
struct StatelessGate<'a> {
    inner: &'a mut dyn SadtTransport,
    tripped: bool,
}

impl<'a> StatelessGate<'a> {
    fn new(inner: &'a mut dyn SadtTransport) -> Self {
        Self {
            inner,
            tripped: false,
        }
    }

    fn refused() -> TransportError {
        TransportError::PreSendConnectivity(quality::STATELESS_HTTP.to_owned())
    }
}

impl SadtTransport for StatelessGate<'_> {
    fn request(&mut self, request: Request) -> Result<Response, TransportError> {
        if self.tripped {
            return Err(Self::refused());
        }

        let response = self.inner.request(request)?;

        if self.inner.stateful_supported() == Some(false) {
            self.tripped = true;

            return Err(Self::refused());
        }

        Ok(response)
    }

    fn close(&mut self) -> Result<(), TransportError> {
        self.inner.close()
    }

    fn supports_request_timeout(&self) -> bool {
        self.inner.supports_request_timeout()
    }

    fn request_within(
        &mut self,
        request: Request,
        limit: Duration,
    ) -> Result<Response, TransportError> {
        if self.tripped {
            return Err(Self::refused());
        }

        let response = self.inner.request_within(request, limit)?;

        if self.inner.stateful_supported() == Some(false) {
            self.tripped = true;

            return Err(Self::refused());
        }

        Ok(response)
    }

    fn stateful_supported(&self) -> Option<bool> {
        self.inner.stateful_supported()
    }
}

/// The backend and the reason of a command that prints none of its own, ahead of its output.
fn selection_lines(selection: &Selection, stdout: &str) -> String {
    let mut lines = vec![
        format!("backend: {}", selection.backend.token()),
        format!("reason: {}", selection.reason),
    ];

    if !stdout.is_empty() {
        lines.push(stdout.to_owned());
    }

    lines.join("\n")
}

pub(crate) fn exit_of(mut stderr: Vec<String>, outcome: Outcome) -> Exit {
    stderr.push(outcome.stderr);
    stderr.retain(|line| !line.is_empty());

    // A backend that was abandoned before it sent anything broke the run only when the backend
    // that replaced it failed too; a fallback that worked reports its cause as a note.
    if outcome.exit == 0 {
        stderr = stderr.into_iter().map(as_note).collect();
    }

    Exit {
        code: outcome.exit,
        stdout: outcome.stdout,
        stderr: stderr.join("\n"),
    }
}

fn as_note(block: String) -> String {
    match block.strip_prefix("ERROR: ") {
        Some(rest) => format!("NOTE: {rest}"),
        None => block,
    }
}

#[cfg(test)]
mod tests {
    use super::{RealFactories, StatelessGate, export_error_attempt, runner_exit};
    use crate::backend::Failure;
    use crate::config::Connection;
    use crate::operation::export::{CollectError, ExportError};
    use crate::operation::quality;
    use crate::operation::read::ReadError;
    use crate::policy::{Policies, WritePolicy};
    use crate::transport::rfc::FakeRfcApi;
    use crate::transport::{Request, Response, SadtTransport, TransportError};
    use std::time::Duration;

    /// A transport that answers 200, counts its requests and reports a fixed session state.
    struct Probe {
        stateful: Option<bool>,
        timeout: bool,
        sent: usize,
        limits: Vec<Duration>,
    }

    impl Probe {
        fn new(stateful: Option<bool>, timeout: bool) -> Self {
            Self {
                stateful,
                timeout,
                sent: 0,
                limits: Vec::new(),
            }
        }
    }

    impl SadtTransport for Probe {
        fn request(&mut self, _request: Request) -> Result<Response, TransportError> {
            self.sent += 1;

            Ok(Response::empty(200))
        }

        fn close(&mut self) -> Result<(), TransportError> {
            Ok(())
        }

        fn supports_request_timeout(&self) -> bool {
            self.timeout
        }

        fn request_within(
            &mut self,
            request: Request,
            limit: Duration,
        ) -> Result<Response, TransportError> {
            self.limits.push(limit);

            self.request(request)
        }

        fn stateful_supported(&self) -> Option<bool> {
            self.stateful
        }
    }

    /// Like `Probe`, but it keeps the defaults of the trait for the timeout and the session state.
    struct Plain;

    impl SadtTransport for Plain {
        fn request(&mut self, _request: Request) -> Result<Response, TransportError> {
            Ok(Response::empty(200))
        }

        fn close(&mut self) -> Result<(), TransportError> {
            Ok(())
        }
    }

    fn refused() -> TransportError {
        TransportError::PreSendConnectivity(quality::STATELESS_HTTP.to_owned())
    }

    #[test]
    fn the_gate_reports_the_timeout_support_and_session_state_of_its_transport() {
        for (timeout, stateful) in [(true, Some(true)), (false, Some(false)), (true, None)] {
            let mut probe = Probe::new(stateful, timeout);
            let gate = StatelessGate::new(&mut probe);

            assert_eq!(gate.supports_request_timeout(), timeout);
            assert_eq!(gate.stateful_supported(), stateful);
        }

        let mut plain = Plain;
        let gate = StatelessGate::new(&mut plain);

        assert!(!gate.supports_request_timeout());
        assert_eq!(gate.stateful_supported(), None);
    }

    #[test]
    fn a_stateful_session_passes_every_request_and_the_limit_of_a_timed_one() {
        let mut probe = Probe::new(Some(true), true);
        let mut gate = StatelessGate::new(&mut probe);

        assert_eq!(gate.request(Request::get("/a")), Ok(Response::empty(200)));
        assert_eq!(
            gate.request_within(Request::get("/b"), Duration::from_secs(7)),
            Ok(Response::empty(200))
        );
        assert!(!gate.tripped);
        assert_eq!(probe.sent, 2);
        assert_eq!(probe.limits, vec![Duration::from_secs(7)]);
    }

    #[test]
    fn an_unknown_session_state_trips_nothing() {
        let mut probe = Probe::new(None, true);
        let mut gate = StatelessGate::new(&mut probe);

        assert_eq!(
            gate.request_within(Request::get("/a"), Duration::from_secs(1)),
            Ok(Response::empty(200))
        );
        assert!(!gate.tripped);
    }

    #[test]
    fn a_stateless_session_ends_the_command_after_its_first_timed_reply() {
        let mut probe = Probe::new(Some(false), true);
        let mut gate = StatelessGate::new(&mut probe);

        assert_eq!(
            gate.request_within(Request::get("/a"), Duration::from_secs(1)),
            Err(refused())
        );
        assert!(gate.tripped);
        assert_eq!(gate.request(Request::get("/b")), Err(refused()));
        assert_eq!(
            gate.request_within(Request::get("/c"), Duration::from_secs(1)),
            Err(refused())
        );
        assert_eq!(probe.sent, 1);
    }

    #[test]
    fn a_stateless_session_ends_the_command_after_its_first_plain_reply() {
        let mut probe = Probe::new(Some(false), false);
        let mut gate = StatelessGate::new(&mut probe);

        assert_eq!(gate.request(Request::get("/a")), Err(refused()));
        assert!(gate.tripped);
        assert_eq!(probe.sent, 1);
    }

    #[test]
    fn export_and_drift_without_the_runner_keep_a_stop_read_error_as_error() {
        // Both commands wrap a stopped read the same way before this mapping runs.
        let error = ExportError::Collect(CollectError::Read(ReadError {
            failure: Failure::CapabilityUnavailable,
            message: "runner-only retry".to_owned(),
            stop: true,
        }));
        let attempt = export_error_attempt(error);

        assert_eq!(attempt.outcome.exit, 1);
        assert!(
            attempt.outcome.stderr.starts_with("ERROR: "),
            "{}",
            attempt.outcome.stderr
        );
        assert_eq!(attempt.failure, Some(Failure::CapabilityUnavailable));
        assert!(!attempt.fallback_allowed);
    }

    #[test]
    fn a_broken_rule_is_the_stop_of_its_message() {
        let exit = runner_exit(Err("FILE is required".to_owned()));

        assert_eq!(exit.code, 2);
        assert_eq!(exit.stderr, "STOP: FILE is required");
    }

    #[test]
    fn a_passed_check_is_a_stop_and_never_a_panic() {
        let exit = runner_exit(Ok(()));

        assert_eq!(exit.code, 2);
        assert!(
            exit.stderr.starts_with("STOP: internal error"),
            "{}",
            exit.stderr
        );
    }

    #[test]
    fn a_write_off_connection_guards_the_rfc_transport() {
        let mut connection = Connection::test_insecure();
        connection.policies = Policies {
            write: WritePolicy::Off,
            ..Policies::default()
        };
        connection.runner_prefix = "ZCL_RUNX_".to_owned();
        let mut transport = RealFactories::rfc_transport(FakeRfcApi::ok(), &connection);
        let request = Request::post(
            "/sap/bc/adt/oo/classes/zcl_a?_action=LOCK&accessMode=MODIFY",
            Vec::new(),
        );
        let error = transport
            .request(request)
            .expect_err("LOCK must be refused with write: off");

        assert!(
            matches!(error, TransportError::RequestNotAllowed(_)),
            "{error:?}"
        );
        assert_eq!(transport.api().counts(), (0, 0, 0));
    }
}
