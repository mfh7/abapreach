//! `gate::transport_gate` on a scripted transport: the whole report text, its verdict and errors.

mod common;

use abapreach::backend::Failure;
use abapreach::operation::dictionary::PreviewError;
use abapreach::operation::gate::{plan_unit, run_unit, transport_gate};
use abapreach::operation::read_table::CLI_MAX_ROWS;
use abapreach::operation::transport_check::CheckError;
use abapreach::policy::Policies;
use abapreach::transport::{Response, TransportError};
use common::{ScriptedTransport, preview};

const TR: &str = "DEVK900001";
const USER: &str = "USER";
const OTHER: &str = "OTHER";
const OTHER_TR: &str = "DEVK900010";
const E070: &str = "TRKORR STRKORR TRFUNCTION TRSTATUS AS4USER AS4DATE";
const E07T: &str = "LANGU AS4TEXT";
const E071: &str = "TRKORR PGMID OBJECT OBJ_NAME";
const K6: &str = "TRKORR OBJECT OBJNAME MASTERTYPE MASTERNAME TABKEY";
const T2: &str = "TRKORR OBJ_NAME";
const L5: &str = "TRKORR OBJECT OBJNAME MASTERTYPE MASTERNAME";
const O6: &str = "TRKORR OBJNAME TABKEY AS4USER TRSTATUS STRKORR";
const O5: &str = "TRKORR OBJ_NAME AS4USER TRSTATUS STRKORR";
const G5: &str = "TRKORR OBJNAME AS4USER TRSTATUS STRKORR";
const JOIN: &str = "TRKORR PGMID OBJECT OBJ_NAME AS4USER TRSTATUS STRKORR";
const DWINACTIV: &str = "OBJECT OBJ_NAME UNAME";

type Reply = Result<Response, TransportError>;

fn ok(body: impl AsRef<str>) -> Reply {
    Ok(Response::text(200, body.as_ref()))
}

fn dd02l(table: &str) -> Reply {
    ok(preview(&[
        ("TABNAME", &[Some(table)]),
        ("TABCLASS", &[Some("TRANSP")]),
        ("VIEWCLASS", &[None]),
    ]))
}

/// Columns separated by spaces; `|` separates the cells of a row.
fn sheet(columns: &str, data: &[&str]) -> Reply {
    let names: Vec<&str> = columns.split(' ').collect();
    let rows: Vec<Vec<&str>> = data.iter().map(|row| row.split('|').collect()).collect();
    let cells: Vec<(&str, Vec<Option<&str>>)> = names
        .iter()
        .enumerate()
        .map(|(at, name)| {
            let values: Vec<Option<&str>> = rows.iter().map(|row| Some(row[at])).collect();
            (*name, values)
        })
        .collect();
    ok(preview(
        &cells
            .iter()
            .map(|(name, values)| (*name, values.as_slice()))
            .collect::<Vec<_>>(),
    ))
}

fn query(table: &str, columns: &str, data: &[&str]) -> Vec<Reply> {
    vec![dd02l(table), sheet(columns, data)]
}

fn join(data: &[&str]) -> Vec<Reply> {
    vec![dd02l("E071"), dd02l("E070"), sheet(JOIN, data)]
}

fn key_join(table: &str, columns: &str, data: &[&str]) -> Vec<Reply> {
    vec![dd02l(table), dd02l("E070"), sheet(columns, data)]
}

fn request_rows(data: &[&str]) -> Vec<Reply> {
    let mut replies = Vec::new();
    replies.extend(query("E070", E070, &["DEVK900001||K|D|USER|20240115"]));
    replies.extend(query("E07T", E07T, &["E|Request text"]));
    replies.extend(query("E071", E071, data));
    replies
}

#[test]
fn gate_passes_without_findings_and_leaves_covered_entries_out_of_not_checked() {
    let mut replies = request_rows(&["DEVK900001|R3TR|TABU|ZTABLE", "DEVK900001|R3TR|PROG|ZNOT"]);
    // owners: TADIR per object type (PROG, then TABU); neither is held, so both are NOT-CHECKED.
    replies.extend(query("TADIR", "OBJ_NAME", &[]));
    replies.extend(query("TADIR", "OBJ_NAME", &[]));
    // key_conflicts: the own key row covers (TABU, ZTABLE), so its NOT-CHECKED line is left out.
    replies.extend(query(
        "E071K",
        K6,
        &["DEVK900001|TABU|ZTABLE|TABU|ZTABLE|K1"],
    ));
    replies.extend(query("E071", T2, &[]));
    replies.extend(query("E071K_STR", L5, &[]));
    replies.extend(key_join("E071K", O6, &[]));
    replies.extend(key_join("E071", O5, &[]));
    replies.extend(key_join("E071K_STR", G5, &[]));

    let mut transport = ScriptedTransport::replies(replies);
    let report = transport_gate(&mut transport, TR, &Policies::default()).unwrap();
    transport.assert_finished();

    let expected = [
        "== TRANSPORT ==".to_owned(),
        format!("TRANSPORT {TR} K status=D owner={USER} date=20240115 Request text"),
        format!("OBJECT R3TR PROG ZNOT task={TR}"),
        format!("OBJECT R3TR TABU ZTABLE task={TR}"),
        "NOT-CHECKED R3TR PROG ZNOT".to_owned(),
        "SUMMARY: 2 objects, 0 conflicts, 0 key conflicts, 0 inactive".to_owned(),
        "GATE: PASS transport=ok atc=skipped aunit=skipped notchecked=1".to_owned(),
    ]
    .join("\n");
    assert_eq!(report.text, expected);
    assert!(report.passed);
}

#[test]
fn gate_fails_on_a_conflict_a_key_conflict_and_an_inactive_object() {
    let mut replies = request_rows(&[
        "DEVK900001|R3TR|TABU|ZTABLE",
        "DEVK900001|R3TR|PROG|ZPROG",
        "DEVK900001|R3TR|TABL|ZINACT",
    ]);
    // owners: TADIR per object type (PROG, TABL, TABU), all held.
    replies.extend(query("TADIR", "OBJ_NAME", &["ZPROG"]));
    replies.extend(query("TADIR", "OBJ_NAME", &["ZINACT"]));
    replies.extend(query("TADIR", "OBJ_NAME", &["ZTABLE"]));
    // object_conflicts: one conflict on PROG, nothing for TABL and TABU, then the pattern scan.
    replies.extend(join(&["DEVK900010|R3TR|PROG|ZPROG|OTHER|D|"]));
    replies.extend(join(&[]));
    replies.extend(join(&[]));
    replies.extend(join(&[]));
    // key_conflicts: one key on ZTABLE matched by another open request, one bad table name.
    replies.extend(query(
        "E071K",
        K6,
        &[
            "DEVK900001|TABU|ZTABLE|TABU|ZTABLE|K1",
            "DEVK900001|TABU|ZBAD'KEY|TABU|ZBAD'KEY|K2",
        ],
    ));
    replies.extend(query("E071", T2, &[]));
    replies.extend(query("E071K_STR", L5, &[]));
    replies.extend(key_join("E071K", O6, &["DEVK900010|ZTABLE|K1|OTHER|D|"]));
    replies.extend(key_join("E071", O5, &[]));
    replies.extend(key_join("E071K_STR", G5, &[]));
    // inactive_objects: one inactive TABL object behind the whole owners, one unexplained row.
    replies.extend(query(
        "DWINACTIV",
        DWINACTIV,
        &["TABL|ZINACT|ANYUSER", "XYZ|ZPROG 0100|ANYUSER"],
    ));

    let mut transport = ScriptedTransport::replies(replies);
    let report = transport_gate(&mut transport, TR, &Policies::default()).unwrap();
    transport.assert_finished();

    let expected = [
        "== TRANSPORT ==".to_owned(),
        format!("TRANSPORT {TR} K status=D owner={USER} date=20240115 Request text"),
        format!("OBJECT R3TR PROG ZPROG task={TR}"),
        format!("OBJECT R3TR TABL ZINACT task={TR}"),
        format!("OBJECT R3TR TABU ZTABLE task={TR}"),
        "NOT-CHECKED INACTIVE XYZ ZPROG 0100 user=ANYUSER".to_owned(),
        format!("NOT-CHECKED KEY TABU ZBAD'KEY request={TR} reason=table-name"),
        format!(
            "CONFLICT R3TR PROG ZPROG in={OTHER_TR} request={OTHER_TR} owner={OTHER} status=D via=R3TR PROG ZPROG"
        ),
        format!(
            "CONFLICT-KEY TABU ZTABLE key=K1 in={OTHER_TR} request={OTHER_TR} owner={OTHER} status=D"
        ),
        "INACTIVE TABL ZINACT user=ANYUSER".to_owned(),
        "SUMMARY: 3 objects, 1 conflicts, 1 key conflicts, 1 inactive".to_owned(),
        "GATE: FAIL transport=fail atc=skipped aunit=skipped notchecked=2".to_owned(),
    ]
    .join("\n");
    assert_eq!(report.text, expected);
    assert!(!report.passed);
}

#[test]
fn gate_is_incomplete_and_fails_when_a_reply_reaches_the_row_limit() {
    let mut replies = request_rows(&["DEVK900001|R3TR|PROG|ZPROG"]);
    replies.extend(query("TADIR", "OBJ_NAME", &["ZPROG"]));
    let held: Vec<String> = (0..CLI_MAX_ROWS)
        .map(|_| "DEVK900010|R3TR|PROG|ZPROG|OTHER|D|".to_owned())
        .collect();
    let held: Vec<&str> = held.iter().map(String::as_str).collect();
    // Both the named scan and the pattern scan reach the row limit with the same E071 text.
    replies.extend(join(&held));
    replies.extend(join(&held));
    // key_conflicts: no key, no table, so it stops after the three own reads.
    replies.extend(query("E071K", K6, &[]));
    replies.extend(query("E071", T2, &[]));
    replies.extend(query("E071K_STR", L5, &[]));
    // inactive_objects: the one pattern finds nothing.
    replies.extend(query("DWINACTIV", DWINACTIV, &[]));

    let mut transport = ScriptedTransport::replies(replies);
    let report = transport_gate(&mut transport, TR, &Policies::default()).unwrap();
    transport.assert_finished();

    let expected = [
        "== TRANSPORT ==".to_owned(),
        format!("TRANSPORT {TR} K status=D owner={USER} date=20240115 Request text"),
        format!("OBJECT R3TR PROG ZPROG task={TR}"),
        format!(
            "CONFLICT R3TR PROG ZPROG in={OTHER_TR} request={OTHER_TR} owner={OTHER} status=D via=R3TR PROG ZPROG"
        ),
        format!("INCOMPLETE: E071: the reply reached the {CLI_MAX_ROWS} row limit"),
        "SUMMARY: 1 objects, 1 conflicts, 0 key conflicts, 0 inactive".to_owned(),
        "GATE: FAIL transport=incomplete atc=skipped aunit=skipped notchecked=0".to_owned(),
    ]
    .join("\n");
    assert_eq!(report.text, expected);
    assert!(!report.passed);
}

#[test]
fn gate_returns_the_error_of_a_failed_read_and_no_report() {
    let mut transport = ScriptedTransport::replies(query("E070", E070, &[]));
    let error = transport_gate(&mut transport, TR, &Policies::default()).unwrap_err();
    assert_eq!(
        error,
        CheckError::Stop(format!("transport request {TR} does not exist"))
    );
    transport.assert_finished();

    let mut transport = ScriptedTransport::replies(vec![
        dd02l("E070"),
        Err(TransportError::Authorization("logon refused".to_owned())),
    ]);
    match transport_gate(&mut transport, TR, &Policies::default()).unwrap_err() {
        CheckError::Read(PreviewError::Failed { failure, .. }) => {
            assert_eq!(failure, Failure::Authorization)
        }
        other => panic!("{other:?}"),
    }
    transport.assert_finished();

    // The request, owners and conflicts reads succeed on an empty request; the key read fails.
    let mut replies = request_rows(&[]);
    replies.extend([
        dd02l("E071K"),
        sheet("TRKORR OBJECT OBJNAME MASTERTYPE MASTERNAME", &[]),
    ]);
    let mut transport = ScriptedTransport::replies(replies);
    let error = transport_gate(&mut transport, TR, &Policies::default()).unwrap_err();
    assert_eq!(
        error,
        CheckError::Unusable("the reply has no TABKEY column".to_owned())
    );
    transport.assert_finished();
}

const ONE_METHOD: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<aunit:runResult xmlns:aunit="http://www.sap.com/adt/aunit" xmlns:adtcore="http://www.sap.com/adt/core">
  <program adtcore:name="ZGATE_A">
    <testClasses>
      <testClass adtcore:name="LTCL_ONE">
        <testMethods>
          <testMethod adtcore:name="FIRST" executionTime="0" unit="s"/>
        </testMethods>
      </testClass>
    </testClasses>
  </program>
</aunit:runResult>"#;

/// The lines of `text` after the first `SUMMARY:` line.
fn after_summary(text: &str) -> Vec<&str> {
    text.lines()
        .skip_while(|line| !line.starts_with("SUMMARY: "))
        .skip(1)
        .collect()
}

#[test]
fn gate_prints_the_unit_section_after_the_transport_section_and_counts_each_object() {
    let mut replies = request_rows(&[
        "DEVK900001|R3TR|PROG|ZGATE_A",
        "DEVK900001|R3TR|PROG|ZGATE_B",
        "DEVK900001|R3TR|PROG|ZGATE_C",
    ]);
    replies.extend(query(
        "TADIR",
        "OBJ_NAME",
        &["ZGATE_A", "ZGATE_B", "ZGATE_C"],
    ));
    replies.extend(join(&[]));
    replies.extend(join(&[]));
    replies.extend(query("E071K", K6, &[]));
    replies.extend(query("E071", T2, &[]));
    replies.extend(query("E071K_STR", L5, &[]));
    replies.extend(query("DWINACTIV", DWINACTIV, &[]));

    let mut transport = ScriptedTransport::replies(replies);
    let transport_report = transport_gate(&mut transport, TR, &Policies::default()).unwrap();
    transport.assert_finished();

    let mut plan_transport = ScriptedTransport::replies(vec![
        sheet("TRKORR", &["DEVK900001"]),
        sheet(
            "PGMID OBJECT OBJ_NAME",
            &[
                "R3TR|PROG|ZGATE_A",
                "R3TR|PROG|ZGATE_B",
                "R3TR|PROG|ZGATE_C",
            ],
        ),
        sheet("NAME SUBC", &["ZGATE_A|1", "ZGATE_B|1", "ZGATE_C|1"]),
    ]);
    let plan = plan_unit(&mut plan_transport, TR).unwrap();
    plan_transport.assert_finished();

    let mut run_transport = ScriptedTransport::replies(vec![
        ok(""),
        ok(""),
        Ok(Response::text(500, "")),
        ok(ONE_METHOD),
        Ok(Response::text(500, "")),
    ]);
    let report = run_unit(&mut run_transport, &transport_report, &plan);
    run_transport.assert_finished();

    let calls: Vec<(String, String)> = run_transport
        .calls
        .iter()
        .map(|call| (call.method.clone(), call.uri.clone()))
        .collect();
    assert_eq!(
        calls,
        [
            (
                "GET".to_owned(),
                "/sap/bc/adt/programs/programs/zgate_a".to_owned()
            ),
            (
                "GET".to_owned(),
                "/sap/bc/adt/programs/programs/zgate_b".to_owned()
            ),
            (
                "GET".to_owned(),
                "/sap/bc/adt/programs/programs/zgate_c".to_owned()
            ),
            (
                "POST".to_owned(),
                "/sap/bc/adt/abapunit/testruns".to_owned()
            ),
            (
                "POST".to_owned(),
                "/sap/bc/adt/abapunit/testruns".to_owned()
            ),
        ]
    );
    assert_eq!(
        after_summary(&report.text),
        [
            "== AUNIT ==",
            "== PROG ZGATE_A ==",
            "TESTS: 1 methods, 0 alerts",
            "AUNIT: ACTIVE",
            "== PROG ZGATE_B ==",
            "REJECTED: the ABAP Unit run of PROG ZGATE_B answered HTTP 500",
            "AUNIT: REJECTED",
            "== PROG ZGATE_C ==",
            "AUNIT: REJECTED",
            "SUMMARY: 1 OK, 2 FAILED",
            "FAILED PROG ZGATE_B: the ABAP Unit run of PROG ZGATE_B answered HTTP 500",
            "FAILED PROG ZGATE_C: reading PROG ZGATE_C answered HTTP 500",
            "GATE: FAIL transport=ok atc=skipped aunit=1ok/2failed notchecked=0",
        ]
    );
    assert!(!report.passed);
}

#[test]
fn gate_skips_the_unit_section_with_a_warning_when_no_object_can_run() {
    let mut replies = request_rows(&["DEVK900001|R3TR|INTF|ZIF_GATE"]);
    replies.extend(query("TADIR", "OBJ_NAME", &["ZIF_GATE"]));
    replies.extend(join(&[]));
    replies.extend(join(&[]));
    replies.extend(query("E071K", K6, &[]));
    replies.extend(query("E071", T2, &[]));
    replies.extend(query("E071K_STR", L5, &[]));
    replies.extend(query("DWINACTIV", DWINACTIV, &[]));

    let mut transport = ScriptedTransport::replies(replies);
    let transport_report = transport_gate(&mut transport, TR, &Policies::default()).unwrap();
    transport.assert_finished();

    let mut plan_transport = ScriptedTransport::replies(vec![
        sheet("TRKORR", &["DEVK900001"]),
        sheet("PGMID OBJECT OBJ_NAME", &["R3TR|INTF|ZIF_GATE"]),
    ]);
    let plan = plan_unit(&mut plan_transport, TR).unwrap();
    plan_transport.assert_finished();

    let mut run_transport = ScriptedTransport::replies(Vec::new());
    let report = run_unit(&mut run_transport, &transport_report, &plan);
    run_transport.assert_finished();
    assert!(run_transport.calls.is_empty());

    assert_eq!(
        after_summary(&report.text),
        [
            "NOT-CHECKED INTF ZIF_GATE",
            "W: no PROG, CLAS or FUGR object (Z/Y) to test",
            "GATE: PASS transport=ok atc=skipped aunit=skipped notchecked=1",
        ]
    );
    assert!(report.passed);
}

#[test]
fn gate_counts_unrunnable_and_missing_objects_as_not_checked_and_passes() {
    // Case 1: a held interface, a passing program and a program that is not in TADIR.
    let mut replies = request_rows(&[
        "DEVK900001|R3TR|INTF|ZIF_GATE",
        "DEVK900001|R3TR|PROG|ZGATE_A",
        "DEVK900001|R3TR|PROG|ZGATE_GONE",
    ]);
    replies.extend(query("TADIR", "OBJ_NAME", &["ZIF_GATE"]));
    replies.extend(query("TADIR", "OBJ_NAME", &["ZGATE_A"]));
    // object_conflicts: one named scan per owner type (INTF, PROG) and one pattern scan.
    replies.extend(join(&[]));
    replies.extend(join(&[]));
    replies.extend(join(&[]));
    replies.extend(query("E071K", K6, &[]));
    replies.extend(query("E071", T2, &[]));
    replies.extend(query("E071K_STR", L5, &[]));
    replies.extend(query("DWINACTIV", DWINACTIV, &[]));

    let mut transport = ScriptedTransport::replies(replies);
    let transport_report = transport_gate(&mut transport, TR, &Policies::default()).unwrap();
    transport.assert_finished();

    let mut plan_transport = ScriptedTransport::replies(vec![
        sheet("TRKORR", &["DEVK900001"]),
        sheet(
            "PGMID OBJECT OBJ_NAME",
            &[
                "R3TR|INTF|ZIF_GATE",
                "R3TR|PROG|ZGATE_A",
                "R3TR|PROG|ZGATE_GONE",
            ],
        ),
        sheet("NAME SUBC", &["ZGATE_A|1", "ZGATE_GONE|1"]),
    ]);
    let plan = plan_unit(&mut plan_transport, TR).unwrap();
    plan_transport.assert_finished();

    let mut run_transport =
        ScriptedTransport::replies(vec![ok(""), Ok(Response::text(404, "")), ok(ONE_METHOD)]);
    let report = run_unit(&mut run_transport, &transport_report, &plan);
    run_transport.assert_finished();

    assert!(report.text.contains("NOT-CHECKED R3TR PROG ZGATE_GONE"));
    assert!(report.text.contains("NOT-CHECKED INTF ZIF_GATE"));
    assert!(report.text.contains("NOT-CHECKED PROG ZGATE_GONE"));
    assert!(!report.text.contains("== PROG ZGATE_GONE =="));
    assert!(
        report
            .text
            .ends_with("GATE: PASS transport=ok atc=skipped aunit=1ok/0failed notchecked=2")
    );
    assert_eq!(
        after_summary(&report.text),
        [
            "NOT-CHECKED INTF ZIF_GATE",
            "NOT-CHECKED PROG ZGATE_GONE",
            "== AUNIT ==",
            "== PROG ZGATE_A ==",
            "TESTS: 1 methods, 0 alerts",
            "AUNIT: ACTIVE",
            "SUMMARY: 1 OK, 0 FAILED",
            "GATE: PASS transport=ok atc=skipped aunit=1ok/0failed notchecked=2",
        ]
    );
    assert!(report.passed);

    // Case 2: the request holds only the missing program.
    let mut replies = request_rows(&["DEVK900001|R3TR|PROG|ZGATE_GONE"]);
    replies.extend(query("TADIR", "OBJ_NAME", &[]));
    replies.extend(query("E071K", K6, &[]));
    replies.extend(query("E071", T2, &[]));
    replies.extend(query("E071K_STR", L5, &[]));

    let mut transport = ScriptedTransport::replies(replies);
    let transport_report = transport_gate(&mut transport, TR, &Policies::default()).unwrap();
    transport.assert_finished();

    let mut plan_transport = ScriptedTransport::replies(vec![
        sheet("TRKORR", &["DEVK900001"]),
        sheet("PGMID OBJECT OBJ_NAME", &["R3TR|PROG|ZGATE_GONE"]),
        sheet("NAME SUBC", &["ZGATE_GONE|1"]),
    ]);
    let plan = plan_unit(&mut plan_transport, TR).unwrap();
    plan_transport.assert_finished();

    let mut run_transport = ScriptedTransport::replies(vec![Ok(Response::text(404, ""))]);
    let report = run_unit(&mut run_transport, &transport_report, &plan);
    run_transport.assert_finished();

    assert!(!report.text.contains("== AUNIT =="));
    assert_eq!(
        after_summary(&report.text),
        [
            "NOT-CHECKED PROG ZGATE_GONE",
            "W: no PROG, CLAS or FUGR object (Z/Y) to test",
            "GATE: PASS transport=ok atc=skipped aunit=skipped notchecked=1",
        ]
    );
    assert!(report.passed);
}

#[test]
fn gate_fails_the_unit_section_of_a_request_over_the_object_cap_without_a_run() {
    let names: Vec<String> = (1..=101).map(|index| format!("ZGATE_{index:03}")).collect();
    let rows: Vec<String> = names
        .iter()
        .map(|name| format!("DEVK900001|R3TR|PROG|{name}"))
        .collect();
    let rows: Vec<&str> = rows.iter().map(String::as_str).collect();
    let mut replies = request_rows(&rows);

    // owners reads TADIR in chunks of 30 names.
    for chunk in names.chunks(30) {
        let chunk: Vec<&str> = chunk.iter().map(String::as_str).collect();
        replies.extend(query("TADIR", "OBJ_NAME", &chunk));
    }
    // object_conflicts: 4 named scans of 30 names and 6 pattern scans of 20 patterns.
    for _ in 0..4 {
        replies.extend(join(&[]));
    }
    for _ in 0..6 {
        replies.extend(join(&[]));
    }
    replies.extend(query("E071K", K6, &[]));
    replies.extend(query("E071", T2, &[]));
    replies.extend(query("E071K_STR", L5, &[]));
    // inactive_objects reads DWINACTIV in chunks of 20 patterns.
    for _ in 0..6 {
        replies.extend(query("DWINACTIV", DWINACTIV, &[]));
    }

    let mut transport = ScriptedTransport::replies(replies);
    let transport_report = transport_gate(&mut transport, TR, &Policies::default()).unwrap();
    transport.assert_finished();

    let e071_rows: Vec<String> = names
        .iter()
        .map(|name| format!("R3TR|PROG|{name}"))
        .collect();
    let e071_rows: Vec<&str> = e071_rows.iter().map(String::as_str).collect();
    let mut plan_replies = vec![
        sheet("TRKORR", &["DEVK900001"]),
        sheet("PGMID OBJECT OBJ_NAME", &e071_rows),
    ];
    // includes_among reads TRDIR in chunks of 30 names.
    for chunk in names.chunks(30) {
        let entries: Vec<String> = chunk.iter().map(|name| format!("{name}|1")).collect();
        let entries: Vec<&str> = entries.iter().map(String::as_str).collect();
        plan_replies.push(sheet("NAME SUBC", &entries));
    }
    let mut plan_transport = ScriptedTransport::replies(plan_replies);
    let plan = plan_unit(&mut plan_transport, TR).unwrap();
    plan_transport.assert_finished();

    let mut run_transport = ScriptedTransport::replies(Vec::new());
    let report = run_unit(&mut run_transport, &transport_report, &plan);
    run_transport.assert_finished();
    assert!(run_transport.calls.is_empty());

    assert_eq!(
        after_summary(&report.text),
        [
            "== AUNIT ==",
            "REJECTED: 101 objects found; a batch runs at most 100: narrow the package or request",
            "GATE: FAIL transport=ok atc=skipped aunit=failed notchecked=0",
        ]
    );
    assert!(!report.passed);
}
