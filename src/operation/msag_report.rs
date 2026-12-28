//! The message class deploy simulate report: what a deploy would change, warn about and refuse.

use crate::operation::msag_lookup::Findings;
use crate::operation::msag_plan::Plan;
use std::collections::BTreeSet;

/// The simulate report: the lines printed and the numbers refused, each line built from one plan
/// and its findings.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Report {
    pub lines: Vec<String>,
    pub refused: Vec<String>,
}

fn text_lines(plan: &Plan, lines: &mut Vec<String>) {
    if let Some((old, new)) = &plan.description {
        lines.push(format!("description: {old:?} -> {new:?}"));
    }
    let mut added: Vec<&(String, String)> = plan.added.iter().collect();
    added.sort_by(|left, right| left.0.cmp(&right.0));
    for (number, text) in added {
        lines.push(format!("added {number}: {text:?}"));
    }
    let mut changed: Vec<&(String, String, String, String)> = plan.changed.iter().collect();
    changed.sort_by(|left, right| left.0.cmp(&right.0));
    for (number, old, new, _) in changed {
        lines.push(format!("changed {number}: {old:?} -> {new:?}"));
    }
    let mut deleted: Vec<&(String, String)> = plan.deleted.iter().collect();
    deleted.sort_by(|left, right| left.0.cmp(&right.0));
    for (number, text) in deleted {
        lines.push(format!("deleted {number}: {text:?}"));
    }
}

fn language_lines(plan: &Plan, findings: &Findings, lines: &mut Vec<String>) {
    for (number, keys) in &findings.languages {
        if keys.is_empty() {
            continue;
        }
        let suffix = if plan.changed.iter().any(|(n, ..)| n == number) {
            "the old translations stay"
        } else if plan.deleted.iter().any(|(n, _)| n == number) {
            "these translations are lost"
        } else if plan.added.iter().any(|(n, _)| n == number) {
            "translations already exist"
        } else {
            continue;
        };
        let listed: Vec<&str> = keys.iter().map(String::as_str).collect();
        lines.push(format!(
            "{number}: other language keys {}: {suffix}",
            listed.join(", ")
        ));
    }
}

fn warning_lines(findings: &Findings, lines: &mut Vec<String>) {
    let warned: BTreeSet<&str> = findings
        .deleted_long_text
        .iter()
        .chain(&findings.runner_selfdef)
        .chain(&findings.added_long_text)
        .map(String::as_str)
        .collect();
    for number in warned {
        if findings.deleted_long_text.contains(number) {
            lines.push(format!(
                "W: {number}: deleted, it has a long text: release 758 removes it, 740 keeps the rows"
            ));
        }
        if findings.runner_selfdef.contains(number) {
            lines.push(format!(
                "{number}: self-explanatory flag 1 or 2: written through a temporary class, the flag stays"
            ));
        }
        if findings.added_long_text.contains(number) {
            lines.push(format!(
                "W: {number}: added on a number with a long text: release 758 may show it or delete its header, 740 deletes it"
            ));
        }
    }
}

fn refused_lines(findings: &Findings, refused: &mut Vec<String>) {
    const CHANGE: &str = "the change would delete its long texts, change it in SE91";
    let delete = "the delete would remove another object's documentation";
    let mut rejections: Vec<(&str, char, &str)> = Vec::new();
    for number in &findings.runner_flag_true {
        rejections.push((number, 'a', CHANGE));
    }
    for number in &findings.runner_long_text_without_english {
        rejections.push((number, 'b', CHANGE));
    }
    for number in &findings.deleted_other_id {
        rejections.push((number, 'f', delete));
    }
    rejections.sort_by(|left, right| left.0.cmp(right.0).then(left.1.cmp(&right.1)));
    for (number, case, text) in rejections {
        refused.push(format!("REJECTED: {number}: case ({case}): {text}"));
    }
}

/// Builds the simulate report of one plan and its findings: the lines printed and the numbers
/// refused. A plan equal to `Plan::default()` gives only `no changes`.
pub fn report(plan: &Plan, findings: &Findings) -> Report {
    if *plan == Plan::default() {
        return Report {
            lines: vec!["no changes".to_owned()],
            refused: Vec::new(),
        };
    }
    let mut lines = Vec::new();
    text_lines(plan, &mut lines);
    language_lines(plan, findings, &mut lines);
    warning_lines(findings, &mut lines);
    let mut refused = Vec::new();
    refused_lines(findings, &mut refused);
    Report { lines, refused }
}
