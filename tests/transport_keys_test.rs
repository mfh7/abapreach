//! `transport_keys::key_conflicts` on a scripted transport.

mod common;

use abapreach::backend::Failure;
use abapreach::operation::dictionary::PreviewError;
use abapreach::operation::read_table::CLI_MAX_ROWS;
use abapreach::operation::sql::FREESTYLE_URI;
use abapreach::operation::transport_check::{CheckError, Request};
use abapreach::operation::transport_keys::key_conflicts;
use abapreach::policy::Policies;
use abapreach::transport::{Response, TransportError};
use common::{ScriptedTransport, preview};
use std::collections::BTreeSet;

const TR: &str = "DEVK900001";
const TASK_A: &str = "DEVK900002";
const TASK_B: &str = "DEVK900003";
const OTHER: &str = "DEVK900100";
const OTHER_TASK: &str = "DEVK900101";
const OU: &str = "OTHER";
const K6: &str = "TRKORR OBJECT OBJNAME MASTERTYPE MASTERNAME TABKEY";
const T2: &str = "TRKORR OBJ_NAME";
const L5: &str = "TRKORR OBJECT OBJNAME MASTERTYPE MASTERNAME";
const O6: &str = "TRKORR OBJNAME TABKEY AS4USER TRSTATUS STRKORR";
const O5: &str = "TRKORR OBJ_NAME AS4USER TRSTATUS STRKORR";
const G5: &str = "TRKORR OBJNAME AS4USER TRSTATUS STRKORR";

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

/// Replaces `$T`, `$A`, `$B`, `$O`, `$K` and `$U` with the test numbers and owners.
fn expand(text: &str) -> String {
    text.replace("$T", TR)
        .replace("$A", TASK_A)
        .replace("$B", TASK_B)
        .replace("$O", OTHER)
        .replace("$K", OTHER_TASK)
        .replace("$U", OU)
}

/// A data preview of the columns `names` with `rows`; `|` separates the cells of a row.
fn sheet(names: &str, rows: &[&str]) -> Reply {
    let names: Vec<&str> = names.split(' ').collect();
    let rows: Vec<String> = rows.iter().map(|row| expand(row)).collect();
    let rows: Vec<Vec<&str>> = rows.iter().map(|row| row.split('|').collect()).collect();
    let cells: Vec<(&str, Vec<Option<&str>>)> = names
        .iter()
        .enumerate()
        .map(|(at, name)| (*name, rows.iter().map(|row| Some(row[at])).collect()))
        .collect();
    ok(preview(
        &cells
            .iter()
            .map(|(name, values)| (*name, values.as_slice()))
            .collect::<Vec<_>>(),
    ))
}

/// Statements 1 to 6 over one own chunk and one table chunk, with the dictionary reads.
fn script(own: (&[&str], &[&str], &[&str]), other: (&[&str], &[&str], &[&str])) -> Vec<Reply> {
    vec![
        dd02l("E071K"),
        sheet(K6, own.0),
        dd02l("E071"),
        sheet(T2, own.1),
        dd02l("E071K_STR"),
        sheet(L5, own.2),
        dd02l("E071K"),
        dd02l("E070"),
        sheet(O6, other.0),
        dd02l("E071"),
        dd02l("E070"),
        sheet(O5, other.1),
        dd02l("E071K_STR"),
        dd02l("E070"),
        sheet(G5, other.2),
    ]
}

fn run(own: (&[&str], &[&str], &[&str]), other: (&[&str], &[&str], &[&str])) -> ScriptedTransport {
    ScriptedTransport::replies(script(own, other))
}

fn request() -> Request {
    Request {
        lines: Vec::new(),
        own: vec![TR.to_owned(), TASK_A.to_owned(), TASK_B.to_owned()],
        entries: Vec::new(),
        incomplete: Vec::new(),
    }
}

/// The lines of `text` with `$` shorthands expanded; `\n` separates two lines.
fn listed(text: &str) -> Vec<String> {
    expand(text).lines().map(str::to_owned).collect()
}

fn bodies(t: &ScriptedTransport) -> Vec<String> {
    t.calls
        .iter()
        .filter(|c| c.uri.starts_with(FREESTYLE_URI))
        .map(|c| {
            String::from_utf8(c.body.clone())
                .unwrap()
                .replace("\r\n", " ")
        })
        .collect()
}

fn pairs(names: &[&str]) -> BTreeSet<(String, String)> {
    names
        .iter()
        .map(|name| ("TABU".to_owned(), name.to_string()))
        .collect()
}

#[test]
fn key_conflicts_match_equal_and_generic_keys_on_either_side() {
    let mut t = run(
        (
            &[
                "$T|TABU|ZT001|TABU|ZT001|T001",
                "$T|TABU|ZT002|TABU|ZT002|T002*",
            ],
            &[],
            &[],
        ),
        (
            &[
                "$O|ZT001|T001|$U|D|",
                "$O|ZT001|T001   *|$U|D|",
                "$K|ZT002|T002|$U|L|$O",
            ],
            &[],
            &[],
        ),
    );
    let out = key_conflicts(&mut t, &request(), &Policies::default()).unwrap();
    assert_eq!(
        out.lines,
        listed(concat!(
            "CONFLICT-KEY TABU ZT001 key=T001 in=$O request=$O owner=$U status=D\n",
            "CONFLICT-KEY TABU ZT001 key=T001 in=$O request=$O owner=$U status=D other_key=T001   *\n",
            "CONFLICT-KEY TABU ZT002 key=T002* in=$K request=$O owner=$U status=L other_key=T002",
        ))
    );
    assert_eq!(out.count, 3);
    assert!(out.not_checked.is_empty() && out.incomplete.is_empty());
    t.assert_finished();
}

#[test]
fn key_conflicts_take_a_tabu_entry_without_keys_as_the_whole_table_on_both_sides() {
    let mut t = run(
        (
            &["$T|TABU|ZOTHER|TABU|ZOTHER|K9"],
            &["$T|ZTABLE", "$B|ZTASK"],
            &[],
        ),
        (
            &["$O|ZTABLE|0001|$U|D|", "$K|ZTASK|ROW1|$U|L|$O"],
            &["$O|ZOTHER|$U|D|", "$O|ZTABLE|$U|D|"],
            &[],
        ),
    );
    let out = key_conflicts(&mut t, &request(), &Policies::default()).unwrap();
    assert_eq!(
        out.lines,
        listed(concat!(
            "CONFLICT-KEY TABU ZOTHER key=K9 in=$O request=$O owner=$U status=D other_key=*\n",
            "CONFLICT-KEY TABU ZTABLE key=* in=$O request=$O owner=$U status=D other_key=0001\n",
            "CONFLICT-KEY TABU ZTASK key=* in=$K request=$O owner=$U status=L other_key=ROW1",
        ))
    );
    assert_eq!(out.count, 3);
    assert_eq!(out.covered, pairs(&["ZOTHER", "ZTABLE", "ZTASK"]));
    assert!(out.not_checked.is_empty() && out.incomplete.is_empty());
    t.assert_finished();
}

#[test]
fn key_conflicts_never_name_the_request_or_its_own_tasks() {
    let mut t = run(
        (&["$T|TABU|ZTABLE|TABU|ZTABLE|K1"], &[], &[]),
        (
            &[
                "$T|ZTABLE|K1|USER|D|",
                "$A|ZTABLE|K2|USER|D|$T",
                "$O|ZTABLE|K1|$U|D|",
            ],
            &["$T|ZTABLE|USER|D|", "$A|ZTABLE|USER|D|$T"],
            &["$A|ZTABLE|USER|D|$T", "$O|ZTABLE|$U|D|"],
        ),
    );
    let out = key_conflicts(&mut t, &request(), &Policies::default()).unwrap();
    assert_eq!(
        out.lines,
        listed("CONFLICT-KEY TABU ZTABLE key=K1 in=$O request=$O owner=$U status=D")
    );
    assert_eq!(out.count, 1);
    assert_eq!(
        out.not_checked,
        listed("NOT-CHECKED KEY TABU ZTABLE request=$O reason=long-key")
    );
    for line in out.lines.iter().chain(out.not_checked.iter()) {
        assert!(
            !line.contains(TR) && !line.contains(TASK_A) && !line.contains(TASK_B),
            "{line}"
        );
    }
    t.assert_finished();
}

#[test]
fn key_conflicts_report_long_keys_as_not_checked_and_name_the_covered_pairs() {
    let mut t = run(
        (
            &[
                "$T|TABU|ZGOOD|TABU|ZGOOD|K2\tX",
                "$T|TABU|ZBAD'KEY|TABU|ZBAD'KEY|K1",
                "$T|TABU|ZBAD\tKEY|TABU|ZBAD\tKEY|K4",
            ],
            &["$T|ZLONG", "$T|ZBAD'WHOLE", "$T|ZLONG"],
            &["$T|TABU|ZLONG|TABU|ZLONG", "$T|PROG|ZLONG|VDAT|ZLONG"],
        ),
        (
            &["$O|ZGOOD|K2\tX|$U|D|"],
            &[],
            &["$K|ZLONG|$U|L|$O", "$T|ZLONG|USER|D|"],
        ),
    );
    let out = key_conflicts(&mut t, &request(), &Policies::default()).unwrap();
    assert_eq!(
        out.lines,
        listed("CONFLICT-KEY TABU ZGOOD key=K2?X in=$O request=$O owner=$U status=D")
    );
    assert_eq!(out.count, 1);
    assert_eq!(
        out.not_checked,
        listed(concat!(
            "NOT-CHECKED KEY PROG ZLONG request=$T reason=long-key\n",
            "NOT-CHECKED KEY TABU ZBAD'KEY request=$T reason=table-name\n",
            "NOT-CHECKED KEY TABU ZBAD'WHOLE request=$T reason=table-name\n",
            "NOT-CHECKED KEY TABU ZBAD?KEY request=$T reason=table-name\n",
            "NOT-CHECKED KEY TABU ZLONG request=$T reason=long-key\n",
            "NOT-CHECKED KEY TABU ZLONG request=$O reason=long-key",
        ))
    );
    assert_eq!(out.covered, pairs(&["ZGOOD"]));
    assert!(out.incomplete.is_empty());
    for body in bodies(&t) {
        assert!(!body.contains("ZBAD"), "{body}");
    }
    t.assert_finished();

    // No table in 1 and 2: the check stops after statement 3.
    let mut t = ScriptedTransport::replies(vec![
        dd02l("E071K"),
        sheet(K6, &[]),
        dd02l("E071"),
        sheet(T2, &[]),
        dd02l("E071K_STR"),
        sheet(L5, &["$T|TABU|ZLONG|TABU|ZLONG"]),
    ]);
    let out = key_conflicts(&mut t, &request(), &Policies::default()).unwrap();
    assert_eq!(
        out.not_checked,
        listed("NOT-CHECKED KEY TABU ZLONG request=$T reason=long-key")
    );
    assert!(out.covered.is_empty());
    assert_eq!(bodies(&t).len(), 3);
    t.assert_finished();
}

#[test]
fn key_conflicts_leave_a_pair_out_of_covered_when_one_of_its_tables_is_not_checked() {
    // One VDAT pair with two tables, one of them a bad name.
    let mut t = run(
        (
            &[
                "$T|VDAT|ZGOOD|VDAT|ZPAIR|K1",
                "$T|VDAT|ZBAD'KEY|VDAT|ZPAIR|K2",
            ],
            &[],
            &[],
        ),
        (&[], &[], &[]),
    );
    let out = key_conflicts(&mut t, &request(), &Policies::default()).unwrap();
    assert_eq!(
        out.not_checked,
        listed("NOT-CHECKED KEY VDAT ZBAD'KEY request=$T reason=table-name")
    );
    assert!(out.covered.is_empty());
    t.assert_finished();

    // The same pair, the second table bad by a long key on the same pair.
    let mut t = run(
        (
            &["$T|VDAT|ZGOOD|VDAT|ZPAIR|K1"],
            &[],
            &["$T|VDAT|ZLONG|VDAT|ZPAIR"],
        ),
        (&[], &[], &[]),
    );
    let out = key_conflicts(&mut t, &request(), &Policies::default()).unwrap();
    assert_eq!(
        out.not_checked,
        listed("NOT-CHECKED KEY VDAT ZLONG request=$T reason=long-key")
    );
    assert!(out.covered.is_empty());
    t.assert_finished();
}

#[test]
fn key_conflicts_print_at_most_200_lines_and_count_them_all() {
    let own: Vec<String> = (0..201)
        .map(|i| expand(&format!("$T|TABU|ZTABLE|TABU|ZTABLE|K{i:03}")))
        .collect();
    let other: Vec<String> = (0..201)
        .map(|i| expand(&format!("$O|ZTABLE|K{i:03}|$U|D|")))
        .collect();
    let own: Vec<&str> = own.iter().map(String::as_str).collect();
    let other: Vec<&str> = other.iter().map(String::as_str).collect();
    let mut t = run((&own, &[], &[]), (&other, &[], &[]));
    let out = key_conflicts(&mut t, &request(), &Policies::default()).unwrap();
    assert_eq!(out.count, 201);
    assert_eq!(out.lines.len(), 201);
    assert_eq!(out.lines[200], "W: 1 more key conflicts not printed");
    assert!(
        out.lines[..200]
            .iter()
            .all(|line| line.starts_with("CONFLICT-KEY "))
    );
    assert!(out.lines[..200].windows(2).all(|pair| pair[0] < pair[1]));
    t.assert_finished();
}

#[test]
fn key_conflicts_at_the_row_limit_are_incomplete_and_a_failed_read_is_an_error() {
    let count = CLI_MAX_ROWS as usize;
    let full = |names: &str, value: &str| -> Reply {
        let names: Vec<&str> = names.split(' ').collect();
        let cells: Vec<(&str, Vec<Option<&str>>)> = names
            .iter()
            .map(|name| (*name, vec![Some(value); count]))
            .collect();
        ok(preview(
            &cells
                .iter()
                .map(|(name, v)| (*name, v.as_slice()))
                .collect::<Vec<_>>(),
        ))
    };
    let own_list = format!("{TR}, {TASK_A}, {TASK_B}");

    let mut replies = script((&[], &[], &[]), (&[], &[], &[]));
    replies[1] = full(K6, TR);
    let mut t = ScriptedTransport::replies(replies);
    let out = key_conflicts(&mut t, &request(), &Policies::default()).unwrap();
    assert_eq!(
        out.incomplete,
        [format!(
            "E071K: the reply reached the {CLI_MAX_ROWS} row limit ({own_list})"
        )]
    );
    assert_eq!(out.count, 0);
    t.assert_finished();

    let mut replies = script((&[], &[], &[]), (&[], &[], &[]));
    replies[3] = full(T2, "ZWHOLE");
    let mut t = ScriptedTransport::replies(replies);
    let out = key_conflicts(&mut t, &request(), &Policies::default()).unwrap();
    assert_eq!(
        out.incomplete,
        [format!(
            "E071: the reply reached the {CLI_MAX_ROWS} row limit ({TR}, {TASK_A}, {TASK_B})"
        )]
    );
    t.assert_finished();

    // Long keys alone send no table, so the check stops after statement 3.
    let mut replies = script((&[], &[], &[]), (&[], &[], &[]));
    replies.truncate(6);
    replies[5] = full(L5, TR);
    let mut t = ScriptedTransport::replies(replies);
    let out = key_conflicts(&mut t, &request(), &Policies::default()).unwrap();
    assert_eq!(
        out.incomplete,
        [format!(
            "E071K_STR: the reply reached the {CLI_MAX_ROWS} row limit ({own_list})"
        )]
    );
    t.assert_finished();

    let mut replies = script(
        (&["$T|TABU|ZTABLE|TABU|ZTABLE|K1"], &["$T|ZWHOLE"], &[]),
        (&[], &[], &[]),
    );
    replies[8] = full(O6, "X");
    let mut t = ScriptedTransport::replies(replies);
    let out = key_conflicts(&mut t, &request(), &Policies::default()).unwrap();
    assert_eq!(
        out.incomplete,
        [format!(
            "E071K: the reply reached the {CLI_MAX_ROWS} row limit (ZTABLE, ZWHOLE)"
        )]
    );
    assert_eq!(out.count, 0);
    t.assert_finished();

    let mut replies = script(
        (&["$T|TABU|ZTABLE|TABU|ZTABLE|K1"], &["$T|ZWHOLE"], &[]),
        (&[], &[], &[]),
    );
    replies[11] = full(O5, "X");
    let mut t = ScriptedTransport::replies(replies);
    let out = key_conflicts(&mut t, &request(), &Policies::default()).unwrap();
    assert_eq!(
        out.incomplete,
        [format!(
            "E071: the reply reached the {CLI_MAX_ROWS} row limit (ZTABLE, ZWHOLE)"
        )]
    );
    t.assert_finished();

    let mut replies = script(
        (&["$T|TABU|ZTABLE|TABU|ZTABLE|K1"], &["$T|ZWHOLE"], &[]),
        (&[], &[], &[]),
    );
    replies[14] = full(G5, "X");
    let mut t = ScriptedTransport::replies(replies);
    let out = key_conflicts(&mut t, &request(), &Policies::default()).unwrap();
    assert_eq!(
        out.incomplete,
        [format!(
            "E071K_STR: the reply reached the {CLI_MAX_ROWS} row limit (ZTABLE, ZWHOLE)"
        )]
    );
    t.assert_finished();

    let mut t = ScriptedTransport::replies(vec![
        dd02l("E071K"),
        sheet("TRKORR OBJECT OBJNAME MASTERTYPE MASTERNAME", &[]),
    ]);
    let error = key_conflicts(&mut t, &request(), &Policies::default()).unwrap_err();
    assert_eq!(
        error,
        CheckError::Unusable("the reply has no TABKEY column".to_owned())
    );
    t.assert_finished();

    let mut t = ScriptedTransport::replies(vec![
        dd02l("E071K"),
        Err(TransportError::Authorization("logon refused".to_owned())),
    ]);
    match key_conflicts(&mut t, &request(), &Policies::default()).unwrap_err() {
        CheckError::Read(PreviewError::Failed { failure, .. }) => {
            assert_eq!(failure, Failure::Authorization)
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(t.calls.len(), 2);
    t.assert_finished();

    let mut policies = Policies::default();
    policies.read_table_denied.push("E071K".to_owned());
    let mut t = ScriptedTransport::replies(Vec::new());
    let error = key_conflicts(&mut t, &request(), &policies).unwrap_err();
    assert!(
        matches!(&error, CheckError::Stop(message) if message.contains("read_table_denied")),
        "{error:?}"
    );
    assert!(t.calls.is_empty());
}

#[test]
fn key_conflicts_send_table_names_in_chunks_of_30_and_never_a_key() {
    let names: Vec<String> = (1..=31).map(|i| format!("ZTAB{i:02}")).collect();
    let own: Vec<String> = names
        .iter()
        .map(|t| expand(&format!("$T|TABU|{t}|TABU|{t}|MARKKEY")))
        .collect();
    let own: Vec<&str> = own.iter().map(String::as_str).collect();
    let quoted = |ts: &[String]| {
        ts.iter()
            .map(|t| format!("'{t}'"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let (one, two) = (quoted(&names[..30]), quoted(&names[30..]));
    let mut replies = vec![
        dd02l("E071K"),
        sheet(K6, &own),
        dd02l("E071"),
        sheet(T2, &[]),
        dd02l("E071K_STR"),
        sheet(L5, &[]),
    ];
    for (table, cols) in [("E071K", O6), ("E071", O5), ("E071K_STR", G5)] {
        for _ in 0..2 {
            replies.extend([dd02l(table), dd02l("E070"), sheet(cols, &[])]);
        }
    }
    let mut t = ScriptedTransport::replies(replies);
    let out = key_conflicts(&mut t, &request(), &Policies::default()).unwrap();
    assert_eq!(out.count, 0);
    assert!(out.lines.is_empty());
    let plans = bodies(&t);
    assert_eq!(plans.len(), 9);
    let own_list = format!("'{TR}', '{TASK_A}', '{TASK_B}'");
    assert!(plans[0].contains(&format!("FROM E071K WHERE TRKORR IN ( {own_list} )")));
    assert!(plans[1].contains(&format!(
        "WHERE PGMID = 'R3TR' AND OBJECT = 'TABU' AND TRKORR IN ( {own_list} )"
    )));
    assert!(plans[2].contains(&format!("FROM E071K_STR WHERE TRKORR IN ( {own_list} )")));
    for (at, column) in ["E071K~OBJNAME", "E071~OBJ_NAME", "E071K_STR~OBJNAME"]
        .iter()
        .enumerate()
    {
        assert!(plans[3 + at * 2].contains(&format!("{column} IN ( {one} )")));
        assert!(plans[4 + at * 2].contains(&format!("{column} IN ( {two} )")));
        assert!(!plans[3 + at * 2].contains("ZTAB31"));
        assert!(plans[3 + at * 2].contains("E070~TRSTATUS IN ( 'D', 'L' )"));
    }
    for plan in &plans {
        assert!(!plan.contains("MARKKEY"), "{plan}");
        assert!(
            !plan.contains("TABKEY =") && !plan.contains("TABKEY IN"),
            "{plan}"
        );
    }
    t.assert_finished();
}
