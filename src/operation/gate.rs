//! The transport gate report: the readers composed into one text with a final verdict.

use crate::operation::aunit::{
    AunitTarget, ObjectRun, Scope, missing_run, object_exists, resolve_scope, run_existing,
};
use crate::operation::quality::{QualityError, describe};
use crate::operation::transport_check::{
    CheckError, Conflicts, Request, object_conflicts, owners, printable, read_request,
};
use crate::operation::transport_inactive::{Inactive, inactive_objects};
use crate::operation::transport_keys::{KeyConflicts, key_conflicts};
use crate::policy::Policies;
use crate::transport::SadtTransport;
use std::collections::BTreeSet;

/// The transport report and its verdict.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GateReport {
    pub text: String,
    pub passed: bool,
}

/// Runs the transport checks of `number` in order; any failed read is returned as is.
pub fn transport_gate(
    transport: &mut dyn SadtTransport,
    number: &str,
    policies: &Policies,
) -> Result<GateReport, CheckError> {
    let request = read_request(transport, number, policies)?;
    let placed = owners(transport, &request, policies)?;
    let conflicts = object_conflicts(transport, &request, &placed, policies)?;
    let keys = key_conflicts(transport, &request, policies)?;
    let inactive = inactive_objects(transport, &placed, policies)?;

    Ok(report(&request, &conflicts, &keys, &inactive))
}

fn report(
    request: &Request,
    conflicts: &Conflicts,
    keys: &KeyConflicts,
    inactive: &Inactive,
) -> GateReport {
    let covered: BTreeSet<String> = keys
        .covered
        .iter()
        .map(|(object, name)| printable(&format!("NOT-CHECKED R3TR {object} {name}")))
        .collect();
    let not_checked: BTreeSet<String> = conflicts
        .not_checked
        .iter()
        .chain(&keys.not_checked)
        .chain(&inactive.not_checked)
        .filter(|line| !covered.contains(*line))
        .cloned()
        .collect();

    let mut incomplete: Vec<String> = Vec::new();
    for text in conflicts
        .incomplete
        .iter()
        .chain(&keys.incomplete)
        .chain(&inactive.incomplete)
    {
        if !incomplete.contains(text) {
            incomplete.push(text.clone());
        }
    }

    let conflicts_count = conflicts.lines.len();
    let key_count = keys.count;
    let inactive_count = inactive.lines.len();
    let transport = if !incomplete.is_empty() {
        "incomplete"
    } else if conflicts_count > 0 || key_count > 0 || inactive_count > 0 {
        "fail"
    } else {
        "ok"
    };

    let mut lines = Vec::new();
    lines.push("== TRANSPORT ==".to_owned());
    lines.extend(request.lines.iter().cloned());
    lines.extend(not_checked.iter().cloned());
    lines.extend(conflicts.lines.iter().cloned());
    lines.extend(keys.lines.iter().cloned());
    lines.extend(inactive.lines.iter().cloned());
    lines.extend(incomplete.iter().map(|text| format!("INCOMPLETE: {text}")));
    lines.push(format!(
        "SUMMARY: {} objects, {conflicts_count} conflicts, {key_count} key conflicts, {inactive_count} inactive",
        request.entries.len()
    ));
    lines.push(format!(
        "GATE: {} transport={transport} atc=skipped aunit=skipped notchecked={}",
        if transport == "ok" { "PASS" } else { "FAIL" },
        not_checked.len()
    ));

    GateReport {
        text: lines.join("\n"),
        passed: transport == "ok",
    }
}

/// The ABAP Unit plan of a request: the objects to test and its notes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UnitPlan {
    pub targets: Vec<AunitTarget>,
    pub notes: Vec<String>,
}

/// Step 1 of the unit section: reads the objects of `number` and their notes.
pub fn plan_unit(
    transport: &mut dyn SadtTransport,
    number: &str,
) -> Result<UnitPlan, QualityError> {
    let scope = Scope::parse(None, None, Some(number)).map_err(QualityError::rejected)?;
    let (targets, notes) = resolve_scope(transport, &scope)?;

    Ok(UnitPlan { targets, notes })
}

/// Step 2 of the unit section: reads the existence of every object once, runs the ones that
/// exist, and returns the complete gate report with the unit section and its verdict.
pub fn run_unit(
    transport: &mut dyn SadtTransport,
    transport_report: &GateReport,
    plan: &UnitPlan,
) -> GateReport {
    let transport_lines = transport_section(transport_report);
    let transport_state = transport_state(transport_report);
    let known: BTreeSet<String> = transport_lines.iter().cloned().collect();
    let mut lines = transport_lines;
    let mut printed = BTreeSet::new();
    for note in &plan.notes {
        if known.contains(note) || !printed.insert(note.clone()) {
            continue;
        }
        lines.push(note.clone());
    }

    let (aunit, failed) = if plan.targets.is_empty() {
        lines.push("W: no PROG, CLAS or FUGR object (Z/Y) to test".to_owned());
        ("skipped".to_owned(), 0)
    } else {
        let runs = unit_runs(transport, &plan.targets);
        let failed = runs.iter().filter(|run| !run.passed).count();
        lines.push("== AUNIT ==".to_owned());
        for (target, run) in plan.targets.iter().zip(&runs) {
            lines.push(format!("== {target} =="));
            lines.extend(run.lines.iter().cloned());
            lines.push(format!(
                "AUNIT: {}",
                if run.passed { "ACTIVE" } else { "REJECTED" }
            ));
        }
        lines.push(format!(
            "SUMMARY: {} OK, {failed} FAILED",
            plan.targets.len() - failed
        ));
        for (target, run) in plan.targets.iter().zip(&runs) {
            if !run.passed {
                lines.push(format!("FAILED {target}: {}", run.reason));
            }
        }
        (
            format!("{}ok/{failed}failed", plan.targets.len() - failed),
            failed,
        )
    };

    let not_checked: BTreeSet<&str> = lines
        .iter()
        .filter(|line| line.starts_with("NOT-CHECKED "))
        .map(String::as_str)
        .collect();
    let passed = transport_state == "ok" && failed == 0;
    lines.push(format!(
        "GATE: {} transport={transport_state} atc=skipped aunit={aunit} notchecked={}",
        if passed { "PASS" } else { "FAIL" },
        not_checked.len()
    ));

    GateReport {
        text: lines.join("\n"),
        passed,
    }
}

/// The transport section of a report, up to and including its `SUMMARY:` line.
fn transport_section(report: &GateReport) -> Vec<String> {
    let mut lines = Vec::new();
    for line in report.text.lines() {
        lines.push(line.to_owned());
        if line.starts_with("SUMMARY: ") {
            break;
        }
    }
    lines
}

/// The transport token of the gate line of a transport report.
fn transport_state(report: &GateReport) -> &str {
    report
        .text
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix("GATE: "))
        .and_then(|rest| {
            rest.split_whitespace()
                .find_map(|part| part.strip_prefix("transport="))
        })
        .unwrap_or("fail")
}

/// One existence read per target first, then the run of each existing object in target order.
fn unit_runs(transport: &mut dyn SadtTransport, targets: &[AunitTarget]) -> Vec<ObjectRun> {
    let exists: Vec<_> = targets
        .iter()
        .map(|target| object_exists(transport, target))
        .collect();
    targets
        .iter()
        .zip(exists)
        .map(|(target, exists)| match exists {
            Ok(true) => run_existing(transport, target).unwrap_or_else(|error| failed_run(&error)),
            Ok(false) => missing_run(target),
            Err(error) => failed_run(&error),
        })
        .collect()
}

fn failed_run(error: &QualityError) -> ObjectRun {
    ObjectRun {
        lines: Vec::new(),
        passed: false,
        reason: describe(error),
    }
}
