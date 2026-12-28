//! The message class deploy simulate report: its lines, warnings and refusals.

use abapreach::operation::msag_lookup::Findings;
use abapreach::operation::msag_plan::Plan;
use abapreach::operation::msag_report::report;
use std::collections::BTreeSet;

fn set(keys: &[&str]) -> BTreeSet<String> {
    keys.iter().map(|key| (*key).to_owned()).collect()
}

fn changed(number: &str) -> (String, String, String, String) {
    (
        number.to_owned(),
        "Old".to_owned(),
        "New".to_owned(),
        "false".to_owned(),
    )
}

#[test]
fn the_report_lists_the_description_and_every_added_changed_and_deleted_text() {
    let plan = Plan {
        description: Some(("Old".to_owned(), "New".to_owned())),
        added: vec![
            ("005".to_owned(), "Fifth".to_owned()),
            ("003".to_owned(), "Third".to_owned()),
        ],
        changed: vec![
            (
                "006".to_owned(),
                "Old 6".to_owned(),
                "New 6".to_owned(),
                "false".to_owned(),
            ),
            changed("002"),
        ],
        deleted: vec![
            ("004".to_owned(), "Old 4".to_owned()),
            ("001".to_owned(), "Old 1".to_owned()),
        ],
    };
    let report = report(&plan, &Findings::default());
    assert_eq!(
        report.lines,
        vec![
            r#"description: "Old" -> "New""#.to_owned(),
            r#"added 003: "Third""#.to_owned(),
            r#"added 005: "Fifth""#.to_owned(),
            r#"changed 002: "Old" -> "New""#.to_owned(),
            r#"changed 006: "Old 6" -> "New 6""#.to_owned(),
            r#"deleted 001: "Old 1""#.to_owned(),
            r#"deleted 004: "Old 4""#.to_owned(),
        ]
    );
    assert!(report.refused.is_empty());
}

#[test]
fn an_empty_plan_reports_no_changes() {
    let report = report(&Plan::default(), &Findings::default());
    assert_eq!(report.lines, vec!["no changes".to_owned()]);
    assert!(report.refused.is_empty());
}

#[test]
fn the_report_says_what_happens_to_the_other_language_keys() {
    let plan = Plan {
        description: None,
        added: vec![("005".to_owned(), "New".to_owned())],
        changed: vec![changed("002")],
        deleted: vec![("004".to_owned(), "Old".to_owned())],
    };
    let mut findings = Findings::default();
    findings
        .languages
        .insert("002".to_owned(), set(&["D", "1"]));
    findings
        .languages
        .insert("004".to_owned(), set(&["E", "F"]));
    findings.languages.insert("005".to_owned(), set(&["9"]));
    let report = report(&plan, &findings);
    assert_eq!(
        report.lines,
        vec![
            r#"added 005: "New""#.to_owned(),
            r#"changed 002: "Old" -> "New""#.to_owned(),
            r#"deleted 004: "Old""#.to_owned(),
            "002: other language keys 1, D: the old translations stay".to_owned(),
            "004: other language keys E, F: these translations are lost".to_owned(),
            "005: other language keys 9: translations already exist".to_owned(),
        ]
    );
    assert!(report.refused.is_empty());
}

#[test]
fn cases_c_d_and_e_warn_and_case_g_prints_nothing() {
    let plan = Plan {
        description: None,
        added: vec![("005".to_owned(), "New".to_owned())],
        changed: vec![changed("002"), changed("007")],
        deleted: vec![
            ("004".to_owned(), "Old".to_owned()),
            ("001".to_owned(), "Old".to_owned()),
        ],
    };
    let findings = Findings {
        deleted_long_text: set(&["004", "001"]),
        runner_selfdef: set(&["002"]),
        added_long_text: set(&["005"]),
        changed_without_t100u: set(&["007"]),
        ..Default::default()
    };
    let report = report(&plan, &findings);
    assert_eq!(
        report.lines,
        vec![
            r#"added 005: "New""#.to_owned(),
            r#"changed 002: "Old" -> "New""#.to_owned(),
            r#"changed 007: "Old" -> "New""#.to_owned(),
            r#"deleted 001: "Old""#.to_owned(),
            r#"deleted 004: "Old""#.to_owned(),
            "W: 001: deleted, it has a long text: release 758 removes it, 740 keeps the rows"
                .to_owned(),
            "002: self-explanatory flag 1 or 2: written through a temporary class, the flag stays"
                .to_owned(),
            "W: 004: deleted, it has a long text: release 758 removes it, 740 keeps the rows"
                .to_owned(),
            "W: 005: added on a number with a long text: release 758 may show it or delete its header, 740 deletes it"
                .to_owned(),
        ]
    );
    assert!(report.refused.is_empty());
}

#[test]
fn every_number_in_case_a_b_or_f_is_refused_with_its_case() {
    let plan = Plan {
        description: None,
        added: Vec::new(),
        changed: vec![changed("009"), changed("002")],
        deleted: vec![("004".to_owned(), "Old".to_owned())],
    };
    let findings = Findings {
        runner_flag_true: set(&["009", "002"]),
        runner_long_text_without_english: set(&["002"]),
        deleted_other_id: set(&["004"]),
        runner_selfdef: set(&["002"]),
        ..Default::default()
    };
    let report = report(&plan, &findings);
    assert_eq!(
        report.refused,
        vec![
            "REJECTED: 002: case (a): the change would delete its long texts, change it in SE91"
                .to_owned(),
            "REJECTED: 002: case (b): the change would delete its long texts, change it in SE91"
                .to_owned(),
            "REJECTED: 004: case (f): the delete would remove another object's documentation"
                .to_owned(),
            "REJECTED: 009: case (a): the change would delete its long texts, change it in SE91"
                .to_owned(),
        ]
    );
    assert!(
        report.lines.contains(
            &"002: self-explanatory flag 1 or 2: written through a temporary class, the flag stays"
                .to_owned()
        )
    );
}
