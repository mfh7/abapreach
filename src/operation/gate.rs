//! The transport gate report: the readers composed into one text with a final verdict.

use crate::domain::{Outcome, Status};
use crate::operation::atc::{check_variant, run_checked};
use crate::operation::aunit::{
    AunitTarget, ObjectRun, Scope, no_object_warning, object_block, object_exists, resolve_scope,
    run_existing, summary_lines,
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
    transport_lines: Vec<String>,
    transport_state: String,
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
    let transport_lines = lines.clone();
    let passed = gate_line(&mut lines, transport, "skipped", "skipped", 0, 0);

    GateReport {
        text: lines.join("\n"),
        passed,
        transport_lines,
        transport_state: transport.to_owned(),
    }
}

/// Which checks of a request the gate runs: ABAP Test Cockpit, ABAP Unit, or both.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Runs {
    pub atc: bool,
    pub aunit: bool,
}

impl Runs {
    pub const ATC: Self = Self {
        atc: true,
        aunit: false,
    };
    pub const AUNIT: Self = Self {
        atc: false,
        aunit: true,
    };
    pub const BOTH: Self = Self {
        atc: true,
        aunit: true,
    };
}

/// The ATC part of a plan: the checked variant, or the reason its check was rejected.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AtcPlan {
    pub variant: Option<String>,
    pub rejected: Option<String>,
}

/// The plan of a request: the objects to check, its notes, the reason its scope was rejected, the
/// ATC variant and the runs the caller wants.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GatePlan {
    pub targets: Vec<AunitTarget>,
    pub notes: Vec<String>,
    pub rejected: Option<String>,
    pub atc: AtcPlan,
    pub runs: Runs,
}

/// Step 1 of the gate: reads the objects of `number` and their notes, then checks the ATC variant
/// once when ATC is wanted and there is an object to check. A rejected scope or variant stays in
/// the plan so the report carries its reason.
pub fn plan_checks(
    transport: &mut dyn SadtTransport,
    number: &str,
    variant: Option<&str>,
    runs: Runs,
) -> Result<GatePlan, QualityError> {
    let scope = Scope::parse(None, None, Some(number)).map_err(QualityError::rejected)?;
    let (targets, notes, rejected) = match resolve_scope(transport, &scope) {
        Ok((targets, notes)) => (targets, notes, None),
        Err(QualityError::Rejected(reason)) => (Vec::new(), Vec::new(), Some(reason)),
        Err(error @ QualityError::Failed { .. }) => return Err(error),
    };
    let atc = if runs.atc && rejected.is_none() && !targets.is_empty() {
        match check_variant(transport, variant) {
            Ok(name) => AtcPlan {
                variant: Some(name),
                rejected: None,
            },
            Err(QualityError::Rejected(reason)) => AtcPlan {
                variant: None,
                rejected: Some(reason),
            },
            Err(error @ QualityError::Failed { .. }) => return Err(error),
        }
    } else {
        AtcPlan::default()
    };

    Ok(GatePlan {
        targets,
        notes,
        rejected,
        atc,
        runs,
    })
}

/// Step 2 of the gate: reads the existence of every object once, runs the wanted sections and
/// returns the complete gate report with its verdict.
pub fn run_checks(
    transport: &mut dyn SadtTransport,
    transport_report: &GateReport,
    plan: &GatePlan,
) -> GateReport {
    let (mut lines, transport_state) = report_head(transport_report, plan);

    let mut existing = Vec::new();
    if plan.rejected.is_none() && (plan.runs.atc || plan.runs.aunit) {
        for target in &plan.targets {
            match object_exists(transport, target) {
                Ok(true) => existing.push((target.clone(), Existence::Yes)),
                Ok(false) => {
                    let line = format!("NOT-CHECKED {target}");
                    if !lines.contains(&line) {
                        lines.push(line);
                    }
                }
                Err(error) => existing.push((target.clone(), Existence::Failed(describe(&error)))),
            }
        }
    }

    let (atc_lines, atc, atc_failed) = atc_section(transport, plan, &existing);
    lines.extend(atc_lines);
    let (aunit_lines, aunit, aunit_failed) = aunit_section(transport, plan, &existing);
    lines.extend(aunit_lines);

    let passed = gate_line(
        &mut lines,
        transport_state,
        &atc,
        &aunit,
        atc_failed,
        aunit_failed,
    );

    GateReport {
        text: lines.join("\n"),
        passed,
        transport_lines: transport_report.transport_lines.clone(),
        transport_state: transport_report.transport_state.clone(),
    }
}

/// The gate report of a run whose session could not be opened: the transport section and the
/// plan notes stand, and each wanted section fails with the open error unless the plan already
/// rejected it.
pub fn run_checks_refused_open(
    transport_report: &GateReport,
    plan: &GatePlan,
    error: &str,
) -> GateReport {
    let (mut lines, transport_state) = report_head(transport_report, plan);
    let (atc_lines, atc) = atc_refused_section(plan, error);
    lines.extend(atc_lines);
    let (aunit_lines, aunit) = aunit_refused_section(plan, error);
    lines.extend(aunit_lines);

    let passed = gate_line(&mut lines, transport_state, &atc, &aunit, 0, 0);

    GateReport {
        text: lines.join("\n"),
        passed,
        transport_lines: transport_report.transport_lines.clone(),
        transport_state: transport_report.transport_state.clone(),
    }
}

/// The transport section of a report and the plan notes that it does not already print.
fn report_head<'a>(transport_report: &'a GateReport, plan: &GatePlan) -> (Vec<String>, &'a str) {
    let transport_lines = transport_report.transport_lines.clone();
    let transport_state = transport_report.transport_state.as_str();
    let known: BTreeSet<String> = transport_lines.iter().cloned().collect();
    let mut lines = transport_lines;
    let mut printed = BTreeSet::new();
    for note in &plan.notes {
        if known.contains(note) || !printed.insert(note.clone()) {
            continue;
        }
        lines.push(note.clone());
    }

    (lines, transport_state)
}

/// What the shared existence read says about one target.
enum Existence {
    Yes,
    Failed(String),
}

fn atc_section(
    transport: &mut dyn SadtTransport,
    plan: &GatePlan,
    existing: &[(AunitTarget, Existence)],
) -> (Vec<String>, String, usize) {
    let mut lines = Vec::new();

    if !plan.runs.atc {
        return (lines, "skipped".to_owned(), 0);
    }

    if let Some(reason) = plan.rejected.as_ref().or(plan.atc.rejected.as_ref()) {
        lines.extend(rejected_section("ATC", reason));

        return (lines, "failed".to_owned(), 0);
    }

    let mut runs = Vec::new();
    if let Some(variant) = plan.atc.variant.as_deref() {
        for (target, state) in existing {
            let run = match state {
                Existence::Yes => {
                    match run_checked(transport, std::slice::from_ref(target), variant, &[]) {
                        Ok(outcome) => atc_object_run(outcome),
                        Err(error) => failed_run(&error),
                    }
                }
                Existence::Failed(reason) => failed_reason(reason.clone()),
            };

            runs.push((target.clone(), run));
        }
    }

    if runs.is_empty() {
        if existing.is_empty() {
            lines.push(no_object_warning("check"));

            return (lines, "skipped".to_owned(), 0);
        }

        return (
            rejected_section("ATC", "no ATC check variant was checked; nothing was run"),
            "failed".to_owned(),
            0,
        );
    }

    let (token, failed) = section_summary(&mut lines, &runs, false);

    (lines, token, failed)
}

fn atc_refused_section(plan: &GatePlan, error: &str) -> (Vec<String>, String) {
    if !plan.runs.atc {
        return (Vec::new(), "skipped".to_owned());
    }
    let reason = plan
        .rejected
        .as_deref()
        .or(plan.atc.rejected.as_deref())
        .unwrap_or(error);

    (rejected_section("ATC", reason), "failed".to_owned())
}

fn aunit_refused_section(plan: &GatePlan, error: &str) -> (Vec<String>, String) {
    if !plan.runs.aunit {
        return (Vec::new(), "skipped".to_owned());
    }
    let reason = plan.rejected.as_deref().unwrap_or(error);

    (rejected_section("AUNIT", reason), "failed".to_owned())
}

fn aunit_section(
    transport: &mut dyn SadtTransport,
    plan: &GatePlan,
    existing: &[(AunitTarget, Existence)],
) -> (Vec<String>, String, usize) {
    let mut lines = Vec::new();

    if !plan.runs.aunit {
        return (lines, "skipped".to_owned(), 0);
    }

    if let Some(reason) = &plan.rejected {
        lines.extend(rejected_section("AUNIT", reason));

        return (lines, "failed".to_owned(), 0);
    }

    let mut runs = Vec::new();
    for (target, state) in existing {
        let run = match state {
            Existence::Yes => {
                run_existing(transport, target).unwrap_or_else(|error| failed_run(&error))
            }
            Existence::Failed(reason) => failed_reason(reason.clone()),
        };

        runs.push((target.clone(), run));
    }

    if runs.is_empty() {
        lines.push(no_object_warning("test"));

        return (lines, "skipped".to_owned(), 0);
    }

    let (token, failed) = section_summary(&mut lines, &runs, true);

    (lines, token, failed)
}

/// Prints the header, blocks, summary and failure lines of one section; `unit` adds the AUNIT
/// status line of each block. Returns the gate token and the count of failed objects.
fn section_summary(
    lines: &mut Vec<String>,
    runs: &[(AunitTarget, ObjectRun)],
    unit: bool,
) -> (String, usize) {
    lines.push(if unit { "== AUNIT ==" } else { "== ATC ==" }.to_owned());
    for (target, run) in runs {
        object_block(lines, target, run, true, unit);
    }
    let failed = summary_lines(lines, runs);

    (format!("{}ok/{failed}failed", runs.len() - failed), failed)
}

/// The header and rejection line of a section that did not run.
fn rejected_section(name: &str, reason: &str) -> Vec<String> {
    vec![format!("== {name} =="), format!("REJECTED: {reason}")]
}

/// Pushes the final `GATE:` line and returns the verdict it prints.
fn gate_line(
    lines: &mut Vec<String>,
    transport_state: &str,
    atc: &str,
    aunit: &str,
    atc_failed: usize,
    aunit_failed: usize,
) -> bool {
    let not_checked_total = not_checked_count(lines.iter().map(String::as_str));
    let passed = transport_state == "ok"
        && atc != "failed"
        && aunit != "failed"
        && atc_failed == 0
        && aunit_failed == 0;
    lines.push(format!(
        "GATE: {} transport={transport_state} atc={atc} aunit={aunit} notchecked={not_checked_total}",
        if passed { "PASS" } else { "FAIL" }
    ));

    passed
}

fn atc_object_run(outcome: Outcome) -> ObjectRun {
    let lines: Vec<String> = outcome.stdout.lines().map(str::to_owned).collect();
    let passed = outcome.status == Some(Status::Active);
    let reason = lines
        .iter()
        .rev()
        .find(|line| line.starts_with("ATC: "))
        .cloned()
        .unwrap_or_else(|| "REJECTED".to_owned());

    ObjectRun {
        lines,
        passed,
        reason,
    }
}

fn failed_reason(reason: String) -> ObjectRun {
    ObjectRun {
        lines: Vec::new(),
        passed: false,
        reason,
    }
}

/// The object key of a `NOT-CHECKED` line: `R3TR ` right after `NOT-CHECKED ` is ignored, so the
/// transport line and the run line of one object count once.
fn not_checked_key(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("NOT-CHECKED ")?;

    Some(rest.strip_prefix("R3TR ").unwrap_or(rest))
}

fn not_checked_count<'a>(lines: impl Iterator<Item = &'a str>) -> usize {
    lines
        .filter_map(not_checked_key)
        .collect::<BTreeSet<&str>>()
        .len()
}

fn failed_run(error: &QualityError) -> ObjectRun {
    failed_reason(describe(error))
}
