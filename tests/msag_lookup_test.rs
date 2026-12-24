//! The SELECTs behind deploy simulate: the statements, the languages and cases (a) to (g).

mod common;

use abapreach::operation::msag_lookup::{Findings, lookup, statement_count};
use abapreach::operation::msag_plan::Plan;
use abapreach::policy::Policies;
use abapreach::transport::{Response, TransportError};
use common::ScriptedTransport;
use std::collections::{BTreeMap, BTreeSet};

type Reply = Result<Response, TransportError>;

fn ok(body: impl AsRef<str>) -> Reply {
    Ok(Response::text(200, body))
}

fn dd02l(table: &str) -> Reply {
    ok(common::preview(&[
        ("TABNAME", &[Some(table)]),
        ("TABCLASS", &[Some("TRANSP")]),
        ("VIEWCLASS", &[None]),
    ]))
}

fn statement(table: &str, reply: Reply) -> Vec<Reply> {
    vec![dd02l(table), reply]
}

fn rows(columns: &[(&str, &[&str])]) -> Reply {
    let cells: Vec<Vec<Option<&str>>> = columns
        .iter()
        .map(|(_, values)| values.iter().map(|value| Some(*value)).collect())
        .collect();
    let named: Vec<(&str, &[Option<&str>])> = columns
        .iter()
        .zip(&cells)
        .map(|((name, _), values)| (*name, values.as_slice()))
        .collect();
    ok(common::preview(&named))
}

fn empty(columns: &[&str]) -> Reply {
    let columns: Vec<(&str, &[&str])> = columns.iter().map(|name| (*name, &[][..])).collect();
    rows(&columns)
}

fn plan(added: &[&str], changed: &[(&str, &str)], deleted: &[&str]) -> Plan {
    let pairs = |items: &[&str], text: &str| {
        items
            .iter()
            .map(|number| ((*number).to_owned(), text.to_owned()))
            .collect()
    };
    Plan {
        description: None,
        added: pairs(added, "New"),
        changed: changed
            .iter()
            .map(|(number, flag)| {
                (
                    (*number).to_owned(),
                    "Old".to_owned(),
                    "New".to_owned(),
                    (*flag).to_owned(),
                )
            })
            .collect(),
        deleted: pairs(deleted, "Old"),
    }
}

fn set(numbers: &[&str]) -> BTreeSet<String> {
    numbers.iter().map(|number| (*number).to_owned()).collect()
}

fn run_with(
    plan: &Plan,
    master_key: &str,
    policies: &Policies,
    replies: Vec<Reply>,
) -> (Result<Findings, String>, Vec<String>) {
    let mut transport = ScriptedTransport::replies(replies);
    let result = lookup(&mut transport, "ZMSG", master_key, plan, policies);
    let bodies = transport
        .calls
        .iter()
        .map(|call| String::from_utf8_lossy(&call.body).into_owned())
        .collect();
    transport.assert_finished();
    (result, bodies)
}

fn statements(bodies: &[String]) -> Vec<String> {
    bodies
        .iter()
        .filter(|body| !body.contains("DD02L"))
        .cloned()
        .collect()
}

#[test]
fn lookup_statements_use_the_asked_name_and_cover_added_numbers() {
    let plan = plan(&["005"], &[("002", "false")], &["004"]);
    let replies = [
        statement("T100", empty(&["MSGNR", "SPRSL"])),
        statement("T100U", empty(&["MSGNR", "SELFDEF"])),
        statement("DOKIL", empty(&["OBJECT", "LANGU", "DOKSTATE", "SELFDEF"])),
        statement(
            "DOKIL",
            empty(&["OBJECT", "ID", "LANGU", "DOKSTATE", "SELFDEF"]),
        ),
    ]
    .concat();
    let (result, bodies) = run_with(&plan, "D", &Policies::default(), replies);
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(bodies.len(), 8);
    assert_eq!(
        statements(&bodies),
        vec![
            "SELECT MSGNR, SPRSL FROM T100 WHERE ARBGB = 'ZMSG' AND SPRSL <> 'D' AND MSGNR IN ( '002', '004', '005' )".to_owned(),
            "SELECT MSGNR, SELFDEF FROM T100U WHERE ARBGB = 'ZMSG'".to_owned(),
            "SELECT OBJECT, LANGU, DOKSTATE, SELFDEF FROM DOKIL WHERE ID = 'NA' AND TYP = 'E' AND OBJECT IN ( 'ZMSG002', 'ZMSG004', 'ZMSG005' )".to_owned(),
            "SELECT OBJECT, ID, LANGU, DOKSTATE, SELFDEF FROM DOKIL WHERE OBJECT IN ( 'ZMSG004' )".to_owned(),
        ]
    );
}

#[test]
fn lookup_lists_the_other_languages_of_every_changed_deleted_and_added_number() {
    let plan = plan(&["003", "004"], &[("001", "false")], &["002"]);
    let replies = [
        statement(
            "T100",
            rows(&[
                ("MSGNR", &["001", "001", "002", "003", "009"]),
                ("SPRSL", &["D", "F", "F", "D", "D"]),
            ]),
        ),
        statement("T100U", empty(&["MSGNR", "SELFDEF"])),
        statement("DOKIL", empty(&["OBJECT", "LANGU", "DOKSTATE", "SELFDEF"])),
        statement(
            "DOKIL",
            empty(&["OBJECT", "ID", "LANGU", "DOKSTATE", "SELFDEF"]),
        ),
    ]
    .concat();
    let (result, _) = run_with(&plan, "D", &Policies::default(), replies);
    let expected = BTreeMap::from([
        ("001".to_owned(), set(&["D", "F"])),
        ("002".to_owned(), set(&["F"])),
        ("003".to_owned(), set(&["D"])),
        ("004".to_owned(), set(&[])),
    ]);
    assert_eq!(result.unwrap().languages, expected);
}

#[test]
fn runner_cases_a_b_and_d_are_separate_results() {
    let plan = plan(
        &["010"],
        &[
            ("001", "true"),
            ("002", "true"),
            ("003", "false"),
            ("004", "false"),
            ("005", "false"),
            ("006", "false"),
        ],
        &[],
    );
    let replies = [
        statement("T100", empty(&["MSGNR", "SPRSL"])),
        statement(
            "T100U",
            rows(&[
                ("MSGNR", &["001", "002", "003", "004", "005", "006"]),
                ("SELFDEF", &["", "", "", "1", "", ""]),
            ]),
        ),
        statement(
            "DOKIL",
            rows(&[
                (
                    "OBJECT",
                    &[
                        "ZMSG001", "ZMSG002", "ZMSG003", "ZMSG004", "ZMSG005", "ZMSG006",
                    ],
                ),
                ("LANGU", &["D", "E", "D", "E", "D", "E"]),
                ("DOKSTATE", &["A", "A", "A", "N", "N", "A"]),
                ("SELFDEF", &["", "", "", "", "2", ""]),
            ]),
        ),
    ]
    .concat();
    let (result, _) = run_with(&plan, "D", &Policies::default(), replies);
    let findings = result.unwrap();
    assert_eq!(findings.runner_flag_true, set(&["001", "002"]));
    assert_eq!(
        findings.runner_long_text_without_english,
        set(&["001", "003"])
    );
    assert_eq!(findings.runner_selfdef, set(&["004", "005"]));
}

#[test]
fn cases_c_e_f_and_g_are_sorted_from_dokil_and_t100u() {
    let plan = plan(
        &["006", "007"],
        &[("001", "false"), ("005", "false")],
        &["002", "003"],
    );
    let replies = [
        statement("T100", empty(&["MSGNR", "SPRSL"])),
        statement("T100U", rows(&[("MSGNR", &["005"]), ("SELFDEF", &[""])])),
        statement(
            "DOKIL",
            rows(&[
                ("OBJECT", &["ZMSG002", "ZMSG006", "ZMSG001"]),
                ("LANGU", &["D", "E", "E"]),
                ("DOKSTATE", &["A", "A", "N"]),
                ("SELFDEF", &["", "", ""]),
            ]),
        ),
        statement(
            "DOKIL",
            rows(&[
                ("OBJECT", &["ZMSG002", "ZMSG003"]),
                ("ID", &["NA", "ZFOO001"]),
                ("LANGU", &["D", "E"]),
                ("DOKSTATE", &["A", "A"]),
                ("SELFDEF", &["", ""]),
            ]),
        ),
    ]
    .concat();
    let (result, _) = run_with(&plan, "D", &Policies::default(), replies);
    let findings = result.unwrap();
    assert_eq!(findings.deleted_long_text, set(&["002"]));
    assert_eq!(findings.added_long_text, set(&["006"]));
    assert_eq!(findings.deleted_other_id, set(&["003"]));
    assert_eq!(findings.changed_without_t100u, set(&["001"]));
    assert!(findings.runner_flag_true.is_empty());
    assert!(findings.runner_long_text_without_english.is_empty());
    assert!(findings.runner_selfdef.is_empty());
}

#[test]
fn an_unknown_select_is_an_error_and_sends_nothing_further() {
    let plan = plan(&["003"], &[("001", "false")], &["002"]);
    let default = Policies::default();
    let run = |policies: &Policies, replies: Vec<Reply>| run_with(&plan, "D", policies, replies);
    let denied = Policies {
        read_table_denied: vec!["T100".to_owned()],
        ..Policies::default()
    };

    let (result, bodies) = run(&denied, vec![]);
    let error = result.unwrap_err();
    assert!(error.contains("T100"), "{error}");
    assert!(error.contains("read_table_denied"), "{error}");
    assert_eq!(bodies.len(), 0);
    let none: &[Option<&str>] = &[];
    let dictionary = ok(common::preview(&[
        ("TABNAME", none),
        ("TABCLASS", none),
        ("VIEWCLASS", none),
    ]));
    let (result, bodies) = run(&default, vec![dictionary]);
    let error = result.unwrap_err();
    assert!(error.contains("T100"), "{error}");
    assert!(error.contains("ABAP dictionary"), "{error}");
    assert_eq!(bodies.len(), 1);
    let failed = statement("T100", Ok(Response::text(500, "<exc/>")));
    let (result, bodies) = run(&default, failed);
    let error = result.unwrap_err();
    assert!(error.contains("T100"), "{error}");
    assert!(error.contains("HTTP 500"), "{error}");
    assert_eq!(bodies.len(), 2);
    let missing = statement("T100", ok(common::preview(&[("MSGNR", &[Some("001")])])));
    let (result, bodies) = run(&default, missing);
    let error = result.unwrap_err();
    assert!(error.contains("T100") && error.contains("SPRSL"), "{error}");
    assert_eq!(bodies.len(), 2);
    let numbers: Vec<Option<&str>> = vec![Some("001"); 5000];
    let many = ok(common::preview(&[("MSGNR", &numbers), ("SPRSL", &numbers)]));
    let (result, bodies) = run(&default, statement("T100", many));
    let error = result.unwrap_err();
    assert!(error.contains("T100") && error.contains("5000"), "{error}");
    assert_eq!(bodies.len(), 2);
}

#[test]
fn the_statement_count_equals_what_lookup_sends() {
    assert_eq!(statement_count(&Plan::default()), 0);
    let description_only = Plan {
        description: Some(("Old".to_owned(), "New".to_owned())),
        ..Plan::default()
    };
    assert_eq!(statement_count(&description_only), 0);
    assert_eq!(statement_count(&plan(&["005"], &[], &[])), 2);
    assert_eq!(statement_count(&plan(&[], &[("002", "false")], &[])), 3);
    assert_eq!(statement_count(&plan(&[], &[], &["004"])), 3);
    let every = plan(&["005"], &[("002", "false")], &["004"]);
    let replies = [
        statement("T100", empty(&["MSGNR", "SPRSL"])),
        statement("T100U", empty(&["MSGNR", "SELFDEF"])),
        statement("DOKIL", empty(&["OBJECT", "LANGU", "DOKSTATE", "SELFDEF"])),
        statement(
            "DOKIL",
            empty(&["OBJECT", "ID", "LANGU", "DOKSTATE", "SELFDEF"]),
        ),
    ]
    .concat();
    let (result, bodies) = run_with(&every, "D", &Policies::default(), replies);
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(statement_count(&every), statements(&bodies).len());
    let numbers: Vec<String> = (1..=101).map(|number| format!("{number:03}")).collect();
    let listed: Vec<&str> = numbers.iter().map(String::as_str).collect();
    assert_eq!(statement_count(&plan(&listed, &[], &[])), 4);
    assert_eq!(statement_count(&plan(&[], &[], &listed)), 6);
}
