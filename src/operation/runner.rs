use crate::adt::{ActivationBody, classify_activation, discovery_collections, parse_messages};
use crate::backend::{BackendKind, Failure};
use crate::cli::{CreateKind, Subc};
use crate::config::conn_arg;
use crate::domain::Origin;
use crate::hash::{local_source_lines, source_hash};
use crate::object::PackageScope;
use crate::operation::create::{CreateInput, creation_body};
use crate::operation::delete_adt::Opener;
use crate::operation::deploy::{
    CancelFlag, INTERRUPT_EXIT_CODE, LOCK_ACCEPT, LockInfo, activation_request_xml,
    encode_lock_handle, known_lock_handles, leaf_texts, parse_lock,
};
use crate::operation::runner_evidence::{
    Includes, OutTypeError, classrun_out_type, preflight, runner_class_includes,
    runner_directory_row,
};
use crate::operation::runner_template::OutType;
use crate::operation::runner_trace::{self, TraceLog};
use crate::transport::{
    Request, Response, RunnerArm, SadtTransport, TransportError, runner_verdict,
};
use std::cell::RefCell;
use std::time::{Duration, Instant};

/// The product default; the live test harness selects its own prefix through `runner_prefix`.
pub const DEFAULT_RUNNER_PREFIX: &str = "YCL_ABAPREACH_RUN_";

const SUFFIX_LENGTH: usize = 8;
const MAX_PREFIX_LENGTH: usize = 22;
const SUFFIX_ALPHABET: &[u8; 36] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
/// The largest multiple of 36 that fits a byte: a byte at or above it is redrawn, so every
/// alphabet character is equally likely.
const BIAS_LIMIT: u8 = 252;

/// The reason `run CLAS` gives for a temporary runner class.
pub const RUNNER_CLASS_REFUSED: &str = "a temporary runner class is not run; delete it (doctor)";

/// Whether `name` is a temporary runner class of a connection with `runner_prefix`: the prefix
/// (or the product default) followed by exactly the generated suffix, eight characters of
/// `[0-9A-Z]` (see [`runner_name`]). Such a class carries a payload of its own (a leftover of a
/// crash), so `run CLAS` never runs one. A class that only starts with the prefix, such as a
/// hand-written `YCL_ABAPREACH_RUN_HELPER`, is an ordinary class.
pub fn is_runner_class(name: &str, runner_prefix: &str) -> bool {
    let name = name.trim().to_ascii_uppercase();
    let shaped = |prefix: &str| {
        name.strip_prefix(prefix).is_some_and(|suffix| {
            suffix.len() == SUFFIX_LENGTH
                && suffix
                    .bytes()
                    .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
        })
    };

    shaped(&runner_prefix.to_ascii_uppercase()) || shaped(DEFAULT_RUNNER_PREFIX)
}

/// The `runner_prefix` rule: upper-case letters, digits, and underscore, starting with `Y` or
/// `Z`, at most 22 characters, so the name stays within the 30 characters of a class name.
pub fn validate_runner_prefix(prefix: &str) -> Result<(), String> {
    if !prefix.starts_with(['Y', 'Z']) {
        return Err("must start with Y or Z".to_owned());
    }
    if prefix.len() > MAX_PREFIX_LENGTH {
        return Err(format!("must be at most {MAX_PREFIX_LENGTH} characters"));
    }
    if !prefix
        .bytes()
        .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
    {
        return Err("may contain only upper-case letters, digits, and underscore".to_owned());
    }

    Ok(())
}

/// A fresh runner class name: `prefix` plus eight `[0-9A-Z]` characters from the OS random source.
pub fn runner_name(prefix: &str) -> String {
    runner_name_with(prefix, &mut |buffer| {
        getrandom::fill(buffer).expect("the OS random source is available")
    })
}

/// [`runner_name`] over any byte source, so the mapping is tested on every platform.
pub fn runner_name_with(prefix: &str, fill: &mut dyn FnMut(&mut [u8])) -> String {
    let mut name = String::from(prefix);
    let mut drawn = 0;

    while drawn < SUFFIX_LENGTH {
        let mut bytes = [0u8; SUFFIX_LENGTH];

        fill(&mut bytes);
        for byte in bytes.into_iter().filter(|byte| *byte < BIAS_LIMIT) {
            if drawn < SUFFIX_LENGTH {
                name.push(char::from(SUFFIX_ALPHABET[usize::from(byte) % 36]));
                drawn += 1;
            }
        }
    }

    name
}

/// Why a runner class could not be created.
#[derive(Debug, thiserror::Error)]
pub enum CreateError {
    /// Both names were taken (HTTP 409); nothing was written.
    #[error("runner class name collided twice; retry later")]
    TwoCollisions,
    #[error("{0}")]
    Failed(TransportError),
}

/// Creates the runner class under a fresh name. A 409 means the name exists and nothing was
/// written, so one new name is tried; a second 409 or any other failure ends it.
pub fn create_with_fresh_name(
    mut new_name: impl FnMut() -> String,
    mut create: impl FnMut(&str) -> Result<(), TransportError>,
) -> Result<String, CreateError> {
    for attempt in 0..2 {
        let name = new_name();

        match create(&name) {
            Ok(()) => return Ok(name),
            Err(TransportError::Http { status: 409, .. }) if attempt == 0 => {}
            Err(TransportError::Http { status: 409, .. }) => {
                return Err(CreateError::TwoCollisions);
            }
            Err(error) => return Err(CreateError::Failed(error)),
        }
    }

    unreachable!("the second attempt always returns")
}

/// The ADT HTTP side of the runner boundary. ADT HTTP has no admission layer, so this wraps the
/// transport and applies the same runner rules as the RFC-SADT admission: the classrun POST, and
/// the create of the armed runner class. Every other request passes unchanged.
pub struct RunnerGated<'a> {
    inner: &'a mut dyn SadtTransport,
    /// Test-only: the writes whose reply is dropped after SAP executed them (ADT HTTP has no
    /// proxy-free way to lose a reply; the RFC transport carries its own).
    #[cfg(feature = "fault-injection")]
    faults: Vec<crate::fault::Fault>,
}

impl<'a> RunnerGated<'a> {
    pub fn new(inner: &'a mut dyn SadtTransport) -> Self {
        Self {
            inner,
            #[cfg(feature = "fault-injection")]
            faults: crate::fault::Fault::from_env(),
        }
    }
}

impl RunnerGated<'_> {
    /// The one send: the runner rules judge the request, then it goes out with the limit of the
    /// request (`None` is the limit of the transport).
    fn gated(
        &mut self,
        request: Request,
        limit: Option<Duration>,
    ) -> Result<Response, TransportError> {
        if runner_verdict(&request) == Some(false) {
            return Err(TransportError::RequestNotAllowed(format!(
                "{} {}",
                request.method, request.uri
            )));
        }

        #[cfg(feature = "fault-injection")]
        let dropped = self.faults.iter().find_map(|fault| {
            fault.target().and_then(|target| {
                fault.drop_reply(crate::transport::rfc::is_fault_target(target, &request))
            })
        });
        let response = match limit {
            Some(limit) => self.inner.request_within(request, limit)?,
            None => self.inner.request(request)?,
        };

        // The request has run and SAP executed it; only the reply is discarded.
        #[cfg(feature = "fault-injection")]
        if let Some(error) = dropped {
            return Err(error);
        }

        Ok(response)
    }
}

impl SadtTransport for RunnerGated<'_> {
    fn request(&mut self, request: Request) -> Result<Response, TransportError> {
        self.gated(request, None)
    }

    fn close(&mut self) -> Result<(), TransportError> {
        self.inner.close()
    }

    fn stateful_supported(&self) -> Option<bool> {
        self.inner.stateful_supported()
    }

    fn supports_request_timeout(&self) -> bool {
        self.inner.supports_request_timeout()
    }

    fn request_within(
        &mut self,
        request: Request,
        limit: Duration,
    ) -> Result<Response, TransportError> {
        self.gated(request, Some(limit))
    }
}

const RUNNER_DESCRIPTION: &str = "ABAPReach temporary runner";
const CLASSRUN: &str = "/sap/bc/adt/oo/classrun";
const DISCOVERY: &str = "/sap/bc/adt/discovery";
const AUTHORIZATION_HINT: &str =
    "the temporary runner class needs CLAS create/activate in $TMP and ADT classrun access";
/// The STOP text of an ADT HTTP session that keeps no state; `runner_route` turns it into the
/// RFC path when `--backend` does not pin ADT.
pub const STATELESS: &str = "ADT HTTP session is stateless on this release; the temporary runner class \
                         needs a stateful session (use the RFC path)";
const TEMPLATE_BUG: &str =
    "W: the generated runner class did not activate; please report this as a bug";
const MASK: &str = "<lock handle>";
/// The stage name of the inactive-source check, in the retry note and in the failure text.
const INACTIVE_STAGE: &str = "source check (inactive)";
/// Every error of the RFC library ends in `(RFC code N)` (`classify_rfc_error`). The library
/// closes the connection after a runtime failure (code 3) as well as after a lost one (code 1),
/// so on RFC-SADT any text with this marker means the session of the cycle is gone.
const RFC_ERROR_MARKER: &str = "(RFC code ";
/// The text of an uncaught exception in the SAP class builder (SAP 7.40), seen at the create.
const CREATE_EXCEPTION: &str = "An exception has occurred that was not caught";
const CREATE_EXCEPTION_END: &str = "(RFC code 3)";
/// The shortest pause of the first retry of a disturbed write or activation, and the span every
/// retry adds to it: retry `n` pauses `1000 * n` to `1000 * n + 2000` ms.
const PAUSE_MIN_MILLIS: u64 = 1000;
const PAUSE_SPAN_MILLIS: u64 = 2001;
/// How many retries one settle allows after its first attempt, shared by both retryable stages.
const MAX_SETTLE_RETRIES: u32 = 3;
/// Added to the leftover text when only the object directory entry stays.
const DIRECTORY_HINT: &str = "\nhint: only the object directory entry (TADIR) is left; remove it \
                              in SE03 (Change Object Directory Entries) or SE80";
/// How many names of a half-deleted class the leftover hint lists before it elides the rest.
const INCLUDE_NAMES_SHOWN: usize = 8;
/// The reason the unknown leftover text names when `REPOSRC` was never read: no delete command
/// over a class that may be half-deleted.
const NO_INCLUDE_READ: &str = "REPOSRC was not read";
/// Added to the leftover text of a retired class: its run may still go on in SAP, so the class
/// must not be deleted yet.
const RETIRED_HINT: &str = "hint: the classrun of this class may still be in progress; delete the \
                            class only after that run has ended";
/// The run of a retired class may still be going, so a later call must not touch the class; it
/// ends with this STOP text and sends nothing.
const RETIRED_STOP: &str =
    "the runner class of this batch is retired: its run may still be in progress";
/// The most of a SAP message that reaches a diagnostic.
const MESSAGE_LIMIT: usize = 200;

/// Printed before the create request, so a process that is killed still leaves the user a name to
/// look for; it promises no cleanup.
fn announce_line(name: &str) -> String {
    format!(
        "I: creating the temporary runner class {name} for this command; the end of the command \
         removes it or names it as left, and a process that is killed can leave it in SAP, where \
         abapreach doctor may list it"
    )
}

/// The transport that carries the classrun POST, as printed on the `RUNNER:` line.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PostTransport {
    Sadt,
    Http,
}

impl PostTransport {
    pub fn token(self) -> &'static str {
        match self {
            Self::Sadt => "sadt",
            Self::Http => "http",
        }
    }
}

/// The transport of the POST for a release: ADT HTTP posts over HTTP; RFC-SADT posts over SADT
/// when the POST passed there on this release (fact U2) and over HTTP when it did not.
pub fn post_transport(backend: BackendKind, sadt_post_works: bool) -> PostTransport {
    match backend {
        BackendKind::RfcSadt if sadt_post_works => PostTransport::Sadt,
        BackendKind::AdtHttp | BackendKind::RfcSadt => PostTransport::Http,
    }
}

/// Where the classrun POST goes. It never goes through the session of the class cycle: some
/// releases answer a POST from the session that created and activated the class with `Class does
/// not implement if_oo_adt_classrun~main method`, while a new connection runs the same class.
pub enum PostRoute<'a> {
    /// A new session of the cycle backend, opened by the opener of the cycle after the source
    /// check and closed after the reply.
    Cycle,
    /// A new ADT HTTP session opened for the POST alone and logged off right after it.
    Http(&'a mut Opener<'a>),
}

/// What one row asks of the cycle.
pub struct CycleInput<'a> {
    /// `<op> <TYPE>`, such as `deploy DTEL`, for the STOP texts.
    pub operation: &'a str,
    pub sid: &'a str,
    /// The client, for the repository preflight.
    pub client: &'a str,
    /// The connection id of the cleanup commands.
    pub conn: &'a str,
    pub prefix: &'a str,
    pub user: &'a str,
    pub language: &'a str,
    /// The backend of the class cycle.
    pub backend: BackendKind,
    /// Whether the connection has an RFC route, which decides the text of a stateless HTTP stop.
    pub rfc_available: bool,
    /// The full class source for a runner name and the type of the classrun `OUT` parameter.
    pub build: &'a dyn Fn(&str, OutType) -> Result<String, String>,
}

/// What a run mode (`run PROG`, `run SNIPPET`) adds to the cycle of the runner. The default is the
/// cycle of every other operation.
#[derive(Clone, Copy, Debug, Default)]
pub struct CycleExtras {
    /// The time the classrun `POST` may take over ADT HTTP. `None` is the limit of the transport.
    pub post_limit: Option<Duration>,
    /// The text of the first Ctrl-C while the `POST` is in flight. With it the second Ctrl-C ends
    /// the process (exit 130) and prints the `RUNNER_LEFTOVER` lines of the runner class.
    pub wait_text: Option<&'static str>,
    /// Where a snippet stands in the class source: its first line (from 1) and its line count. An
    /// activation error inside it is the snippet's own error, not a bug of the template.
    pub snippet: Option<(usize, usize)>,
    /// The pause before a retry of a disturbed write or activation, which replaces every pause of
    /// the growing schedule ([`random_pause_for`]). `None` is the schedule: 1 to 3, 2 to 4, then 3
    /// to 5 seconds. Tests pass a function that does not sleep.
    pub pause: Option<fn()>,
    /// Whether the cycle appends the `RUNNER_TRACE` lines to its notes. `None` reads the env var
    /// `ABAPREACH_RUNNER_TRACE` once for the cycle; `Some` overrides it.
    pub trace: Option<bool>,
}

/// The start of the `STOP` text that is no stop but the error of a snippet: the operation prints
/// it as it is, without the `STOP: ` prefix, and the exit is 2.
pub const SNIPPET_ERROR_PREFIX: &str = "SNIPPET_ERROR: ";

/// How a row ended, before the cleanup is taken into account.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RunnerEnd {
    /// The POST was answered. The status and the body are for the protocol parser.
    Posted(Response),
    /// The POST was sent and its reply is lost, broken, or an ABAP authorization error that SAP
    /// reported after running the class: reconcile, never resend.
    PostUncertain(TransportError),
    /// A stage before the POST failed (`runner <stage> failed: <SAP text>`); exit 1.
    Rejected(String),
    /// A condition that stops the command (exit 2), with the text after `STOP: `.
    Stop(String),
    /// A signal arrived before the POST; nothing ran (exit 130).
    Interrupted,
    /// Nothing was sent: the open or the first request failed before any write, so another
    /// backend may still take the row.
    NotStarted(TransportError),
}

/// What the last cleanup proof found where the runner class should be gone.
#[derive(Clone, Debug)]
enum Remains {
    /// No directory row was proven left behind: the plain leftover text and its delete commands.
    Class,
    /// The `TADIR` row alone stays: the class and its class-pool includes are gone.
    DirectoryOnly,
    /// The `TADIR` row and class-pool includes stay: the class was removed halfway.
    HalfDeleted { names: Vec<String>, complete: bool },
    /// The `TADIR` row stays and whether class-pool includes remain could not be read.
    DirectoryUnknownIncludes(String),
    /// The class is retired: its run may still be in progress, so nothing touches it.
    Retired,
}

impl Remains {
    /// A boxed value: a [`RunnerRun`] rides in [`Row::Ran`], and clippy caps a run at 200 bytes.
    fn boxed(self) -> Box<Self> {
        Box::new(self)
    }
}

/// The outcome of one row's cycle.
#[derive(Clone, Debug)]
pub struct RunnerRun {
    /// `None` when the row ended before a name was generated.
    pub name: Option<String>,
    pub post: PostTransport,
    pub end: RunnerEnd,
    /// The class that could not be removed or proven gone.
    pub leftover: Option<String>,
    /// The class is kept for the later calls of a batch and removed when the batch ends.
    pub retained: bool,
    /// `W:` lines for the stderr, before the verdict.
    pub notes: Vec<String>,
    /// The `RUNNER: preflight` line, when the repository preflight ran.
    pub preflight: Option<String>,
    /// A signal or a closed input arrived during the row.
    pub interrupted: bool,
    /// The status of the POST is unknown and is reconciled, never resent (the batch stops).
    pub uncertain: bool,
    /// What the last cleanup proof found where the class should be gone; the leftover text says it.
    remains: Box<Remains>,
    conn: String,
}

impl RunnerRun {
    /// The `RUNNER:` line of every DDIC and `TRAN` output. The tail says what became of the class:
    /// a retired run and a run whose cleanup failed leave it in SAP, so neither says `removed`.
    pub fn runner_line(&self) -> Option<String> {
        let fate = if matches!(*self.remains, Remains::Retired) {
            "retired, left in SAP"
        } else if self.leftover.is_some() {
            "left in SAP"
        } else if self.retained {
            "kept for the command, removed at its end"
        } else {
            "removed after the run"
        };

        self.name.as_ref().map(|name| {
            format!(
                "RUNNER: {name} (temporary, $TMP, post via {}, {fate})",
                self.post.token()
            )
        })
    }

    /// `RUNNER_LEFTOVER` and the cleanup hint, for the stderr.
    pub fn leftover_text(&self) -> Option<String> {
        self.leftover
            .as_ref()
            .map(|name| remains_text(name, &self.conn, self.remains.as_ref()))
    }

    /// Whether the later rows of a batch are skipped: a class that stays, a signal, or a stop.
    pub fn halts_batch(&self) -> bool {
        self.leftover.is_some()
            || self.interrupted
            || self.uncertain
            || matches!(self.end, RunnerEnd::Stop(_))
    }

    /// The exit code of the row. `posted_exit` is the code the operation derived from a POST
    /// that was answered or lost. A signal wins, then a leftover (exit 1 on any operation).
    pub fn exit_code(&self, posted_exit: i32) -> i32 {
        if self.interrupted {
            return INTERRUPT_EXIT_CODE;
        }

        if self.leftover.is_some() {
            return 1;
        }

        match self.end {
            RunnerEnd::Posted(_) | RunnerEnd::PostUncertain(_) => posted_exit,
            RunnerEnd::Rejected(_) | RunnerEnd::NotStarted(_) => 1,
            RunnerEnd::Stop(_) => 2,
            RunnerEnd::Interrupted => INTERRUPT_EXIT_CODE,
        }
    }
}

/// `RUNNER_LEFTOVER` and the two exact cleanup commands for a runner class that stays.
pub fn leftover_lines(name: &str, conn: &str, directory_only: bool) -> String {
    format!(
        "RUNNER_LEFTOVER: {name}\n\
         abapreach delete --simulate CLAS:{name} --plan <FILE> {conn}\n\
         abapreach delete CLAS:{name} --plan <FILE> {conn}{hint}",
        conn = conn_arg(conn),
        hint = if directory_only { DIRECTORY_HINT } else { "" }
    )
}

/// The class may be deleted only after its run has ended, which can be after this command, so
/// the leftover gives one hint to wait where another class gets the two delete commands.
fn retired_lines(name: &str) -> String {
    format!("RUNNER_LEFTOVER: {name}\n{RETIRED_HINT}")
}

/// The `RUNNER_LEFTOVER` text of the class a run or a `close` left behind.
fn remains_text(name: &str, conn: &str, remains: &Remains) -> String {
    match remains {
        Remains::Class => leftover_lines(name, conn, false),
        Remains::DirectoryOnly => leftover_lines(name, conn, true),
        Remains::HalfDeleted { names, complete } => {
            half_deleted_lines(name, conn, names, *complete)
        }
        Remains::DirectoryUnknownIncludes(reason) => unknown_includes_lines(name, reason),
        Remains::Retired => retired_lines(name),
    }
}

/// `RUNNER_LEFTOVER` and what a half-deleted class leaves. A complete include read gets the two
/// `--remains` commands, because that is what removes the class-pool includes; a row-limit read
/// gets no command, because `--remains` refuses a list that is not exact. At most
/// [`INCLUDE_NAMES_SHOWN`] names are listed.
fn half_deleted_lines(name: &str, conn: &str, names: &[String], complete: bool) -> String {
    let count = if complete {
        names.len().to_string()
    } else {
        format!("{} or more", names.len())
    };
    let shown = names
        .iter()
        .take(INCLUDE_NAMES_SHOWN)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    let list = if names.len() > INCLUDE_NAMES_SHOWN {
        format!(" ({shown}, ...)")
    } else {
        format!(" ({shown})")
    };

    let head = format!(
        "hint: the class is half-deleted: its object directory entry (TADIR) and {count} \
         class-pool includes remain{list}"
    );

    if complete {
        format!(
            "RUNNER_LEFTOVER: {name}\n\
             abapreach delete --simulate CLAS:{name} --remains --plan <FILE> {conn}\n\
             abapreach delete CLAS:{name} --remains --plan <FILE> {conn}\n\
             {head}; the two commands remove the class-pool includes",
            conn = conn_arg(conn)
        )
    } else {
        format!(
            "RUNNER_LEFTOVER: {name}\n\
             {head}; ABAPReach cannot remove a half-deleted class yet; ask your SAP \
             administrator to remove them"
        )
    }
}

/// `text` on one line: a SAP message can carry a newline, and a hint is two lines.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `RUNNER_LEFTOVER` and the unknown state of a class whose `TADIR` row stays and whose
/// class-pool includes could not be read: no command, which would refuse a half-deleted class.
fn unknown_includes_lines(name: &str, reason: &str) -> String {
    format!(
        "RUNNER_LEFTOVER: {name}\n\
         hint: the object directory entry (TADIR) remains and whether class-pool includes remain \
         is unknown ({}); remove the entry in SE03 (Change Object Directory Entries) or \
         SE80, or ask your SAP administrator",
        one_line(reason)
    )
}

/// The `W:` line of the include read, or none when no include is left behind.
fn include_note(found: &Result<Includes, String>) -> Option<String> {
    match found {
        Ok(Includes::Found(names)) if names.is_empty() => None,
        Ok(Includes::Found(names)) => Some(format!(
            "W: runner cleanup proof: {} class-pool includes remain without the class",
            names.len()
        )),
        Ok(Includes::Incomplete(names)) => Some(format!(
            "W: runner cleanup proof: class-pool includes remain without the class (row limit {} \
             reached, {} names seen)",
            Includes::LIMIT,
            names.len()
        )),
        Err(reason) => Some(format!(
            "W: runner cleanup proof failed: {}",
            one_line(reason)
        )),
    }
}

/// A row of a batch: it ran, or an earlier row stopped the batch.
#[derive(Clone, Debug)]
pub enum Row {
    Ran(RunnerRun),
    Skipped,
}

/// Runs the rows in order; the first row that halts the batch makes every later row `Skipped`.
pub fn run_rows<T>(rows: &[T], mut run: impl FnMut(&T) -> RunnerRun) -> Vec<Row> {
    let mut halted = false;

    rows.iter()
        .map(|row| {
            if halted {
                return Row::Skipped;
            }

            let run = run(row);

            halted = run.halts_batch();

            Row::Ran(run)
        })
        .collect()
}

/// What is known about the class on the server.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Class {
    /// Never sent, or refused before it could exist.
    Absent,
    /// The create was sent and its outcome is not settled.
    Maybe,
    Present,
}

/// The owner of one temporary runner class between the calls of a batch. The first call of a
/// scope creates the class, every later call rewrites and activates it under the same name, and
/// the owner removes it when the batch ends.
///
/// A batch owner must call [`ClassScope::close`] when its last call is done, and it must call
/// [`ClassScope::retire_if_uncertain`] on each run between settling the run and reading it. An
/// owner whose command can end before its outcome is printed gives the reports of the classes that
/// stay to [`ClassScope::publish`] while its write guard is still held. A scope belongs to one
/// batch on one thread and never crosses a command. It also belongs to one SAP connection and
/// client: every call and the close of a scope get the same `CycleInput` connection. The scope
/// does not check that; the owner keeps the contract.
#[derive(Default)]
pub struct ClassScope {
    state: ScopeState,
    /// Prints a line at once, so that it reaches the user even when the process ends before the
    /// outcome that would have carried it is printed.
    announce: Option<Announce>,
    /// A class of this scope stayed: one of a run that may still go on, one a cycle could not
    /// remove, or one the close could not remove. It is never cleared, because a call that clears
    /// the state of the scope does not take the report with it.
    left: bool,
}

/// A run can end before its outcome is printed, so a line that must reach the user is printed when
/// it is made and not collected into that outcome.
pub type Announce = Box<dyn FnMut(&str) + Send + Sync>;

impl std::fmt::Debug for ClassScope {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ClassScope")
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Default)]
enum ScopeState {
    /// No class: the next call creates one.
    #[default]
    Empty,
    /// The class the batch keeps, by name.
    Idle(String),
    /// The class of a run that may still go on in SAP: nothing touches it again.
    Retired,
}

/// What [`ClassScope::close`] left behind: the notes for the stderr and the leftover, if any.
#[derive(Debug, Default)]
pub struct ScopeClose {
    /// `W:` lines of the cleanup.
    pub notes: Vec<String>,
    /// `RUNNER_LEFTOVER` and its hint for a class that stays.
    pub leftover: Option<String>,
}

impl ClassScope {
    /// The name of the class must reach the user even when the batch never reaches its end, so this
    /// scope gives it to `announce` before the class is created.
    pub fn announcing(announce: impl FnMut(&str) + Send + Sync + 'static) -> Self {
        Self {
            state: ScopeState::Empty,
            announce: Some(Box::new(announce)),
            left: false,
        }
    }

    /// Whether the class of this scope was retired and must not be touched again.
    fn retired(&self) -> bool {
        matches!(self.state, ScopeState::Retired)
    }

    /// The class this scope keeps, when one is ready for the next call.
    fn class_name(&self) -> Option<&str> {
        match &self.state {
            ScopeState::Idle(name) => Some(name),
            ScopeState::Empty | ScopeState::Retired => None,
        }
    }

    fn keep(&mut self, name: Option<String>) {
        self.state = name.map_or(ScopeState::Empty, ScopeState::Idle);
    }

    fn retire(&mut self) {
        self.state = ScopeState::Retired;
        self.left = true;
    }

    /// Forgets the class after a call that removed it or could not. `left` is the result of that
    /// call, not a reading of the scope, and it is recorded before the state is emptied.
    fn clear(&mut self, left: bool) {
        self.left |= left;
        self.state = ScopeState::Empty;
    }

    /// Turns an answered POST whose status is uncertain into a retired run and retires the
    /// scope. The run keeps its end, but it is no longer retained: the class stays, the leftover
    /// names it, and the leftover text says the run may still be in progress.
    ///
    /// The owner of a scope must call this after it settled the run and before it reads it, and
    /// only with the run that the most recent call of this same scope returned: the scope uses its
    /// current class name and does not check that the run belongs to it.
    pub fn retire_if_uncertain(&mut self, run: &mut RunnerRun) {
        if !run.uncertain || !run.retained {
            return;
        }

        let Some(name) = self.class_name().map(str::to_owned) else {
            return;
        };

        run.retained = false;
        run.leftover = Some(name);
        run.remains = Remains::Retired.boxed();
        self.retire();
    }

    /// Removes the class the batch kept and proves from fresh sessions that it is gone. A retired
    /// or empty scope sends nothing, because a retired class is reported by its run. The owner
    /// must call this when its batch ends.
    pub fn close(
        &mut self,
        input: &CycleInput<'_>,
        open: &mut Opener<'_>,
        cancel: &CancelFlag,
    ) -> ScopeClose {
        let closed = self.remove_class(input, open, cancel);

        self.left |= closed.leftover.is_some();

        closed
    }

    /// The removal of [`close`](Self::close), under the write guard; `close` records the result.
    fn remove_class(
        &mut self,
        input: &CycleInput<'_>,
        open: &mut Opener<'_>,
        cancel: &CancelFlag,
    ) -> ScopeClose {
        // A signal must not end the process before the class is removed: the guard is taken
        // before the scope leaves its idle state and before a session opens.
        let _write = cancel.hold_write();
        let ScopeState::Idle(name) = std::mem::replace(&mut self.state, ScopeState::Empty) else {
            return ScopeClose::default();
        };
        let session = match open() {
            Ok(session) => session,
            Err(error) => {
                return ScopeClose {
                    notes: vec![format!(
                        "W: runner cleanup skipped: cannot open a session: {error}"
                    )],
                    leftover: Some(leftover_lines(&name, input.conn, false)),
                };
            }
        };
        // The close never builds a source, so the build the input carries is never called.
        let mut cycle = Cycle::new(input, cancel, session, &CycleExtras::default(), None);

        cycle.name = Some(name);
        cycle.class = Class::Present;

        let stays = cycle.cleanup(open);
        let mut notes = std::mem::take(&mut cycle.notes);

        if let Err(error) = cycle.session.close() {
            notes.push(format!("W: session close failed: {error}"));
        }

        ScopeClose {
            leftover: stays.then(|| cycle.leftover_text()).flatten(),
            notes,
        }
    }

    /// Whether a class of this scope stays in SAP: the class of a retired run, one a call could not
    /// remove, or one the close could not remove. The report of it must reach the user before a
    /// signal may end the process.
    pub fn left_a_class(&self) -> bool {
        self.left
    }

    /// A signal after the owner's write guard ends the process before the outcome is printed, so
    /// the owner calls this while the guard still defers it. Prints each of `reports` through the
    /// announcer and empties them. Without an announcer it prints nothing, keeps the reports for
    /// the outcome and answers `false`.
    pub fn publish(&mut self, reports: &mut Vec<String>) -> bool {
        let Some(announce) = self.announce.as_mut() else {
            return false;
        };

        for report in reports.drain(..) {
            announce(&report);
        }

        true
    }
}

/// Runs the whole cycle for one row: create the class in `$TMP`, write the source, activate,
/// check the active source, POST classrun, delete the class, and prove from a new session that
/// it is gone. `open` yields a session of the cycle backend; the cycle opens its own session and
/// a new one for each proof, so every row works in a fresh session. Every path after the class
/// exists tries to delete it, and a class that stays is reported as the leftover of the run.
pub fn run_cycle(
    input: &CycleInput<'_>,
    open: &mut Opener<'_>,
    post: PostRoute<'_>,
    cancel: &CancelFlag,
) -> RunnerRun {
    run_cycle_with(input, open, post, cancel, &CycleExtras::default())
}

/// [`run_cycle`] with the additions of a run mode.
pub fn run_cycle_with(
    input: &CycleInput<'_>,
    open: &mut Opener<'_>,
    post: PostRoute<'_>,
    cancel: &CancelFlag,
    extras: &CycleExtras,
) -> RunnerRun {
    cycle_traced(input, open, post, cancel, extras, None)
}

/// [`run_cycle_with`] inside a batch: a call whose scope keeps a class rewrites and activates
/// that class instead of creating one, and the class stays until the batch ends. The caller must
/// call [`ClassScope::close`] when the batch is done.
pub fn run_cycle_in(
    scope: &mut ClassScope,
    input: &CycleInput<'_>,
    open: &mut Opener<'_>,
    post: PostRoute<'_>,
    cancel: &CancelFlag,
    extras: &CycleExtras,
) -> RunnerRun {
    cycle_traced(input, open, post, cancel, extras, Some(scope))
}

fn cycle_traced(
    input: &CycleInput<'_>,
    open: &mut Opener<'_>,
    post: PostRoute<'_>,
    cancel: &CancelFlag,
    extras: &CycleExtras,
    scope: Option<&mut ClassScope>,
) -> RunnerRun {
    if !runner_trace::wanted(extras.trace) {
        return cycle_body(input, open, post, cancel, extras, None, scope);
    }

    let trace = TraceLog::new();
    let cycle = Instant::now();
    // Every session the cycle opens, from either opener, is timed and traced, so every request of
    // the cycle is counted once and the wrapped session changes nothing else.
    let mut traced_open = traced(&trace, open);
    let mut traced_post;
    let post = match post {
        PostRoute::Http(open_post) => {
            traced_post = traced(&trace, open_post);

            PostRoute::Http(&mut traced_post)
        }
        PostRoute::Cycle => PostRoute::Cycle,
    };
    let mut run = cycle_body(
        input,
        &mut traced_open,
        post,
        cancel,
        extras,
        Some(&trace),
        scope,
    );
    // After cleanup, so every count of the summary is final.
    let summary = trace.summary(input.backend, run.post, &run.end, cycle.elapsed());

    run.notes.push(summary);
    run.notes.extend(trace.step_lines());

    run
}

/// The opener of a traced cycle: it times the open and counts it whether it failed or not, and it
/// wraps the session it returns, so that session's requests and close are counted too.
fn traced<'a>(
    log: &TraceLog,
    open: &'a mut Opener<'a>,
) -> impl FnMut() -> Result<Box<dyn SadtTransport>, TransportError> + 'a {
    let log = log.clone();

    move || {
        let started = Instant::now();
        let opened = open();

        log.opened(started.elapsed());

        opened.map(|session| log.wrap(session))
    }
}

fn cycle_body(
    input: &CycleInput<'_>,
    open: &mut Opener<'_>,
    post: PostRoute<'_>,
    cancel: &CancelFlag,
    extras: &CycleExtras,
    trace: Option<&TraceLog>,
    mut scope: Option<&mut ClassScope>,
) -> RunnerRun {
    let post_via = match post {
        PostRoute::Http(_) => PostTransport::Http,
        PostRoute::Cycle => post_transport(input.backend, true),
    };
    let mut run = RunnerRun {
        name: None,
        post: post_via,
        end: RunnerEnd::Interrupted,
        leftover: None,
        retained: false,
        notes: Vec::new(),
        preflight: None,
        interrupted: false,
        uncertain: false,
        remains: Remains::Class.boxed(),
        conn: input.conn.to_owned(),
    };

    // A call in a retired scope does no I/O: no session is opened and nothing is sent.
    let warm = match scope.as_deref() {
        Some(scope) if scope.retired() => {
            run.end = RunnerEnd::Stop(RETIRED_STOP.to_owned());

            return run;
        }
        Some(scope) => scope.class_name().map(str::to_owned),
        None => None,
    };

    // A warm call holds the signal guard before anything else: the class of the batch exists
    // already, so a signal must not end the process before the call or the close removes it.
    let warm_guard = warm.as_ref().map(|_| cancel.hold_write());

    // A call that never starts, cold or warm, does no cleanup of its own: a warm call leaves the
    // class in its scope, and the close of the batch removes it.
    if cancel.is_set() {
        run.interrupted = true;

        return run;
    }

    let session = match open() {
        Ok(session) => session,
        Err(error) => {
            run.end = RunnerEnd::NotStarted(error);

            return run;
        }
    };
    // From here a signal must not end the process: the class has to be removed first.
    let _write = warm_guard.unwrap_or_else(|| cancel.hold_write());
    let mut cycle = Cycle::new(input, cancel, session, extras, trace);

    // The name of a warm call is the class the batch keeps; the cold path generates its own.
    // That class exists before this call, so any failure from here cleans it up.
    cycle.name = warm;
    cycle.class = if cycle.name.is_some() {
        Class::Present
    } else {
        Class::Absent
    };

    // The scope keeps the announcer and each call of the scope only borrows it: a cold call
    // creates the class it names, and a warm call names a fresh class when a retry replaces its
    // own.
    cycle.announce = scope.as_deref_mut().and_then(|scope| scope.announce.take());

    let end = match cycle.steps(post, open) {
        Ok(end) | Err(end) => end,
    };

    // A failed stage is never silent: its stage and SAP text also go to the notes.
    match &end {
        RunnerEnd::Rejected(text) => cycle.notes.push(format!("W: {text}")),
        RunnerEnd::PostUncertain(error) => cycle
            .notes
            .push(format!("W: {}", cycle.stage_text("POST", error))),
        RunnerEnd::NotStarted(error) => cycle
            .notes
            .push(format!("W: runner start failed: {}", cycle.detail(error))),
        RunnerEnd::Posted(_) | RunnerEnd::Stop(_) | RunnerEnd::Interrupted => {}
    }

    // The class of an answered POST is kept for the next call of the batch; a lost POST of a
    // scoped class is never cleaned up, because its run may still be going. A call outside a
    // scope keeps its own lifecycle and removes the class after an uncertain POST as before.
    let retired = scope.is_some() && matches!(end, RunnerEnd::PostUncertain(_));
    let retained = scope.is_some() && matches!(end, RunnerEnd::Posted(_));
    let leftover = if retired {
        true
    } else if retained {
        false
    } else if cycle.left_stays {
        true
    } else {
        cycle.cleanup(open)
    };

    if let Err(error) = cycle.session.close() {
        cycle
            .notes
            .push(format!("W: session close failed: {error}"));
    }

    run.name = cycle.name.take();
    run.end = end;
    run.leftover = leftover.then(|| run.name.clone()).flatten();
    run.retained = retained;
    run.notes = std::mem::take(&mut cycle.notes);
    run.preflight = cycle.preflight.take();
    run.interrupted = cancel.is_set();
    run.uncertain = matches!(run.end, RunnerEnd::PostUncertain(_));
    run.remains = if retired {
        Remains::Retired
    } else {
        cycle.remains()
    }
    .boxed();

    if let Some(scope) = scope {
        if let Some(announce) = cycle.announce.take() {
            scope.announce = Some(announce);
        }

        if retired {
            scope.retire();
        } else if retained {
            scope.keep(run.name.clone());
        } else {
            scope.clear(leftover);
        }
    }

    run
}

struct Cycle<'a> {
    input: &'a CycleInput<'a>,
    cancel: &'a CancelFlag,
    session: Box<dyn SadtTransport>,
    name: Option<String>,
    class: Class,
    /// The lock handle that is still held on the class.
    held: Option<LockInfo>,
    arm: Option<RunnerArm>,
    notes: Vec<String>,
    preflight: Option<String>,
    /// An end decided while the name loop ran.
    fatal: Option<RunnerEnd>,
    /// The class source for the current name, and the hash the active source must have.
    source: Option<String>,
    expected: Option<String>,
    /// The type of the classrun `OUT` parameter the preflight found.
    out: OutType,
    /// The last proof found the class gone and `TADIR` still holding its row.
    directory_left: bool,
    /// What that same proof read from `REPOSRC`, when `TADIR` had a row.
    class_includes: Option<Result<Includes, String>>,
    extras: CycleExtras,
    /// The times and counts of a traced cycle; `None` leaves the cycle untraced.
    trace: Option<TraceLog>,
    /// The ADT discovery document the session probe read, for the classrun check of a POST 404.
    discovery: Option<String>,
    /// The cycle session is gone (an RFC error closed it): a retry and the cleanup use a new one.
    session_dead: bool,
    /// How often the write and activation attempt ran (at most twice).
    attempts: u8,
    /// The create was retried: the one retry of the cycle is spent.
    create_retried: bool,
    /// The last error or phrase the cleanup met when it could not prove the class gone.
    proof_error: Option<String>,
    /// A fresh-name retry proved the class stays: the end of the cycle records it as the
    /// leftover and sends no second cleanup.
    left_stays: bool,
    /// Told the name of each class before its create request; a scoped call holds one and a call
    /// that creates no class leaves it unused.
    announce: Option<Announce>,
}

/// Why one attempt to write and activate the class ended.
enum Fail {
    /// A write or activation that a parallel session of the same user may have disturbed; a
    /// later retry may cure it.
    Retry(Retry),
    End(RunnerEnd),
}

impl From<RunnerEnd> for Fail {
    fn from(end: RunnerEnd) -> Self {
        Self::End(end)
    }
}

/// Why one create attempt ended: a decided end, or a failed call that `create` still judges.
enum CreateStop {
    End(RunnerEnd),
    Failed(TransportError),
}

/// A retryable failure: the stage and the SAP text on one line.
struct Retry {
    stage: &'static str,
    reason: String,
    /// The SAP text says the runner's own class lost one of its methods: a same-name retry
    /// cannot heal that, so the retry replaces the class under a fresh name.
    fresh_name: bool,
}

impl<'a> Cycle<'a> {
    /// A new cycle claims no class: its name is unset and its class is `Absent` until the caller
    /// creates or adopts one, so the cleanup of a cycle never touches a class it did not make or
    /// take over.
    fn new(
        input: &'a CycleInput<'a>,
        cancel: &'a CancelFlag,
        session: Box<dyn SadtTransport>,
        extras: &CycleExtras,
        trace: Option<&TraceLog>,
    ) -> Self {
        Self {
            input,
            cancel,
            session,
            name: None,
            class: Class::Absent,
            held: None,
            arm: None,
            notes: Vec::new(),
            preflight: None,
            fatal: None,
            source: None,
            expected: None,
            out: OutType::default(),
            directory_left: false,
            class_includes: None,
            extras: *extras,
            trace: trace.cloned(),
            discovery: None,
            session_dead: false,
            attempts: 0,
            create_retried: false,
            proof_error: None,
            left_stays: false,
            announce: None,
        }
    }

    fn steps(
        &mut self,
        post: PostRoute<'_>,
        open: &mut Opener<'_>,
    ) -> Result<RunnerEnd, RunnerEnd> {
        self.preflight()?;
        self.checkpoint()?;

        match self.name.clone() {
            // The warm call: the class of the batch already exists, so no create and no delete.
            Some(name) => self.adopt(name)?,
            None => self.create(open)?,
        }

        self.checkpoint()?;

        self.settle(open)?;
        self.checkpoint()?;
        self.verify_source()?;
        self.checkpoint()?;

        Ok(self.post(post, open))
    }

    /// Takes over the class of the batch: a fresh arm for its name, and the source built for it
    /// with the payload of this call.
    fn adopt(&mut self, name: String) -> Result<(), RunnerEnd> {
        self.name = Some(name.clone());
        self.class = Class::Present;

        // A traced warm call records the class it rewrites, as a cold call records the one it made.
        if let Some(trace) = self.trace.as_ref() {
            trace.name(&name);
        }

        self.arm = Some(
            RunnerArm::arm(&name)
                .map_err(|message| RunnerEnd::Stop(format!("runner admission: {message}")))?,
        );

        self.build_source().map_err(RunnerEnd::Stop)
    }

    /// Writes the source and activates the class. A write or activation that a parallel session
    /// of the same user disturbed is repeated, under the same class name, after a pause that grows
    /// with each retry: `MAX_SETTLE_RETRIES` retries at most, one budget for both retryable stages.
    /// The one exception is a SAP text that says the runner's own class lost one of its methods:
    /// a same-name retry cannot heal a class that stays broken, so that retry removes the class
    /// and creates a fresh one under a new name first. The first failure that is no disturbance
    /// ends the row at once. A cycle that already retried its create has no retry left here.
    fn settle(&mut self, open: &mut Opener<'_>) -> Result<(), RunnerEnd> {
        let mut retry = match self.attempt() {
            Ok(()) => return Ok(()),
            Err(Fail::End(end)) => return Err(end),
            Err(Fail::Retry(retry)) => retry,
        };

        if self.create_retried {
            return Err(RunnerEnd::Rejected(format!(
                "runner {} failed after one retry: {}",
                retry.stage, retry.reason
            )));
        }

        for retry_no in 1..=MAX_SETTLE_RETRIES {
            self.prepare_retry(Some(retry_no), &retry, open)?;

            if retry.fresh_name {
                self.replace_class(retry_no, &retry, open)?;
            }

            match self.attempt() {
                Ok(()) => return Ok(()),
                Err(Fail::End(end)) => return Err(end),
                Err(Fail::Retry(next)) => retry = next,
            }
        }

        Err(RunnerEnd::Rejected(format!(
            "runner {} failed after {MAX_SETTLE_RETRIES} retries: {}",
            retry.stage, retry.reason
        )))
    }

    /// One fresh-name retry: the old class is removed and proved gone, a new session is opened,
    /// then a fresh class is armed, announced and created on it for the next attempt. A class
    /// that cannot be proven gone ends the row with `left_stays`, so the end of the cycle records
    /// the leftover without a second cleanup.
    fn replace_class(
        &mut self,
        retry_no: u32,
        retry: &Retry,
        open: &mut Opener<'_>,
    ) -> Result<(), RunnerEnd> {
        self.checkpoint()?;

        let old = self.name.clone().unwrap_or_default();

        self.proof_error = None;

        if self.cleanup(open) {
            let why = self
                .proof_error
                .take()
                .unwrap_or_else(|| "unknown".to_owned());

            self.left_stays = true;

            return Err(RunnerEnd::Rejected(format!(
                "runner {} failed at retry {retry_no} of {MAX_SETTLE_RETRIES}: {}; \
                 the runner class {old} could not be proven gone: {}",
                retry.stage,
                retry.reason,
                self.mask(&why)
            )));
        }

        // The fresh session opens while the old arm is still held. The old class is proven gone,
        // so a failed open leaves nothing for the end of the cycle to clean up.
        let fresh = match open() {
            Ok(fresh) => fresh,
            Err(error) => {
                self.class = Class::Absent;

                return Err(RunnerEnd::Rejected(format!(
                    "runner {} failed at retry {retry_no} of {MAX_SETTLE_RETRIES}: {}; \
                     a new session could not be opened: {}",
                    retry.stage,
                    retry.reason,
                    self.detail(&error)
                )));
            }
        };

        // The old name is gone; its arm must go before the fresh name is armed, and the cleanup
        // state of the old name does not carry to the new one.
        self.arm = None;
        self.class = Class::Absent;
        self.directory_left = false;
        self.class_includes = None;
        self.proof_error = None;

        self.swap_session(fresh);

        match self.create_once() {
            Ok(()) => Ok(()),
            Err(CreateStop::End(end)) => Err(end),
            Err(CreateStop::Failed(error)) => Err(self.create_failure(&error)),
        }
    }

    /// Lock, write, unlock, check the inactive source, activate.
    fn attempt(&mut self) -> Result<(), Fail> {
        self.attempts += 1;

        let lock = self.lock_class()?;

        self.held = Some(lock);
        self.write_source()?;
        self.checkpoint()?;
        self.unlock()?;
        self.checkpoint()?;
        self.verify_inactive()?;
        self.checkpoint()?;
        self.activate()
    }

    /// The note, the pause, and a new session when the old one is gone.
    ///
    /// `retry_no` is the retry of the settle path (1 to `MAX_SETTLE_RETRIES`); `None` is the one
    /// retry of the create, which keeps its own note, pause and failure text.
    fn prepare_retry(
        &mut self,
        retry_no: Option<u32>,
        retry: &Retry,
        open: &mut Opener<'_>,
    ) -> Result<(), RunnerEnd> {
        let note = match retry_no {
            Some(retry_no) => format!(
                "W: runner {} retry {retry_no} of {MAX_SETTLE_RETRIES}: {}",
                retry.stage, retry.reason
            ),
            None => format!("W: runner {} retried once: {}", retry.stage, retry.reason),
        };

        self.notes.push(note);
        self.checkpoint()?;

        let started = Instant::now();

        match self.extras.pause {
            Some(pause) => pause(),
            None => random_pause_for(retry_no.unwrap_or(1)),
        }

        if let Some(trace) = self.trace.as_ref() {
            trace.paused(started.elapsed());
        }

        self.checkpoint()?;

        if self.session_dead {
            match open() {
                Ok(fresh) => self.swap_session(fresh),
                Err(error) => {
                    // The cycle session stays dead: cleanup must start on a new one.
                    self.held = None;

                    let text = match retry_no {
                        Some(retry_no) => format!(
                            "runner {} failed at retry {retry_no} of {MAX_SETTLE_RETRIES}: {}; \
                             a new session could not be opened: {}",
                            retry.stage,
                            retry.reason,
                            self.detail(&error)
                        ),
                        None => format!(
                            "runner {} failed after one retry: {}; a new session could not be \
                             opened: {}",
                            retry.stage,
                            retry.reason,
                            self.detail(&error)
                        ),
                    };

                    return Err(RunnerEnd::Rejected(text));
                }
            }
        }

        Ok(())
    }

    /// The old session is abandoned: closing it releases whatever it still holds.
    fn swap_session(&mut self, fresh: Box<dyn SadtTransport>) {
        let mut old = std::mem::replace(&mut self.session, fresh);

        if let Err(error) = old.close() {
            self.notes.push(format!("W: session close failed: {error}"));
        }

        self.held = None;
        self.session_dead = false;
    }

    fn checkpoint(&self) -> Result<(), RunnerEnd> {
        if self.cancel.is_set() {
            return Err(RunnerEnd::Interrupted);
        }

        Ok(())
    }

    /// Requests go through the ADT HTTP gate on that backend; RFC-SADT has its own admission.
    fn send(&mut self, request: Request) -> Result<Response, TransportError> {
        let result = if self.input.backend == BackendKind::AdtHttp {
            RunnerGated::new(&mut *self.session).request(request)
        } else {
            self.session.request(request)
        };

        // The RFC library closes the connection after an error (a runtime failure, code 3, as
        // well as a lost connection, code 1): the session of the cycle is dead, retried or not.
        if self.input.backend == BackendKind::RfcSadt
            && let Err(error) = &result
            && error.to_string().contains(RFC_ERROR_MARKER)
        {
            self.session_dead = true;
        }

        result
    }

    fn name(&self) -> &str {
        self.name.as_deref().unwrap_or_default()
    }

    fn object_uri(&self) -> String {
        format!(
            "/sap/bc/adt/oo/classes/{}",
            self.name().to_ascii_lowercase()
        )
    }

    /// Everything checked before the class exists: the session, the repository, and the type of
    /// the classrun `OUT` parameter.
    fn preflight(&mut self) -> Result<(), RunnerEnd> {
        self.session_probe()?;
        self.repository_check()?;
        self.out_type_check()
    }

    /// One preview on the cycle session: releases type the `OUT` parameter of the classrun
    /// handler differently, and the class source declares its output reference with that type.
    /// An unknown type stops the run before anything is written.
    fn out_type_check(&mut self) -> Result<(), RunnerEnd> {
        let found = if self.input.backend == BackendKind::AdtHttp {
            classrun_out_type(&mut RunnerGated::new(&mut *self.session))
        } else {
            classrun_out_type(&mut *self.session)
        };

        self.out = found.map_err(|error| match error {
            OutTypeError::Lost(error) => RunnerEnd::NotStarted(error),
            OutTypeError::Stop(reason) => RunnerEnd::Stop(format!(
                "{} cannot use the classrun runner: {reason}",
                self.input.operation
            )),
        })?;

        Ok(())
    }

    /// Two data previews on the cycle session. A system that forbids repository changes stops
    /// here, before any write; the text differs from the authorization hint.
    fn repository_check(&mut self) -> Result<(), RunnerEnd> {
        let client = self.input.client;
        let found = if self.input.backend == BackendKind::AdtHttp {
            preflight(&mut RunnerGated::new(&mut *self.session), client)
        } else {
            preflight(&mut *self.session, client)
        }
        .map_err(RunnerEnd::NotStarted)?;

        self.notes.extend(found.notes);
        self.preflight = Some(found.line);

        match found.refusal {
            Some(reason) => Err(RunnerEnd::Stop(format!(
                "{} needs a temporary class; repository changes are not allowed on {}/{client} ({reason})",
                self.input.operation, self.input.sid
            ))),
            None => Ok(()),
        }
    }

    /// An ADT HTTP session must be stateful, and the first stateful reply shows whether it is:
    /// a read of the discovery document, before anything is written. RFC-SADT keeps its state
    /// in the connection and needs no probe.
    fn session_probe(&mut self) -> Result<(), RunnerEnd> {
        if self.input.backend != BackendKind::AdtHttp {
            return Ok(());
        }

        let mut request = Request::get(DISCOVERY);

        request
            .headers
            .insert("Accept".to_owned(), "application/*".to_owned());

        let response = self.send(request).map_err(RunnerEnd::NotStarted)?;

        if let Some(error) = response.authorization_failure() {
            return Err(RunnerEnd::NotStarted(error));
        }

        match response.status {
            403 => return Err(RunnerEnd::Rejected(self.refused("preflight", &response))),
            200..=299 => {}
            _ => return Err(RunnerEnd::Rejected(self.failed("preflight", &response))),
        }

        self.discovery = Some(String::from_utf8_lossy(&response.body).into_owned());

        if self.session.stateful_supported() == Some(false) {
            return Err(RunnerEnd::Stop(if self.input.rfc_available {
                STATELESS.to_owned()
            } else {
                format!(
                    "{} needs a stateful ADT session or the RFC path",
                    self.input.operation
                )
            }));
        }

        Ok(())
    }

    /// The STOP text of a system without classrun, with the stage that found it out.
    fn needs_classrun(&self, stage: &str) -> String {
        format!(
            "{} needs ADT classrun; not available on {} ({stage})",
            self.input.operation, self.input.sid
        )
    }

    /// Creates the class. An uncaught exception of the SAP class builder (RFC code 3) is retried
    /// once under a fresh name, after the first name is proven gone.
    fn create(&mut self, open: &mut Opener<'_>) -> Result<(), RunnerEnd> {
        let error = match self.create_once() {
            Ok(()) => return Ok(()),
            Err(CreateStop::End(end)) => return Err(end),
            Err(CreateStop::Failed(error)) => error,
        };

        if !self.is_create_exception(&error) {
            return Err(self.create_failure(&error));
        }

        self.proof_error = None;

        if self.cleanup(open) {
            let why = self
                .proof_error
                .take()
                .unwrap_or_else(|| "unknown".to_owned());

            self.notes.push(format!(
                "W: runner create not retried: the first runner class could not be proven gone: {}",
                self.mask(&why)
            ));

            return Err(self.create_failure(&error));
        }

        // The first name is gone; its arm must go before the fresh name is armed.
        self.arm = None;
        self.class = Class::Absent;
        self.directory_left = false;
        self.class_includes = None;
        self.create_retried = true;

        let retry = Retry {
            stage: "create",
            reason: self.one_line(&self.detail(&error)),
            fresh_name: false,
        };

        self.prepare_retry(None, &retry, open)?;

        match self.create_once() {
            Ok(()) => Ok(()),
            Err(CreateStop::End(end)) => Err(end),
            Err(CreateStop::Failed(error)) if self.is_create_exception(&error) => {
                Err(RunnerEnd::Rejected(format!(
                    "runner create failed after one retry: {}",
                    self.one_line(&self.detail(&error))
                )))
            }
            Err(CreateStop::Failed(error)) => Err(self.create_failure(&error)),
        }
    }

    /// Arms the admission for each generated name and creates the class; a taken name is
    /// replaced once.
    fn create_once(&mut self) -> Result<(), CreateStop> {
        let armed = RefCell::new(None::<RunnerArm>);
        let refused = RefCell::new(None::<String>);
        let prefix = self.input.prefix;
        // The trace learns a name where the cycle makes it, so a name an admission refuses, which
        // never reaches a request, still appears in the summary.
        let trace = self.trace.clone();
        let result = create_with_fresh_name(
            || {
                armed.borrow_mut().take();

                let name = runner_name(prefix);

                if let Some(trace) = trace.as_ref() {
                    trace.name(&name);
                }

                match RunnerArm::arm(&name) {
                    Ok(arm) => *armed.borrow_mut() = Some(arm),
                    Err(message) => *refused.borrow_mut() = Some(message),
                }

                name
            },
            |name| {
                if let Some(message) = refused.borrow_mut().take() {
                    self.fatal = Some(RunnerEnd::Stop(format!("runner admission: {message}")));

                    return Err(TransportError::Protocol(message));
                }

                self.send_create(name)
            },
        );

        self.arm = armed.into_inner();

        if let Some(end) = self.fatal.take() {
            return Err(CreateStop::End(end));
        }

        match result {
            Ok(_) => Ok(()),
            Err(CreateError::TwoCollisions) => Err(CreateStop::End(RunnerEnd::Stop(
                CreateError::TwoCollisions.to_string(),
            ))),
            Err(CreateError::Failed(error)) => Err(CreateStop::Failed(error)),
        }
    }

    /// The source of this call's payload for `name`, and the hash the active source must have.
    /// A build error is the STOP text of the run, as the create has always reported it.
    fn build_source(&mut self) -> Result<(), String> {
        let name = self.name.clone().unwrap_or_default();
        let source = (self.input.build)(&name, self.out)?;

        self.expected = Some(source_hash(&local_source_lines(&source)));
        self.source = Some(source);

        Ok(())
    }

    /// One create POST. A 409 leaves nothing; a 4xx leaves nothing; a 5xx or a lost reply may.
    fn send_create(&mut self, name: &str) -> Result<(), TransportError> {
        self.name = Some(name.to_owned());

        if let Err(message) = self.build_source() {
            self.fatal = Some(RunnerEnd::Stop(message.clone()));

            return Err(TransportError::Protocol(message));
        }

        let create = CreateInput {
            kind: CreateKind::Clas,
            name: name.to_owned(),
            text: RUNNER_DESCRIPTION.to_owned(),
            package: Some("$TMP".to_owned()),
            group: None,
            tr: None,
            simulate: false,
            subc: Subc::Program,
            source: None,
            origin: Origin::Cli,
        };
        let body = match creation_body(&create, "$TMP", self.input.user, self.input.language) {
            Ok(body) => body,
            Err(message) => {
                self.fatal = Some(RunnerEnd::Stop(message.clone()));

                return Err(TransportError::Protocol(message));
            }
        };
        let uri = CreateKind::Clas
            .creation_request_uri(None, &PackageScope::Local)
            .map_err(TransportError::Protocol)?;
        let mut request = Request::post(uri, body.into_bytes());

        request
            .headers
            .insert("Content-Type".to_owned(), "application/*".to_owned());

        if let Some(announce) = self.announce.as_mut() {
            announce(&announce_line(name));
        }

        self.class = Class::Maybe;

        match self.send(request) {
            Ok(response) if ok(&response) => {
                self.class = Class::Present;

                Ok(())
            }
            Ok(response) => {
                if response.status < 500 {
                    self.class = Class::Absent;
                }

                Err(TransportError::Http {
                    status: response.status,
                    message: self.message_of(&response),
                })
            }
            Err(error) => {
                if !error.was_sent() {
                    self.class = Class::Absent;
                }

                Err(error)
            }
        }
    }

    fn create_failure(&mut self, error: &TransportError) -> RunnerEnd {
        if matches!(error, TransportError::Http { status: 403, .. })
            || Failure::from(error) == Failure::Authorization
        {
            return RunnerEnd::Rejected(self.with_hint("create", error));
        }

        if self.class == Class::Absent && !matches!(error, TransportError::Http { .. }) {
            return RunnerEnd::NotStarted(error.clone());
        }

        RunnerEnd::Rejected(self.stage_text("create", error))
    }

    fn lock_class(&mut self) -> Result<LockInfo, RunnerEnd> {
        let mut request = Request::post(
            format!("{}?_action=LOCK&accessMode=MODIFY", self.object_uri()),
            Vec::new(),
        );

        request
            .headers
            .insert("Accept".to_owned(), LOCK_ACCEPT.to_owned());

        match self.send(request) {
            Ok(response) if ok(&response) => parse_lock(&String::from_utf8_lossy(&response.body))
                .map_err(|message| {
                    RunnerEnd::Rejected(format!(
                        "runner lock failed: unreadable lock response: {message}"
                    ))
                }),
            Ok(response) => Err(self.reject("lock", &response)),
            Err(error) => Err(self.reject_error("lock", &error)),
        }
    }

    fn write_source(&mut self) -> Result<(), RunnerEnd> {
        let handle = self
            .held
            .as_ref()
            .map(|lock| encode_lock_handle(&lock.handle))
            .unwrap_or_default();
        let source = self.source.clone().unwrap_or_default();
        let mut request = Request::put(
            format!("{}/source/main?lockHandle={handle}", self.object_uri()),
            source.into_bytes(),
        );

        request.headers.insert(
            "Content-Type".to_owned(),
            "text/plain; charset=utf-8".to_owned(),
        );
        // Some releases refuse a source PUT without an `Accept` header (HTTP 400).
        request
            .headers
            .insert("Accept".to_owned(), "text/plain".to_owned());

        match self.send(request) {
            Ok(response) if ok(&response) => Ok(()),
            Ok(response) => Err(self.reject("PUT", &response)),
            Err(error) => Err(self.reject_error("PUT", &error)),
        }
    }

    fn unlock(&mut self) -> Result<(), RunnerEnd> {
        let Some(lock) = self.held.as_ref() else {
            return Ok(());
        };
        let request = Request::post(
            format!(
                "{}?_action=UNLOCK&lockHandle={}",
                self.object_uri(),
                encode_lock_handle(&lock.handle)
            ),
            Vec::new(),
        );

        match self.send(request) {
            Ok(response) if ok(&response) => {
                self.held = None;

                Ok(())
            }
            Ok(response) => Err(self.reject("unlock", &response)),
            Err(error) => Err(self.reject_error("unlock", &error)),
        }
    }

    fn activate(&mut self) -> Result<(), Fail> {
        let mut request = Request::post(
            "/sap/bc/adt/activation?method=activate&preauditRequested=true",
            activation_request_xml(self.name(), &self.object_uri()).into_bytes(),
        );

        request
            .headers
            .insert("Content-Type".to_owned(), "application/xml".to_owned());
        request
            .headers
            .insert("Accept".to_owned(), "application/xml".to_owned());

        let response = match self.send(request) {
            Ok(response) if ok(&response) => response,
            Ok(response) => return Err(self.response_failure("activate", &response)),
            Err(error) => return Err(self.error_failure("activate", &error)),
        };
        let text = String::from_utf8_lossy(&response.body).into_owned();

        if classify_activation(&text) == ActivationBody::Worklist {
            return Err(RunnerEnd::Rejected(
                "runner activate failed: the server answered a worklist and activated nothing"
                    .to_owned(),
            )
            .into());
        }

        let messages = parse_messages(&text).unwrap_or_default();

        // Any error inside the snippet rows is the user's own: the activation is not retried,
        // whatever else the reply says, and the snippet error below ends the row.
        let in_snippet = |row: usize| {
            self.extras
                .snippet
                .is_some_and(|(first, count)| row >= first && row <= first + count)
        };
        let snippet_error = messages
            .iter()
            .any(|message| message.is_error() && in_snippet(message.row as usize));

        if !snippet_error
            && let Some(disturbed) = messages
                .iter()
                .find(|message| message.is_error() && self.is_disturbed(false, &message.text))
        {
            return Err(Fail::Retry(Retry {
                stage: "activate",
                reason: self.one_line(&disturbed.render()),
                fresh_name: self.own_method_missing(&disturbed.text),
            }));
        }

        if messages
            .iter()
            .any(|message| message.is_error() && interface_unknown(&message.text))
        {
            return Err(RunnerEnd::Stop(self.needs_classrun("activate")).into());
        }

        // An unclosed block (IF, LOOP, TRY ...) is reported at the ENDMETHOD right after the
        // snippet, row `first + count`: that error belongs to the last snippet line.
        if let Some((first, count)) = self.extras.snippet
            && let Some(message) = messages.iter().find(|message| {
                let row = message.row as usize;

                message.is_error() && row >= first && row <= first + count
            })
        {
            let line = (message.row as usize - first + 1).min(count.max(1));

            return Err(RunnerEnd::Stop(format!(
                "{SNIPPET_ERROR_PREFIX}line {line}: {}",
                cut(&self.mask(message.text.trim()))
            ))
            .into());
        }

        let Some(message) = messages.iter().find(|message| message.is_error()) else {
            return Ok(());
        };

        self.notes.push(TEMPLATE_BUG.to_owned());

        Err(RunnerEnd::Rejected(format!(
            "runner activate failed: {}",
            cut(&self.mask(&message.render()))
        ))
        .into())
    }

    /// The inactive source must be the generated one before it is activated: a parallel session
    /// of the same user can activate or disturb the class between the write and the activation.
    fn verify_inactive(&mut self) -> Result<(), Fail> {
        let mut request = Request::get(format!(
            "{}/source/main?version=inactive",
            self.object_uri()
        ));

        request
            .headers
            .insert("Accept".to_owned(), "text/plain".to_owned());

        let response = match self.send(request) {
            Ok(response) if ok(&response) => response,
            // On the second attempt a missing inactive source goes on to the activation: the
            // active-source check after it decides.
            Ok(response) if response.status == 404 && self.attempts >= 2 => return Ok(()),
            Ok(response) if response.status == 404 => {
                return Err(Fail::Retry(Retry {
                    stage: INACTIVE_STAGE,
                    reason: "the class has no inactive source".to_owned(),
                    fresh_name: false,
                }));
            }
            Ok(response) => return Err(self.response_failure(INACTIVE_STAGE, &response)),
            Err(error) => return Err(self.error_failure(INACTIVE_STAGE, &error)),
        };
        let text = String::from_utf8_lossy(&response.body);

        if Some(source_hash(&local_source_lines(&text))) == self.expected {
            return Ok(());
        }

        Err(Fail::Retry(Retry {
            stage: INACTIVE_STAGE,
            reason: "the inactive class source differs from the generated source".to_owned(),
            fresh_name: false,
        }))
    }

    /// Whether a SAP text says that a parallel session disturbed the class: a method without
    /// its implementation, one of the runner's own methods that the class does not declare, a
    /// class not known to the work process, or the runner's own class that no longer contains
    /// `IF_OO_ADT_CLASSRUN`. Only the missing-class rule takes `any_class`: a
    /// standard SAP activation work area that a parallel activation of the same user disturbs
    /// reports its own class, not the runner's. Only the failure of the activation call itself
    /// passes `any_class`; the compile messages of the activation result do not, because a
    /// class missing there is a defect of the template. The missing-interface rule never takes
    /// `any_class` and names the interface exactly: a foreign class or another interface name
    /// stays a defect of the template.
    fn is_disturbed(&self, any_class: bool, text: &str) -> bool {
        let text = text.to_ascii_lowercase();

        if text.contains("implementation missing") {
            return true;
        }

        if self.own_method_missing(&text) {
            return true;
        }

        let own = self.name().to_ascii_lowercase();

        // Under parallel load the activation sometimes reports the runner's own class without
        // the classrun interface, although the source was verified just before it.
        let own_without_classrun = text.match_indices("class ").any(|(at, word)| {
            let bounded = !text[..at]
                .chars()
                .next_back()
                .is_some_and(|before| before.is_ascii_alphanumeric() || before == '_');

            bounded && lacks_classrun(&text[at + word.len()..], &own)
        });

        if own_without_classrun {
            return true;
        }

        text.match_indices("class ")
            .filter(|(at, _)| {
                !text[..*at]
                    .chars()
                    .next_back()
                    .is_some_and(|before| before.is_ascii_alphanumeric() || before == '_')
            })
            .filter_map(|(at, word)| text[at + word.len()..].split_once(" does not exist"))
            .any(|(name, _)| name == own || (any_class && is_class_name(name)))
    }

    /// Whether a SAP text says the runner's own class lost one of its methods: FED 7.40 reports
    /// it as `Method "X" is not declared or inherited in class "NAME"`, with a standalone
    /// `method ` token and the quoted class name equal to the runner's class. A foreign class is
    /// no disturbance of this run. The text is lower-cased here, as `is_disturbed` lower-cases
    /// the text it gives it.
    fn own_method_missing(&self, text: &str) -> bool {
        let text = text.to_ascii_lowercase();
        let own = self.name().to_ascii_lowercase();
        let marker = " is not declared or inherited in class \"";

        text.match_indices(marker).any(|(at, word)| {
            standalone(&text[..at], "method ")
                && text[at + word.len()..]
                    .split_once('"')
                    .is_some_and(|(name, _)| name == own)
        })
    }

    /// Whether a failed create is the uncaught exception of the SAP class builder: RFC only, on
    /// the raw error text. An HTTP error and an authorization failure never match.
    fn is_create_exception(&self, error: &TransportError) -> bool {
        let mut inner = error;

        while let TransportError::Sent(next) = inner {
            inner = next;
        }

        if self.input.backend != BackendKind::RfcSadt
            || matches!(inner, TransportError::Http { .. })
            || Failure::from(error) == Failure::Authorization
        {
            return false;
        }

        let text = error.to_string();

        text.contains(CREATE_EXCEPTION) && text.trim_end().ends_with(CREATE_EXCEPTION_END)
    }

    /// A failed reply of a stage: retryable when it says the class was disturbed, else the
    /// rejection of the stage.
    fn response_failure(&self, stage: &'static str, response: &Response) -> Fail {
        let message = self.message_of(response);
        let refused = response.status == 403 || response.authorization_failure().is_some();

        if !refused && self.is_disturbed(stage == "activate", &message) {
            let fresh_name = self.own_method_missing(&message);

            return Fail::Retry(Retry {
                stage,
                reason: message,
                fresh_name,
            });
        }

        self.reject(stage, response).into()
    }

    /// A failed transport call of a stage: retryable when it says the class was disturbed, else
    /// the rejection of the stage.
    fn error_failure(&self, stage: &'static str, error: &TransportError) -> Fail {
        let text = self.detail(error);

        if Failure::from(error) != Failure::Authorization
            && self.is_disturbed(stage == "activate", &text)
        {
            let fresh_name = self.own_method_missing(&text);

            return Fail::Retry(Retry {
                stage,
                reason: self.one_line(&text),
                fresh_name,
            });
        }

        self.reject_error(stage, error).into()
    }

    /// A SAP text on one line, masked and cut.
    fn one_line(&self, text: &str) -> String {
        cut(&self.mask(&text.split_whitespace().collect::<Vec<_>>().join(" ")))
    }

    /// The active source must be the generated one: this closes a class that changed between
    /// the unlock and the POST, and a foreign class of the same name.
    fn verify_source(&mut self) -> Result<(), RunnerEnd> {
        let mut request = Request::get(format!("{}/source/main?version=active", self.object_uri()));

        request
            .headers
            .insert("Accept".to_owned(), "text/plain".to_owned());

        let response = match self.send(request) {
            Ok(response) if ok(&response) => response,
            Ok(response) => return Err(self.reject("source check", &response)),
            Err(error) => return Err(self.reject_error("source check", &error)),
        };
        let text = String::from_utf8_lossy(&response.body);

        if Some(source_hash(&local_source_lines(&text))) == self.expected {
            return Ok(());
        }

        Err(RunnerEnd::Rejected(
            "runner source check failed: the active class source differs from the generated source"
                .to_owned(),
        ))
    }

    /// The single classrun POST. It is never repeated, on any transport.
    fn post(&mut self, route: PostRoute<'_>, open: &mut Opener<'_>) -> RunnerEnd {
        let mut request = Request::post(format!("{CLASSRUN}/{}", self.name()), Vec::new());

        request
            .headers
            .insert("Accept".to_owned(), "text/plain".to_owned());

        // The POST session; ADT HTTP has no admission layer of its own, so the gate arms there
        // and the RFC-SADT session applies its own admission.
        let (opened, gated) = match route {
            PostRoute::Cycle => (open(), self.input.backend == BackendKind::AdtHttp),
            PostRoute::Http(open_post) => (open_post(), true),
        };
        // A run mode waits for its reply: the first Ctrl-C is told so, the second leaves the
        // runner class behind and says which one.
        let _running = self.extras.wait_text.map(|wait| {
            self.cancel
                .hold_run_leaving(wait, leftover_lines(self.name(), self.input.conn, false))
        });
        // Test-only: tells a live Ctrl-C cell that the POST is about to be in flight.
        #[cfg(feature = "fault-injection")]
        crate::fault::mark_post();
        let limit = self.extras.post_limit;
        let result = match opened {
            Ok(mut session) => {
                let result = match (gated, limit) {
                    (true, Some(limit)) => {
                        RunnerGated::new(&mut *session).request_within(request, limit)
                    }
                    (true, None) => RunnerGated::new(&mut *session).request(request),
                    (false, Some(limit)) => session.request_within(request, limit),
                    (false, None) => session.request(request),
                };

                if let Err(error) = session.close() {
                    self.notes.push(format!("W: session close failed: {error}"));
                }

                result
            }
            Err(error) => {
                return RunnerEnd::Rejected(format!(
                    "runner POST failed: cannot open the POST session: {error}"
                ));
            }
        };

        // Test-only: the POST has run (its reply arrived or a fault dropped it); a pause here
        // makes a Ctrl-C land after the POST on a system of any speed.
        #[cfg(feature = "fault-injection")]
        crate::fault::hold_post(self.cancel);

        match result {
            Ok(response) if response.status == 404 => self.not_found(&response),
            Ok(response)
                if response.status == 403 || response.authorization_failure().is_some() =>
            {
                RunnerEnd::Rejected(self.refused("POST", &response))
            }
            Ok(response) => RunnerEnd::Posted(response),
            Err(error) if crate::transport::rfc::is_sent_abap_authorization(&error) => {
                RunnerEnd::PostUncertain(error)
            }
            Err(error) if Failure::from(&error) == Failure::Authorization => {
                RunnerEnd::Rejected(self.with_hint("POST", &error))
            }
            Err(error) if error.was_sent() => RunnerEnd::PostUncertain(error),
            Err(error) => RunnerEnd::Rejected(self.stage_text("POST", &error)),
        }
    }

    /// A POST answered 404: classrun is unavailable only when the discovery document does not
    /// list it. Otherwise the 404 is a failure of this run (the work process may not see the new
    /// class yet) and the POST is not repeated.
    fn not_found(&mut self, response: &Response) -> RunnerEnd {
        match self.classrun_listed() {
            Some(false) => RunnerEnd::Stop(self.needs_classrun("POST 404")),
            Some(true) | None => RunnerEnd::Rejected(self.failed("POST", response)),
        }
    }

    /// Whether the ADT discovery document lists classrun; `None` when it cannot be read or is no
    /// discovery document. ADT HTTP read it in the session probe; RFC-SADT reads it now, as the
    /// bare request its admission allows.
    fn classrun_listed(&mut self) -> Option<bool> {
        if self.discovery.is_none() {
            let response = self.send(Request::get(DISCOVERY)).ok()?;

            if !ok(&response) {
                return None;
            }

            self.discovery = Some(String::from_utf8_lossy(&response.body).into_owned());
        }

        // A body without any collection is no discovery document: nothing to conclude from it.
        let hrefs = discovery_collections(self.discovery.as_deref()?).ok()?;

        (!hrefs.is_empty()).then(|| {
            hrefs.iter().any(|href| {
                href.trim_end_matches('/')
                    .to_ascii_lowercase()
                    .ends_with("/oo/classrun")
            })
        })
    }

    /// Removes the class and proves from a new session that it is gone; `true` when it stays.
    /// A delete that fails on the cycle session is tried once more on a new session, because the
    /// classrun run can leave the cycle session unusable.
    fn cleanup(&mut self, open: &mut Opener<'_>) -> bool {
        if self.class == Class::Maybe {
            match self.exists(open) {
                // A half-finished create can leave the directory row without the class.
                Ok(false) if !self.directory_gone(open) => return true,
                Ok(false) => self.class = Class::Absent,
                Ok(true) => self.class = Class::Present,
                Err(reason) => {
                    self.proof_error = Some(reason);

                    return true;
                }
            }
        }

        if self.class == Class::Absent {
            return false;
        }

        // A lost cycle session is never reused: the delete starts on a new one, and when none
        // can be opened the class stays and the notes say why.
        if self.session_dead {
            match open() {
                Ok(fresh) => self.swap_session(fresh),
                Err(error) => {
                    self.proof_error = Some(error.to_string());
                    self.notes.push(format!(
                        "W: runner cleanup skipped: the cycle session is lost and a new session cannot be opened: {}",
                        self.detail(&error)
                    ));

                    return true;
                }
            }
        }

        if self.delete_and_prove(open) {
            return false;
        }

        let fresh = match open() {
            Ok(fresh) => fresh,
            Err(error) => {
                self.proof_error = Some(error.to_string());
                self.notes.push(format!(
                    "W: runner cleanup retry failed: cannot open a new session: {error}"
                ));

                return true;
            }
        };

        self.swap_session(fresh);

        !self.delete_and_prove(open)
    }

    /// One delete attempt on the current session and the proof from a new one; `true` when the
    /// proof finds the class gone. Every failure leaves its reason in the notes.
    fn delete_and_prove(&mut self, open: &mut Opener<'_>) -> bool {
        self.directory_left = false;
        self.class_includes = None;
        self.delete_class();

        match self.exists(open) {
            Ok(false) => self.directory_gone(open),
            Ok(true) => {
                self.proof_error = Some("the runner class remains".to_owned());
                self.notes.push(
                    "W: runner cleanup proof: the class still exists in a new session".to_owned(),
                );

                false
            }
            Err(reason) => {
                self.notes
                    .push(format!("W: runner cleanup proof failed: {reason}"));
                self.proof_error = Some(reason);

                false
            }
        }
    }

    /// Whether the repository directory no longer holds the class, read from a new session. A
    /// row left behind and a read that fails both count as a leftover. When the row stays, the
    /// same session reads the class-pool includes from `REPOSRC`, so the leftover can say whether
    /// the class is half-deleted. The proof is best effort: two previews on one session are no
    /// snapshot, and a change by another session between them is not seen.
    fn directory_gone(&mut self, open: &mut Opener<'_>) -> bool {
        let mut fresh = match open() {
            Ok(fresh) => fresh,
            Err(error) => {
                self.proof_error = Some(error.to_string());
                self.notes.push(format!(
                    "W: runner cleanup proof failed: TADIR cannot open a new session: {error}"
                ));

                return false;
            }
        };
        let found = runner_directory_row(&mut *fresh, self.name());
        let includes = match &found {
            Ok(true) => Some(runner_class_includes(&mut *fresh, self.name())),
            Ok(false) | Err(_) => None,
        };

        if let Err(error) = fresh.close() {
            self.notes.push(format!("W: session close failed: {error}"));
        }

        match found {
            Ok(false) => true,
            Ok(true) => {
                self.directory_left = true;
                self.proof_error = Some("directory entry remains".to_owned());
                self.notes
                    .push("W: runner cleanup proof: TADIR still holds the class".to_owned());

                if let Some(note) = includes.as_ref().and_then(include_note) {
                    self.notes.push(note);
                }

                self.class_includes = includes;

                false
            }
            Err(reason) => {
                self.notes
                    .push(format!("W: runner cleanup proof failed: {reason}"));
                self.proof_error = Some(reason);

                false
            }
        }
    }

    /// What the last proof found, for the leftover text. The include read always follows the
    /// `TADIR` row that sets `directory_left`; a missing result still never prints a command.
    fn remains(&self) -> Remains {
        if !self.directory_left {
            return Remains::Class;
        }

        match &self.class_includes {
            Some(Ok(Includes::Found(names))) if names.is_empty() => Remains::DirectoryOnly,
            Some(Ok(Includes::Found(names))) => Remains::HalfDeleted {
                names: names.clone(),
                complete: true,
            },
            Some(Ok(Includes::Incomplete(names))) => Remains::HalfDeleted {
                names: names.clone(),
                complete: false,
            },
            Some(Err(reason)) => Remains::DirectoryUnknownIncludes(reason.clone()),
            None => Remains::DirectoryUnknownIncludes(NO_INCLUDE_READ.to_owned()),
        }
    }

    /// The `RUNNER_LEFTOVER` text of the class this cycle could not remove.
    fn leftover_text(&self) -> Option<String> {
        self.name
            .as_ref()
            .map(|name| remains_text(name, self.input.conn, &self.remains()))
    }

    /// Sends the DELETE under a lock. A failure only goes to the notes: the proof judges.
    fn delete_class(&mut self) {
        let lock = match self.held.take() {
            Some(lock) => lock,
            None => match self.lock_class() {
                Ok(lock) => lock,
                Err(RunnerEnd::Rejected(text)) => {
                    self.notes.push(format!(
                        "W: runner cleanup {}",
                        text.trim_start_matches("runner ")
                    ));

                    return;
                }
                Err(_) => return,
            },
        };
        let request = Request::delete(format!(
            "{}?lockHandle={}",
            self.object_uri(),
            encode_lock_handle(&lock.handle)
        ));

        match self.send(request) {
            Ok(response) if ok(&response) => self.end_stateful_session(),
            Ok(response) => {
                let text = self.failed("DELETE", &response);

                self.notes.push(format!(
                    "W: runner cleanup {}",
                    text.trim_start_matches("runner ")
                ));
            }
            Err(error) => {
                let text = self.stage_text("DELETE", &error);

                self.notes.push(format!(
                    "W: runner cleanup {}",
                    text.trim_start_matches("runner ")
                ));
            }
        }
    }

    /// A DELETE answered 2xx ends the stateful session with its logoff.
    fn end_stateful_session(&mut self) {
        if self.session.stateful_supported() != Some(true) {
            return;
        }

        if let Err(error) = self.session.close() {
            self.notes.push(format!("W: session close failed: {error}"));
        }
    }

    /// Whether the class exists, read from a new session that is closed again.
    fn exists(&mut self, open: &mut Opener<'_>) -> Result<bool, String> {
        let mut fresh = open().map_err(|error| error.to_string())?;
        let mut request = Request::get(self.object_uri());

        request
            .headers
            .insert("Accept".to_owned(), "application/*".to_owned());

        let result = fresh.request(request);

        if let Err(error) = fresh.close() {
            self.notes.push(format!("W: session close failed: {error}"));
        }

        match result {
            Ok(response) if response.status == 200 => Ok(true),
            Ok(response) if response.status == 404 => Ok(false),
            Ok(response) => Err(format!("HTTP {}", response.status)),
            Err(error) => Err(error.to_string()),
        }
    }

    fn reject(&self, stage: &str, response: &Response) -> RunnerEnd {
        if response.status == 403 || response.authorization_failure().is_some() {
            return RunnerEnd::Rejected(self.refused(stage, response));
        }

        RunnerEnd::Rejected(self.failed(stage, response))
    }

    fn reject_error(&self, stage: &str, error: &TransportError) -> RunnerEnd {
        if Failure::from(error) == Failure::Authorization {
            return RunnerEnd::Rejected(self.with_hint(stage, error));
        }

        RunnerEnd::Rejected(self.stage_text(stage, error))
    }

    fn failed(&self, stage: &str, response: &Response) -> String {
        self.stage_text(
            stage,
            &TransportError::Http {
                status: response.status,
                message: self.message_of(response),
            },
        )
    }

    fn refused(&self, stage: &str, response: &Response) -> String {
        format!("{}; {AUTHORIZATION_HINT}", self.failed(stage, response))
    }

    fn with_hint(&self, stage: &str, error: &TransportError) -> String {
        format!("{}; {AUTHORIZATION_HINT}", self.stage_text(stage, error))
    }

    fn stage_text(&self, stage: &str, error: &TransportError) -> String {
        format!("runner {stage} failed: {}", self.detail(error))
    }

    /// The error as text, without a lock handle.
    fn detail(&self, error: &TransportError) -> String {
        let text = match error {
            TransportError::Http { status, message } if message.is_empty() => {
                format!("HTTP {status}")
            }
            other => other.to_string(),
        };

        self.mask(&text)
    }

    /// The SAP message of an error body, on one line and cut.
    fn message_of(&self, response: &Response) -> String {
        let texts = leaf_texts(&String::from_utf8_lossy(&response.body)).unwrap_or_default();
        let message = ["localizedMessage", "message"]
            .iter()
            .find_map(|key| texts.get(*key))
            .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
            .unwrap_or_default();

        cut(&self.mask(&message))
    }

    /// Removes every lock handle seen so far, plain and encoded, from a diagnostic.
    fn mask(&self, text: &str) -> String {
        known_lock_handles()
            .into_iter()
            .fold(text.to_owned(), |text, handle| text.replace(&handle, MASK))
    }
}

/// Whether a text says that `own` does not contain `IF_OO_ADT_CLASSRUN`: `class <own> does not
/// contain an interface <IF_OO_ADT_CLASSRUN>`, the class and the interface each quoted or
/// unquoted, `text` lower-cased and `own` too.
fn lacks_classrun(text: &str, own: &str) -> bool {
    const INTERFACE: &str = "if_oo_adt_classrun";

    let Some((name, after)) = text.split_once(" does not contain an interface ") else {
        return false;
    };
    let name = name
        .strip_prefix('"')
        .and_then(|name| name.strip_suffix('"'))
        .unwrap_or(name);

    if name != own {
        return false;
    }

    let rest = match after.strip_prefix('"') {
        Some(quoted) => match quoted.split_once('"') {
            Some((interface, rest)) if interface == INTERFACE => rest,
            _ => return false,
        },
        None => match after.strip_prefix(INTERFACE) {
            Some(rest) => rest,
            None => return false,
        },
    };

    rest.chars()
        .next()
        .is_none_or(|next| !(next.is_alphanumeric() || next == '_' || next == '~'))
}

/// An activation error that says the classrun interface itself is unknown: the system does not
/// have it. Any other error that names the interface, such as a method of it without its
/// implementation or one that "does not exist" in the class, is a failure of the class and not
/// a missing classrun; a text that names `IF_OO_ADT_CLASSRUN~<member>` is never this.
fn interface_unknown(text: &str) -> bool {
    let text = text.to_ascii_uppercase();

    text.contains("IF_OO_ADT_CLASSRUN")
        && !text.contains("IF_OO_ADT_CLASSRUN~")
        && ["UNKNOWN", "DOES NOT EXIST", "NOT FOUND", "NOT KNOWN"]
            .iter()
            .any(|marker| text.contains(marker))
}

/// A random pause before retry `retry` (1 to `MAX_SETTLE_RETRIES`) of a disturbed write or
/// activation, so a parallel activation of the same user can finish: 1 to 3 seconds for the first
/// retry, 2 to 4 for the second, 3 to 5 for the third. A failed random source pauses the minimum.
pub fn random_pause_for(retry: u32) {
    let mut bytes = [0u8; 2];
    let extra = match getrandom::fill(&mut bytes) {
        Ok(()) => u16::from_le_bytes(bytes),
        Err(_) => 0,
    };

    std::thread::sleep(Duration::from_millis(pause_millis_for(retry, extra)));
}

/// A random pause of 1 to 3 seconds: the first step of the schedule, kept as the public entry
/// point of the old name.
pub fn random_pause() {
    random_pause_for(1);
}

/// The pause for one random draw at retry `retry`: `1000 * retry` to `1000 * retry + 2000` ms.
fn pause_millis_for(retry: u32, draw: u16) -> u64 {
    PAUSE_MIN_MILLIS * u64::from(retry) + u64::from(draw) % PAUSE_SPAN_MILLIS
}

fn ok(response: &Response) -> bool {
    (200..300).contains(&response.status)
}

/// Whether a text holds `word`, trailing space included, as its own token: `method ` does not
/// match inside `submethod `.
fn standalone(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(at, _)| {
        !text[..at]
            .chars()
            .next_back()
            .is_some_and(|before| before.is_ascii_alphanumeric() || before == '_')
    })
}

/// Whether a lower-cased token is the name of a class: letters, digits, `_`, namespace `/` and the
/// `=` padding of a class pool include such as `CL_X====CP`.
fn is_class_name(token: &str) -> bool {
    !token.is_empty()
        && token
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '/' | '='))
}

fn cut(text: &str) -> String {
    text.chars().take(MESSAGE_LIMIT).collect()
}

/// The outcome mapping of a run (`run_runner::map_run`) on cycles that ended in a given way. It
/// lives here because only this module can build a `RunnerRun` without running a whole cycle.
#[cfg(test)]
mod run_mapping_tests {
    use super::{PostTransport, Remains, RunnerEnd, RunnerRun};
    use crate::backend::Failure;
    use crate::cli::AlvColumns;
    use crate::operation::run_runner::map_run;
    use crate::runner_protocol::{Nonce, RunMode, hex_text};
    use crate::transport::{Response, TransportError};

    const NONCE: &str = "0123456789ABCDEF0123456789ABCDEF";
    const INTERRUPTED: &str = "I: interrupted; the run had finished before the reply was read";

    fn run(end: RunnerEnd) -> RunnerRun {
        RunnerRun {
            name: None,
            post: PostTransport::Http,
            end,
            leftover: None,
            retained: false,
            notes: Vec::new(),
            preflight: None,
            interrupted: false,
            uncertain: false,
            remains: Remains::Class.boxed(),
            conn: "DEV_100".to_owned(),
        }
    }

    fn mapped(run: &RunnerRun) -> crate::operation::run::RunResult {
        map_run(
            run,
            &Nonce::parse(NONCE).unwrap(),
            RunMode::RunSnippet,
            AlvColumns::Visible,
        )
    }

    /// The reply of a snippet run that printed one line and ended with `RAN`.
    fn ran() -> Response {
        let body = [
            "BEGIN:RUN_SNIPPET".to_owned(),
            format!("LINE:{}", hex_text("done")),
            "STATUS:RAN".to_owned(),
            "END:3".to_owned(),
        ];

        Response::text(
            200,
            body.iter()
                .map(|rest| format!("ABAPREACH:{NONCE}:{rest}\n\n"))
                .collect::<String>(),
        )
    }

    #[test]
    fn a_run_that_did_not_start_may_fall_back_only_when_nothing_was_sent_or_left() {
        let lost = || TransportError::PreSendConnectivity("no route to host".to_owned());
        let result = mapped(&run(RunnerEnd::NotStarted(lost())));

        assert!(result.fallback_allowed);
        assert_eq!(result.failure, Some(Failure::PreSendConnectivity));
        assert_eq!(result.detail.as_deref(), Some(&*lost().to_string()));
        assert_eq!(result.outcome.exit, 1);
        assert_eq!(
            result.outcome.stderr,
            "ERROR: pre-send connectivity failure: no route to host"
        );

        // A refused logon is no reason to try the other backend.
        let refused = mapped(&run(RunnerEnd::NotStarted(TransportError::Authorization(
            "HTTP 401".to_owned(),
        ))));

        assert!(!refused.fallback_allowed);
        assert_eq!(refused.failure, Some(Failure::Authorization));
        assert_eq!(
            refused.detail.as_deref(),
            Some("authorization failed: HTTP 401")
        );

        // A class that stays, or a signal, ends the fallback.
        let mut left = run(RunnerEnd::NotStarted(lost()));

        left.leftover = Some("YCL_X".to_owned());

        assert!(!mapped(&left).fallback_allowed);

        let mut signalled = run(RunnerEnd::NotStarted(lost()));

        signalled.interrupted = true;

        let result = mapped(&signalled);

        assert!(!result.fallback_allowed);
        assert_eq!(result.outcome.exit, 130);
    }

    #[test]
    fn a_signal_after_a_finished_run_says_so_and_after_a_failed_one_it_does_not() {
        let mut finished = run(RunnerEnd::Posted(ran()));

        finished.interrupted = true;

        let result = mapped(&finished);

        assert_eq!(result.outcome.exit, 130);
        assert!(result.outcome.stderr.contains(INTERRUPTED));
        assert_eq!(result.outcome.stdout, "done");

        let mut failed = run(RunnerEnd::Posted(Response::empty(503)));

        failed.interrupted = true;

        let result = mapped(&failed);

        assert_eq!(result.outcome.exit, 1);
        assert!(!result.outcome.stderr.contains(INTERRUPTED));

        // Without a signal there is nothing to say either way.
        let result = mapped(&run(RunnerEnd::Posted(ran())));

        assert_eq!(result.outcome.exit, 0);
        assert!(!result.outcome.stderr.contains(INTERRUPTED));
    }
}

#[cfg(test)]
mod pause_and_interface_tests {
    use super::{MAX_SETTLE_RETRIES, interface_unknown, pause_millis_for};

    #[test]
    fn the_pause_grows_with_each_retry_and_stays_in_range() {
        assert_eq!(pause_millis_for(1, 0), 1000);
        assert_eq!(pause_millis_for(3, 2000), 5000);
        assert_eq!(
            pause_millis_for(2, 2001),
            2000,
            "the span wraps, never exceeds"
        );

        for draw in 0..=u16::MAX {
            for retry in 1..=MAX_SETTLE_RETRIES {
                let millis = pause_millis_for(retry, draw);
                let low = 1000 * u64::from(retry);

                assert!(
                    (low..=low + 2000).contains(&millis),
                    "retry {retry}, draw {draw} -> {millis}"
                );
            }
        }
    }

    #[test]
    fn every_marker_of_an_unknown_interface_is_matched() {
        for text in [
            "Interface IF_OO_ADT_CLASSRUN is unknown",
            "Interface IF_OO_ADT_CLASSRUN does not exist",
            "Interface IF_OO_ADT_CLASSRUN not found",
            "Interface IF_OO_ADT_CLASSRUN is not known",
            "interface if_oo_adt_classrun is unknown",
        ] {
            assert!(interface_unknown(text), "{text}");
        }
    }

    #[test]
    fn a_text_without_the_interface_or_without_a_marker_is_not_an_unknown_interface() {
        for text in [
            "Class YCL_X is unknown",
            "Interface IF_OO_ADT_CLASSRUN is fine",
            "Implementation missing for method IF_OO_ADT_CLASSRUN~MAIN",
        ] {
            assert!(!interface_unknown(text), "{text}");
        }
    }

    #[test]
    fn a_text_that_names_a_method_of_the_interface_is_never_an_unknown_interface() {
        for text in [
            "IF_OO_ADT_CLASSRUN~MAIN does not exist",
            "Method IF_OO_ADT_CLASSRUN~MAIN not found",
            "IF_OO_ADT_CLASSRUN~MAIN is unknown",
            "Component IF_OO_ADT_CLASSRUN~OUT is not known",
        ] {
            assert!(!interface_unknown(text), "{text}");
        }
    }
}
