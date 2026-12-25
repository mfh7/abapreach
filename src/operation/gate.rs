//! The transport gate report: the readers composed into one text with a final verdict.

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
