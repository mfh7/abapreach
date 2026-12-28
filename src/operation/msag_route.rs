//! Outcome, plan split and report lines of an MSAG runner write.

use crate::operation::msag_plan::Plan;
use std::collections::BTreeSet;

const LOST_REPLY: &str = "the runner reply was lost or cut";
const RETIRED_WARNING: &str = "W: the runner may still be running";
const RETRY: &str = "check with read before retrying";

/// What the runner wrote: every asked number done, or the numbers done and not done with a reason.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Outcome {
    Done {
        done: Vec<String>,
    },
    Unfinished {
        done: Vec<String>,
        not_done: Vec<String>,
        reason: String,
    },
    /// The runner stopped before any message was written, with the line and code of the end.
    NothingWritten {
        line: String,
        code: i32,
    },
}

impl Outcome {
    pub fn is_done(&self) -> bool {
        matches!(self, Self::Done { .. })
    }
}

fn sorted_unique(numbers: &[String]) -> Vec<String> {
    let mut list = numbers.to_vec();
    list.sort();
    list.dedup();
    list
}

fn runner_message(line: &str) -> Option<(&str, &str)> {
    let (number, verdict) = line.split_once(' ')?;

    if number.len() != 3
        || !number.bytes().all(|byte| byte.is_ascii_digit())
        || !matches!(verdict, "done" | "failed")
    {
        return None;
    }

    Some((number, verdict))
}

fn unfinished(done: BTreeSet<String>, not_done: Vec<String>, reason: String) -> Outcome {
    Outcome::Unfinished {
        done: done.into_iter().collect(),
        not_done,
        reason,
    }
}

/// Decides whether the runner wrote every asked number. Done needs status `ACTIVE` and one
/// `NNN done` line per asked number; no reply counts no number as done, and a line for a number
/// not asked makes the run unfinished.
pub fn outcome(asked: &[String], status: Option<&str>, lines: &[String]) -> Outcome {
    let asked = sorted_unique(asked);
    let Some(status) = status else {
        return Outcome::Unfinished {
            done: Vec::new(),
            not_done: asked,
            reason: LOST_REPLY.to_owned(),
        };
    };

    let asked_set: BTreeSet<&str> = asked.iter().map(String::as_str).collect();
    let mut done = BTreeSet::new();
    let mut failed = Vec::new();
    let mut unasked = Vec::new();

    for line in lines {
        let Some((number, verdict)) = runner_message(line) else {
            continue;
        };

        if !asked_set.contains(number) {
            unasked.push(number.to_owned());
        } else if verdict == "done" {
            if !failed.iter().any(|failed_number| failed_number == number) {
                done.insert(number.to_owned());
            }
        } else {
            failed.push(number.to_owned());
            done.remove(number);
        }
    }

    let not_done: Vec<String> = asked
        .iter()
        .filter(|number| !done.contains(*number))
        .cloned()
        .collect();

    if let Some(number) = failed.first() {
        return unfinished(done, not_done, format!("{number} failed"));
    }
    if let Some(number) = unasked.first() {
        return unfinished(
            done,
            not_done,
            format!("line for {number}, which was not asked"),
        );
    }
    if status != "ACTIVE" {
        return unfinished(done, not_done, format!("runner status {status}"));
    }
    if !not_done.is_empty() {
        return unfinished(
            done,
            not_done.clone(),
            format!("no line for {}", not_done.join(", ")),
        );
    }

    Outcome::Done { done: asked }
}

/// The plan split into the runner messages `(number, new text)` and the plan left for the PUT.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Split {
    pub runner: Vec<(String, String)>,
    pub put: Plan,
    pub put_needed: bool,
}

/// Takes the changed messages with a runner number out of the plan and reports whether anything
/// remains for the PUT.
pub fn split(plan: &Plan, runner_numbers: &BTreeSet<String>) -> Split {
    let mut runner = Vec::new();
    let mut changed = Vec::new();

    for (number, old, new, flag) in &plan.changed {
        if runner_numbers.contains(number) {
            runner.push((number.clone(), new.clone()));
        } else {
            changed.push((number.clone(), old.clone(), new.clone(), flag.clone()));
        }
    }

    let put = Plan {
        description: plan.description.clone(),
        added: plan.added.clone(),
        changed,
        deleted: plan.deleted.clone(),
    };

    Split {
        runner,
        put_needed: put != Plan::default(),
        put,
    }
}

/// How the class read back after a stopped runner compares with the first read and the file.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClassState {
    /// Equal to the first read, with no other difference.
    Unchanged,
    /// Equal to the file, with no other difference.
    EqualsFile,
    /// Anything else, including a flag, long text or request difference.
    Differs,
}

fn number_list(numbers: &[String]) -> String {
    if numbers.is_empty() {
        return "none".to_owned();
    }

    let mut sorted: Vec<&str> = numbers.iter().map(String::as_str).collect();
    sorted.sort_unstable();
    sorted.dedup();

    sorted.join(", ")
}

/// The `runner done: ...; not done: ...` line, also used when the read back failed.
pub fn runner_line(done: &[String], not_done: &[String]) -> String {
    format!(
        "runner done: {}; not done: {}",
        number_list(done),
        number_list(not_done)
    )
}

/// The `W:` line of a retired class, also used when the read back failed.
pub fn retired_line(retired: bool) -> Option<String> {
    if retired {
        Some(RETIRED_WARNING.to_owned())
    } else {
        None
    }
}

/// The result lines of a stopped runner in the given class state.
pub fn stopped_lines(
    reason: &str,
    done: &[String],
    not_done: &[String],
    retired: bool,
    state: ClassState,
) -> Vec<String> {
    let mut lines = match state {
        ClassState::Unchanged => vec![format!(
            "REJECTED: the message class is unchanged after the runner stopped ({reason}); {RETRY}"
        )],
        ClassState::EqualsFile => vec![
            "ACTIVE (reconciled): the message class equals the file; check with read before retrying"
                .to_owned(),
        ],
        ClassState::Differs => vec![
            format!(
                "PARTIAL: the message class still differs from the file after the runner stopped ({reason}); {RETRY}"
            ),
            runner_line(done, not_done),
        ],
    };

    if let Some(line) = retired_line(retired) {
        lines.push(line);
    }

    lines
}
