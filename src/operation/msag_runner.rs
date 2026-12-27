//! The outcome and notes of an MSAG runner write run.

use crate::operation::msag_route::{Outcome, outcome};
use crate::operation::runner::RunnerEnd;
use crate::runner_protocol::{Nonce, Parsed, RunMode, parse_post_reply};

/// Reads how the runner cycle ended into what was written and the `W:` notes of the run.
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
                    let mut notes = report.warnings.clone();

                    notes.extend(
                        report
                            .messages
                            .iter()
                            .map(|message| format!("W: {}", message.text)),
                    );

                    (outcome(asked, Some(report.status.token()), &lines), notes)
                }
                Parsed::Uncertain { warnings, .. } => (outcome(asked, None, &[]), warnings),
                Parsed::NotRun(status) => (
                    unfinished(asked, format!("the classrun reply was HTTP {status}")),
                    Vec::new(),
                ),
            }
        }
        RunnerEnd::PostUncertain(_) => (outcome(asked, None, &[]), Vec::new()),
        RunnerEnd::Rejected(text) | RunnerEnd::Stop(text) => {
            (unfinished(asked, text.clone()), Vec::new())
        }
        RunnerEnd::NotStarted(error) => (unfinished(asked, error.to_string()), Vec::new()),
        RunnerEnd::Interrupted => (
            unfinished(asked, "interrupted before the classrun POST".to_owned()),
            Vec::new(),
        ),
    }
}

fn unfinished(asked: &[String], reason: String) -> Outcome {
    Outcome::Unfinished {
        done: Vec::new(),
        not_done: asked.to_vec(),
        reason,
    }
}
