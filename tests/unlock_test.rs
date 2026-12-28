//! The `unlock` snippet and the per-row outcome of its run, against fakes only.
use abapreach::domain::Outcome;
use abapreach::operation::locks::OwnLock;
use abapreach::operation::run::{RunResult, Verdict};
use abapreach::operation::run_snippet::{self, MAX_LINE};
use abapreach::operation::unlock::{UnlockPlan, outcome, plan, snippet};

fn own(gname: &str, garg: &str, gtime: &str) -> OwnLock {
    OwnLock {
        gname: gname.to_owned(),
        garg: garg.to_owned(),
        gmode: "X".to_owned(),
        gusr: "HOLD".to_owned(),
        gusrvb: "UPD".to_owned(),
        gobj: "OBJ".to_owned(),
        gclient: "1".to_owned(),
        guname: "OWN1".to_owned(),
        gtdate: "20261225".to_owned(),
        gttime: gtime.to_owned(),
    }
}

fn planned(name: &str, rows: Vec<OwnLock>) -> UnlockPlan {
    let result = plan("DEV_100", name, rows).expect("plan");
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    result.plan
}

fn line_of(row: &OwnLock) -> String {
    format!(
        "{} {} mode {} since 2026-12-25 00:00:00",
        row.gname, row.garg, row.gmode
    )
}

fn run_result(stdout: &str, stderr: &str, exit: i32, verdict: Option<Verdict>) -> RunResult {
    RunResult {
        outcome: Outcome {
            status: None,
            exit,
            stdout: stdout.to_owned(),
            stderr: stderr.to_owned(),
        },
        failure: None,
        fallback_allowed: false,
        detail: None,
        plan: None,
        facts: None,
        verdict,
    }
}

fn value_block(gname: &str, garg: &str, gtime: &str) -> String {
    [
        "ls_plan = VALUE ty_plan(".to_owned(),
        format!("    GNAME = '{gname}'"),
        format!("    GARG = '{garg}'"),
        "    GMODE = 'X'".to_owned(),
        "    GUSR = 'HOLD'".to_owned(),
        "    GUSRVB = 'UPD'".to_owned(),
        "    GOBJ = 'OBJ'".to_owned(),
        "    GCLIENT = '1'".to_owned(),
        "    GUNAME = 'OWN1'".to_owned(),
        "    GTDATE = '20261225'".to_owned(),
        format!("    GTTIME = '{gtime}' )."),
        "APPEND ls_plan TO lt_plan.".to_owned(),
    ]
    .join("\n")
}

#[test]
fn the_unlock_snippet_deletes_only_live_rows_that_equal_a_plan_row() {
    let plan = planned(
        "ztest",
        vec![
            own("TRDIR", "ZTEST'PROG", "000000"),
            own("MARA", "ZTEST_OTHER", "010203"),
        ],
    );
    let text = snippet(&plan).expect("snippet");
    let checked = run_snippet::check(&text).expect("snippet rules");
    assert_eq!(checked.join("\n"), text.trim_end_matches('\n'));
    for block in [
        value_block("TRDIR", "ZTEST''PROG", "000000"),
        value_block("MARA", "ZTEST_OTHER", "010203"),
    ] {
        assert!(text.contains(&block), "{text}");
    }
    assert_eq!(text.matches("ls_plan = VALUE ty_plan(").count(), 2);
    assert!(text.contains("DATA lt_plan TYPE STANDARD TABLE OF ty_plan."));
    assert!(!text.contains("VALUE seqg3("));
    let read = concat!(
        "CLEAR: lt_live, lv_subrc.\n",
        "CALL FUNCTION 'ENQUEUE_READ'\n",
        "  EXPORTING\n",
        "    guname = sy-uname\n",
        "  IMPORTING\n",
        "    subrc = lv_subrc\n",
        "  TABLES\n",
        "    enq = lt_live\n",
        "  EXCEPTIONS\n",
        "    OTHERS = 1.\n",
        "IF sy-subrc <> 0 OR lv_subrc <> 0.\n",
    );
    assert_eq!(text.matches(read).count(), 2);
    let after: Vec<&str> = text.split(read).collect();
    let first = "  print( 'UNLOCK_FIRST_READ_FAILED nothing was removed' ).\n  RETURN.";
    assert!(after[1].starts_with(first));
    let unknown = "  LOOP AT lt_plan INTO ls_plan.\n    lv_row = sy-tabix.\n    print( |UNLOCK { lv_row } UNKNOWN| ).";
    assert!(after[2].starts_with(&format!("{unknown}\n  ENDLOOP.\n  RETURN.\nENDIF.")));
    assert!(text.contains("APPEND ls_live TO lt_delete."));
    assert!(!text.contains("APPEND ls_plan TO lt_delete."));
    let guard = concat!(
        "IF lt_delete IS NOT INITIAL.\n",
        "  CALL FUNCTION 'ENQUE_DELETE'\n",
        "    IMPORTING\n",
        "      subrc = lv_subrc\n",
        "    TABLES\n",
        "      enq = lt_delete.",
    );
    assert!(text.contains(guard), "{text}");
    let before_append = text
        .split("APPEND ls_live TO lt_delete.")
        .next()
        .expect("append");
    let guard_if = &before_append[before_append
        .rfind("    IF ls_live-gname = ls_plan-gname")
        .expect("guard if")..];
    assert!(text.contains("gname TYPE string, garg TYPE string, gmode TYPE string, gusr TYPE string, gusrvb TYPE string,"));
    assert!(text.contains("gobj TYPE string, gclient TYPE string, guname TYPE string, gtdate TYPE string, gttime TYPE string,"));
    for field in [
        "gname", "garg", "gmode", "gusr", "gusrvb", "gobj", "gclient", "guname", "gtdate", "gttime",
    ] {
        assert!(
            guard_if.contains(&format!("ls_live-{field} = ls_plan-{field}")),
            "{field}"
        );
    }
    assert!(guard_if.contains("IF lv_found = abap_true."), "{guard_if}");
    let guard_at = text.find("IF lt_delete IS NOT INITIAL.").expect("guard");
    let delete_at = text.find("CALL FUNCTION 'ENQUE_DELETE'").expect("delete");
    let second_read = delete_at + text[delete_at..].find(read).expect("second read");
    assert!(guard_at < delete_at && delete_at < second_read);
    for line in text.lines().filter(|line| line.contains("print(")) {
        assert!(
            !line.contains("ZTEST") && !line.contains("HOLD") && !line.contains("OWN1"),
            "{line}"
        );
    }

    let long = format!("ZTEST{}", "a".repeat(233));
    assert_eq!(long.chars().count(), 238);
    let plan = planned("ztest", vec![own("TRDIR", &long, "000000")]);
    let text = snippet(&plan).expect("snippet");
    let checked = run_snippet::check(&text).expect("snippet rules");
    let value_line = format!("    GARG = '{long}'");
    assert!(value_line.chars().count() <= MAX_LINE);
    assert!(checked.iter().any(|line| line == &value_line), "{text}");

    let mut edited = plan;
    edited.rows[0].gmode = "X ".to_owned();
    assert!(snippet(&edited).is_err_and(|e| e.ends_with("GMODE is not a safe literal")));
}

#[test]
fn the_unlock_snippet_says_unlocked_only_for_a_deleted_row_that_is_no_longer_read() {
    let plan = planned("ztest", vec![own("TRDIR", "ZTEST_PROG", "000000")]);
    let text = snippet(&plan).expect("snippet");
    let block = concat!(
        "  IF lv_passed = abap_true AND lv_still = abap_false.\n",
        "    print( |UNLOCK { lv_row } UNLOCKED| ).\n",
        "  ELSEIF lv_passed = abap_true.\n",
        "    print( |UNLOCK { lv_row } STILL_LOCKED| ).\n",
        "  ELSE.\n",
        "    print( |UNLOCK { lv_row } GONE_OR_CHANGED| ).\n",
        "  ENDIF.",
    );
    assert!(text.contains(block), "{text}");
}

#[test]
fn each_unlock_row_reports_what_the_two_reads_saw() {
    let plan = planned(
        "ztest",
        vec![
            own("TRDIR", "ZTEST_A", "000000"),
            own("TRDIR", "ZTEST_B", "000000"),
            own("TRDIR", "ZTEST_C", "000000"),
        ],
    );
    let leftover = "RUNNER_LEFTOVER: YCL_ABAPREACH_RUN_AAAAAAAA (temporary, $TMP, post via ADT HTTP, left in SAP)\n\
W: delete the class later";
    let interrupt = "CANCELED: interrupted after the run may still go on";
    let cases = [
        (
            "three row outcomes with a non-zero delete subrc",
            "UNLOCK_DELETE_SUBRC 1\nUNLOCK 1 UNLOCKED\nUNLOCK 2 GONE_OR_CHANGED\nUNLOCK 3 STILL_LOCKED",
            "",
            0,
            ["UNLOCKED", "GONE_OR_CHANGED", "STILL_LOCKED"],
            1,
            Some("UNLOCK_DELETE_SUBRC 1"),
        ),
        (
            "all unlocked with exit 0 keeps exit 0",
            "UNLOCK 1 UNLOCKED\nUNLOCK 2 UNLOCKED\nUNLOCK 3 UNLOCKED",
            "",
            0,
            ["UNLOCKED"; 3],
            0,
            None,
        ),
        (
            "all unlocked with a leftover class keeps its outcomes and exit 1",
            "UNLOCK 1 UNLOCKED\nUNLOCK 2 UNLOCKED\nUNLOCK 3 UNLOCKED",
            leftover,
            1,
            ["UNLOCKED"; 3],
            1,
            None,
        ),
        (
            "all unlocked with an interrupt keeps its outcomes and exit 130",
            "UNLOCK 1 UNLOCKED\nUNLOCK 2 UNLOCKED\nUNLOCK 3 UNLOCKED",
            interrupt,
            130,
            ["UNLOCKED"; 3],
            130,
            None,
        ),
    ];
    for (name, stdout, stderr, exit, statuses, expected_exit, extra) in cases {
        let run = outcome(&plan, &run_result(stdout, stderr, exit, Some(Verdict::Ran)));
        assert!(run.notes.is_empty(), "{name}");
        assert_eq!(run.outcome.stderr, stderr, "{name}");
        let result = run.outcome;
        let mut expected: Vec<String> = extra.map(str::to_owned).into_iter().collect();
        expected.extend(
            plan.rows
                .iter()
                .zip(statuses)
                .map(|(row, status)| format!("{status} {}", line_of(row))),
        );
        assert_eq!(result.stdout, expected.join("\n"), "{name}");
        assert_eq!(result.exit, expected_exit, "{name}");
    }
}

#[test]
fn an_unlock_run_that_cannot_answer_claims_no_removal() {
    let plan = planned(
        "ztest",
        vec![
            own("TRDIR", "ZTEST_A", "000000"),
            own("TRDIR", "ZTEST_B", "000000"),
        ],
    );
    let refused = "REJECTED: the classrun POST was refused: HTTP 403; the code did not run";
    // name, stdout, stderr, exit, verdict, text on stderr, statuses, expected exit, names locks, nothing removed, rollback note
    #[rustfmt::skip]
    let cases = [
        ("a refused run keeps its text on stderr and claims no row", "", refused, 1, Some(Verdict::Refused), Some(refused), ["", ""], 1, false, false, false),
        ("a run without a verdict keeps its text on stderr and claims no row", "", "STOP: the snippet did not compile", 2, None, Some("STOP: the snippet did not compile"), ["", ""], 2, false, false, false),
        ("an unknown run reports every row unknown", "UNLOCK 1 UNLOCKED\nUNLOCK 2 UNLOCKED", "RUN_UNKNOWN: the reply was lost; the code may have run\nW: connection reset", 1, Some(Verdict::Unknown), None, ["UNKNOWN", "UNKNOWN"], 1, true, false, true),
        ("a failed run keeps its output but every row is unknown", "UNLOCK 1 UNLOCKED\nUNLOCK 2 UNLOCKED", "RUN_FAILED: exception\nW: the work since the last COMMIT WORK was rolled back", 1, Some(Verdict::Failed), None, ["UNKNOWN", "UNKNOWN"], 1, true, false, true),
        ("a failed second read leaves every row unknown", "UNLOCK 1 UNKNOWN\nUNLOCK 2 UNKNOWN", "", 0, Some(Verdict::Ran), None, ["UNKNOWN", "UNKNOWN"], 1, true, false, false),
        ("a missing marker leaves that row unknown", "UNLOCK 1 UNLOCKED", "", 0, Some(Verdict::Ran), None, ["UNLOCKED", "UNKNOWN"], 1, true, false, false),
        ("a failed first read says nothing was removed", "UNLOCK_FIRST_READ_FAILED nothing was removed", "", 0, Some(Verdict::Ran), None, ["UNKNOWN", "UNKNOWN"], 1, true, true, false),
    ];
    for (
        name,
        stdout,
        stderr,
        exit,
        verdict,
        own_text,
        statuses,
        expected_exit,
        names_locks,
        nothing_removed,
        rollback_note,
    ) in cases
    {
        let run = outcome(&plan, &run_result(stdout, stderr, exit, verdict));
        let result = run.outcome;
        if let Some(text) = own_text {
            assert_eq!(result.stdout, "", "{name}");
            assert_eq!(result.stderr, text, "{name}");
            assert!(run.notes.is_empty(), "{name}");
            assert!(
                !result.stdout.contains("ZTEST_A")
                    && !result.stdout.contains("ZTEST_B")
                    && !result.stderr.contains("ZTEST_A")
                    && !result.stderr.contains("ZTEST_B"),
                "{name}"
            );
            assert_eq!(result.exit, expected_exit, "{name}");
            continue;
        }
        assert_eq!(result.stderr, stderr, "{name}");
        let expected: Vec<String> = plan
            .rows
            .iter()
            .zip(statuses)
            .map(|(row, status)| format!("{status} {}", line_of(row)))
            .collect();
        assert_eq!(result.stdout, expected.join("\n"), "{name}");
        assert_eq!(result.exit, expected_exit, "{name}");
        let combined = format!("{}\n{}", result.stdout, run.notes.join("\n"));
        let rollback = "W: a lock removal is not rolled back; check with locks --name ztest";
        if rollback_note {
            assert_eq!(run.notes, [rollback.to_owned()], "{name}");
        } else {
            assert!(
                run.notes
                    .iter()
                    .all(|line| !line.contains("not rolled back")),
                "{name}: {:?}",
                run.notes
            );
        }
        assert_eq!(
            combined.contains("locks --name ztest"),
            names_locks,
            "{name}: {combined}"
        );
        assert_eq!(
            combined.contains("nothing was removed"),
            nothing_removed,
            "{name}: {combined}"
        );
    }
}
