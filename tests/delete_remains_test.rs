//! `delete CLAS <NAME> --remains`, the planning half: guards, gate, snippet, simulate and bound.
mod common;
use abapreach::backend::BackendKind;
use abapreach::cli::DeleteKind::{Clas, Prog};
use abapreach::cli::DeleteTarget;
use abapreach::config::Connection;
use abapreach::domain::Outcome;
use abapreach::operation::delete::{self, Context, DeleteReport, DeleteStatus, Plan};
use abapreach::operation::delete_adt::Opener;
use abapreach::operation::delete_remains::{
    GATE_PREVIEWS, MAX_REMAINS_ROWS, PROG_GATE_PREVIEWS, PlannedRow, RemainsDelete, RemainsEnv,
    SESSION_PREVIEWS, SIMULATE_PREVIEWS, batch_snippet as prog_snippet,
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
fn prog_gate(name: &str, tadir: bool, states: &[&str], trdir: bool) -> Vec<Reply> {
    let z: &[Option<&str>] = &[];
    let (p, o, n, d): (&[_], &[_], &[_], &[_]) = if tadir {
        (&[Some("R3TR")], &[Some("PROG")], &[Some(name)], &[Some("")])
    } else {
        (z, z, z, z)
    };
    let st: Vec<_> = states.iter().map(|s| Some(*s)).collect();
    let pg = vec![Some(name); states.len()];
    let one = [Some(name)];
    let d = preview(&[("PGMID", p), ("OBJECT", o), ("OBJ_NAME", n), ("DELFLAG", d)]);
    let s = preview(&[("PROGNAME", &pg), ("R3STATE", &st)]);
    let sub = if trdir { &[Some("1")][..] } else { z };
    let t = preview(&[("NAME", if trdir { &one[..] } else { z }), ("SUBC", sub)]);
    let x = preview(&[("TCODE", z), ("PGMNA", z)]);
    [d, s, t, x].map(|b| Ok(Response::text(200, b))).to_vec()
}
#[rustfmt::skip]
fn special_gate(name: &str, tadir: Option<&str>, subc: Option<&str>, tcode: Option<&str>) -> Vec<Reply> {
    let mut g = prog_gate(name, tadir.is_some(), &[], subc.is_some());
    if let Some(f) = tadir { g[0] = Ok(Response::text(200, preview(&[("PGMID", &[Some("R3TR")]), ("OBJECT", &[Some("PROG")]), ("OBJ_NAME", &[Some(name)]), ("DELFLAG", &[Some(f)])]))); }
    if let Some(s) = subc { g[2] = Ok(Response::text(200, preview(&[("NAME", &[Some(name)]), ("SUBC", &[Some(s)])]))); }
    if let Some(c) = tcode { g[3] = Ok(Response::text(200, preview(&[("TCODE", &[Some(c)]), ("PGMNA", &[Some(name)])]))); }
    g
}
fn batch_snippet(rows: &[(String, Vec<String>)]) -> String {
    let f = |(n, v): &(String, Vec<String>)| (Clas, n.clone(), v.clone(), true);
    prog_snippet(&rows.iter().map(f).collect::<Vec<_>>())
}
fn pr(n: &str, f: u8) -> PlannedRow {
    let l = if f != 2 { vec![n.into()] } else { vec![] };
    (Prog, n.into(), l, f != 1)
}
fn pn(n: &str) -> PlannedRow {
    (Prog, n.into(), vec![], false)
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
    let row_a = row_output(out, "ZCL_A");
    has(
        &row_a,
        &[
            "DELETE_SIM: SIMULATED_OK",
            &format!("WILL REMOVE {}", include("ZCL_A", "CM001")),
        ],
    );
    let lines: Vec<&str> = row_a.lines().collect();
    let at = lines
        .iter()
        .position(|l| *l == format!("WILL REMOVE {}", include("ZCL_A", "CM001")))
        .expect("include line");
    assert_eq!(
        lines.get(at + 1).copied(),
        Some("WILL REMOVE TADIR entry of ZCL_A if its package is $TMP")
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
    let row = row_output(&report.outcome.stdout, "ZCL_T");
    has(
        &row,
        &["DELETE_SIM: SIMULATED_OK", &format!("WILL REMOVE {inc}")],
    );
    assert!(!row.contains("WILL REMOVE TADIR entry"), "{row}");
    assert!(snippet_from(&report.outcome.stdout).contains(&format!("= '{inc}'")));
    assert_eq!(report.plan.expect("plan").objects.len(), 1);
}
#[test]
fn the_snippet_text_forces_used_includes_and_passes_the_snippet_rules_for_two_includes() {
    let (cm, cp) = (include("ZCL_TWO", "CM001"), include("ZCL_TWO", "CP"));
    let mut replies = gate("ZCL_TWO", "D", &["CM001", "CP"], &[]);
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
    for banned in ["tadir_devclass", "corrnumber"] {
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
            "lv_not_removed = |NOT_REMOVED {inc}: RS_DELETE_PROGRAM sy-subrc \
             {{ sy-subrc }} message {{ sy-msgid }} {{ sy-msgno }}|."
        )
    );
    assert!(!text.contains("{{"), "doubled braces are not ABAP: {text}");
}
#[test]
fn a_batch_runs_one_simulate_and_shares_one_hash() {
    let mut replies = gate("ZCL_A", "D", &["CM001"], &[]);
    replies.extend(gate("ZCL_B", "D", &["CP"], &[]));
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
        "STOP: --remains takes at most 8 rows per command; split the batch"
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
        gate("ZCL_A", "D", &["CM001", "CP"], &[]),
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
    let mut replies = gate("ZCL_A", "D", &["CM001"], &[]);
    replies.extend(gate("ZCL_B", "D", &["CP"], &[]));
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
    let mut replies = gate("ZCL_A", "D", &["CM001"], &[]);
    replies.extend(gate("ZCL_B", "D", &["CP"], &[]));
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
    let mut gate_replies = gate("ZCL_A", "D", &["CM001"], &[]);
    gate_replies.extend(gate("ZCL_B", "D", &["CP"], &[]));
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
         ({inc_c}); delete CLAS:ZCL_C --remains removes the class-pool includes"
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
        gate("ZCL_A", "D", &["CM001"], &[]),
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
    let mut replies = gate("ZCL_A", "D", &["CM001"], &[]);
    replies.extend(gate("ZCL_B", "D", &["CP"], &[]));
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
    let mut replies = gate("ZCL_A", "D", &["CM001"], &[]);
    replies.extend(gate("ZCL_B", "D", &["CP"], &[]));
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
    let mut replies = gate("ZCL_A", "D", &["CM001"], &[]);
    replies.extend(gate("ZCL_B", "D", &["CP"], &[]));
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
    let mut replies = gate("ZCL_A", "D", &["CM001"], &[]);
    replies.extend(gate("ZCL_B", "D", &["CP"], &[]));
    replies.extend(gate("ZCL_A", "D", &["CM001"], &[]));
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
    let mut gate_replies = gate("ZCL_A", "D", &["CM001"], &[]);
    gate_replies.extend(gate("ZCL_B", "D", &["CP"], &[]));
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
    let mut gate_replies = gate("ZCL_A", "D", &["CM001"], &[]);
    gate_replies.extend(gate("ZCL_B", "D", &["CP"], &[]));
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
        gate("ZCL_A", "D", &["CM001"], &[]),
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
    let mut gate_replies = gate("ZCL_A", "D", &["CM001"], &[]);
    gate_replies.extend(gate("ZCL_B", "D", &["CP"], &[]));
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

fn include_block(inc: &str) -> String {
    format!(
        "CALL FUNCTION 'RS_DELETE_PROGRAM'\n  EXPORTING\n    program                    = '{inc}'\n    suppress_popup             = 'X'\n    force_delete_used_includes = 'X'\n  EXCEPTIONS\n    enqueue_lock               = 1\n    object_not_found           = 2\n    permission_failure         = 3\n    reject_deletion            = 4\n    OTHERS                     = 5.\nlv_rc = sy-subrc.\nIF lv_rc = 2.\nlv_not_removed = |NOT_REMOVED {inc}: RS_DELETE_PROGRAM sy-subrc {{ sy-subrc }} message {{ sy-msgid }} {{ sy-msgno }}|.\nELSE.\nprint( COND string( WHEN sy-subrc = 0 THEN |REMOVED {inc}| ELSE |NOT_REMOVED {inc}: RS_DELETE_PROGRAM sy-subrc {{ sy-subrc }} message {{ sy-msgid }} {{ sy-msgno }}| ) ).\nENDIF.\nCOMMIT WORK.\nIF lv_rc = 2.\nDELETE REPORT '{inc}' STATE 'I'.\nlv_rc = sy-subrc.\nIF lv_rc <> 0.\nprint( lv_not_removed ).\nENDIF.\nprint( COND string( WHEN lv_rc = 0 THEN |REMOVED {inc}: inactive version| ELSE |NOT_REMOVED {inc}: DELETE REPORT STATE I sy-subrc {{ lv_rc }}| ) ).\nIF lv_rc <> 0.\nlv_left = abap_true.\nENDIF.\nCOMMIT WORK.\nELSEIF lv_rc <> 0.\nlv_left = abap_true.\nENDIF."
    )
}

fn tadir_block(name: &str) -> String {
    format!(
        "CLEAR lv_devclass.\nSELECT SINGLE devclass FROM tadir INTO lv_devclass WHERE pgmid = 'R3TR' AND object = 'CLAS' AND obj_name = '{name}' AND delflag <> 'X'.\nIF lv_left = abap_false AND sy-subrc = 0 AND lv_devclass = '$TMP'.\nCALL FUNCTION 'TR_TADIR_INTERFACE'\n  EXPORTING\n    wi_delete_tadir_entry = 'X'\n    wi_tadir_pgmid        = 'R3TR'\n    wi_tadir_object       = 'CLAS'\n    wi_tadir_obj_name     = '{name}'\n    wi_test_modus         = ' '\n  EXCEPTIONS\n    OTHERS                = 1.\nprint( COND string( WHEN sy-subrc = 0 THEN |REMOVED {name}: TADIR entry| ELSE |NOT_REMOVED {name}: TR_TADIR_INTERFACE sy-subrc {{ sy-subrc }}| ) ).\nCOMMIT WORK.\nENDIF."
    )
}

#[test]
fn the_snippet_runs_delete_report_state_i_for_each_include_after_its_rs_delete_program_call() {
    let (cm, cp, other) = (
        include("ZCL_ONE", "CM001"),
        include("ZCL_ONE", "CP"),
        include("ZCL_TWO", "CM001"),
    );
    let planned = vec![
        ("ZCL_ONE".to_owned(), vec![cm.clone(), cp.clone()]),
        ("ZCL_TWO".to_owned(), vec![other.clone()]),
    ];
    let text = batch_snippet(&planned);
    assert_eq!(
        run_snippet::check(&text).expect("snippet rules").join("\n"),
        text.trim_end_matches('\n')
    );
    let expected = format!(
        "DATA lv_rc TYPE sy-subrc.\nDATA lv_devclass TYPE tadir-devclass.\nDATA lv_left TYPE abap_bool.\nDATA lv_not_removed TYPE string.\nCLEAR lv_left.\n{}\n{}\n{}\nCLEAR lv_left.\n{}\n{}\n",
        include_block(&cm),
        include_block(&cp),
        tadir_block("ZCL_ONE"),
        include_block(&other),
        tadir_block("ZCL_TWO"),
    );
    assert_eq!(text, expected);
    for inc in [&cm, &cp, &other] {
        let block = include_block(inc);
        assert_eq!(text.matches(&block).count(), 1, "{inc}");
        assert_eq!(block.matches("COMMIT WORK.").count(), 2);
        assert_eq!(
            block
                .matches(&format!("DELETE REPORT '{inc}' STATE 'I'."))
                .count(),
            1
        );
        assert!(block.ends_with("ENDIF."), "{block}");
        assert!(block.contains("IF lv_rc = 2."), "{block}");
    }
    // A fake run where one fallback succeeds and one fails: the successful fallback prints only
    // its REMOVED line, the failed fallback prints both NOT_REMOVED lines.
    let connection = Connection::test_insecure();
    let hash = sha256(&text);
    let plan = plan_of(&connection, &[("ZCL_ONE", &hash), ("ZCL_TWO", &hash)]);
    let mut gate_replies = gate("ZCL_ONE", "D", &["CM001", "CP"], &[]);
    gate_replies.extend(gate("ZCL_TWO", "D", &["CM001"], &[]));
    let mut read = gate("ZCL_ONE", "", &[], &[]);
    read.extend(gate("ZCL_TWO", "", &[], &[]));
    let stdout = format!(
        "REMOVED {cm}: inactive version\nNOT_REMOVED {cp}: RS_DELETE_PROGRAM sy-subrc 2 message E4 035\nNOT_REMOVED {cp}: DELETE REPORT STATE I sy-subrc 4\nREMOVED {other}"
    );
    let seen = run_batch(
        &connection,
        &plan,
        &["CLAS:ZCL_ONE", "CLAS:ZCL_TWO"],
        gate_replies,
        vec![read],
        run_outcome(&stdout, "", 0, Some(Verdict::Ran)),
    );
    assert_eq!(seen.runs.get(), 1);
    let row_one = row_output(&seen.report.outcome.stdout, "ZCL_ONE");
    has(
        &row_one,
        &[
            &format!("REMOVED {cm}: inactive version"),
            &format!("NOT_REMOVED {cp}: RS_DELETE_PROGRAM sy-subrc 2 message E4 035"),
            &format!("NOT_REMOVED {cp}: DELETE REPORT STATE I sy-subrc 4"),
        ],
    );
    assert!(!row_one.contains(&format!("NOT_REMOVED {cm}")), "{row_one}");
    assert!(!row_one.contains(&other), "{row_one}");
    has(
        &row_output(&seen.report.outcome.stdout, "ZCL_TWO"),
        &[&format!("REMOVED {other}")],
    );
}

#[test]
fn the_snippet_deletes_the_tadir_row_only_for_a_tmp_class_row() {
    let (inc_a, inc_b) = (include("ZCL_TMP", "CM001"), include("ZCL_OTHER", "CP"));
    let planned = vec![
        ("ZCL_TMP".to_owned(), vec![inc_a.clone()]),
        ("ZCL_OTHER".to_owned(), vec![inc_b.clone()]),
    ];
    let text = batch_snippet(&planned);
    assert_eq!(
        text.matches("CALL FUNCTION 'TR_TADIR_INTERFACE'").count(),
        2
    );
    assert_eq!(
        text.matches("IF lv_left = abap_false AND sy-subrc = 0 AND lv_devclass = '$TMP'.")
            .count(),
        2
    );
    for name in ["ZCL_TMP", "ZCL_OTHER"] {
        let block = tadir_block(name);
        assert_eq!(text.matches(&block).count(), 1, "{name}");
        let obj_name = format!("wi_tadir_obj_name     = '{name}'");
        for param in [
            "wi_delete_tadir_entry = 'X'",
            "wi_tadir_pgmid        = 'R3TR'",
            "wi_tadir_object       = 'CLAS'",
            obj_name.as_str(),
            "wi_test_modus         = ' '",
            "OTHERS                = 1.",
            "AND delflag <> 'X'.",
        ] {
            assert!(block.contains(param), "missing {param:?} in {block}");
        }
        let lines: Vec<&str> = block.lines().collect();
        let guard = lines
            .iter()
            .position(|l| {
                l.starts_with("IF lv_left = abap_false AND sy-subrc = 0 AND lv_devclass = '$TMP'.")
            })
            .expect("guard");
        let call = lines
            .iter()
            .position(|l| *l == "CALL FUNCTION 'TR_TADIR_INTERFACE'")
            .expect("call");
        let end = lines.iter().rposition(|l| *l == "ENDIF.").expect("endif");
        assert!(guard < call && call < end, "{block}");
    }
    assert!(!text.contains("tadir_devclass"));
    assert!(!text.contains("corrnumber"));
    assert_eq!(text.matches("'$TMP'").count(), 2);
    // Fake run: only the `$TMP` class prints its TADIR line; the other row keeps its TADIR row
    // and the read after the run answers it HALF_DELETED.
    let connection = Connection::test_insecure();
    let hash = sha256(&text);
    let plan = plan_of(&connection, &[("ZCL_TMP", &hash), ("ZCL_OTHER", &hash)]);
    let mut gate_replies = gate("ZCL_TMP", "D", &["CM001"], &[]);
    gate_replies.extend(gate("ZCL_OTHER", "D", &["CP"], &[]));
    let mut read = gate("ZCL_TMP", "", &[], &[]);
    read.extend(gate("ZCL_OTHER", "D", &[], &[]));
    let stdout = format!("REMOVED {inc_a}\nREMOVED ZCL_TMP: TADIR entry\nREMOVED {inc_b}");
    let seen = run_batch(
        &connection,
        &plan,
        &["CLAS:ZCL_TMP", "CLAS:ZCL_OTHER"],
        gate_replies,
        vec![read],
        run_outcome(&stdout, "", 0, Some(Verdict::Ran)),
    );
    assert_eq!(seen.report.results[0].status, DeleteStatus::Deleted);
    assert_eq!(seen.report.results[1].status, DeleteStatus::HalfDeleted);
    has(
        &row_output(&seen.report.outcome.stdout, "ZCL_TMP"),
        &["REMOVED ZCL_TMP: TADIR entry", "DELETE: DELETED"],
    );
    let row_other = row_output(&seen.report.outcome.stdout, "ZCL_OTHER");
    assert!(!row_other.contains("TADIR entry"), "{row_other}");
    assert!(
        seen.report.results[1]
            .reason
            .as_deref()
            .is_some_and(|r| r.contains("object directory entry (TADIR)")),
        "{:?}",
        seen.report.results[1].reason
    );
}

#[test]
fn an_unknown_or_transportable_package_gets_no_tadir_delete_and_stays_half_deleted() {
    let (inc_a, inc_b) = (include("ZCL_ONE", "CM001"), include("ZCL_TWO", "CP"));
    let planned = vec![
        ("ZCL_ONE".to_owned(), vec![inc_a.clone()]),
        ("ZCL_TWO".to_owned(), vec![inc_b.clone()]),
    ];
    let text = batch_snippet(&planned);
    let lines: Vec<&str> = text.lines().collect();
    let clear_positions: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| **l == "CLEAR lv_devclass.")
        .map(|(i, _)| i)
        .collect();
    let select_positions: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.starts_with("SELECT SINGLE devclass FROM tadir"))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(clear_positions.len(), 2);
    assert_eq!(select_positions.len(), 2);
    for (clear, select) in clear_positions.iter().zip(select_positions.iter()) {
        assert!(clear < select, "{text}");
    }
    for name in ["ZCL_ONE", "ZCL_TWO"] {
        assert_eq!(text.matches(&tadir_block(name)).count(), 1, "{name}");
    }
    for line in &lines {
        if line.starts_with("IF lv_left") {
            assert!(line.contains("lv_left = abap_false AND"), "{line}");
            assert!(line.contains("sy-subrc = 0 AND"), "{line}");
        }
    }
    // The first class keeps its include: `NOT_REMOVED <inc>` comes before the lv_left flag set.
    let block_a = include_block(&inc_a);
    let not_removed = block_a
        .find(&format!("NOT_REMOVED {inc_a}: RS_DELETE_PROGRAM"))
        .expect("print line");
    let flag = block_a.rfind("lv_left = abap_true.").expect("lv_left flag");
    assert!(not_removed < flag, "{block_a}");
    // Fake run without any TADIR line; the read after it still sees the TADIR row.
    let connection = Connection::test_insecure();
    let hash = sha256(&text);
    let plan = plan_of(&connection, &[("ZCL_ONE", &hash), ("ZCL_TWO", &hash)]);
    let mut gate_replies = gate("ZCL_ONE", "D", &["CM001"], &[]);
    gate_replies.extend(gate("ZCL_TWO", "D", &["CP"], &[]));
    let mut read = gate("ZCL_ONE", "D", &[], &[]);
    read.extend(gate("ZCL_TWO", "", &[], &[]));
    let stdout = format!("REMOVED {inc_a}\nREMOVED {inc_b}");
    let seen = run_batch(
        &connection,
        &plan,
        &["CLAS:ZCL_ONE", "CLAS:ZCL_TWO"],
        gate_replies,
        vec![read],
        run_outcome(&stdout, "", 0, Some(Verdict::Ran)),
    );
    assert_eq!(seen.report.results[0].status, DeleteStatus::HalfDeleted);
    assert_eq!(seen.report.results[1].status, DeleteStatus::Deleted);
    let reason = seen.report.results[0].reason.clone().expect("reason");
    assert!(
        reason.contains("CLAS ZCL_ONE is half-deleted: object directory entry (TADIR)"),
        "{reason}"
    );
    has(
        &row_output(&seen.report.outcome.stdout, "ZCL_ONE"),
        &["DELETE: HALF_DELETED", "object directory entry (TADIR)"],
    );
}

#[test]
fn the_new_run_lines_go_to_the_row_of_their_include_or_class() {
    let connection = Connection::test_insecure();
    let (planned, hash) = planned_batch(&[("ZCL_A", &["CM001"]), ("ZCL_B", &["CP"])]);
    let (inc_a, inc_b) = (include("ZCL_A", "CM001"), include("ZCL_B", "CP"));
    let plan = plan_of(&connection, &[("ZCL_A", &hash), ("ZCL_B", &hash)]);
    let mut gate_replies = gate("ZCL_A", "D", &["CM001"], &[]);
    gate_replies.extend(gate("ZCL_B", "D", &["CP"], &[]));
    let mut read = gate("ZCL_A", "", &[], &[]);
    read.extend(gate("ZCL_B", "", &[], &[]));
    let stdout = format!(
        "REMOVED {inc_a}\nREMOVED {inc_a}: inactive version\nNOT_REMOVED {inc_b}: DELETE REPORT STATE I sy-subrc 4\nREMOVED ZCL_A: TADIR entry\nNOT_REMOVED ZCL_B: TR_TADIR_INTERFACE sy-subrc 1\nREMOVED ZCL_UNKNOWN: stray"
    );
    let seen = run_batch(
        &connection,
        &plan,
        &["CLAS:ZCL_A", "CLAS:ZCL_B"],
        gate_replies,
        vec![read],
        run_outcome(&stdout, "", 0, Some(Verdict::Ran)),
    );
    assert_eq!(
        seen.texts.borrow().front().map(String::as_str),
        Some(batch_snippet(&planned).as_str())
    );
    let row_a = row_output(&seen.report.outcome.stdout, "ZCL_A");
    let row_b = row_output(&seen.report.outcome.stdout, "ZCL_B");
    has(
        &row_a,
        &[
            &format!("REMOVED {inc_a}: inactive version"),
            "REMOVED ZCL_A: TADIR entry",
            "REMOVED ZCL_UNKNOWN: stray",
            "DELETE: DELETED",
        ],
    );
    has(
        &row_b,
        &[
            &format!("NOT_REMOVED {inc_b}: DELETE REPORT STATE I sy-subrc 4"),
            "NOT_REMOVED ZCL_B: TR_TADIR_INTERFACE sy-subrc 1",
            "DELETE: DELETED",
        ],
    );
    assert!(!row_a.contains(&inc_b), "{row_a}");
    assert!(!row_b.contains("ZCL_A"), "{row_b}");
}

#[test]
fn the_simulate_of_a_remains_plan_shows_the_new_snippet_and_the_same_plan_lines() {
    let (inc_a, inc_b) = (include("ZCL_A", "CM001"), include("ZCL_B", "CP"));
    let mut replies = gate("ZCL_A", "D", &["CM001"], &[]);
    replies.extend(gate("ZCL_B", "D", &["CP"], &[]));
    replies.extend(sim());
    let (transport, report) = plan_run(replies, &["CLAS:ZCL_A", "CLAS:ZCL_B"]);
    let out = &report.outcome.stdout;
    has(
        &row_output(out, "ZCL_A"),
        &["DELETE_SIM: SIMULATED_OK", &format!("WILL REMOVE {inc_a}")],
    );
    has(
        &row_output(out, "ZCL_B"),
        &["DELETE_SIM: SIMULATED_OK", &format!("WILL REMOVE {inc_b}")],
    );
    assert_eq!(transport.calls.len(), 2 * GATE_PREVIEWS + SIMULATE_PREVIEWS);
    let snippet = batch_snippet(&[
        ("ZCL_A".to_owned(), vec![inc_a]),
        ("ZCL_B".to_owned(), vec![inc_b]),
    ]);
    assert_eq!(snippet_from(out), snippet);
    let hash = sha256(&snippet);
    let plan = report.plan.expect("plan");
    assert_eq!(plan.objects.len(), 2);
    assert!(
        plan.objects
            .iter()
            .all(|(_, _, recorded)| recorded == &hash)
    );
}

#[test]
fn a_plan_made_before_a_partial_run_answers_plan_changed_and_a_new_simulate_plans_only_the_remaining_includes()
 {
    let connection = Connection::test_insecure();
    let (inc_cm, inc_cp) = (include("ZCL_P", "CM001"), include("ZCL_P", "CP"));
    let mut replies = gate("ZCL_P", "D", &["CM001", "CP"], &[]);
    replies.extend(sim());
    let (_, first) = plan_run(replies, &["CLAS:ZCL_P"]);
    let plan = first.plan.expect("plan");
    let old_hash = plan.objects[0].2.clone();
    assert_eq!(
        old_hash,
        sha256(&batch_snippet(&[(
            "ZCL_P".to_owned(),
            vec![inc_cm.clone(), inc_cp.clone()]
        )]))
    );
    // The first run removed CM001 and left CP: the batch gate now plans one include.
    let seen = run_batch(
        &connection,
        &plan,
        &["CLAS:ZCL_P"],
        gate("ZCL_P", "D", &["CP"], &[]),
        vec![],
        run_outcome("", "", 0, Some(Verdict::Ran)),
    );
    assert_eq!((seen.runs.get(), seen.opens.get()), (0, 0));
    has(
        &row_output(&seen.report.outcome.stdout, "ZCL_P"),
        &[
            "Plan changed since simulate; simulate again",
            "DELETE: REJECTED",
        ],
    );
    assert_eq!(seen.report.results[0].status, DeleteStatus::Rejected);
    let mut replies = gate("ZCL_P", "D", &["CP"], &[]);
    replies.extend(sim());
    let (_, report) = plan_run(replies, &["CLAS:ZCL_P"]);
    let out = &report.outcome.stdout;
    has(
        &row_output(out, "ZCL_P"),
        &["DELETE_SIM: SIMULATED_OK", &format!("WILL REMOVE {inc_cp}")],
    );
    assert!(!out.contains(&inc_cm), "{out}");
    let snippet = snippet_from(out);
    assert_eq!(
        snippet,
        batch_snippet(&[("ZCL_P".to_owned(), vec![inc_cp])])
    );
    let new_hash = sha256(&snippet);
    assert_ne!(new_hash, old_hash);
    let plan = report.plan.expect("plan");
    assert_eq!(plan.objects[0].2, new_hash);
}
#[test]
fn a_program_without_a_directory_entry_is_planned_with_the_lock_step() {
    let mut r = prog_gate("ZP_NEW", false, &["A"], true);
    r.extend(prog_gate("ZP_OLD", false, &["I"], false));
    r.extend(sim());
    let (tr, rep) = plan_run(r, &["PROG:ZP_NEW", "PROG:ZP_OLD"]);
    let snip = prog_snippet(&[pn("ZP_NEW"), pr("ZP_OLD", 1)]);
    assert_eq!(snippet_from(&rep.outcome.stdout), snip);
    let checked = run_snippet::check(&snip).expect("snippet rules");
    assert!(checked.join("\n") == snip.trim_end_matches('\n'));
    assert!(snip.lines().all(|l| l.chars().count() <= MAX_LINE));
    let row = row_output(&rep.outcome.stdout, "ZP_NEW");
    assert!(row.contains("DELETE_SIM: SIMULATED_OK"));
    assert!(row.contains("WILL REMOVE program ZP_NEW (no object directory entry; no transport request records this delete)"));
    assert!(snip.contains("DATA lv_program TYPE trdir-name.\nDATA lv_repid TYPE sy-repid."));
    let step = "lv_program = 'ZP_NEW'.\nlv_repid = lv_program.\nCALL FUNCTION 'ENQUEUE_ESRDIRE'\n  EXPORTING\n    name           = lv_program\n  EXCEPTIONS\n    foreign_lock   = 1\n    system_failure = 2\n    OTHERS         = 3.\nlv_rc = sy-subrc.\nIF lv_rc <> 0.\nprint( |NOT_REMOVED { lv_program }: ENQUEUE_ESRDIRE sy-subrc { lv_rc }| ).\nELSE.\nCALL FUNCTION 'RS_DELETE_PROGRAM'\n  EXPORTING\n    program                    = lv_repid\n    suppress_popup             = 'X'\n    force_delete_used_includes = 'X'\n  EXCEPTIONS\n    enqueue_lock               = 1\n    object_not_found           = 2\n    permission_failure         = 3\n    reject_deletion            = 4\n    OTHERS                     = 5.\nlv_rc = sy-subrc.\nprint( COND string( WHEN lv_rc = 0 THEN |REMOVED { lv_program }| ELSE |NOT_REMOVED { lv_program }: RS_DELETE_PROGRAM sy-subrc { lv_rc } message { sy-msgid } { sy-msgno }| ) ).\nCOMMIT WORK.\nCALL FUNCTION 'DEQUEUE_ESRDIRE'\n  EXPORTING\n    name = lv_program.\nENDIF.";
    assert!(snip.contains(step), "{snip}");
    assert_eq!(snip.matches("DATA lv_program TYPE trdir-name.").count(), 1);
    assert!(!snip.contains("DELETE REPORT 'ZP_NEW'"), "{snip}");
    let old = prog_snippet(&[pr("ZP_OLD", 1)]);
    let block = old.split_once("CLEAR lv_left.").expect("old block").1;
    assert!(snip.contains(&format!("CLEAR lv_left.{block}")), "{snip}");
    assert_eq!(tr.calls.len(), 2 * PROG_GATE_PREVIEWS + SIMULATE_PREVIEWS);
    let plan = rep.plan.expect("plan");
    assert_eq!(plan.objects.len(), 2);
    assert!(plan.objects.iter().all(|x| x.2 == sha256(&snip)));
}
#[test]
fn a_program_without_a_directory_entry_is_rejected_for_type_transaction_or_flagged_row() {
    let mut r = Vec::new();
    r.extend(special_gate("ZP_TYPE", None, Some("M"), None));
    r.extend(special_gate("ZP_TRAN", None, Some("1"), Some("ZT")));
    r.extend(special_gate("ZP_FLAG", Some("X"), Some("1"), None));
    let (tr, rep) = plan_run(r, &["PROG:ZP_TYPE", "PROG:ZP_TRAN", "PROG:ZP_FLAG"]);
    let row = |n: &str| row_output(&rep.outcome.stdout, n);
    for (n, why) in [
        ("ZP_TYPE", "PROG ZP_TYPE has TRDIR type SUBC M"),
        ("ZP_TRAN", "PROG ZP_TRAN has transaction ZT"),
        ("ZP_FLAG", "PROG ZP_FLAG still exists"),
    ] {
        has(&row(n), &["DELETE_SIM: REJECTED", why]);
    }
    assert_eq!(tr.calls.len(), 3 * PROG_GATE_PREVIEWS);
    assert_eq!(rep.plan.expect("plan").objects.len(), 0);
}
#[test]
fn a_program_still_there_after_the_run_is_partial() {
    let c = Connection::test_insecure();
    let mut r = prog_gate("ZP_LOCK", false, &[], true);
    r.extend(sim());
    let (_, rep) = plan_run(r, &["PROG:ZP_LOCK"]);
    let plan = rep.plan.expect("plan");
    let line = "NOT_REMOVED ZP_LOCK: ENQUEUE_ESRDIRE sy-subrc 1";
    let out = run_outcome(line, "", 0, Some(Verdict::Ran));
    let gate = prog_gate("ZP_LOCK", false, &[], true);
    let run = |t: Option<&str>, s: Option<&str>| {
        run_batch(
            &c,
            &plan,
            &["PROG:ZP_LOCK"],
            gate.clone(),
            vec![special_gate("ZP_LOCK", t, s, None)],
            out.clone(),
        )
    };
    let seen = run(None, Some("1"));
    assert_eq!(seen.report.results[0].status, DeleteStatus::Partial);
    let row = row_output(&seen.report.outcome.stdout, "ZP_LOCK");
    has(
        &row,
        &[line, "DELETE: PARTIAL", "TRDIR", "ZP_LOCK is still there"],
    );
    assert!(
        !row.contains("DELETE: DELETED") && !row.contains("HALF_DELETED"),
        "{row}"
    );
    let seen = run(None, None);
    assert_eq!(seen.report.results[0].status, DeleteStatus::Deleted);
    let row = row_output(&seen.report.outcome.stdout, "ZP_LOCK");
    assert!(row.contains(line) && row.contains("DELETE: DELETED"));
    let seen = run(Some("X"), None);
    assert_eq!(seen.report.results[0].status, DeleteStatus::Deleted);
    let row = row_output(&seen.report.outcome.stdout, "ZP_LOCK");
    assert!(row.contains(line) && row.contains("DELETE: DELETED"));
    assert!(!row.contains("HALF_DELETED"), "{row}");
}
#[test]
fn the_prog_gate_decides_each_shape_by_trdir_reposrc_state_and_tadir() {
    let sh = [
        ("Z1", true, &[][..], true),
        ("Z2", true, &["A"][..], false),
        ("Z3", true, &["I"][..], false),
        ("Z4", false, &["I"][..], false),
        ("Z5", true, &[][..], false),
        ("Z6", false, &[][..], false),
    ];
    let mut r = Vec::new();
    for &(n, t, s, d) in &sh {
        r.extend(prog_gate(n, t, s, d));
    }
    r.extend(sim());
    let ns: Vec<String> = sh.iter().map(|(n, ..)| format!("PROG:{n}")).collect();
    let (_, rep) = plan_run(r, &ns.iter().map(String::as_str).collect::<Vec<_>>());
    let row = |n: &str| row_output(&rep.outcome.stdout, n);
    let (rej, ok) = ("DELETE_SIM: REJECTED", "DELETE_SIM: SIMULATED_OK");
    let td = |n: &str| format!("WILL REMOVE TADIR entry of {n} if its package is $TMP");
    let still = "still exists; --remains removes only the remains of a half-deleted program; delete it without --remains";
    let odd = "has a source row that is not inactive-only (REPOSRC R3STATE A) and no TRDIR row; --remains does not know this shape";
    has(&row("Z1"), &[rej, &format!("PROG Z1 {still}")]);
    has(&row("Z2"), &[rej, &format!("PROG Z2 {odd}")]);
    has(&row("Z3"), &[ok, "WILL REMOVE Z3", &td("Z3")]);
    let (z4, z5) = (row("Z4"), row("Z5"));
    has(&z4, &[ok, "WILL REMOVE Z4"]);
    has(&z5, &[ok, &td("Z5")]);
    assert!(!z4.contains(&td("Z4")) && !z5.lines().any(|l| l == "WILL REMOVE Z5"));
    assert!(row("Z6").contains("DELETE_SIM: NOT_FOUND"));
    let snip = prog_snippet(&[pr("Z3", 3), pr("Z4", 1), pr("Z5", 2)]);
    assert_eq!(snippet_from(&rep.outcome.stdout), snip);
    let pl = rep.plan.expect("plan");
    assert_eq!(pl.objects.len(), 3);
    for x in &pl.objects {
        assert!(x.0 == "PROG" && x.2 == sha256(&snip));
    }
}
#[test]
fn a_prog_evidence_read_that_cannot_tell_rejects_the_row() {
    let col = preview(&[("PROGNAME", &[Some("ZP_COL")])]);
    let (pc, rs) = ([Some("ZP_CAP"); 3], [Some("I"); 3]);
    let cap = preview(&[("PROGNAME", &pc), ("R3STATE", &rs)]);
    let diff = preview(&[("PROGNAME", &[Some("ZP_OTHER")]), ("R3STATE", &[Some("I")])]);
    let tstc = preview(&[("TCODE", &[Some("ZT")])]);
    let cs = [
        ("ZP_COL", col, "ERROR: REPOSRC"),
        ("ZP_CAP", cap, "REPOSRC returned the row limit of 3"),
        ("ZP_DIFF", diff, "REPOSRC returned a different program"),
    ];
    let mut r = Vec::new();
    for (n, b, _) in &cs {
        let mut g = prog_gate(n, false, &[], false);
        g[1] = Ok(Response::text(200, b.clone()));
        r.extend(g);
    }
    let mut g = prog_gate("ZP_TSTC", false, &[], false);
    g[3] = Ok(Response::text(200, tstc));
    r.extend(g);
    let ts = ["PROG:ZP_COL", "PROG:ZP_CAP", "PROG:ZP_DIFF", "PROG:ZP_TSTC"];
    let (tr, rep) = plan_run(r, &ts);
    for (n, _, why) in &cs {
        let row = row_output(&rep.outcome.stdout, n);
        has(&row, &["DELETE_SIM: REJECTED", why]);
    }
    let row = row_output(&rep.outcome.stdout, "ZP_TSTC");
    assert!(row.contains("DELETE_SIM: REJECTED"));
    assert!(row.contains("TSTC answered without the expected columns"));
    assert_eq!(tr.calls.len(), 4 * PROG_GATE_PREVIEWS);
    assert_eq!(rep.plan.expect("plan").objects.len(), 0);
}
#[test]
fn the_prog_snippet_runs_delete_report_state_i_and_the_guarded_prog_tadir_step() {
    let text = prog_snippet(&[pr("ZP_A", 3), pr("ZP_B", 2), pr("ZP_C", 1)]);
    assert!(run_snippet::check(&text).is_ok());
    assert!(text.lines().all(|l| l.chars().count() <= MAX_LINE));
    assert!(!text.contains("RS_DELETE_PROGRAM"));
    assert_eq!(
        text.lines()
            .filter(|l| l.starts_with("DATA "))
            .collect::<Vec<_>>(),
        [
            "DATA lv_rc TYPE sy-subrc.",
            "DATA lv_devclass TYPE tadir-devclass.",
            "DATA lv_left TYPE abap_bool.",
        ]
    );
    let b: Vec<&str> = text.split("CLEAR lv_left.").skip(1).collect();
    let at = |s: &str| b[0].find(s).expect(s);
    let d = at("DELETE REPORT 'ZP_A' STATE 'I'.");
    let f = at("IF lv_rc <> 0.\nlv_left = abap_true.\nENDIF.");
    let g = at("IF lv_left = abap_false AND sy-subrc = 0 AND lv_devclass = '$TMP'.");
    assert!(d < f && f < g && b[0].contains("obj_name = 'ZP_A'"));
    assert!(!b[1].contains("DELETE REPORT") && b[1].contains("obj_name = 'ZP_B'"));
    assert!(!b[2].contains("obj_name = 'ZP_C'"));
    for m in "object = 'PROG'\nwi_tadir_object       = 'PROG'\nAND delflag <> 'X'.".lines() {
        assert!(b[..2].iter().all(|x| x.contains(m)), "{m}");
    }
    let clas = |t| (Clas, "ZCL_T".into(), vec![include("ZCL_T", "CM001")], t);
    assert!(!prog_snippet(&[clas(false)]).contains("TR_TADIR_INTERFACE"));
}
#[test]
fn a_simulate_of_one_prog_row_sends_seven_previews() {
    let mut r = prog_gate("ZP_ONE", false, &["I"], false);
    r.extend(sim());
    let (tr, rep) = plan_run(r, &["PROG:ZP_ONE"]);
    assert_eq!(tr.calls.len(), PROG_GATE_PREVIEWS + SIMULATE_PREVIEWS);
    assert_eq!(tr.calls.len(), 7);
    assert!(rep.plan.unwrap().objects[0].2 == sha256(&snippet_from(&rep.outcome.stdout)));
}
#[test]
fn a_prog_only_batch_runs_once_and_each_row_gets_its_own_lines() {
    let c = Connection::test_insecure();
    let mut g = prog_gate("ZP_A", false, &[], true);
    g.extend(prog_gate("ZP_B", true, &[], false));
    let mut r = g.clone();
    r.extend(sim());
    let (_, rep) = plan_run(r, &["PROG:ZP_A", "PROG:ZP_B"]);
    let snip = prog_snippet(&[pn("ZP_A"), pr("ZP_B", 2)]);
    let rp = |n: &str, t: bool| prog_gate(n, t, &[], false).into_iter().take(3);
    let read: Vec<Reply> = rp("ZP_A", false).chain(rp("ZP_B", true)).collect();
    let la = "REMOVED ZP_A";
    let lb = "NOT_REMOVED ZP_B: TR_TADIR_INTERFACE sy-subrc 1";
    let out = run_outcome(&format!("{la}\n{lb}"), "", 0, Some(Verdict::Ran));
    let plan = rep.plan.expect("plan");
    let seen = run_batch(&c, &plan, &["PROG:ZP_A", "PROG:ZP_B"], g, vec![read], out);
    assert_eq!((seen.runs.get(), seen.opens.get()), (1, 1));
    assert_eq!(seen.texts.borrow().front().unwrap(), &snip);
    assert_eq!(seen.batch.calls.len(), 2 * PROG_GATE_PREVIEWS);
    let rs = &seen.report.results;
    assert!(rs[0].status == DeleteStatus::Deleted && rs[1].status == DeleteStatus::HalfDeleted);
    let o = &seen.report.outcome.stdout;
    let (ra, rb) = (row_output(o, "ZP_A"), row_output(o, "ZP_B"));
    assert!(ra.contains(la) && ra.contains("DELETE: DELETED"));
    assert!(rb.contains(lb) && rb.contains("DELETE: HALF_DELETED"));
    assert!(!ra.contains("ZP_B") && !rb.contains("ZP_A"));
    let hint = "PROG ZP_B is half-deleted: object directory entry (TADIR); delete PROG:ZP_B --remains removes its inactive-only source, and its directory entry if its package is $TMP";
    assert_eq!(rs[1].reason.as_deref(), Some(hint));
}
#[test]
fn a_batch_that_mixes_clas_and_prog_rows_is_refused_before_any_request() {
    let mut t = ScriptedTransport::replies(vec![]);
    let (c, p) = (Connection::test_insecure(), Policies::default());
    let env = RemainsEnv::of(&c, BackendKind::RfcSadt, CancelFlag::new());
    let mut b = RemainsDelete::new(&mut t, env);
    let ts = ["CLAS:ZCL_A".parse().unwrap(), "PROG:ZP_A".parse().unwrap()];
    let path = tempfile::tempdir().unwrap().path().join("plan.json");
    let ctx = context_of(&c, &p);
    let o = delete::run_until(&mut b, &ctx, &ts, None, true, &path, &mut || false);
    assert!(t.calls.is_empty());
    let stop = "STOP: --remains takes rows of one kind per command (CLAS or PROG); split the batch";
    assert_eq!((o.exit, o.stderr.trim()), (2, stop));
}
#[test]
fn a_tadir_row_that_appears_after_the_simulate_changes_the_hash_and_the_run_answers_plan_changed() {
    let c = Connection::test_insecure();
    let mut r = prog_gate("ZP", false, &["I"], false);
    r.extend(sim());
    let (_, rep) = plan_run(r, &["PROG:ZP"]);
    let g = prog_gate("ZP", true, &["I"], false);
    let seen = check_batch(&c, &rep.plan.expect("plan"), &["PROG:ZP"], g, true);
    let row = row_output(&seen.report.outcome.stdout, "ZP");
    assert!(row.contains("Plan changed since simulate; simulate again"));
    assert!(row.contains("DELETE: REJECTED"));
    assert_eq!(seen.batch.calls.len(), PROG_GATE_PREVIEWS);
    assert_eq!(seen.opens.get(), 0);
}
#[test]
fn a_class_tadir_row_that_appears_after_the_simulate_answers_plan_changed_and_runs_nothing() {
    let c = Connection::test_insecure();
    let mut r = gate("ZCL_A", "", &["CM001"], &[]);
    r.extend(sim());
    let (_, rep) = plan_run(r, &["CLAS:ZCL_A"]);
    let g = gate("ZCL_A", "D", &["CM001"], &[]);
    let seen = check_batch(&c, &rep.plan.expect("plan"), &["CLAS:ZCL_A"], g, true);
    let row = row_output(&seen.report.outcome.stdout, "ZCL_A");
    assert!(row.contains("Plan changed since simulate; simulate again"));
    assert!(row.contains("DELETE: REJECTED"));
    assert_eq!(seen.batch.calls.len(), GATE_PREVIEWS);
    assert_eq!(seen.opens.get(), 0);
}
