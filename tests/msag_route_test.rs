//! The MSAG runner route: its outcome, the plan split and the lines of a stopped runner.

use abapreach::operation::msag_plan::Plan;
use abapreach::operation::msag_route::{
    ClassState, Outcome, outcome, retired_line, runner_line, split, stopped_lines,
};
use std::collections::BTreeSet;

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn numbers(values: &[&str]) -> BTreeSet<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn changed(number: &str, old: &str, new: &str, flag: &str) -> (String, String, String, String) {
    (
        number.to_owned(),
        old.to_owned(),
        new.to_owned(),
        flag.to_owned(),
    )
}

#[test]
fn msag_route_is_done_only_with_a_done_line_for_every_number() {
    let asked = strings(&["001", "002"]);
    let done = outcome(&asked, Some("ACTIVE"), &strings(&["001 done", "002 done"]));
    assert_eq!(
        done,
        Outcome::Done {
            done: strings(&["001", "002"]),
        }
    );
    assert!(done.is_done());

    let cases = [
        (
            Some("ACTIVE"),
            strings(&["001 done", "002 failed"]),
            strings(&["001"]),
            strings(&["002"]),
            "002 failed",
        ),
        (
            Some("ACTIVE"),
            strings(&["001 done", "002 failed", "002 done"]),
            strings(&["001"]),
            strings(&["002"]),
            "002 failed",
        ),
        (
            Some("ACTIVE"),
            strings(&["001 done"]),
            strings(&["001"]),
            strings(&["002"]),
            "no line for 002",
        ),
        (
            Some("PARTIAL"),
            strings(&["001 done", "002 done"]),
            strings(&["001", "002"]),
            Vec::new(),
            "runner status PARTIAL",
        ),
        (
            Some("ACTIVE"),
            strings(&["001 done", "002 done", "009 done"]),
            strings(&["001", "002"]),
            Vec::new(),
            "line for 009, which was not asked",
        ),
        (
            None,
            Vec::new(),
            Vec::new(),
            strings(&["001", "002"]),
            "the runner reply was lost or cut",
        ),
    ];

    for (status, lines, done, not_done, reason) in cases {
        let outcome = outcome(&asked, status, &lines);
        assert!(!outcome.is_done(), "{status:?} {lines:?}");
        assert_eq!(
            outcome,
            Outcome::Unfinished {
                done,
                not_done,
                reason: reason.to_owned(),
            },
            "{status:?} {lines:?}"
        );
    }
}

#[test]
fn msag_route_splits_the_changed_runner_numbers_from_the_put() {
    let plan = Plan {
        description: Some(("Old class".to_owned(), "New class".to_owned())),
        added: vec![("003".to_owned(), "Third".to_owned())],
        changed: vec![
            changed("001", "Old 1", "New 1", "true"),
            changed("002", "Old 2", "New 2", "false"),
            changed("004", "Old 4", "New 4", "true"),
        ],
        deleted: vec![("005".to_owned(), "Old 5".to_owned())],
    };
    let split = split(&plan, &numbers(&["001", "004"]));

    assert_eq!(
        split.runner,
        vec![
            ("001".to_owned(), "New 1".to_owned()),
            ("004".to_owned(), "New 4".to_owned()),
        ]
    );
    assert_eq!(
        split.put,
        Plan {
            description: plan.description.clone(),
            added: plan.added.clone(),
            changed: vec![changed("002", "Old 2", "New 2", "false")],
            deleted: plan.deleted.clone(),
        }
    );
    assert!(split.put_needed);
}

#[test]
fn msag_route_needs_no_put_when_only_runner_messages_change() {
    let plan = Plan {
        description: None,
        added: Vec::new(),
        changed: vec![
            changed("001", "Old 1", "New 1", "false"),
            changed("002", "Old 2", "New 2", "false"),
        ],
        deleted: Vec::new(),
    };
    let runner = numbers(&["001", "002"]);

    let only_runner = split(&plan, &runner);
    assert_eq!(only_runner.put, Plan::default());
    assert!(!only_runner.put_needed);
    assert_eq!(only_runner.runner.len(), 2);

    let mut with_description = plan.clone();
    with_description.description = Some(("Old".to_owned(), "New".to_owned()));
    assert!(split(&with_description, &runner).put_needed);

    let mut with_other_message = plan;
    with_other_message
        .added
        .push(("003".to_owned(), "Third".to_owned()));
    assert!(split(&with_other_message, &runner).put_needed);
}

#[test]
fn msag_route_gives_the_lines_of_a_stopped_runner() {
    let reason = "the runner reply was lost or cut";
    let done = strings(&["001"]);
    let not_done = strings(&["002"]);

    assert_eq!(
        stopped_lines(reason, &done, &not_done, false, ClassState::Unchanged),
        vec![format!(
            "REJECTED: the message class is unchanged after the runner stopped ({reason}); check with read before retrying"
        )]
    );
    assert_eq!(
        stopped_lines(reason, &done, &not_done, false, ClassState::EqualsFile),
        vec![
            "ACTIVE (reconciled): the message class equals the file; check with read before retrying"
                .to_owned()
        ]
    );
    assert_eq!(
        stopped_lines(reason, &done, &not_done, true, ClassState::Differs),
        vec![
            format!(
                "PARTIAL: the message class still differs from the file after the runner stopped ({reason}); check with read before retrying"
            ),
            "runner done: 001; not done: 002".to_owned(),
            "W: the runner may still be running".to_owned(),
        ]
    );
    assert_eq!(
        runner_line(&[], &strings(&["001", "002"])),
        "runner done: none; not done: 001, 002"
    );
    assert_eq!(
        retired_line(true),
        Some("W: the runner may still be running".to_owned())
    );
    assert_eq!(retired_line(false), None);
}
