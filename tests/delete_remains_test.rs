//! `delete CLAS <NAME> --remains`, the planning half: guards, gate, snippet, simulate and bound.
mod common;
use abapreach::backend::BackendKind;
use abapreach::cli::DeleteTarget;
use abapreach::config::Connection;
use abapreach::domain::Outcome;
use abapreach::operation::delete::{self, Context, DeleteReport, DeleteStatus, Plan};
use abapreach::operation::delete_adt::Opener;
use abapreach::operation::delete_remains::{
    GATE_PREVIEWS, MAX_REMAINS_ROWS, RemainsDelete, RemainsEnv, SESSION_PREVIEWS,
    SIMULATE_PREVIEWS, batch_snippet,
};
use abapreach::operation::deploy::CancelFlag;
use abapreach::operation::run::{RunResult, Verdict};
use abapreach::operation::run_snippet::{self, MAX_LINE};
use abapreach::policy::{Policies, Terminal};
use abapreach::transport::{Response, SadtTransport, TransportError};
use common::{ScriptedTransport, preview};
use sha2::{Digest, Sha256};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
type Reply = Result<Response, TransportError>;
fn include(class: &str, suffix: &str) -> String {
    format!("{class:=<30}{suffix}")
}
fn gate(name: &str, spec: &str, repo: &[&str], trdir: &[&str]) -> Vec<Reply> {
    let none: &[Option<&str>] = &[];
    let one = [Some(name)];
    let (dir, flag, alive) = (spec.contains('D'), spec.contains('F'), spec.contains('A'));
    // A flagged TADIR row is still a row: `directory_row` reads DELFLAG itself, so the fake
    // answers the row with DELFLAG = 'X' and lets the production rule decide.
    let (s, k, p): (&[_], &[_], &[_]) = if dir {
        (&one, &[Some("CLAS")], &[Some("R3TR")])
    } else {
        (none, none, none)
    };
    let f: &[Option<&str>] = if dir && flag { &[Some("X")] } else { s };
    let tadir = preview(&[("PGMID", p), ("OBJECT", k), ("OBJ_NAME", s), ("DELFLAG", f)]);
    let seo = preview(&[("CLSNAME", if alive { &one } else { none })]);
    let r: Vec<String> = repo.iter().map(|x| include(name, x)).collect();
    let d: Vec<String> = trdir.iter().map(|x| include(name, x)).collect();
    let rv: Vec<Option<&str>> = r.iter().map(|x| Some(x.as_str())).collect();
    let dv: Vec<Option<&str>> = d.iter().map(|x| Some(x.as_str())).collect();
    vec![
        Ok(Response::text(200, tadir)),
        Ok(Response::text(200, seo)),
        Ok(Response::text(200, preview(&[("PROGNAME", &rv)]))),
        Ok(Response::text(200, preview(&[("NAME", &dv)]))),
    ]
}
fn sim() -> Vec<Reply> {
    let t000 = preview(&[
        ("CCCATEGORY", &[Some("C")]),
        ("CCCORACTIV", &[Some("1")]),
        ("CCNOCLIIND", &[None]),
    ]);
    let trn = preview(&[("EDITFLAG", &[Some("X")])]);
    vec![
        Ok(Response::text(200, t000.clone())),
        Ok(Response::text(200, t000)),
        Ok(Response::text(200, trn)),
    ]
}
fn context_of<'a>(connection: &'a Connection, policies: &'a Policies) -> Context<'a> {
    Context {
        conn: &connection.id,
        user: &connection.user,
        policies,
        confirmer: &Terminal,
    }
}
fn simulate(backend: &mut RemainsDelete<'_>, texts: &[&str]) -> Result<DeleteReport, String> {
    let connection = Connection::test_insecure();
    let policies = Policies::default();
    let targets: Vec<DeleteTarget> = texts.iter().map(|t| t.parse().expect("target")).collect();
    delete::simulate(backend, &context_of(&connection, &policies), &targets, None)
}
fn plan_run(replies: Vec<Reply>, texts: &[&str]) -> (ScriptedTransport, DeleteReport) {
    let mut transport = ScriptedTransport::replies(replies);
    let connection = Connection::test_insecure();
    let env = RemainsEnv::of(&connection, BackendKind::RfcSadt, CancelFlag::new());
    let mut backend = RemainsDelete::new(&mut transport, env);
    let report = simulate(&mut backend, texts).expect("simulate");
    (transport, report)
}
fn row_output(stdout: &str, name: &str) -> String {
    let header = format!(" {name} ==");
    let mut lines = stdout
        .lines()
        .skip_while(|l| !(l.starts_with("== ") && l.ends_with(&header)));
    lines.next();
    lines
        .take_while(|l| !l.starts_with("== "))
        .collect::<Vec<_>>()
        .join("\n")
}
fn snippet_from(stdout: &str) -> String {
    let mut lines = stdout.lines().skip_while(|l| *l != "SNIPPET:");
    lines.next();
    let code: Vec<&str> = lines
        .take_while(|l| l.starts_with("  "))
        .map(|l| &l[2..])
        .collect();
    code.join("\n") + "\n"
}
fn sha256(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
fn count(transport: &ScriptedTransport, needle: &str) -> usize {
    transport
        .calls
        .iter()
        .filter(|r| String::from_utf8_lossy(&r.body).contains(needle))
        .count()
}
fn has(text: &str, needles: &[&str]) {
    for needle in needles {
        assert!(text.contains(needle), "missing {needle:?} in {text}");
    }
}
#[test]
fn names_that_fail_a_guard_are_never_sent() {
    let mut replies = gate("ZCL_A", "D", &["CM001"], &[]);
    replies.extend(sim());
    let (transport, report) = plan_run(
        replies,
        &["CLAS:YCL_UTILS_X", "CLAS:CL_STANDARD", "CLAS:ZCL_A"],
    );
    for call in &transport.calls {
        let body = String::from_utf8_lossy(&call.body);
        assert!(
            !body.contains("YCL_UTILS_X") && !body.contains("CL_STANDARD"),
            "{body}"
        );
    }
    let text = &report.outcome.stdout;
    has(
        text,
        &[
            "Self-guard: CLAS YCL_UTILS_X belongs to this deploy tool; delete rejected",
            "CLAS CL_STANDARD is outside the Z/Y scope",
        ],
    );
    has(
        &row_output(text, "ZCL_A"),
        &[
            "DELETE_SIM: SIMULATED_OK",
            &format!("WILL REMOVE {}", include("ZCL_A", "CM001")),
        ],
    );
    assert_eq!(report.plan.expect("plan").objects.len(), 1);
    let (transport, report) = plan_run(vec![], &["CLAS:YCL_UTILS_X", "CLAS:CL_STANDARD"]);
    assert!(transport.calls.is_empty());
    assert_eq!(report.outcome.exit, 1);
    assert_eq!(report.plan.expect("plan").objects.len(), 0);
}
#[test]
fn a_class_that_still_exists_is_rejected() {
    let (transport, report) = plan_run(
        gate("ZCL_ALIVE", "DA", &["CM001"], &[]),
        &["CLAS:ZCL_ALIVE"],
    );
    has(
        &row_output(&report.outcome.stdout, "ZCL_ALIVE"),
        &[
            "ERROR: CLAS ZCL_ALIVE still exists; --remains removes only the remains of a half-deleted class; delete it without --remains",
            "DELETE_SIM: REJECTED",
        ],
    );
    assert_eq!(transport.calls.len(), GATE_PREVIEWS);
    assert_eq!(count(&transport, "TRNSPACE"), 0);
    assert_eq!(report.plan.expect("plan").objects.len(), 0);
}
#[test]
fn an_include_read_at_its_row_cap_is_rejected() {
    let many = ["CM001"; 100];
    let (transport, report) = plan_run(gate("ZCL_CAP", "", &many, &[]), &["CLAS:ZCL_CAP"]);
    has(
        &row_output(&report.outcome.stdout, "ZCL_CAP"),
        &[
            "DELETE_SIM: REJECTED",
            "row limit of 100",
            "would not be exact",
        ],
    );
    assert_eq!(transport.calls.len(), GATE_PREVIEWS);
    assert_eq!(report.plan.expect("plan").objects.len(), 0);
}
#[test]
fn a_tadir_row_with_includes_is_planned_and_without_includes_is_half_deleted() {
    let mut replies = gate("ZCL_A", "D", &["CM001"], &[]);
    replies.extend(gate("ZCL_B", "D", &[], &[]));
    replies.extend(gate("ZCL_C", "", &[], &[]));
    replies.extend(gate("ZCL_D", "DF", &[], &[]));
    replies.extend(sim());
    let (_, report) = plan_run(
        replies,
        &["CLAS:ZCL_A", "CLAS:ZCL_B", "CLAS:ZCL_C", "CLAS:ZCL_D"],
    );
    let out = &report.outcome.stdout;
    has(
        &row_output(out, "ZCL_A"),
        &[
            "DELETE_SIM: SIMULATED_OK",
            &format!("WILL REMOVE {}", include("ZCL_A", "CM001")),
        ],
    );
    has(
        &row_output(out, "ZCL_B"),
        &[
            "DELETE_SIM: HALF_DELETED",
            "CLAS ZCL_B is half-deleted: object directory entry (TADIR); ABAPReach cannot remove a half-deleted object yet; ask your SAP administrator to remove the remains",
        ],
    );
    let c = row_output(out, "ZCL_C");
    has(&c, &["DELETE_SIM: NOT_FOUND"]);
    assert!(!c.contains("HALF_DELETED"));
    has(&row_output(out, "ZCL_D"), &["DELETE_SIM: NOT_FOUND"]);
    let plan = report.plan.expect("plan");
    assert_eq!(
        (plan.objects.len(), plan.objects[0].1.as_str()),
        (1, "ZCL_A")
    );
}
#[test]
fn a_trdir_only_include_is_planned() {
    let inc = include("ZCL_T", "CU");
    let mut replies = gate("ZCL_T", "", &[], &["CU"]);
    replies.extend(sim());
    let (_, report) = plan_run(replies, &["CLAS:ZCL_T"]);
    has(
        &row_output(&report.outcome.stdout, "ZCL_T"),
        &["DELETE_SIM: SIMULATED_OK", &format!("WILL REMOVE {inc}")],
    );
    assert!(snippet_from(&report.outcome.stdout).contains(&format!("= '{inc}'")));
    assert_eq!(report.plan.expect("plan").objects.len(), 1);
}
#[test]
fn the_snippet_text_forces_used_includes_and_passes_the_snippet_rules_for_two_includes() {
    let (cm, cp) = (include("ZCL_TWO", "CM001"), include("ZCL_TWO", "CP"));
    let mut replies = gate("ZCL_TWO", "", &["CM001", "CP"], &[]);
    replies.extend(sim());
    let (_, report) = plan_run(replies, &["CLAS:ZCL_TWO"]);
    let text = snippet_from(&report.outcome.stdout);
    assert_eq!(
        text,
        batch_snippet(&[("ZCL_TWO".to_owned(), vec![cm.clone(), cp.clone()])])
    );
    assert_eq!(
        run_snippet::check(&text).expect("snippet rules").join("\n"),
        text.trim_end_matches('\n')
    );
    for name in [&cm, &cp] {
        assert_eq!(
            text.lines()
                .filter(|l| l.contains("program") && l.ends_with(&format!("= '{name}'")))
                .count(),
            1
        );
    }
    assert_eq!(text.matches("force_delete_used_includes = 'X'").count(), 2);
    for banned in ["tadir_devclass", "corrnumber", "DATA"] {
        assert!(!text.contains(banned));
    }
    assert!(text.lines().all(|l| l.chars().count() <= MAX_LINE));
}
#[test]
fn the_generated_not_removed_line_embeds_the_expressions_in_single_braces() {
    let inc = include("ZCL_BR", "CM001");
    let text = batch_snippet(&[("ZCL_BR".to_owned(), vec![inc.clone()])]);
    let line = text
        .lines()
        .find(|l| l.contains("NOT_REMOVED"))
        .expect("failure line");
    // ABAP string templates embed an expression in single braces; doubled braces would not compile.
    assert_eq!(
        line,
        format!(
            "print( COND string( WHEN sy-subrc = 0 THEN |REMOVED {inc}| ELSE |NOT_REMOVED {inc}: \
             RS_DELETE_PROGRAM sy-subrc {{ sy-subrc }} message {{ sy-msgid }} {{ sy-msgno }}| ) )."
        )
    );
    assert!(!text.contains("{{"), "doubled braces are not ABAP: {text}");
}
#[test]
fn a_batch_runs_one_simulate_and_shares_one_hash() {
    let mut replies = gate("ZCL_A", "", &["CM001"], &[]);
    replies.extend(gate("ZCL_B", "", &["CP"], &[]));
    replies.extend(sim());
    let (transport, report) = plan_run(replies, &["CLAS:ZCL_A", "CLAS:ZCL_B"]);
    let snippet = batch_snippet(&[
        ("ZCL_A".to_owned(), vec![include("ZCL_A", "CM001")]),
        ("ZCL_B".to_owned(), vec![include("ZCL_B", "CP")]),
    ]);
    let hash = sha256(&snippet);
    let plan = report.plan.expect("plan");
    assert_eq!(count(&transport, "TRNSPACE"), 1);
    assert_eq!(transport.calls.len(), 2 * GATE_PREVIEWS + SIMULATE_PREVIEWS);
    assert_eq!(plan.objects.len(), 2);
    assert!(
        plan.objects
            .iter()
            .all(|(_, _, recorded)| recorded == &hash)
    );
    assert_eq!(plan.tr, None);
    assert_eq!(report.outcome.stdout.matches("SNIPPET:").count(), 1);
    assert!(row_output(&report.outcome.stdout, "ZCL_A").contains("SNIPPET:"));
    assert!(!row_output(&report.outcome.stdout, "ZCL_B").contains("SNIPPET:"));
}
#[test]
fn a_batch_over_the_bound_stops_before_any_request() {
    let mut all = gate("ZCL_A", "", &["CM001"], &[]);
    let mut texts = vec!["CLAS:ZCL_A".to_owned()];
    for i in 1..=7 {
        all.extend(gate(&format!("ZCL_FILL{i:02}"), "", &[], &[]));
        texts.push(format!("CLAS:ZCL_FILL{i:02}"));
    }
    all.extend(sim());
    let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
    let (transport, report) = plan_run(all, &refs);
    assert_eq!(
        (
            SESSION_PREVIEWS,
            SIMULATE_PREVIEWS,
            GATE_PREVIEWS,
            MAX_REMAINS_ROWS
        ),
        (35, 3, 4, 8)
    );
    assert_eq!(
        (transport.calls.len(), report.outcome.exit),
        (SESSION_PREVIEWS, 1)
    );
    assert_eq!(report.plan.expect("plan").objects.len(), 1);
    texts.push("CLAS:ZCL_FILL08".to_owned());
    let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
    let mut transport = ScriptedTransport::replies(vec![]);
    let connection = Connection::test_insecure();
    let env = RemainsEnv::of(&connection, BackendKind::RfcSadt, CancelFlag::new());
    let mut backend = RemainsDelete::new(&mut transport, env);
    let targets: Vec<DeleteTarget> = refs.iter().map(|t| t.parse().expect("target")).collect();
    let policies = Policies::default();
    let path = tempfile::tempdir()
        .expect("temp dir")
        .path()
        .join("plan.json");
    let outcome: Outcome = delete::run_until(
        &mut backend,
        &context_of(&connection, &policies),
        &targets,
        None,
        true,
        &path,
        &mut || false,
    );
    assert!(transport.calls.is_empty());
    assert_eq!(outcome.exit, 2);
    assert_eq!(
        outcome.stderr.trim(),
        "STOP: --remains takes at most 8 classes per command; split the batch"
    );
}
#[test]
fn a_reused_backend_plans_and_simulates_the_next_batch() {
    let (a, b) = (include("ZCL_A", "CM001"), include("ZCL_B", "CM001"));
    let mut replies = gate("ZCL_A", "", &["CM001"], &[]);
    replies.extend(sim());
    replies.extend(gate("ZCL_B", "", &["CM001"], &[]));
    replies.extend(sim());
    let mut transport = ScriptedTransport::replies(replies);
    let connection = Connection::test_insecure();
    let env = RemainsEnv::of(&connection, BackendKind::RfcSadt, CancelFlag::new());
    let mut backend = RemainsDelete::new(&mut transport, env);
    let first = simulate(&mut backend, &["CLAS:ZCL_A"]).expect("first batch");
    has(
        &row_output(&first.outcome.stdout, "ZCL_A"),
        &[&format!("WILL REMOVE {a}")],
    );
    assert_eq!(first.plan.expect("plan").objects.len(), 1);
    let second = simulate(&mut backend, &["CLAS:ZCL_B"]).expect("second batch");
    let row = row_output(&second.outcome.stdout, "ZCL_B");
    has(
        &row,
        &[
            "DELETE_SIM: SIMULATED_OK",
            &format!("WILL REMOVE {b}"),
            "SNIPPET:",
        ],
    );
    assert_eq!(second.plan.expect("plan").objects.len(), 1);
    assert_eq!(
        transport.calls.len(),
        2 * (GATE_PREVIEWS + SIMULATE_PREVIEWS)
    );
    assert_eq!(count(&transport, "TRNSPACE"), 2);
}

const CHECKED_NOT_YET: &str =
    "--remains cannot delete yet: the check before the run passed; nothing ran";

fn scripted_opener<'a>(scripts: Vec<Vec<Reply>>) -> (Rc<Cell<usize>>, Box<Opener<'a>>) {
    let calls = Rc::new(Cell::new(0));
    let queue = Rc::new(RefCell::new(VecDeque::from(scripts)));
    let count = Rc::clone(&calls);
    let opener: Box<Opener<'a>> =
        Box::new(move || -> Result<Box<dyn SadtTransport>, TransportError> {
            count.set(count.get() + 1);
            match queue.borrow_mut().pop_front() {
                Some(replies) => Ok(Box::new(ScriptedTransport::replies(replies))),
                None => Err(TransportError::Protocol("no session scripted".to_owned())),
            }
        });
    (calls, opener)
}

fn planned_batch(rows: &[(&str, &[&str])]) -> (Vec<(String, Vec<String>)>, String) {
    let planned: Vec<(String, Vec<String>)> = rows
        .iter()
        .map(|(name, suffixes)| {
            (
                (*name).to_owned(),
                suffixes
                    .iter()
                    .map(|suffix| include(name, suffix))
                    .collect(),
            )
        })
        .collect();
    let hash = sha256(&batch_snippet(&planned));
    (planned, hash)
}

fn plan_of(connection: &Connection, rows: &[(&str, &str)]) -> Plan {
    Plan {
        conn: connection.id.clone(),
        tr: None,
        objects: rows
            .iter()
            .map(|(name, hash)| ("CLAS".to_owned(), (*name).to_owned(), (*hash).to_owned()))
            .collect(),
        backends: Vec::new(),
    }
}

fn execute_with(
    backend: &mut RemainsDelete<'_>,
    connection: &Connection,
    texts: &[&str],
    plan: &Plan,
) -> DeleteReport {
    let policies = Policies::default();
    let targets: Vec<DeleteTarget> = texts.iter().map(|t| t.parse().expect("target")).collect();
    delete::execute(
        backend,
        &context_of(connection, &policies),
        &targets,
        None,
        plan,
    )
    .expect("delete")
}

struct Seen {
    report: DeleteReport,
    batch: ScriptedTransport,
    opens: Rc<Cell<usize>>,
}

fn check_batch(
    connection: &Connection,
    plan: &Plan,
    texts: &[&str],
    gate_replies: Vec<Reply>,
    with_opener: bool,
) -> Seen {
    let mut batch = ScriptedTransport::replies(gate_replies);
    let (opens, mut opener) = scripted_opener(vec![]);
    let report = if with_opener {
        let env = RemainsEnv::of(connection, BackendKind::RfcSadt, CancelFlag::new());
        let mut backend = RemainsDelete::new(&mut batch, env).with_open(&mut *opener);
        execute_with(&mut backend, connection, texts, plan)
    } else {
        let env = RemainsEnv::of(connection, BackendKind::RfcSadt, CancelFlag::new());
        let mut backend = RemainsDelete::new(&mut batch, env);
        execute_with(&mut backend, connection, texts, plan)
    };
    Seen {
        report,
        batch,
        opens,
    }
}

#[test]
fn a_self_guarded_row_in_the_plan_is_rejected_and_never_sent() {
    let connection = Connection::test_insecure();
    let plan = plan_of(&connection, &[("YCL_UTILS_X", "any-hash")]);
    let seen = check_batch(&connection, &plan, &["CLAS:YCL_UTILS_X"], vec![], true);
    has(
        &row_output(&seen.report.outcome.stdout, "YCL_UTILS_X"),
        &[
            "Self-guard: CLAS YCL_UTILS_X belongs to this deploy tool; delete rejected",
            "DELETE: REJECTED",
        ],
    );
    assert_eq!(seen.report.results[0].status, DeleteStatus::Rejected);
    assert!(seen.batch.calls.is_empty());
    assert_eq!(seen.opens.get(), 0);
}

#[test]
fn a_changed_batch_is_rejected_before_the_run() {
    let connection = Connection::test_insecure();
    let (_, hash) = planned_batch(&[("ZCL_A", &["CM001"])]);
    let plan = plan_of(&connection, &[("ZCL_A", &hash)]);
    let seen = check_batch(
        &connection,
        &plan,
        &["CLAS:ZCL_A"],
        gate("ZCL_A", "", &["CM001", "CP"], &[]),
        true,
    );
    has(
        &row_output(&seen.report.outcome.stdout, "ZCL_A"),
        &[
            "Plan changed since simulate; simulate again",
            "DELETE: REJECTED",
        ],
    );
    assert_eq!(seen.report.results[0].status, DeleteStatus::Rejected);
    assert_eq!(seen.batch.calls.len(), GATE_PREVIEWS);
    assert_eq!(seen.opens.get(), 0);
}

#[test]
fn a_row_whose_plan_hash_differs_from_the_batch_is_rejected() {
    let connection = Connection::test_insecure();
    let (_, hash) = planned_batch(&[("ZCL_A", &["CM001"]), ("ZCL_B", &["CP"])]);
    let plan = plan_of(&connection, &[("ZCL_A", &hash), ("ZCL_B", "other-hash")]);
    let mut replies = gate("ZCL_A", "", &["CM001"], &[]);
    replies.extend(gate("ZCL_B", "", &["CP"], &[]));
    let seen = check_batch(
        &connection,
        &plan,
        &["CLAS:ZCL_A", "CLAS:ZCL_B"],
        replies,
        true,
    );
    has(
        &row_output(&seen.report.outcome.stdout, "ZCL_A"),
        &[
            "Plan changed since simulate; simulate again",
            "DELETE: REJECTED",
        ],
    );
    has(
        &row_output(&seen.report.outcome.stdout, "ZCL_B"),
        &[
            "Plan changed since simulate; simulate again",
            "DELETE: REJECTED",
        ],
    );
    assert_eq!(seen.batch.calls.len(), 2 * GATE_PREVIEWS);
    assert_eq!(count(&seen.batch, "T000"), 0);
    assert_eq!(seen.opens.get(), 0);
}

#[test]
fn a_stale_first_row_hash_rejects_every_row_of_the_batch() {
    let connection = Connection::test_insecure();
    let (_, hash) = planned_batch(&[("ZCL_A", &["CM001"]), ("ZCL_B", &["CP"])]);
    let plan = plan_of(&connection, &[("ZCL_A", "stale-hash"), ("ZCL_B", &hash)]);
    let mut replies = gate("ZCL_A", "", &["CM001"], &[]);
    replies.extend(gate("ZCL_B", "", &["CP"], &[]));
    let seen = check_batch(
        &connection,
        &plan,
        &["CLAS:ZCL_A", "CLAS:ZCL_B"],
        replies,
        true,
    );
    for name in ["ZCL_A", "ZCL_B"] {
        let row = row_output(&seen.report.outcome.stdout, name);
        has(
            &row,
            &[
                "Plan changed since simulate; simulate again",
                "DELETE: REJECTED",
            ],
        );
        assert!(!row.contains(CHECKED_NOT_YET), "{row}");
    }
    assert_eq!(seen.batch.calls.len(), 2 * GATE_PREVIEWS);
    assert_eq!(seen.opens.get(), 0);
}

#[test]
fn a_valid_batch_runs_once_and_the_read_after_the_run_decides_each_row() {
    let connection = Connection::test_insecure();
    let (_, hash) = planned_batch(&[
        ("ZCL_A", &["CM001"]),
        ("ZCL_B", &["CP"]),
        ("ZCL_C", &["CM001"]),
    ]);
    let (inc_a, inc_b, inc_c) = (
        include("ZCL_A", "CM001"),
        include("ZCL_B", "CP"),
        include("ZCL_C", "CM001"),
    );
    let plan = plan_of(
        &connection,
        &[("ZCL_A", &hash), ("ZCL_B", &hash), ("ZCL_C", &hash)],
    );
    let mut gate_replies = gate("ZCL_A", "", &["CM001"], &[]);
    gate_replies.extend(gate("ZCL_B", "", &["CP"], &[]));
    // ZCL_C keeps its unflagged TADIR row and lists one include: the D-755 shape passes the check.
    gate_replies.extend(gate("ZCL_C", "D", &["CM001"], &[]));
    let mut read = gate("ZCL_A", "", &[], &[]);
    read.extend(gate("ZCL_B", "DF", &[], &[]));
    read.extend(gate("ZCL_C", "D", &["CM001"], &[]));
    let stdout = format!(
        "REMOVED {inc_a}\nREMOVED {inc_b}\nNOT_REMOVED {inc_c}: RS_DELETE_PROGRAM sy-subrc 4 message SR 001"
    );
    let seen = run_batch(
        &connection,
        &plan,
        &["CLAS:ZCL_A", "CLAS:ZCL_B", "CLAS:ZCL_C"],
        gate_replies,
        vec![read],
        run_outcome(&stdout, "", 0, Some(Verdict::Ran)),
    );
    assert_eq!((seen.runs.get(), seen.opens.get()), (1, 1));
    assert_eq!(seen.batch.calls.len(), 3 * GATE_PREVIEWS);
    assert_eq!(count(&seen.batch, "T000"), 0);
    assert_eq!(seen.report.results[0].status, DeleteStatus::Deleted);
    assert_eq!(seen.report.results[1].status, DeleteStatus::Deleted);
    assert_eq!(seen.report.results[2].status, DeleteStatus::HalfDeleted);
    has(
        &row_output(&seen.report.outcome.stdout, "ZCL_A"),
        &["DELETE: DELETED"],
    );
    has(
        &row_output(&seen.report.outcome.stdout, "ZCL_B"),
        &["DELETE: DELETED"],
    );
    has(
        &row_output(&seen.report.outcome.stdout, "ZCL_C"),
        &["DELETE: HALF_DELETED"],
    );
    let expected = format!(
        "CLAS ZCL_C is half-deleted: object directory entry (TADIR) and 1 class-pool includes \
         ({inc_c}); ABAPReach cannot remove a half-deleted object yet; ask your SAP administrator \
         to remove the remains"
    );
    assert_eq!(
        seen.report.results[2].reason.as_deref(),
        Some(expected.as_str())
    );
}

#[test]
fn a_batch_without_a_session_opener_is_rejected_before_the_run() {
    let connection = Connection::test_insecure();
    let (_, hash) = planned_batch(&[("ZCL_A", &["CM001"])]);
    let plan = plan_of(&connection, &[("ZCL_A", &hash)]);
    let seen = check_batch(
        &connection,
        &plan,
        &["CLAS:ZCL_A"],
        gate("ZCL_A", "", &["CM001"], &[]),
        false,
    );
    has(
        &row_output(&seen.report.outcome.stdout, "ZCL_A"),
        &[
            "--remains needs a session opener; nothing ran",
            "DELETE: REJECTED",
        ],
    );
    assert_eq!(seen.report.results[0].status, DeleteStatus::Rejected);
    assert_eq!(seen.batch.calls.len(), GATE_PREVIEWS);
    assert_eq!(seen.opens.get(), 0);
}

#[test]
fn a_member_the_check_rejects_rejects_every_row_of_the_batch() {
    let connection = Connection::test_insecure();
    let (_, hash) = planned_batch(&[("ZCL_A", &["CM001"]), ("ZCL_B", &["CP"])]);
    let plan = plan_of(&connection, &[("ZCL_A", &hash), ("ZCL_B", &hash)]);
    let mut replies = gate("ZCL_A", "", &["CM001"], &[]);
    replies.extend(gate("ZCL_B", "DA", &["CP"], &[]));
    let seen = check_batch(
        &connection,
        &plan,
        &["CLAS:ZCL_A", "CLAS:ZCL_B"],
        replies,
        true,
    );
    let expected = "the check before the run failed for CLAS ZCL_B: CLAS ZCL_B still exists; \
                    --remains removes only the remains of a half-deleted class; delete it without \
                    --remains; nothing ran";
    for name in ["ZCL_A", "ZCL_B"] {
        has(
            &row_output(&seen.report.outcome.stdout, name),
            &[expected, "DELETE: REJECTED"],
        );
    }
    assert_eq!(seen.report.results[0].status, DeleteStatus::Rejected);
    assert_eq!(seen.report.results[1].status, DeleteStatus::Rejected);
    assert_eq!(seen.batch.calls.len(), 2 * GATE_PREVIEWS);
    assert_eq!(seen.opens.get(), 0);
}

#[test]
fn a_reused_backend_checks_the_next_batch_again() {
    let connection = Connection::test_insecure();
    let (_, hash_a) = planned_batch(&[("ZCL_A", &["CM001"])]);
    let (_, hash_b) = planned_batch(&[("ZCL_B", &["CP"])]);
    let mut replies = gate("ZCL_A", "", &["CM001"], &[]);
    replies.extend(gate("ZCL_B", "", &["CP"], &[]));
    let mut batch = ScriptedTransport::replies(replies);
    let env = RemainsEnv::of(&connection, BackendKind::RfcSadt, CancelFlag::new());
    let (opens, mut opener) = scripted_opener(vec![
        gate("ZCL_A", "", &[], &[]),
        gate("ZCL_B", "", &[], &[]),
    ]);
    let mut run = |_: &str| run_outcome("", "", 0, Some(Verdict::Ran));
    let mut backend = RemainsDelete::new(&mut batch, env)
        .with_open(&mut *opener)
        .with_run(&mut run);
    let first = execute_with(
        &mut backend,
        &connection,
        &["CLAS:ZCL_A"],
        &plan_of(&connection, &[("ZCL_A", &hash_a)]),
    );
    let second = execute_with(
        &mut backend,
        &connection,
        &["CLAS:ZCL_B"],
        &plan_of(&connection, &[("ZCL_B", &hash_b)]),
    );
    drop(backend);
    for (report, name) in [(&first, "ZCL_A"), (&second, "ZCL_B")] {
        has(
            &row_output(&report.outcome.stdout, name),
            &["DELETE: DELETED"],
        );
        assert_eq!(report.results[0].status, DeleteStatus::Deleted);
    }
    assert_eq!(batch.calls.len(), 2 * GATE_PREVIEWS);
    assert_eq!(opens.get(), 2);
}

#[test]
fn a_conflicting_third_row_hash_rejects_every_row_before_the_run() {
    let connection = Connection::test_insecure();
    let (_, hash) = planned_batch(&[
        ("ZCL_A", &["CM001"]),
        ("ZCL_B", &["CP"]),
        ("ZCL_C", &["CM001"]),
    ]);
    let other = "0".repeat(64);
    let plan = plan_of(
        &connection,
        &[("ZCL_A", &hash), ("ZCL_B", &hash), ("ZCL_C", &other)],
    );
    let mut replies = gate("ZCL_A", "", &["CM001"], &[]);
    replies.extend(gate("ZCL_B", "", &["CP"], &[]));
    replies.extend(gate("ZCL_C", "D", &["CM001"], &[]));
    let seen = check_batch(
        &connection,
        &plan,
        &["CLAS:ZCL_A", "CLAS:ZCL_B", "CLAS:ZCL_C"],
        replies,
        true,
    );
    for (index, name) in ["ZCL_A", "ZCL_B", "ZCL_C"].iter().enumerate() {
        let row = row_output(&seen.report.outcome.stdout, name);
        has(
            &row,
            &[
                "Plan changed since simulate; simulate again",
                "DELETE: REJECTED",
            ],
        );
        assert!(!row.contains(CHECKED_NOT_YET), "{row}");
        assert_eq!(seen.report.results[index].status, DeleteStatus::Rejected);
    }
    assert_eq!(seen.batch.calls.len(), 3 * GATE_PREVIEWS);
    assert_eq!(count(&seen.batch, "T000"), 0);
    assert_eq!(seen.opens.get(), 0);
}

#[test]
fn an_oversized_later_row_hash_rejects_every_row_before_the_run() {
    let connection = Connection::test_insecure();
    let (_, hash) = planned_batch(&[("ZCL_A", &["CM001"]), ("ZCL_B", &["CP"])]);
    let oversized = "a".repeat(10_000);
    let plan = plan_of(&connection, &[("ZCL_A", &hash), ("ZCL_B", &oversized)]);
    let mut replies = gate("ZCL_A", "", &["CM001"], &[]);
    replies.extend(gate("ZCL_B", "", &["CP"], &[]));
    let seen = check_batch(
        &connection,
        &plan,
        &["CLAS:ZCL_A", "CLAS:ZCL_B"],
        replies,
        true,
    );
    for (index, name) in ["ZCL_A", "ZCL_B"].iter().enumerate() {
        has(
            &row_output(&seen.report.outcome.stdout, name),
            &[
                "Plan changed since simulate; simulate again",
                "DELETE: REJECTED",
            ],
        );
        assert_eq!(seen.report.results[index].status, DeleteStatus::Rejected);
    }
    assert_eq!(seen.batch.calls.len(), 2 * GATE_PREVIEWS);
    assert_eq!(count(&seen.batch, "T000"), 0);
    assert_eq!(seen.opens.get(), 0);
}

#[test]
fn a_reused_backend_forgets_the_row_hashes_of_the_last_batch() {
    let connection = Connection::test_insecure();
    let (_, hash_both) = planned_batch(&[("ZCL_A", &["CM001"]), ("ZCL_B", &["CP"])]);
    let (_, hash_a) = planned_batch(&[("ZCL_A", &["CM001"])]);
    let mut replies = gate("ZCL_A", "", &["CM001"], &[]);
    replies.extend(gate("ZCL_B", "", &["CP"], &[]));
    replies.extend(gate("ZCL_A", "", &["CM001"], &[]));
    let mut batch = ScriptedTransport::replies(replies);
    let env = RemainsEnv::of(&connection, BackendKind::RfcSadt, CancelFlag::new());
    let (opens, mut opener) = scripted_opener(vec![gate("ZCL_A", "", &[], &[])]);
    let mut run = |_: &str| run_outcome("", "", 0, Some(Verdict::Ran));
    let mut backend = RemainsDelete::new(&mut batch, env)
        .with_open(&mut *opener)
        .with_run(&mut run);
    let first = execute_with(
        &mut backend,
        &connection,
        &["CLAS:ZCL_A", "CLAS:ZCL_B"],
        &plan_of(
            &connection,
            &[("ZCL_A", &hash_both), ("ZCL_B", "other-hash")],
        ),
    );
    let second = execute_with(
        &mut backend,
        &connection,
        &["CLAS:ZCL_A"],
        &plan_of(&connection, &[("ZCL_A", &hash_a)]),
    );
    drop(backend);
    has(
        &row_output(&first.outcome.stdout, "ZCL_A"),
        &[
            "Plan changed since simulate; simulate again",
            "DELETE: REJECTED",
        ],
    );
    has(
        &row_output(&second.outcome.stdout, "ZCL_A"),
        &["DELETE: DELETED"],
    );
    assert_eq!(second.results[0].status, DeleteStatus::Deleted);
    assert_eq!(batch.calls.len(), 3 * GATE_PREVIEWS);
    assert_eq!(opens.get(), 1);
}

fn run_outcome(stdout: &str, stderr: &str, exit: i32, verdict: Option<Verdict>) -> RunResult {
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

struct Ran {
    report: DeleteReport,
    batch: ScriptedTransport,
    runs: Rc<Cell<usize>>,
    opens: Rc<Cell<usize>>,
    texts: Rc<RefCell<VecDeque<String>>>,
}

fn run_batch(
    connection: &Connection,
    plan: &Plan,
    texts: &[&str],
    gate_replies: Vec<Reply>,
    read_scripts: Vec<Vec<Reply>>,
    result: RunResult,
) -> Ran {
    let mut batch = ScriptedTransport::replies(gate_replies);
    let env = RemainsEnv::of(connection, BackendKind::RfcSadt, CancelFlag::new());
    let (opens, mut opener) = scripted_opener(read_scripts);
    let runs = Rc::new(Cell::new(0));
    let seen = Rc::new(RefCell::new(VecDeque::new()));
    let mut run = {
        let runs = Rc::clone(&runs);
        let seen = Rc::clone(&seen);
        let result = result.clone();
        move |text: &str| {
            runs.set(runs.get() + 1);
            seen.borrow_mut().push_back(text.to_owned());
            result.clone()
        }
    };
    let mut backend = RemainsDelete::new(&mut batch, env)
        .with_open(&mut *opener)
        .with_run(&mut run);
    let report = execute_with(&mut backend, connection, texts, plan);
    drop(backend);
    Ran {
        report,
        batch,
        runs,
        opens,
        texts: seen,
    }
}

#[test]
fn a_batch_runs_once_and_each_row_gets_its_own_lines() {
    let connection = Connection::test_insecure();
    let (planned, hash) = planned_batch(&[("ZCL_A", &["CM001"]), ("ZCL_B", &["CP"])]);
    let (inc_a, inc_b) = (include("ZCL_A", "CM001"), include("ZCL_B", "CP"));
    let plan = plan_of(&connection, &[("ZCL_A", &hash), ("ZCL_B", &hash)]);
    let mut gate_replies = gate("ZCL_A", "", &["CM001"], &[]);
    gate_replies.extend(gate("ZCL_B", "", &["CP"], &[]));
    let mut read = gate("ZCL_A", "", &[], &[]);
    read.extend(gate("ZCL_B", "", &[], &[]));
    let stdout = format!("REMOVED {inc_a}\nREMOVED {inc_b}");
    let seen = run_batch(
        &connection,
        &plan,
        &["CLAS:ZCL_A", "CLAS:ZCL_B"],
        gate_replies,
        vec![read],
        run_outcome(&stdout, "", 0, Some(Verdict::Ran)),
    );
    assert_eq!((seen.runs.get(), seen.opens.get()), (1, 1));
    assert_eq!(
        seen.texts.borrow().front().map(String::as_str),
        Some(batch_snippet(&planned).as_str())
    );
    assert_eq!(seen.batch.calls.len(), 2 * GATE_PREVIEWS);
    assert_eq!(seen.report.results[0].status, DeleteStatus::Deleted);
    assert_eq!(seen.report.results[1].status, DeleteStatus::Deleted);
    let row_a = row_output(&seen.report.outcome.stdout, "ZCL_A");
    let row_b = row_output(&seen.report.outcome.stdout, "ZCL_B");
    has(&row_a, &[&format!("REMOVED {inc_a}"), "DELETE: DELETED"]);
    has(&row_b, &[&format!("REMOVED {inc_b}"), "DELETE: DELETED"]);
    assert!(!row_a.contains(&inc_b), "{row_a}");
    assert!(!row_b.contains(&inc_a), "{row_b}");
}

#[test]
fn a_refused_run_rejects_every_row_and_reads_nothing_after() {
    let connection = Connection::test_insecure();
    let (_, hash) = planned_batch(&[("ZCL_A", &["CM001"]), ("ZCL_B", &["CP"])]);
    let plan = plan_of(&connection, &[("ZCL_A", &hash), ("ZCL_B", &hash)]);
    let mut gate_replies = gate("ZCL_A", "", &["CM001"], &[]);
    gate_replies.extend(gate("ZCL_B", "", &["CP"], &[]));
    let refused = "REJECTED: the classrun POST was refused: HTTP 403; the code did not run";
    let seen = run_batch(
        &connection,
        &plan,
        &["CLAS:ZCL_A", "CLAS:ZCL_B"],
        gate_replies,
        vec![],
        run_outcome("", refused, 1, Some(Verdict::Refused)),
    );
    assert_eq!((seen.runs.get(), seen.opens.get()), (1, 0));
    for name in ["ZCL_A", "ZCL_B"] {
        has(
            &row_output(&seen.report.outcome.stdout, name),
            &[refused, "DELETE: REJECTED"],
        );
    }
    assert_eq!(seen.report.results[0].status, DeleteStatus::Rejected);
    assert_eq!(seen.report.results[1].status, DeleteStatus::Rejected);
}

#[test]
fn a_lost_run_is_answered_from_the_read_after_the_run() {
    let connection = Connection::test_insecure();
    let (_, hash) = planned_batch(&[("ZCL_A", &["CM001"])]);
    let inc = include("ZCL_A", "CM001");
    let plan = plan_of(&connection, &[("ZCL_A", &hash)]);
    let stdout = format!("REMOVED {inc}");
    let seen = run_batch(
        &connection,
        &plan,
        &["CLAS:ZCL_A"],
        gate("ZCL_A", "", &["CM001"], &[]),
        vec![gate("ZCL_A", "", &[], &[])],
        run_outcome(&stdout, "", 1, Some(Verdict::Unknown)),
    );
    assert_eq!((seen.runs.get(), seen.opens.get()), (1, 1));
    assert_eq!(seen.report.results[0].status, DeleteStatus::Deleted);
    has(
        &row_output(&seen.report.outcome.stdout, "ZCL_A"),
        &[
            "DELETE: DELETED",
            "W: the snippet run ended RUN_UNKNOWN; the answer comes from the read after the run",
        ],
    );
}

#[test]
fn a_read_after_the_run_that_cannot_tell_is_partial() {
    let connection = Connection::test_insecure();
    let (_, hash) = planned_batch(&[("ZCL_A", &["CM001"]), ("ZCL_B", &["CP"])]);
    let plan = plan_of(&connection, &[("ZCL_A", &hash), ("ZCL_B", &hash)]);
    let mut gate_replies = gate("ZCL_A", "", &["CM001"], &[]);
    gate_replies.extend(gate("ZCL_B", "", &["CP"], &[]));
    let seen = run_batch(
        &connection,
        &plan,
        &["CLAS:ZCL_A", "CLAS:ZCL_B"],
        gate_replies,
        vec![],
        run_outcome("", "", 1, Some(Verdict::Unknown)),
    );
    assert_eq!((seen.runs.get(), seen.opens.get()), (1, 1));
    assert_eq!(seen.report.results[0].status, DeleteStatus::Partial);
    assert_eq!(seen.report.results[1].status, DeleteStatus::Skipped);
    let text = &seen.report.outcome.stdout;
    has(
        text,
        &[
            "DELETE: PARTIAL",
            "status unknown: the read after the run failed for CLAS ZCL_A:",
            "the run verdict was RUN_UNKNOWN; the batch members were CLAS ZCL_A, CLAS ZCL_B",
            "SKIPPED CLAS ZCL_B",
        ],
    );
    assert!(!text.contains("the snippet ran"), "{text}");
}
