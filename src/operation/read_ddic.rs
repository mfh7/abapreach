//! `read` of a `DTEL`, `DOMA`, `TABL`, `TTYP` or `TEXT`: an eligible read from the CLI or MCP
//! uses the RFC reader of `ddic_reader` when the connection has RFC and the backend is not ADT,
//! and falls back to the temporary runner class unless a write guard refuses the class; every
//! other read goes through the class (M6 Task 18).
//!
//! One run of the runner cycle (`runner.rs`) in mode `READ`: the class is generated from the
//! constant DDIC template and one encoded payload that holds the object and the nonce, and the run
//! answers with the XML rows of the active definition, their hash, and one status. The rows are
//! data from a remote system: they go to the output file only, after the same client rule that
//! `deploy` applies to a file (`normalize`), and are never printed or spliced into a message.
//!
//! The status is decided here, not by the class: the file is written only when the run says `OK`,
//! the hash of the rows agrees with the hash the run reported, and, when it can be read, a NEW
//! session confirms that the definition exists (`runner_evidence.rs`). A definite disagreement is
//! `PARTIAL`; a preview that cannot be read is a note, because a read changes nothing in SAP. A
//! run whose reply is lost, cut, or broken has nothing to reconcile and is never resent.
//!
//! Differences from the Python tool, on purpose: the class read creates and deletes a temporary
//! class in `$TMP` (Python calls one function module), a status other than `OK` is exit 1 (Python
//! stops with exit 2), a hash that differs from the runner hash is exit 1, and `--lines` is refused.
//!
//! A caller that reads many objects uses [`RunnerReader`]: one temporary class for all its reads,
//! rewritten for each following object and removed in [`RunnerReader::close`]. Each read applies
//! the row checks of `read` and no new-session evidence, because the class stays until the close.

use crate::app::{Attempt as RouteAttempt, Exit, Factories, Opened, end_session, stop};
use crate::backend::{BackendKind, Failure, OperationKind};
use crate::cli::Owner;
use crate::config::Connection;
use crate::domain::Outcome;
use crate::hash::{normalize, source_hash};
use crate::operation::ddic_reader::{
    DdicSource, RfcRead, TextProgram, read_from_probe, text_program,
};
use crate::operation::delete_adt::Opener;
use crate::operation::deploy::CancelFlag;
use crate::operation::payload::{Kind, Mode, Request, encode};
use crate::operation::read::{
    PackageResult, ReadError, emit_lines, package_value, stamp_package, tadir_package,
    tadir_text_package,
};
use crate::operation::runner::{
    ClassScope, CycleExtras, CycleInput, PostRoute, RunnerEnd, RunnerRun, STATELESS, ScopeClose,
    run_cycle, run_cycle_in,
};
use crate::operation::runner_evidence::{Evidence, Expect, Proof, judge, read_evidence};
use crate::operation::runner_reconcile::{Cause, settle, uncertainty};
use crate::operation::runner_route::{random_nonce, route};
use crate::operation::runner_template::{
    DOMA_TEMPLATE, DTEL_TEMPLATE, OutType, TABL_TEMPLATE, TTYP_TEMPLATE, TypeTemplate, generate_for,
};
use crate::operation::simulate_ddic::{CHECK_NONCE, Done, refusal, texts};
use crate::runner_protocol::{Level, Nonce, Parsed, Report, RunMode, RunStatus, parse_post_reply};
use std::path::Path;

/// `read <TYPE> <NAME> <OUT> [--force]` of a DDIC type. The name and the file rules are checked by
/// `runner_cli::check_read` before this runs.
pub struct DdicRead<'a> {
    pub kind: Kind,
    pub name: &'a str,
    pub out: &'a Path,
    pub force: bool,
    /// `TEXT` only: the owner of the text pool, when more than one object bears the name.
    pub owner: Option<Owner>,
}

pub fn read(
    connection: &Connection,
    explicit: Option<BackendKind>,
    request: &DdicRead<'_>,
    factories: &mut dyn Factories,
) -> Exit {
    let name = request.name.to_ascii_uppercase();
    let Some(template) = template_of(request.kind) else {
        return stop(format!("{} is not a DDIC type", request.kind.token()));
    };

    // The payload refuses a value before any connection is opened.
    if let Err(message) = payload(request.kind, &name, request.owner, CHECK_NONCE) {
        return stop(message);
    }

    let routed = connection.with_http_language();

    route(
        &format!("read {}", request.kind.token()),
        &routed,
        explicit,
        factories,
        |selection, open, cancel| {
            run_attempt(
                &Attempt {
                    connection,
                    backend: selection.backend,
                    open,
                    cancel,
                    request,
                    name: &name,
                    template,
                },
                &mut random_nonce,
            )
            .routed()
        },
    )
}

/// Where a CLI read goes when the RFC reader is unavailable.
pub(crate) enum Fallback<'a> {
    /// No guard: the class read through the temporary class.
    Class,
    /// `--no-write`: the NOTE, then the STOP of `--no-write`, exit 2.
    NoWrite,
    /// A `write: off` connection: the NOTE, then the policy STOP, exit 2.
    WriteOff(&'a str),
    /// MCP with `mcp_write: off`: the NOTE, then the refusal STOP, exit 2.
    Off(&'a str),
}

/// Refusal text when a read needs a temporary class but MCP writes are off.
pub(crate) fn mcp_write_refusal_text(kind: Kind, connection: &str) -> String {
    let token = kind.token();
    format!("reading {token} needs a temporary class; mcp_write is off for {connection}")
}

/// The CLI and MCP entry of a DDIC `read`: a `DTEL`, `DOMA`, `TABL`, `TTYP` or `TEXT` read on a
/// connection with `rfc`, when `--backend` is not `ADT` (MCP has no backend pin), tries the RFC
/// reader first. A guard does not stop it before the reader; when the reader answers, the read is
/// done without a class. Every other read is the class read.
pub(crate) fn read_cli(
    connection: &Connection,
    explicit: Option<BackendKind>,
    request: &DdicRead<'_>,
    factories: &mut dyn Factories,
    fallback: Fallback<'_>,
) -> Exit {
    if !uses_rfc_reader(request.kind, connection, explicit) {
        return read(connection, explicit, request, factories);
    }

    let name = request.name.to_ascii_uppercase();
    if let Err(message) = payload(request.kind, &name, request.owner, CHECK_NONCE) {
        return stop(message);
    }

    let (program, route_stderr) = if request.kind == Kind::Text {
        let mut found: Option<TextProgram> = None;
        let lookup = crate::app::route(
            OperationKind::ReadTable,
            explicit,
            false,
            connection,
            factories,
            |transport, _, _, _| {
                let result = text_program(transport, &name, request.owner);
                let note = end_session(transport);
                let attempt = match &result {
                    TextProgram::Program(_) | TextProgram::Unavailable(_) => RouteAttempt {
                        outcome: Outcome {
                            status: None,
                            exit: 0,
                            stdout: String::new(),
                            stderr: String::new(),
                        },
                        failure: None,
                        fallback_allowed: false,
                        detail: None,
                    },
                    TextProgram::Failed { failure, message } => {
                        RouteAttempt::failed(message.clone(), *failure)
                    }
                };
                found = Some(result);
                attempt.noted(note)
            },
        );

        if !matches!(
            found.as_ref(),
            Some(TextProgram::Program(_) | TextProgram::Unavailable(_))
        ) {
            return lookup;
        }
        let route_stderr = lookup.stderr;
        let program = match found {
            Some(TextProgram::Program(program)) => program,
            Some(TextProgram::Unavailable(reason)) => {
                let note = format!(
                    "NOTE: read {} over RFC is not available ({reason}); using the temporary class",
                    request.kind.token()
                );

                return with_route_stderr(
                    &route_stderr,
                    fallback_exit(connection, explicit, request, factories, fallback, note),
                );
            }
            _ => unreachable!("the lookup outcome was checked above"),
        };

        (program, route_stderr)
    } else {
        (name.clone(), String::new())
    };

    let probe = factories.rfc_probe(connection);
    let exit = match read_from_probe(probe, request.kind, &program, &connection.lang) {
        RfcRead::Refused(error) => Exit {
            code: 1,
            stdout: String::new(),
            stderr: format!("ERROR: {error}"),
        },
        RfcRead::Unavailable(reason) => {
            let note = format!(
                "NOTE: read {} over RFC is not available ({reason}); using the temporary class",
                request.kind.token()
            );

            fallback_exit(connection, explicit, request, factories, fallback, note)
        }
        RfcRead::Read(source) => {
            write_rfc_read(connection, explicit, request, factories, &name, source)
        }
    };

    with_route_stderr(&route_stderr, exit)
}

/// Puts the routed lookup stderr before the stderr of the read on every outcome.
fn with_route_stderr(route_stderr: &str, mut exit: Exit) -> Exit {
    if !route_stderr.is_empty() {
        exit.stderr = if exit.stderr.is_empty() {
            route_stderr.to_owned()
        } else {
            format!("{route_stderr}\n{}", exit.stderr)
        };
    }

    exit
}

/// Where an unavailable RFC reader sends a read: the class, or the guard STOP of the flag.
fn fallback_exit(
    connection: &Connection,
    explicit: Option<BackendKind>,
    request: &DdicRead<'_>,
    factories: &mut dyn Factories,
    fallback: Fallback<'_>,
    note: String,
) -> Exit {
    match fallback {
        Fallback::Class => {
            let mut exit = read(connection, explicit, request, factories);

            exit.stderr = if exit.stderr.is_empty() {
                note
            } else {
                format!("{note}\n{}", exit.stderr)
            };

            exit
        }
        Fallback::NoWrite => {
            let stopped = stop(format!(
                "read {} needs a temporary class in $TMP, which --no-write refuses",
                request.kind.token()
            ));

            Exit {
                stderr: format!("{note}\n{}", stopped.stderr),
                ..stopped
            }
        }
        Fallback::WriteOff(conn) => {
            let stopped = stop(crate::app::write_off_refusal_text(
                conn,
                &format!("read {}", request.kind.token()),
            ));

            Exit {
                stderr: format!("{note}\n{}", stopped.stderr),
                ..stopped
            }
        }
        Fallback::Off(conn) => {
            let stopped = stop(mcp_write_refusal_text(request.kind, conn));

            Exit {
                stderr: format!("{note}\n{}", stopped.stderr),
                ..stopped
            }
        }
    }
}

pub(crate) fn uses_rfc_reader(
    kind: Kind,
    connection: &Connection,
    explicit: Option<BackendKind>,
) -> bool {
    matches!(
        kind,
        Kind::Dtel | Kind::Doma | Kind::Tabl | Kind::Ttyp | Kind::Text
    ) && connection.rfc.is_some()
        && explicit != Some(BackendKind::AdtHttp)
}

/// Writes the rows of a read over RFC and stamps the package. Without `--force`, a file that
/// appeared during the package preview is not overwritten.
fn write_rfc_read(
    connection: &Connection,
    explicit: Option<BackendKind>,
    request: &DdicRead<'_>,
    factories: &mut dyn Factories,
    name: &str,
    source: DdicSource,
) -> Exit {
    let package = rfc_package(
        connection,
        explicit,
        request.kind,
        name,
        request.owner,
        factories,
    );

    if !request.force && request.out.exists() {
        return Exit {
            code: 1,
            stdout: String::new(),
            stderr: format!(
                "ERROR: {} already exists; use --force to overwrite",
                request.out.display()
            ),
        };
    }

    match emit_lines(&source.rows, None, request.out, None) {
        Ok(written) => {
            let (stdout, warning) = stamp_package(&written.stdout, package);

            Exit {
                code: 0,
                stdout,
                stderr: warning.unwrap_or_default(),
            }
        }
        Err(error) => Exit {
            code: 1,
            stdout: String::new(),
            stderr: format!("ERROR: {}", error.message),
        },
    }
}

/// The TADIR package preview on the backend the command picks. A failed open or preview is the
/// reason of the warning, never a failed read.
fn rfc_package(
    connection: &Connection,
    explicit: Option<BackendKind>,
    kind: Kind,
    name: &str,
    owner: Option<Owner>,
    factories: &mut dyn Factories,
) -> PackageResult {
    let backend = match explicit {
        Some(backend) => backend,
        None if connection.adt.is_some() => BackendKind::AdtHttp,
        None => BackendKind::RfcSadt,
    };
    let opened = match backend {
        BackendKind::AdtHttp => factories.adt(connection),
        BackendKind::RfcSadt => factories.rfc(connection),
    };
    let mut session = opened.map_err(|error| format!("cannot open a new session: {error}"))?;
    let result = if kind == Kind::Text {
        tadir_text_package(&mut *session, name, owner)
    } else {
        tadir_package(&mut *session, kind.token(), name)
    };
    let _ = session.close();

    result
}

pub(crate) fn template_of(kind: Kind) -> Option<&'static TypeTemplate> {
    match kind {
        Kind::Dtel => Some(&DTEL_TEMPLATE),
        Kind::Doma => Some(&DOMA_TEMPLATE),
        Kind::Tabl => Some(&TABL_TEMPLATE),
        Kind::Ttyp => Some(&TTYP_TEMPLATE),
        // The text pool runs the shared DDIC body; the payload names the type, so any of the
        // four DDIC entries is the same class.
        Kind::Text => Some(&DTEL_TEMPLATE),
        Kind::Tran => None,
    }
}

fn payload(
    kind: Kind,
    name: &str,
    owner: Option<Owner>,
    nonce: &str,
) -> Result<Vec<String>, String> {
    let mut request = Request::new(Mode::Read, kind, name, nonce);

    request.owner = owner;

    encode(&request)
}

// --- one attempt -------------------------------------------------------------------------------

/// Everything one attempt on one backend needs.
struct Attempt<'a> {
    connection: &'a Connection,
    backend: BackendKind,
    open: &'a dyn Fn() -> Opened,
    cancel: &'a CancelFlag,
    request: &'a DdicRead<'a>,
    /// The object name, upper case.
    name: &'a str,
    template: &'static TypeTemplate,
}

fn run_attempt(attempt: &Attempt<'_>, nonce: &mut dyn FnMut() -> String) -> Done {
    let kind = attempt.request.kind;
    let text = nonce();
    let nonce = match Nonce::parse(&text) {
        Ok(nonce) => nonce,
        Err(message) => return refusal(&message),
    };
    let lines = match payload(kind, attempt.name, attempt.request.owner, &text) {
        Ok(lines) => lines,
        Err(message) => return refusal(&message),
    };
    let build = |runner: &str, out: OutType| generate_for(attempt.template, runner, &lines, out);
    let operation = format!("read {}", kind.token());
    let connection = attempt.connection;
    let input = CycleInput {
        operation: &operation,
        sid: &connection.system_id,
        client: &connection.client,
        conn: &connection.id,
        prefix: &connection.runner_prefix,
        user: &connection.user,
        language: &connection.lang,
        backend: attempt.backend,
        rfc_available: connection.rfc.is_some(),
        build: &build,
    };
    let open = attempt.open;
    let mut opener = || open();
    let run = run_cycle(&input, &mut opener, PostRoute::Cycle, attempt.cancel);
    let mut print = Print::start(&run);

    match stage(&run, &nonce) {
        Stage::Report(report) => report_done(attempt, &run, &report, print),
        Stage::Uncertain(cause) => {
            // A read writes nothing in SAP, so there is nothing to reconcile.
            print.stderr.push(format!(
                "ERROR: read {} {}: the runner status is uncertain ({cause}); nothing was \
                 written; run the read again",
                kind.token(),
                attempt.name
            ));

            print.finish(&run, 1)
        }
        other => print.ended(&run, other),
    }
}

/// How the cycle of the run ended, seen from the read.
enum Stage {
    /// A whole, well formed run.
    Report(Report),
    /// The reply is lost, cut, or broken; the text says why.
    Uncertain(String),
    /// A stage before the POST failed or the POST was refused: nothing ran.
    Rejected(String),
    /// Nothing was sent: another backend may still take the read.
    NotStarted(String, Failure),
    Stop(String),
    Interrupted,
}

fn stage(run: &RunnerRun, nonce: &Nonce) -> Stage {
    if let Some(cause) = uncertainty(&run.end, nonce, RunMode::Read) {
        let (Cause::LostReply(text) | Cause::Broken(text)) = cause;

        return Stage::Uncertain(text);
    }

    match &run.end {
        RunnerEnd::Posted(response) => {
            let body = String::from_utf8_lossy(&response.body);

            match parse_post_reply(nonce, RunMode::Read, response.status, &body) {
                Parsed::Complete(report) => Stage::Report(report),
                Parsed::NotRun(status) => {
                    Stage::Rejected(format!("runner POST failed: HTTP {status}"))
                }
                Parsed::Uncertain { reason, .. } => Stage::Uncertain(reason.to_string()),
            }
        }
        RunnerEnd::PostUncertain(error) => Stage::Uncertain(error.to_string()),
        RunnerEnd::Rejected(text) => Stage::Rejected(text.clone()),
        RunnerEnd::NotStarted(error) => Stage::NotStarted(error.to_string(), Failure::from(error)),
        RunnerEnd::Stop(text) => Stage::Stop(text.clone()),
        RunnerEnd::Interrupted => Stage::Interrupted,
    }
}

/// The lines of an attempt while it is built.
struct Print {
    stdout: Vec<String>,
    stderr: Vec<String>,
}

impl Print {
    /// The runner line and the repository preflight come before everything else.
    fn start(run: &RunnerRun) -> Self {
        let mut stdout = Vec::new();

        stdout.extend(run.runner_line());
        stdout.extend(run.preflight.clone());

        Self {
            stdout,
            stderr: Vec::new(),
        }
    }

    /// The exit follows the run: a signal wins, then a class that stays, then `posted_exit`. The
    /// notes of the run come first on the stderr and the cleanup commands last.
    fn finish(self, run: &RunnerRun, posted_exit: i32) -> Done {
        let mut stderr = run.notes.clone();

        stderr.extend(self.stderr);
        stderr.extend(run.leftover_text());

        Done {
            code: run.exit_code(posted_exit),
            stdout: self.stdout,
            stderr,
            fallback: None,
        }
    }

    /// An end that is no report: the stage of the cycle that stopped the read.
    fn ended(mut self, run: &RunnerRun, stage: Stage) -> Done {
        match stage {
            Stage::Stop(text) => self.stderr.push(format!("STOP: {text}")),
            Stage::Interrupted => self
                .stderr
                .push("CANCELED: interrupted before the classrun POST; nothing ran".to_owned()),
            Stage::Rejected(text) => self.stderr.push(format!("REJECTED: {text}")),
            Stage::NotStarted(text, failure) => {
                self.stderr.push(format!("ERROR: {text}"));

                let mut done = self.finish(run, 1);

                done.fallback = (failure == Failure::PreSendConnectivity
                    && run.leftover.is_none()
                    && !run.interrupted)
                    .then_some((failure, text));

                return done;
            }
            Stage::Report(_) | Stage::Uncertain(_) => {
                unreachable!("a report and an uncertain status are handled by the read")
            }
        }

        self.finish(run, 1)
    }
}

// --- the report --------------------------------------------------------------------------------

/// Information goes to the stdout and warnings to the stderr; errors are the reason of a verdict.
fn side_messages(report: &Report, print: &mut Print) {
    print.stdout.extend(texts(report, Level::Info));
    print.stderr.extend(
        texts(report, Level::Warning)
            .into_iter()
            .map(|text| format!("W: {text}")),
    );
    print.stderr.extend(report.warnings.clone());
}

fn report_done(attempt: &Attempt<'_>, run: &RunnerRun, report: &Report, mut print: Print) -> Done {
    side_messages(report, &mut print);

    let label = format!("{} {}", attempt.request.kind.token(), attempt.name);
    let errors = texts(report, Level::Error);
    let reason = |fallback: &str| {
        if errors.is_empty() {
            fallback.to_owned()
        } else {
            errors.join("; ")
        }
    };

    match report.status {
        RunStatus::Ok => ok_done(attempt, run, report, print),
        RunStatus::NotFound => {
            print.stderr.push(format!(
                "read {label}: NOT_FOUND ({})",
                reason("no active version")
            ));

            print.finish(run, 1)
        }
        RunStatus::Rejected => {
            print.stderr.push(format!(
                "REJECTED: {}",
                reason("the runner rejected the request")
            ));

            print.finish(run, 1)
        }
        other => {
            print.stderr.push(format!(
                "ERROR: read {label}: the run ended {}",
                other.token()
            ));

            print.finish(run, 1)
        }
    }
}

/// The rows of a report whose status is `OK`: no control character, `normalize`, not empty, and a
/// hash that agrees with the runner hash. The `Err` text names the read and the rule that failed,
/// without the `ERROR: ` prefix that `read` prints and the reader leaves to its caller.
fn checked_rows(report: &Report, label: &str) -> Result<(Vec<String>, String), String> {
    let lines: Vec<String> = report
        .lines
        .iter()
        .map(|line| line.as_str().to_owned())
        .collect();
    // The same rule as a file read back by `deploy`: the XML must be deployable again.
    let bad = lines
        .iter()
        .position(|line| line.chars().any(|c| c.is_control() && c != '\t'));

    if let Some(index) = bad {
        return Err(format!(
            "read {label}: XML row {} has a control character; nothing was written",
            index + 1
        ));
    }

    let rows = normalize(lines);

    if rows.is_empty() {
        return Err(format!(
            "read {label}: the runner returned no XML rows; nothing was written"
        ));
    }

    let hash = source_hash(&rows);
    let reported = report
        .facts
        .iter()
        .find(|fact| fact.key == "HASH")
        .map(|fact| fact.value.as_str());

    if !reported.is_some_and(|value| value.eq_ignore_ascii_case(&hash)) {
        return Err(format!(
            "read {label}: the client hash differs from the runner hash \
             (normalization rules out of sync); nothing was written"
        ));
    }

    Ok((rows, hash))
}

fn evidence_package_of(evidence: &Evidence) -> PackageResult {
    match &evidence.directory {
        Ok(Some(row)) => row.get("DEVCLASS").map_or_else(
            || Err("the TADIR row has no DEVCLASS".to_owned()),
            |value| package_value(value),
        ),
        Ok(None) => Err("no TADIR row".to_owned()),
        Err(why) => Err(why.clone()),
    }
}

fn package_in_new_session(attempt: &Attempt<'_>, kind: Kind) -> PackageResult {
    let mut session =
        (attempt.open)().map_err(|error| format!("cannot open a new session: {error}"))?;
    let result = if kind == Kind::Text {
        tadir_text_package(&mut *session, attempt.name, attempt.request.owner)
    } else {
        tadir_package(&mut *session, kind.token(), attempt.name)
    };

    let _ = session.close();

    result
}

/// The run read the definition. The rows are checked, a new session confirms the definition, and
/// only then is the file written.
fn ok_done(attempt: &Attempt<'_>, run: &RunnerRun, report: &Report, mut print: Print) -> Done {
    let kind = attempt.request.kind;
    let label = format!("{} {}", kind.token(), attempt.name);
    let fail = |mut print: Print, message: String| {
        print.stderr.push(message);

        print.finish(run, 1)
    };
    let rows = match checked_rows(report, &label) {
        Ok((rows, _)) => rows,
        Err(message) => return fail(print, format!("ERROR: {message}")),
    };

    // A class that stays would make the evidence disagree for a reason that is not the read. A
    // text pool has no definition table to confirm.
    let mut evidence_package = None;

    if let (None, Some(runner), false) = (&run.leftover, &run.name, kind == Kind::Text) {
        let open = attempt.open;
        let evidence = read_evidence(&mut || open(), kind, attempt.name, runner);

        print.stderr.extend(evidence.notes.clone());
        evidence_package = Some(evidence_package_of(&evidence));

        match judge(
            &Expect::Present {
                package: None,
                report: None,
            },
            kind,
            &evidence,
        ) {
            Proof::Matches => {}
            Proof::Unreadable(why) => print.stderr.push(format!(
                "W: the new session could not confirm the definition ({why})"
            )),
            Proof::Mismatch(why) => {
                return fail(
                    print,
                    format!(
                        "PARTIAL: read {label}: the runner read the definition but a new \
                         session does not confirm it ({why}); nothing was written"
                    ),
                );
            }
        }
    }

    // The file was checked before the connection; a file that appeared since is not overwritten.
    if !attempt.request.force && attempt.request.out.exists() {
        return fail(
            print,
            format!(
                "ERROR: {} already exists; use --force to overwrite",
                attempt.request.out.display()
            ),
        );
    }

    let package = evidence_package.unwrap_or_else(|| package_in_new_session(attempt, kind));

    match emit_lines(&rows, None, attempt.request.out, None) {
        Ok(written) => {
            let (stdout, warning) = stamp_package(&written.stdout, package);

            print.stdout.push(stdout);
            print.stderr.extend(warning);

            print.finish(run, 0)
        }
        Err(error) => fail(print, format!("ERROR: {}", error.message)),
    }
}

// --- the reader ----------------------------------------------------------------------------------
/// What one read of a [`RunnerReader`] gives back.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RunnerRead {
    /// A run that ended `OK` and passed the row checks of `read`.
    Read { lines: Vec<String>, hash: String },
    /// This object could not be read; the next read runs.
    Failed(String),
    /// The RFC reader could not read this object; the next read runs.
    Unavailable(String),
    /// The run stopped the whole export.
    End(ReadError),
}
/// One temporary runner class shared by many reads of one export: the first read creates it, later
/// reads rewrite it, a rejected run removes it so the next read creates another, and `close`
/// removes it at the end. Each read calls `settle` and `retire_if_uncertain`, but not the new-session
/// evidence of `read`: the class of the reader stays, so `judge` would report its row as left.
pub struct RunnerReader<'a> {
    connection: &'a Connection,
    backend: BackendKind,
    open: &'a mut Opener<'a>,
    cancel: &'a CancelFlag,
    scope: ClassScope,
    /// `W:` notes and report warnings of all runs so far, for the stderr.
    notes: Vec<String>,
    /// `RUNNER_LEFTOVER` reports of the runs so far, printed by `close`.
    leftover: Vec<String>,
    /// `<TYPE> <NAME>` of the run that stopped the reads.
    stopped_at: Option<String>,
}
/// The cycle input of one read or of the close, from the connection and backend of the reader.
fn reader_input<'b>(
    connection: &'b Connection,
    backend: BackendKind,
    operation: &'b str,
    build: &'b dyn Fn(&str, OutType) -> Result<String, String>,
) -> CycleInput<'b> {
    CycleInput {
        operation,
        sid: &connection.system_id,
        client: &connection.client,
        conn: &connection.id,
        prefix: &connection.runner_prefix,
        user: &connection.user,
        language: &connection.lang,
        backend,
        rfc_available: connection.rfc.is_some(),
        build,
    }
}
impl<'a> RunnerReader<'a> {
    /// Builds a reader over one connection and backend. `announce` gets the class name before the
    /// create and every `RUNNER_LEFTOVER` report when `close` prints them.
    pub fn new(
        connection: &'a Connection,
        backend: BackendKind,
        open: &'a mut Opener<'a>,
        cancel: &'a CancelFlag,
        announce: fn(&str),
    ) -> Self {
        Self {
            connection,
            backend,
            open,
            cancel,
            scope: ClassScope::announcing(announce),
            notes: Vec::new(),
            leftover: Vec::new(),
            stopped_at: None,
        }
    }
    /// Reads one object through the shared runner class. `Failed` is this object only, so the next
    /// read runs, unless the run halted the reads (`class left, uncertain, Stop`); `End` stops the
    /// whole export.
    pub fn read(&mut self, kind: Kind, name: &str, owner: Option<Owner>) -> RunnerRead {
        let name = name.to_ascii_uppercase();
        if let Some(at) = &self.stopped_at {
            return RunnerRead::Failed(format!("not read: the runner reads stopped at {at}"));
        }
        let Some(template) = template_of(kind) else {
            return RunnerRead::Failed(format!("STOP: {} is not a DDIC type", kind.token()));
        };
        let nonce_text = random_nonce();
        let nonce = match Nonce::parse(&nonce_text) {
            Ok(nonce) => nonce,
            Err(message) => return RunnerRead::Failed(format!("STOP: {message}")),
        };
        let lines = match payload(kind, &name, owner, &nonce_text) {
            Ok(lines) => lines,
            Err(message) => return RunnerRead::Failed(format!("STOP: {message}")),
        };
        let operation = format!("read {}", kind.token());
        let build = |runner: &str, out: OutType| generate_for(template, runner, &lines, out);
        let input = reader_input(self.connection, self.backend, &operation, &build);
        let mut run = run_cycle_in(
            &mut self.scope,
            &input,
            &mut *self.open,
            PostRoute::Cycle,
            self.cancel,
            &CycleExtras::default(),
        );
        settle(&mut run, &nonce, RunMode::Read);
        self.scope.retire_if_uncertain(&mut run);
        self.absorb(&run);
        let label = format!("{} {name}", kind.token());
        let result = self.verdict(kind, &label, &run, &nonce);
        if run.halts_batch() {
            self.stopped_at.get_or_insert(label);
        }
        result
    }
    /// Removes the class the reader kept, then prints every `RUNNER_LEFTOVER` report through the
    /// announcer while the write guard is held: those of the runs, then that of the close. Answers
    /// the `W:` notes and report warnings without the leftover texts, and whether a class stayed.
    pub fn close(mut self) -> (Vec<String>, bool) {
        let _write = self.cancel.hold_write();
        // The close never builds a source, so this build is never called.
        let unused = |_: &str, _: OutType| Ok(String::new());
        let input = reader_input(self.connection, self.backend, "read", &unused);
        let ScopeClose { notes, leftover } = self.scope.close(&input, &mut *self.open, self.cancel);
        self.notes.extend(notes);
        let mut reports = std::mem::take(&mut self.leftover);
        reports.extend(leftover);
        if !self.scope.publish(&mut reports) {
            self.notes.extend(reports);
        }
        let left = self.scope.left_a_class();
        (self.notes, left)
    }
    /// Adds the notes and the leftover report of a finished run to what `close` answers and prints.
    fn absorb(&mut self, run: &RunnerRun) {
        self.notes.extend(run.notes.iter().cloned());
        if let Some(text) = run.leftover_text() {
            self.leftover.push(text);
        }
    }
    /// Adds the warning messages and report warnings of a report to the notes.
    fn keep_warnings(&mut self, report: &Report) {
        self.notes.extend(
            texts(report, Level::Warning)
                .into_iter()
                .map(|text| format!("W: {text}")),
        );
        self.notes.extend(report.warnings.iter().cloned());
    }
    /// The outcome of a run, as the reader reports it.
    fn verdict(&mut self, kind: Kind, label: &str, run: &RunnerRun, nonce: &Nonce) -> RunnerRead {
        let stage = stage(run, nonce);
        let interrupted = |early: bool| {
            RunnerRead::End(ReadError {
                failure: Failure::Validation,
                message: if early {
                    "CANCELED: interrupted before the classrun POST; nothing ran".to_owned()
                } else {
                    format!("CANCELED: interrupted during read {label}")
                },
                stop: false,
            })
        };
        // A signal ends the whole export, also when the run itself answered or stopped.
        if run.interrupted {
            return interrupted(matches!(&stage, Stage::Interrupted));
        }
        match stage {
            Stage::Report(report) => {
                self.keep_warnings(&report);
                report_read(label, &report)
            }
            Stage::Uncertain(cause) => RunnerRead::Failed(format!(
                "read {label}: the runner status is uncertain ({cause}); nothing was written; run \
                 the read again"
            )),
            Stage::Rejected(text) => RunnerRead::Failed(format!("REJECTED: {text}")),
            Stage::NotStarted(text, failure) => RunnerRead::End(ReadError {
                failure,
                message: text,
                stop: false,
            }),
            Stage::Stop(text) => {
                let stateless = text == STATELESS
                    || text
                        == format!(
                            "read {} needs a stateful ADT session or the RFC path",
                            kind.token()
                        );
                if stateless {
                    RunnerRead::End(ReadError {
                        failure: Failure::CapabilityUnavailable,
                        message: text,
                        stop: true,
                    })
                } else {
                    RunnerRead::Failed(format!("STOP: {text}"))
                }
            }
            Stage::Interrupted => interrupted(true),
        }
    }
}
/// The outcome of a whole report, with the texts of `read` without the `ERROR: ` prefix. An `OK`
/// report answers `Read` only after the row checks of `read` pass.
fn report_read(label: &str, report: &Report) -> RunnerRead {
    let errors = texts(report, Level::Error);
    let reason = |fallback: &str| {
        if errors.is_empty() {
            fallback.to_owned()
        } else {
            errors.join("; ")
        }
    };
    match report.status {
        RunStatus::Ok => match checked_rows(report, label) {
            Ok((lines, hash)) => RunnerRead::Read { lines, hash },
            Err(message) => RunnerRead::Failed(message),
        },
        RunStatus::NotFound => RunnerRead::Failed(format!(
            "read {label}: NOT_FOUND ({})",
            reason("no active version")
        )),
        RunStatus::Rejected => RunnerRead::Failed(format!(
            "REJECTED: {}",
            reason("the runner rejected the request")
        )),
        other => RunnerRead::Failed(format!("read {label}: the run ended {}", other.token())),
    }
}
