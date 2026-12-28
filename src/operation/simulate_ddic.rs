//! `deploy --simulate` and `create --simulate` of a `DTEL`, `DOMA`, `TABL`, or `TTYP` through the
//! temporary runner class (M6 Task 19).
//!
//! One run of the runner cycle (`runner.rs`) in mode `SIMULATE` or `CREATE_SIM`. The class parses
//! the XML, checks the inactive version, the package, the request, and the change options, and
//! decides the conversion verdict (`DD_DECIDE`, also for the transparent tables that a data
//! element, a domain, or a structure reaches); it writes no definition. A deploy run answers with
//! the live XML rows and their hash, so this module prints the diff and the live hash and compares
//! `--base` itself (a different base is a STOP after the one run, as in M1). The run for `deploy`
//! is the first run of the two-run deploy of Task 20 and is shared with it.
//!
//! The status is decided here, not by the class. A `SIMULATED_OK` is printed only when the report
//! holds no contradiction (a transparent table without a verdict, a verdict that is not allowed)
//! AND a NEW session finds the object as before the run: still there for a deploy, still absent
//! for a create. A verdict that cannot be computed (row count unavailable) is a `REJECTED` of the
//! run and is never replaced by a claim. A run whose reply is lost, cut, or broken writes nothing
//! that needs settling and is never resent.
//!
//! Differences from the Python tool, on purpose: the simulate creates and deletes a temporary
//! class in `$TMP` and prints the `RUNNER:` line first, the status is the bare token of the M1
//! deploy, a different `--base` is exit 2, `WHERE-USED` says `(transparent)`, and the guards are
//! the lines the class reports.

use crate::app::{Exit, Factories, Opened, stop};
use crate::backend::{BackendKind, Failure, Selection};
use crate::cli::Owner;
use crate::config::Connection;
use crate::domain::Origin;
use crate::hash::{BASE_FORM, local_source_lines, normalize, source_hash};
use crate::object::DEFAULT_PACKAGE;
use crate::operation::deploy::{CancelFlag, INTERRUPT_EXIT_CODE, WriteScope};
use crate::operation::payload::{Kind, Mode, Request, encode};
use crate::operation::read_ddic::template_of;
use crate::operation::runner::{
    ClassScope, CycleExtras, CycleInput, PostRoute, RunnerEnd, RunnerRun, ScopeClose, run_cycle,
    run_cycle_in,
};
use crate::operation::runner_evidence::{Expect, Proof, judge, read_evidence};
use crate::operation::runner_reconcile::{Cause, uncertainty};
use crate::operation::runner_route::{Routed, random_nonce, route};
use crate::operation::runner_template::{OutType, TypeTemplate, generate_for};
use crate::runner_protocol::{Level, Nonce, Parsed, Report, RunMode, RunStatus, parse_post_reply};
use similar::TextDiff;

/// A valid nonce for the checks that run before any connection.
pub(crate) const CHECK_NONCE: &str = "00000000000000000000000000000000";
/// The row of a transparent table in the XML file; the class decides a verdict for such a table.
const TRANSPARENT_ROW: &str = "<TABCLASS>TRANSP</TABCLASS>";
/// The stop of an MCP deploy whose live definition holds a configured secret. The MCP adapter
/// recognises this exact line and answers with its own fixed refusal.
pub(crate) const SECRET_STOP: &str = "STOP: payload contains a configured secret";

/// Which simulate runs and the values only it takes.
#[derive(Clone, Copy, Debug)]
pub enum Simulation<'a> {
    /// `deploy --simulate`: `--base` is compared with the live hash after the run. `origin` says
    /// how the stop of a moved base is worded.
    Deploy {
        base: Option<&'a str>,
        origin: Origin,
    },
    /// `create --simulate`: the package and the description that must agree with the XML.
    Create {
        package: Option<&'a str>,
        text: Option<&'a str>,
    },
}

impl Simulation<'_> {
    fn mode(self) -> Mode {
        match self {
            Self::Deploy { .. } => Mode::Simulate,
            Self::Create { .. } => Mode::CreateSim,
        }
    }

    fn run_mode(self) -> RunMode {
        match self {
            Self::Deploy { .. } => RunMode::Simulate,
            Self::Create { .. } => RunMode::CreateSim,
        }
    }

    fn verb(self) -> &'static str {
        match self {
            Self::Deploy { .. } => "deploy",
            Self::Create { .. } => "create",
        }
    }
}

/// `deploy --simulate <TYPE> <NAME> <FILE>` or `create --simulate <TYPE> <NAME> <FILE>` of a DDIC
/// type. The name and option rules are checked by `runner_cli` before this runs.
pub struct DdicSimulate<'a> {
    pub kind: Kind,
    pub name: &'a str,
    /// The text of the XML file.
    pub xml: &'a str,
    pub tr: Option<&'a str>,
    pub simulation: Simulation<'a>,
    /// `TEXT` only: the owner of the text pool, when more than one object bears the name.
    pub owner: Option<Owner>,
}

pub fn simulate(
    connection: &Connection,
    explicit: Option<BackendKind>,
    request: &DdicSimulate<'_>,
    factories: &mut dyn Factories,
) -> Exit {
    let name = request.name.to_ascii_uppercase();
    let Some(template) = template_of(request.kind) else {
        return stop(format!("{} is not a DDIC type", request.kind.token()));
    };

    // The payload refuses a value, and a base that is no hash, before any connection is opened.
    if let Err(message) = check(request, &name) {
        return stop(message);
    }

    let operation = format!("{} {}", request.simulation.verb(), request.kind.token());

    let routed = connection.with_http_language();

    route(
        &operation,
        &routed,
        explicit,
        factories,
        |selection, open, cancel| {
            run_attempt(
                &Attempt {
                    connection,
                    selection,
                    open,
                    cancel,
                    request,
                    name: &name,
                    operation: &operation,
                    template,
                },
                &mut random_nonce,
            )
            .routed()
        },
    )
}

/// Whether the payload of the first run is accepted: the values are checked before any connection.
pub(crate) fn check(request: &DdicSimulate<'_>, name: &str) -> Result<(), String> {
    payload(request, name, CHECK_NONCE, true).map(drop)
}

/// The payload of one run. The base is validated by the check but never sent: the live hash comes
/// back and is compared here.
fn payload(
    request: &DdicSimulate<'_>,
    name: &str,
    nonce: &str,
    validate_base: bool,
) -> Result<Vec<String>, String> {
    let mut run = Request::new(request.simulation.mode(), request.kind, name, nonce);

    run.xml = Some(request.xml);
    run.tr = request.tr;
    run.owner = request.owner;

    match request.simulation {
        Simulation::Deploy { base, .. } => run.base = base.filter(|_| validate_base),
        Simulation::Create { package, text } => {
            run.package = package;
            run.text = text;
        }
    }

    encode(&run)
}

// --- one attempt -------------------------------------------------------------------------------

/// Everything one attempt on one backend needs.
pub(crate) struct Attempt<'a> {
    pub(crate) connection: &'a Connection,
    pub(crate) selection: &'a Selection,
    pub(crate) open: &'a dyn Fn() -> Opened,
    pub(crate) cancel: &'a CancelFlag,
    pub(crate) request: &'a DdicSimulate<'a>,
    /// The object name, upper case.
    pub(crate) name: &'a str,
    /// `<verb> <TYPE>`, for the STOP texts.
    pub(crate) operation: &'a str,
    pub(crate) template: &'static TypeTemplate,
}

/// One attempt, and whether the router may try the other backend.
pub(crate) struct Done {
    pub(crate) code: i32,
    pub(crate) stdout: Vec<String>,
    pub(crate) stderr: Vec<String>,
    /// Set when nothing was sent and the failure allows the other backend.
    pub(crate) fallback: Option<(Failure, String)>,
}

impl Done {
    pub(crate) fn routed(self) -> Routed {
        Routed {
            code: self.code,
            stdout: self.stdout.join("\n"),
            stderr: self.stderr,
            fallback: self.fallback,
        }
    }
}

fn run_attempt(attempt: &Attempt<'_>, nonce: &mut dyn FnMut() -> String) -> Done {
    match first_run(attempt, nonce, None) {
        Step::Done(done) => done,
        Step::Verified(verified) => simulated(attempt, verified),
    }
}

/// One run of the class cycle with the payload `lines`: a new class, the POST, the cleanup. The
/// read run of a reconciliation and the create share it.
pub(crate) fn run_lines(
    attempt: &Attempt<'_>,
    operation: &str,
    lines: &[String],
    cancel: &CancelFlag,
) -> RunnerRun {
    run_lines_in(attempt, operation, lines, cancel, None)
}

/// [`run_lines`] inside the class scope of a deploy: the first run of the scope creates the class
/// and a later run rewrites it, and [`close_scope`] removes it.
pub(crate) fn run_lines_in(
    attempt: &Attempt<'_>,
    operation: &str,
    lines: &[String],
    cancel: &CancelFlag,
    scope: Option<&mut ClassScope>,
) -> RunnerRun {
    let build = |runner: &str, out: OutType| generate_for(attempt.template, runner, lines, out);
    let input = cycle_input(attempt, operation, &build);
    let open = attempt.open;
    let mut opener = || open();

    match scope {
        Some(scope) => run_cycle_in(
            scope,
            &input,
            &mut opener,
            PostRoute::Cycle,
            cancel,
            &CycleExtras::default(),
        ),
        None => run_cycle(&input, &mut opener, PostRoute::Cycle, cancel),
    }
}

/// Removes the class of the scope, then prints every `RUNNER_LEFTOVER` report through the announcer
/// in the order the classes were left, while the caller's write guard defers a signal. The notes
/// follow in the outcome; a class that stays makes the exit 1 unless a signal made it 130.
pub(crate) fn close_scope(attempt: &Attempt<'_>, scope: &mut ClassScope, done: &mut Done) {
    // The close never builds a source, so this build is never called.
    let unused = |_: &str, _: OutType| Ok(String::new());
    let input = cycle_input(attempt, attempt.operation, &unused);
    let open = attempt.open;
    let mut opener = || open();
    let ScopeClose { notes, leftover } = scope.close(&input, &mut opener, attempt.cancel);

    let (mut reports, others): (Vec<String>, Vec<String>) = std::mem::take(&mut done.stderr)
        .into_iter()
        .chain(notes)
        .chain(leftover)
        .partition(|line| line.starts_with("RUNNER_LEFTOVER: "));

    scope.publish(&mut reports);

    // A scope without an announcer prints nothing and leaves the reports for the outcome.
    done.stderr = others;
    done.stderr.extend(reports);

    if scope.left_a_class() && done.code != INTERRUPT_EXIT_CODE {
        done.code = 1;
    }
}

/// Ends the write guard of an attempt, then tells whether a signal arrived: one that came while the
/// guard was held is deferred and has set the flag; one that comes after leaves the process at once.
pub(crate) fn guard_ended(cancel: &CancelFlag, write: WriteScope<'_>) -> bool {
    drop(write);

    cancel.is_set()
}

fn cycle_input<'a>(
    attempt: &'a Attempt<'_>,
    operation: &'a str,
    build: &'a dyn Fn(&str, OutType) -> Result<String, String>,
) -> CycleInput<'a> {
    let connection = attempt.connection;

    CycleInput {
        operation,
        sid: &connection.system_id,
        client: &connection.client,
        conn: &connection.id,
        prefix: &connection.runner_prefix,
        user: &connection.user,
        language: &connection.lang,
        backend: attempt.selection.backend,
        rfc_available: connection.rfc.is_some(),
        build,
    }
}

/// How the first run ended for a caller that goes on with a write.
pub(crate) enum Step {
    /// The command is over: a rejection, a stop, a status, or a failure.
    Done(Done),
    /// A deploy run that passed every check; a simulate ends here with `SIMULATED_OK`, a deploy
    /// goes on with a second run.
    Verified(Verified),
}

/// A deploy run that passed the checks, with everything the caller needs to go on.
pub(crate) struct Verified {
    pub(crate) run: RunnerRun,
    /// The lines printed so far: the diff, the live hash, the verdict, and the guards.
    pub(crate) print: Print,
    /// The live hash, which becomes the base of the write.
    pub(crate) base: Option<String>,
}

/// The first run of a simulate or a deploy: the class cycle in mode `SIMULATE` or `CREATE_SIM`,
/// then the report, the `--base` comparison, and the diff. A deploy that returns `Verified` has
/// shown the diff and the live hash and has written nothing.
pub(crate) fn first_run(
    attempt: &Attempt<'_>,
    nonce: &mut dyn FnMut() -> String,
    mut scope: Option<&mut ClassScope>,
) -> Step {
    let text = nonce();
    let nonce = match Nonce::parse(&text) {
        Ok(nonce) => nonce,
        Err(message) => return Step::Done(refusal(&message)),
    };
    let lines = match payload(attempt.request, attempt.name, &text, false) {
        Ok(lines) => lines,
        Err(message) => return Step::Done(refusal(&message)),
    };
    let mode = attempt.request.simulation.run_mode();
    let mut run = run_lines_in(
        attempt,
        attempt.operation,
        &lines,
        attempt.cancel,
        scope.as_deref_mut(),
    );

    // A reply that cannot be believed may come from a run that is still going: its class is kept.
    if let Some(scope) = scope {
        run.uncertain = uncertainty(&run.end, &nonce, mode).is_some();
        scope.retire_if_uncertain(&mut run);
    }

    let mut print = Print::start(attempt.selection, &run);

    match stage(&run, &nonce, mode) {
        Stage::Report(report) => match report_done(attempt, &run, &report, print) {
            Flow::Done(done) => Step::Done(done),
            Flow::Verified { print, base } => Step::Verified(Verified { run, print, base }),
        },
        Stage::Uncertain(cause) => {
            // A first run writes nothing in SAP, so there is nothing to settle.
            print.stderr.push(format!(
                "ERROR: {} {}: the simulate status is uncertain ({cause}); nothing was written; \
                 run the command again",
                attempt.operation, attempt.name
            ));

            Step::Done(print.finish(&run, 1))
        }
        other => Step::Done(print.ended(&run, other, attempt.request.simulation)),
    }
}

/// The end of a simulate: the new session must find the object as before, then `SIMULATED_OK`.
fn simulated(attempt: &Attempt<'_>, verified: Verified) -> Done {
    let Verified { run, mut print, .. } = verified;
    let expect = Expect::Present {
        package: None,
        report: None,
    };

    match confirm(attempt, &run, &expect, &mut print) {
        Some(why) => partial_deploy(&run, "SIMULATED_OK", &why, print),
        None => {
            print.stdout.push("SIMULATED_OK".to_owned());

            print.finish(&run, 0)
        }
    }
}

pub(crate) fn refusal(message: &str) -> Done {
    Done {
        code: 2,
        stdout: Vec::new(),
        stderr: vec![format!("STOP: {message}")],
        fallback: None,
    }
}

/// How the cycle of the run ended, seen from the simulate.
pub(crate) enum Stage {
    /// A whole, well formed run.
    Report(Box<Report>),
    /// The reply is lost, cut, or broken; the text says why.
    Uncertain(String),
    /// A stage before the POST failed or the POST was refused: nothing ran.
    Rejected(String),
    /// Nothing was sent: another backend may still take the simulate.
    NotStarted(String, Failure),
    Stop(String),
    Interrupted,
}

pub(crate) fn stage(run: &RunnerRun, nonce: &Nonce, mode: RunMode) -> Stage {
    if let Some(cause) = uncertainty(&run.end, nonce, mode) {
        let (Cause::LostReply(text) | Cause::Broken(text)) = cause;

        return Stage::Uncertain(text);
    }

    match &run.end {
        RunnerEnd::Posted(response) => {
            let body = String::from_utf8_lossy(&response.body);

            match parse_post_reply(nonce, mode, response.status, &body) {
                Parsed::Complete(report) => Stage::Report(Box::new(report)),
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
pub(crate) struct Print {
    pub(crate) stdout: Vec<String>,
    pub(crate) stderr: Vec<String>,
}

impl Print {
    /// The backend and why it was chosen, then the runner line and the repository preflight.
    pub(crate) fn start(selection: &Selection, run: &RunnerRun) -> Self {
        let mut stdout = vec![
            format!("backend: {}", selection.backend.token()),
            format!("reason: {}", selection.reason),
        ];

        stdout.extend(run.runner_line());
        stdout.extend(run.preflight.clone());

        Self {
            stdout,
            stderr: Vec::new(),
        }
    }

    /// The exit follows the run: a signal wins, then a class that stays, then `posted_exit`. The
    /// notes of the run come first on the stderr and the cleanup commands last.
    pub(crate) fn finish(self, run: &RunnerRun, posted_exit: i32) -> Done {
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

    /// An end that is no report: the stage of the cycle that stopped the simulate.
    pub(crate) fn ended(
        mut self,
        run: &RunnerRun,
        stage: Stage,
        simulation: Simulation<'_>,
    ) -> Done {
        match stage {
            Stage::Stop(text) => self.stderr.push(format!("STOP: {text}")),
            Stage::Interrupted => self
                .stderr
                .push("CANCELED: interrupted before the classrun POST; nothing ran".to_owned()),
            Stage::Rejected(text) => {
                self.rejected(simulation, &text);

                return self.finish(run, 1);
            }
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
                unreachable!("a report and an uncertain status are handled by the simulate")
            }
        }

        self.finish(run, 1)
    }

    /// The status line of a rejection: `REJECTED: <reason>` for a deploy, `CREATE: REJECTED` and
    /// the reason for a create.
    fn rejected(&mut self, simulation: Simulation<'_>, reason: &str) {
        match simulation {
            Simulation::Deploy { .. } => self.stdout.push(format!("REJECTED: {reason}")),
            Simulation::Create { .. } => {
                self.stdout.push("CREATE: REJECTED".to_owned());
                self.stdout.push(reason.to_owned());
            }
        }
    }
}

// --- the report --------------------------------------------------------------------------------

pub(crate) fn texts(report: &Report, level: Level) -> Vec<String> {
    report
        .messages
        .iter()
        .filter(|message| message.level == level)
        .map(|message| message.text.clone())
        .collect()
}

/// Warnings go to the stderr; information is printed in place by the status that owns it.
pub(crate) fn warnings(report: &Report, print: &mut Print) {
    print.stderr.extend(
        texts(report, Level::Warning)
            .into_iter()
            .map(|text| format!("W: {text}")),
    );
    print.stderr.extend(report.warnings.clone());
}

/// The reason of a rejection: the errors of the run, or `fallback` when it gave none.
pub(crate) fn reason(report: &Report, fallback: &str) -> String {
    let errors = texts(report, Level::Error);

    if errors.is_empty() {
        fallback.to_owned()
    } else {
        errors.join("; ")
    }
}

/// The guards the class applied, as reported.
fn guard_lines(report: &Report) -> impl Iterator<Item = String> + '_ {
    report
        .facts
        .iter()
        .filter(|fact| fact.key == "GUARD")
        .map(|fact| format!("GUARD {}", fact.value))
}

/// What the report of the first run leads to.
enum Flow {
    Done(Done),
    /// A deploy that passed: the lines so far and the live hash.
    Verified {
        print: Print,
        base: Option<String>,
    },
}

fn report_done(attempt: &Attempt<'_>, run: &RunnerRun, report: &Report, mut print: Print) -> Flow {
    warnings(report, &mut print);

    match attempt.request.simulation {
        Simulation::Deploy { base, origin } => {
            deploy_report(attempt, run, report, (base, origin), print)
        }
        Simulation::Create { package, .. } => {
            Flow::Done(create_report(attempt, run, report, package, print))
        }
    }
}

/// What a new session must find after a simulate: the object as before for a deploy, nothing for
/// a create. A class that stays would make the evidence disagree for a reason that is not the
/// simulate, so it is not read then.
fn confirm(
    attempt: &Attempt<'_>,
    run: &RunnerRun,
    expect: &Expect<'_>,
    print: &mut Print,
) -> Option<String> {
    // A text pool has no definition table that a new session could read.
    let (None, Some(runner), false) =
        (&run.leftover, &run.name, attempt.request.kind == Kind::Text)
    else {
        return None;
    };
    let open = attempt.open;
    let mut evidence = read_evidence(&mut || open(), attempt.request.kind, attempt.name, runner);

    // A class that its scope keeps is removed when the command ends, so it is no evidence.
    if run.retained {
        evidence.runner = Ok(None);
    }

    print.stderr.extend(evidence.notes.clone());

    match judge(expect, attempt.request.kind, &evidence) {
        Proof::Matches => None,
        Proof::Unreadable(why) => {
            print.stderr.push(format!(
                "W: the new session could not confirm the simulate ({why})"
            ));

            None
        }
        Proof::Mismatch(why) => Some(why),
    }
}

// --- deploy ------------------------------------------------------------------------------------

/// The definition rows a report carries after the client rule, and their hash.
pub(crate) struct Live {
    pub(crate) rows: Vec<String>,
    pub(crate) hash: String,
}

/// The `HASH` fact of a run, when it reported one.
fn reported_hash(report: &Report) -> Option<&str> {
    report
        .facts
        .iter()
        .find(|fact| fact.key == "HASH")
        .map(|fact| fact.value.as_str())
}

/// The rows of a report after the client rule and their hash. A report with no rows has none; a
/// row with a control character is an error.
pub(crate) fn rows_of(report: &Report) -> Result<Option<Live>, String> {
    let lines: Vec<String> = report
        .lines
        .iter()
        .map(|line| line.as_str().to_owned())
        .collect();

    if lines.is_empty() {
        return Ok(None);
    }

    if let Some(index) = lines
        .iter()
        .position(|line| line.chars().any(|c| c.is_control() && c != '\t'))
    {
        return Err(format!(
            "XML row {} of the live definition has a control character",
            index + 1
        ));
    }

    let rows = normalize(lines);
    let hash = source_hash(&rows);

    Ok(Some(Live { rows, hash }))
}

/// The rows and the hash of the live definition. A run that rejected before it read the definition
/// has neither. The rows are data from a remote system: they must be deployable XML, and their
/// hash must be the hash the run reported.
fn live_of(report: &Report) -> Result<Option<Live>, String> {
    let reported = reported_hash(report);

    let Some(live) = rows_of(report)? else {
        // A row wider than the protocol allows ends the run after the hash; no rows come back.
        return match (reported, report.status) {
            (None, _) | (Some(_), RunStatus::Rejected) => Ok(None),
            (Some(_), _) => Err("the runner returned a hash without XML rows".to_owned()),
        };
    };

    if !reported.is_some_and(|value| value.eq_ignore_ascii_case(&live.hash)) {
        return Err(
            "the client hash differs from the runner hash (normalization rules out of sync)"
                .to_owned(),
        );
    }

    Ok(Some(live))
}

/// A `TEXT` run that did not reject has read the live pool, an empty one included, and reports
/// its hash: no hash is a broken run, never a way past `--base`.
fn text_live(
    kind: Kind,
    report: &Report,
    live: Result<Option<Live>, String>,
) -> Result<Option<Live>, String> {
    // The fact comes before the rows: a run with rows and no hash would fail the row hash compare
    // first, which is the wrong reason.
    if kind == Kind::Text && report.status != RunStatus::Rejected && reported_hash(report).is_none()
    {
        return Err("the runner returned no live hash for the text pool".to_owned());
    }

    live
}

pub(crate) fn join(lines: &[String]) -> String {
    let mut text = lines.join("\n");

    if !text.is_empty() {
        text.push('\n');
    }

    text
}

fn deploy_report(
    attempt: &Attempt<'_>,
    run: &RunnerRun,
    report: &Report,
    (base, origin): (Option<&str>, Origin),
    mut print: Print,
) -> Flow {
    let live = match text_live(attempt.request.kind, report, live_of(report)) {
        Ok(live) => live,
        Err(message) => {
            print.stderr.push(format!(
                "ERROR: {} {}: {message}; nothing was written",
                attempt.operation, attempt.name
            ));

            return Flow::Done(print.finish(run, 1));
        }
    };

    // An MCP deploy of a definition that holds a secret of the connection ends before the base
    // compare, the diff, `no changes` or the hash: each would tell something about text the client
    // may not read.
    if origin == Origin::Mcp
        && live
            .as_ref()
            .is_some_and(|live| attempt.connection.holds_secret(&join(&live.rows)))
    {
        print.stderr.push(SECRET_STOP.to_owned());

        return Flow::Done(print.finish(run, 2));
    }

    // M1: a base that is not the live hash ends the command before anything else is shown.
    if let (Some(base), Some(live)) = (base, &live)
        && !base.eq_ignore_ascii_case(&live.hash)
    {
        // An MCP client sent no `--base` flag and may not read the definition: no flag, no hash.
        print.stderr.push(match origin {
            Origin::Cli => format!(
                "STOP: live changed: live hash {} != --base {base} ({BASE_FORM})",
                live.hash
            ),
            Origin::Mcp => "STOP: live changed since your read: base does not match".to_owned(),
        });

        return Flow::Done(print.finish(run, 2));
    }

    let expect = Expect::Present {
        package: None,
        report: None,
    };

    if report.status == RunStatus::NoChanges {
        return Flow::Done(match confirm(attempt, run, &expect, &mut print) {
            Some(why) => partial_deploy(run, report.status.token(), &why, print),
            None => {
                // A text pool shows its live hash on every outcome that read it.
                if let (Kind::Text, Some(live)) = (attempt.request.kind, &live) {
                    print.stdout.push(format!("live hash {}", live.hash));
                }

                print.stdout.push("no changes".to_owned());

                print.finish(run, 0)
            }
        });
    }

    let file = normalize(local_source_lines(attempt.request.xml));

    if let Some(live) = &live {
        let diff = unified(&live.rows, &file);

        if !diff.is_empty() {
            print.stdout.push(diff);
        }

        print.stdout.push(format!("live hash {}", live.hash));
    } else if attempt.request.kind == Kind::Text
        && let Some(hash) = reported_hash(report)
    {
        // A wide row ends the run after the hash with no rows back: the pool was read, so a text
        // pool shows its hash too.
        print.stdout.push(format!("live hash {hash}"));
    }

    print.stdout.extend(texts(report, Level::Info));

    let rejection = match report.status {
        RunStatus::SimulatedOk => contradiction(attempt, &file, report),
        _ => Some(reason(report, "the runner rejected the request")),
    };

    if let Some(reason) = rejection {
        print.stdout.push(format!("REJECTED: {reason}"));

        return Flow::Done(print.finish(run, 1));
    }

    print.stdout.extend(guard_lines(report));

    Flow::Verified {
        print,
        base: live.map(|live| live.hash),
    }
}

/// The unified diff of two row sets, with the headers the output names.
pub(crate) fn unified_between(
    old: &[String],
    new: &[String],
    old_name: &str,
    new_name: &str,
) -> String {
    let diff = TextDiff::from_lines(join(old), join(new))
        .unified_diff()
        .context_radius(3)
        .header(old_name, new_name)
        .to_string();

    match diff.strip_suffix('\n') {
        Some(stripped) => stripped.to_owned(),
        None => diff,
    }
}

/// The unified diff of the live rows against the rows of the file, without its last line feed. Only
/// that line feed goes: a trailing tab of the last row belongs to the row.
fn unified(live: &[String], file: &[String]) -> String {
    unified_between(live, file, "live", "file")
}

fn partial_deploy(run: &RunnerRun, reported: &str, why: &str, mut print: Print) -> Done {
    print.stdout.push(format!(
        "PARTIAL: the run reported {reported} but a new session disagrees ({why}); check with \
         read before retrying"
    ));

    print.finish(run, 1)
}

/// A `SIMULATED_OK` that the facts of the report contradict is a rejection: the verdict is never
/// claimed. A transparent table needs a `CONVERSION` line of its own, and no `CONVERSION` line may
/// say that the change is not allowed.
fn contradiction(attempt: &Attempt<'_>, file: &[String], report: &Report) -> Option<String> {
    let conversions: Vec<String> = texts(report, Level::Info)
        .into_iter()
        .filter(|text| text.starts_with("CONVERSION "))
        .collect();

    if let Some(line) = conversions.iter().find(|line| !conversion_allowed(line)) {
        let table = line.split(':').next().unwrap_or(line);

        return Some(format!(
            "the run reported SIMULATED_OK next to a conversion that is not allowed ({table}); \
             the change is rejected"
        ));
    }

    let transparent =
        attempt.request.kind == Kind::Tabl && file.iter().any(|row| row.trim() == TRANSPARENT_ROW);
    let own = format!("CONVERSION {}:", attempt.name);

    (transparent && !conversions.iter().any(|line| line.starts_with(&own))).then(|| {
        format!(
            "the run reported SIMULATED_OK without a conversion verdict for table {}; the \
             change is rejected",
            attempt.name
        )
    })
}

/// Whether a `CONVERSION <name>: ... allowed=<X| > rows=<n>` line allows the change. A line
/// without the field does not.
fn conversion_allowed(line: &str) -> bool {
    line.split_once("allowed=")
        .and_then(|(_, rest)| rest.split(" rows=").next())
        .is_some_and(|flag| flag.trim() == "X")
}

// --- create ------------------------------------------------------------------------------------

fn create_report(
    attempt: &Attempt<'_>,
    run: &RunnerRun,
    report: &Report,
    package: Option<&str>,
    mut print: Print,
) -> Done {
    print.stdout.extend(texts(report, Level::Info));

    if report.status != RunStatus::SimulatedOk {
        print.rejected(
            attempt.request.simulation,
            &reason(report, "the create was rejected"),
        );

        return print.finish(run, 1);
    }

    if let Some(why) = confirm(attempt, run, &Expect::Absent, &mut print) {
        print.stdout.push("CREATE: PARTIAL".to_owned());
        print.stdout.push(format!(
            "the run reported SIMULATED_OK but a new session disagrees ({why}); check with \
             read before retrying"
        ));

        return print.finish(run, 1);
    }

    let package = report
        .facts
        .iter()
        .find(|fact| fact.key == "PACKAGE")
        .map_or_else(
            || package.map_or_else(|| DEFAULT_PACKAGE.to_owned(), str::to_ascii_uppercase),
            |fact| fact.value.clone(),
        );
    let kind = attempt.request.kind.token();

    // A text pool is created from nothing: the rows it would write are the whole file.
    if attempt.request.kind == Kind::Text {
        let file = normalize(local_source_lines(attempt.request.xml));

        print.stdout.push(unified(&[], &file));
    }

    print.stdout.push(match attempt.request.tr {
        Some(request) => format!(
            "WILL CREATE {kind} {} in package {package} (request {})",
            attempt.name,
            request.to_ascii_uppercase()
        ),
        None => format!("WILL CREATE {kind} {} in package {package}", attempt.name),
    });
    print.stdout.extend(guard_lines(report));
    print.stdout.push("CREATE_SIM: SIMULATED_OK".to_owned());
    print
        .stdout
        .push("validated; nothing was written".to_owned());

    print.finish(run, 0)
}
