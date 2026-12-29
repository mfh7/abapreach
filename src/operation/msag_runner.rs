//! The call that writes message texts through the runner and the outcome and notes of a run.

use crate::app::Factories;
use crate::backend::BackendKind;
use crate::config::Connection;
use crate::operation::deploy::CancelFlag;
use crate::operation::language::sap_language;
use crate::operation::msag::open_language_session;
use crate::operation::msag_route::{Outcome, outcome};
use crate::operation::msag_wait::wait;
use crate::operation::payload::{MsagMessage, MsagRequest, encode_msag};
use crate::operation::run_runner::expiry;
use crate::operation::runner::{
    ClassScope, CycleExtras, CycleInput, PostRoute, RunnerEnd, ScopeClose, run_cycle_in,
};
use crate::operation::runner_reconcile::{Clock, Stable, settle};
use crate::operation::runner_route::random_nonce;
use crate::operation::runner_template::{MSAG_TEMPLATE, OutType, generate_for};
use crate::runner_protocol::{Level, Nonce, Parsed, Report, RunMode, RunStatus, parse_post_reply};

const OPERATION: &str = "deploy MSAG";

/// The input of one write of message texts through the `MSAG` runner mode.
pub struct MsagWrite<'a> {
    pub connection: &'a Connection,
    pub backend: BackendKind,
    /// The master language of the message class as its two-letter code.
    pub master: &'a str,
    pub factories: &'a mut dyn Factories,
    pub name: &'a str,
    pub package: &'a str,
    pub tr: Option<&'a str>,
    /// The `(number, new text)` rows to write, in order.
    pub messages: &'a [(&'a str, &'a str)],
    /// The start of the run, seconds since the epoch.
    pub now: u64,
    pub cancel: &'a CancelFlag,
    /// Announces the runner class before its create and every leftover report on close.
    pub announce: Option<fn(&str)>,
    /// The wait of an uncertain reply for the message class to settle.
    pub clock: &'a mut dyn Clock,
}

/// What one write returned and the class it left for the caller to close.
pub struct MsagWritten<'a> {
    pub outcome: Outcome,
    /// The notes of the run, after the uncertainty rule, then the notes of `msag_result`.
    pub notes: Vec<String>,
    /// The `RUNNER:` line of the class, after the uncertainty rule.
    pub runner_line: Option<String>,
    /// The runner class was retired and stays in SAP.
    pub retired: bool,
    leftover: Option<String>,
    scope: ClassScope,
    connection: &'a Connection,
    backend: BackendKind,
    master: &'a str,
    factories: &'a mut dyn Factories,
    cancel: &'a CancelFlag,
}

/// Writes the message texts through one runner cycle and returns what was written.
///
/// Input errors are an `Err` before any session opens. Every other end is the outcome and notes of
/// the run. A class the cycle keeps stays until [`MsagWritten::close`] removes it; a retired class
/// stays in SAP and the close sends nothing.
pub fn write(input: MsagWrite<'_>) -> Result<MsagWritten<'_>, String> {
    let MsagWrite {
        connection,
        backend,
        master,
        factories,
        name,
        package,
        tr,
        messages,
        now,
        cancel,
        announce,
        clock,
    } = input;
    let Some(key) = sap_language(master) else {
        return Err(format!(
            "language code {master:?} is not a known SAP language code"
        ));
    };
    let nonce_text = random_nonce();
    let expires = expiry(now, backend, 0);
    let key = key.to_string();
    let asked: Vec<String> = messages
        .iter()
        .map(|(number, _)| (*number).to_owned())
        .collect();
    let payload = {
        let rows: Vec<MsagMessage<'_>> = messages
            .iter()
            .map(|(number, text)| MsagMessage { number, text })
            .collect();

        encode_msag(&MsagRequest {
            nonce: &nonce_text,
            user: &connection.user,
            expires: &expires,
            name,
            language: &key,
            package,
            tr,
            messages: &rows,
        })?
    };
    let nonce = Nonce::parse(&nonce_text).expect("random_nonce is 32 upper-case hex digits");
    let (mut run, mut scope) = {
        let build =
            |runner: &str, out: OutType| generate_for(&MSAG_TEMPLATE, runner, &payload, out);
        let cycle_input = CycleInput {
            operation: OPERATION,
            sid: &connection.system_id,
            client: &connection.client,
            conn: &connection.id,
            prefix: &connection.runner_prefix,
            user: &connection.user,
            language: master,
            backend,
            rfc_available: connection.rfc.is_some(),
            build: &build,
        };
        let mut open = || open_language_session(backend, master, connection, factories);
        let mut scope = match announce {
            Some(announce) => ClassScope::announcing(announce),
            None => ClassScope::default(),
        };
        let run = run_cycle_in(
            &mut scope,
            &cycle_input,
            &mut open,
            PostRoute::Cycle,
            cancel,
            &CycleExtras::default(),
        );

        (run, scope)
    };

    settle(&mut run, &nonce, RunMode::Msag);
    scope.retire_if_uncertain(&mut run);
    let retired = run.uncertain && !run.retained;
    let wait_reason = if run.uncertain {
        let reason = match wait(
            backend,
            master,
            connection,
            &mut *factories,
            name,
            clock,
            cancel,
        ) {
            Stable::Settled(_) => "the runner reply was lost or cut".to_owned(),
            Stable::GaveUp => {
                "the runner reply was lost or cut, and two equal reads of the class were not seen in 120 s"
                    .to_owned()
            }
            Stable::Skipped => {
                "the runner reply was lost or cut, and the wait for the class was interrupted"
                    .to_owned()
            }
        };

        Some(reason)
    } else {
        None
    };
    let runner_line = run.runner_line();
    let leftover = run.leftover_text();
    let (mut outcome, result_notes) = msag_result(&asked, &run.end, &nonce);

    if let Some(reason) = wait_reason
        && let Outcome::Unfinished {
            reason: current, ..
        } = &mut outcome
    {
        *current = reason;
    }

    let mut notes = std::mem::take(&mut run.notes);
    notes.extend(result_notes);

    Ok(MsagWritten {
        outcome,
        notes,
        runner_line,
        retired,
        leftover,
        scope,
        connection,
        backend,
        master,
        factories,
        cancel,
    })
}

/// What one close returned: its notes, every leftover report, and whether a class stayed.
pub struct MsagClosed {
    pub notes: Vec<String>,
    pub leftovers: Vec<String>,
    pub left_a_class: bool,
}

impl MsagWritten<'_> {
    /// Lends the factories to the proofs of the caller before the class is closed.
    pub fn factories(&mut self) -> &mut dyn Factories {
        self.factories
    }

    /// Removes the class the run kept and returns the notes and leftovers of the write and the close.
    pub fn close(self) -> MsagClosed {
        let MsagWritten {
            mut scope,
            connection,
            backend,
            master,
            factories,
            cancel,
            leftover,
            ..
        } = self;
        // The close never builds a source, so this build is never called.
        let unused = |_: &str, _: OutType| Ok(String::new());
        let cycle_input = CycleInput {
            operation: OPERATION,
            sid: &connection.system_id,
            client: &connection.client,
            conn: &connection.id,
            prefix: &connection.runner_prefix,
            user: &connection.user,
            language: master,
            backend,
            rfc_available: connection.rfc.is_some(),
            build: &unused,
        };
        let mut open = || open_language_session(backend, master, connection, factories);
        let ScopeClose {
            notes,
            leftover: close_leftover,
        } = scope.close(&cycle_input, &mut open, cancel);
        let mut leftovers = Vec::new();

        leftovers.extend(leftover);
        leftovers.extend(close_leftover);
        scope.publish(&mut leftovers);

        MsagClosed {
            notes,
            leftovers,
            left_a_class: scope.left_a_class(),
        }
    }
}

/// Turns how the runner cycle ended into the outcome and the `W:` notes. A lost reply or a failed
/// POST leaves the run unfinished with every asked number not done, because it may have run; a run
/// that never started or was refused before writing has nothing written, with the line and code of
/// its end.
pub fn msag_result(asked: &[String], end: &RunnerEnd, nonce: &Nonce) -> (Outcome, Vec<String>) {
    match end {
        RunnerEnd::Posted(response) => {
            let body = String::from_utf8_lossy(&response.body);

            match parse_post_reply(nonce, RunMode::Msag, response.status, &body) {
                Parsed::Complete(report) => {
                    let lines: Vec<String> = report
                        .lines
                        .iter()
                        .map(|line| line.as_str().to_owned())
                        .collect();
                    let rejected = rejected_before_write(&report, &lines);
                    let skip = rejected.as_ref().map(|(index, _)| *index);
                    let mut notes = report.warnings.clone();

                    notes.extend(
                        report
                            .messages
                            .iter()
                            .enumerate()
                            .filter(|(index, _)| Some(*index) != skip)
                            .map(|(_, message)| format!("W: {}", message.text)),
                    );

                    match rejected {
                        Some((_, line)) => (Outcome::NothingWritten { line, code: 1 }, notes),
                        None => (outcome(asked, Some(report.status.token()), &lines), notes),
                    }
                }
                Parsed::Uncertain { warnings, .. } => (outcome(asked, None, &[]), warnings),
                Parsed::NotRun(status) => (
                    Outcome::NothingWritten {
                        line: format!("ERROR: the classrun reply was HTTP {status}"),
                        code: 1,
                    },
                    Vec::new(),
                ),
            }
        }
        RunnerEnd::PostUncertain(_) => (outcome(asked, None, &[]), Vec::new()),
        RunnerEnd::Rejected(text) if text.starts_with("runner POST failed") => {
            (unfinished(asked, text.clone()), Vec::new())
        }
        RunnerEnd::Rejected(text) => (
            Outcome::NothingWritten {
                line: format!("ERROR: {text}"),
                code: 1,
            },
            Vec::new(),
        ),
        RunnerEnd::Stop(text) => (
            Outcome::NothingWritten {
                line: format!("STOP: {text}"),
                code: 2,
            },
            Vec::new(),
        ),
        RunnerEnd::NotStarted(error) => (
            Outcome::NothingWritten {
                line: format!("ERROR: {error}"),
                code: 1,
            },
            Vec::new(),
        ),
        RunnerEnd::Interrupted => (
            Outcome::NothingWritten {
                line: "CANCELED: interrupted before the classrun POST; nothing ran".to_owned(),
                code: 130,
            },
            Vec::new(),
        ),
    }
}

fn has_runner_message(lines: &[String]) -> bool {
    lines.iter().any(|line| {
        let Some((number, verdict)) = line.split_once(' ') else {
            return false;
        };

        number.len() == 3
            && number.bytes().all(|byte| byte.is_ascii_digit())
            && matches!(verdict, "done" | "failed")
    })
}

fn rejected_before_write(report: &Report, lines: &[String]) -> Option<(usize, String)> {
    if report.status != RunStatus::Rejected || has_runner_message(lines) {
        return None;
    }

    report
        .messages
        .iter()
        .enumerate()
        .find(|(_, message)| message.level == Level::Error)
        .map(|(index, message)| (index, format!("ERROR: {}", message.text)))
}

fn unfinished(asked: &[String], reason: String) -> Outcome {
    Outcome::Unfinished {
        done: Vec::new(),
        not_done: asked.to_vec(),
        reason,
    }
}
