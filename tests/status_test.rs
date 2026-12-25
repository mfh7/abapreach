//! `status::object_state` on a scripted transport.

mod common;

use abapreach::backend::Failure;
use abapreach::operation::dictionary::PreviewError;
use abapreach::operation::read_table::CLI_MAX_ROWS;
use abapreach::operation::sql::FREESTYLE_URI;
use abapreach::operation::status::{Kind, ObjectState, object_state};
use abapreach::policy::Policies;
use abapreach::transport::{Response, TransportError};
use common::{ScriptedTransport, preview};

type Reply = Result<Response, TransportError>;
const IC: &str = "OBJECT OBJ_NAME UNAME";
const TC: &str = "FUNCNAME PNAME INCLUDE";
const NONE: &str = "INACTIVE: no entry in SAP's list of inactive objects (DWINACTIV)";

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

/// A data preview of `names`; `|` separates the cells of a row.
fn rows(names: &str, rows: &[&str]) -> Reply {
    let names: Vec<&str> = names.split(' ').collect();
    let cells: Vec<Vec<Option<&str>>> = (0..names.len())
        .map(|at| rows.iter().map(|row| row.split('|').nth(at)).collect())
        .collect();
    let named: Vec<(&str, &[Option<&str>])> = names
        .iter()
        .zip(&cells)
        .map(|(name, values)| (*name, values.as_slice()))
        .collect();
    ok(preview(&named))
}

/// The dictionary check of `table` and its data preview.
fn read(table: &str, names: &str, rows_in: &[&str]) -> Vec<Reply> {
    vec![dd02l(table), rows(names, rows_in)]
}

fn dw(rows_in: &[&str]) -> Vec<Reply> {
    read("DWINACTIV", IC, rows_in)
}

fn tf(rows_in: &[&str]) -> Vec<Reply> {
    read("TFDIR", TC, rows_in)
}

fn run(kind: Kind, name: &str, p: &Policies, replies: Vec<Reply>) -> (ObjectState, Vec<String>) {
    let mut t = ScriptedTransport::replies(replies);
    let state = object_state(&mut t, kind, name, p).unwrap();
    let bodies = t
        .calls
        .iter()
        .filter(|c| c.uri.starts_with(FREESTYLE_URI))
        .map(|c| String::from_utf8(c.body.clone()).unwrap())
        .collect();
    t.assert_finished();
    (state, bodies)
}

fn flat(state: &ObjectState, bodies: &[String]) -> String {
    format!("{}#{}", state.inactive.join("|"), bodies.join("|"))
}

fn check(kind: Kind, name: &str, replies: Vec<Reply>, want: &str) {
    let (state, bodies) = run(kind, name, &Policies::default(), replies);
    assert_eq!(flat(&state, &bodies), want);
}

#[test]
fn status_of_a_program_lists_the_inactive_rows_and_the_newest_change() {
    let replies = dw(&[
        "REPS|ZPROG|USER",
        "REPS|ZPROG|OTHER\tUSER",
        "DYNP|ZPROG 0100|THIRD",
    ]);
    let want = "INACTIVE: listed in SAP's list of inactive objects (DWINACTIV)|INACTIVE DYNP ZPROG 0100 user=THIRD|INACTIVE REPS ZPROG user=OTHER?USER|INACTIVE REPS ZPROG user=USER#SELECT OBJECT, OBJ_NAME, UNAME FROM DWINACTIV WHERE OBJ_NAME LIKE 'ZPROG%'";
    check(Kind::Prog, "zprog", replies, want);
}

#[test]
fn status_of_a_function_module_reads_its_include_also_in_a_namespace() {
    let mut replies = tf(&["Z_FUNC|/NS/SAPLX|17"]);
    replies.extend(dw(&["FUNC|Z_FUNC|USER"]));
    replies.extend(dw(&[]));
    let want = "INACTIVE: listed in SAP's list of inactive objects (DWINACTIV)|INACTIVE FUNC Z_FUNC user=USER#SELECT FUNCNAME, PNAME, INCLUDE FROM TFDIR WHERE FUNCNAME = 'Z_FUNC'|SELECT OBJECT, OBJ_NAME, UNAME FROM DWINACTIV WHERE OBJ_NAME LIKE '/NS/LX%' OR OBJ_NAME LIKE '/NS/SAPLX%' OR OBJ_NAME LIKE '/NS/X%'|SELECT OBJECT, OBJ_NAME, UNAME FROM DWINACTIV WHERE OBJECT = 'FUNC' AND OBJ_NAME IN ( 'Z_FUNC' )";
    check(Kind::Func, "Z_FUNC", replies, want);
    let mut plain = tf(&["Z_FUNC|SAPLSENT|17"]);
    plain.extend(dw(&[]));
    plain.extend(dw(&[]));
    let want = "INACTIVE: no entry in SAP's list of inactive objects (DWINACTIV)#SELECT FUNCNAME, PNAME, INCLUDE FROM TFDIR WHERE FUNCNAME = 'Z_FUNC'|SELECT OBJECT, OBJ_NAME, UNAME FROM DWINACTIV WHERE OBJ_NAME LIKE 'LSENT%' OR OBJ_NAME LIKE 'SAPLSENT%' OR OBJ_NAME LIKE 'SENT%'|SELECT OBJECT, OBJ_NAME, UNAME FROM DWINACTIV WHERE OBJECT = 'FUNC' AND OBJ_NAME IN ( 'Z_FUNC' )";
    check(Kind::Func, "Z_FUNC", plain, want);
}

#[test]
fn status_unknown_part_leaves_the_other_part_printed() {
    let mut p = Policies::default();
    p.read_table_denied.push("DWINACTIV".to_owned());
    let (state, bodies) = run(Kind::Prog, "ZPROG", &p, Vec::new());
    let want = "INACTIVE: UNKNOWN: table DWINACTIV is on the read_table_denied list#";
    assert_eq!(flat(&state, &bodies), want);
}

#[test]
fn status_at_the_row_limit_is_unknown_not_partial() {
    let held: Vec<&str> = vec!["REPS|ZPROG|USER"; CLI_MAX_ROWS as usize];
    let replies = dw(&held);
    let want = format!(
        "INACTIVE: UNKNOWN: DWINACTIV: the reply reached the {CLI_MAX_ROWS} row limit#SELECT OBJECT, OBJ_NAME, UNAME FROM DWINACTIV WHERE OBJ_NAME LIKE 'ZPROG%'"
    );
    check(Kind::Prog, "ZPROG", replies, &want);
}

#[test]
fn status_without_a_row_says_so() {
    let want = "INACTIVE: no entry in SAP's list of inactive objects (DWINACTIV)#SELECT OBJECT, OBJ_NAME, UNAME FROM DWINACTIV WHERE OBJ_NAME LIKE 'ZPROG%'";
    check(Kind::Prog, "ZPROG", dw(&[]), want);
    let want = "INACTIVE: no entry in SAP's list of inactive objects (DWINACTIV)#SELECT FUNCNAME, PNAME, INCLUDE FROM TFDIR WHERE FUNCNAME = 'Z_FUNC'";
    check(Kind::Func, "Z_FUNC", tf(&[]), want);
}

#[test]
fn status_connectivity_or_refused_logon_is_an_error_and_sends_nothing_more() {
    for (failure, error) in [
        (
            Failure::PreSendConnectivity,
            TransportError::PreSendConnectivity("no route".to_owned()),
        ),
        (
            Failure::Authorization,
            TransportError::Authorization("logon refused".to_owned()),
        ),
    ] {
        let replies = vec![
            dd02l("DWINACTIV"),
            Err(error),
            Ok(Response::text(200, "must not be sent")),
        ];
        let mut t = ScriptedTransport::replies(replies);
        let error = object_state(&mut t, Kind::Prog, "ZPROG", &Policies::default()).unwrap_err();
        match error {
            PreviewError::Failed { failure: got, .. } => assert_eq!(got, failure),
            other => panic!("{other:?}"),
        }
        assert_eq!(t.calls.len(), 2);
    }
    for (failure, error) in [
        (
            Failure::PreSendConnectivity,
            TransportError::PreSendConnectivity("no route".to_owned()),
        ),
        (
            Failure::Authorization,
            TransportError::Authorization("logon refused".to_owned()),
        ),
    ] {
        let replies = vec![
            dd02l("TFDIR"),
            Err(error),
            Ok(Response::text(200, "must not be sent")),
        ];
        let mut t = ScriptedTransport::replies(replies);
        let error = object_state(&mut t, Kind::Func, "Z_FUNC", &Policies::default()).unwrap_err();
        match error {
            PreviewError::Failed { failure: got, .. } => assert_eq!(got, failure),
            other => panic!("{other:?}"),
        }
        assert_eq!(t.calls.len(), 2);
    }
}

#[test]
fn status_rejects_a_name_before_any_statement() {
    for kind in [Kind::Prog, Kind::Doma, Kind::Dtel, Kind::Tabl, Kind::Ttyp] {
        let mut t = ScriptedTransport::replies(Vec::new());
        for name in ["Z BAD", "z-bad", ""] {
            let error = object_state(&mut t, kind, name, &Policies::default()).unwrap_err();
            assert!(matches!(error, PreviewError::Rejected(_)), "{error:?}");
        }
        assert!(t.calls.is_empty());
    }
    for kind in [Kind::Func, Kind::Clas, Kind::Intf] {
        let mut t = ScriptedTransport::replies(Vec::new());
        for name in [&"Z".repeat(31), &"Z BAD".to_owned(), &"z-bad".to_owned()] {
            let error = object_state(&mut t, kind, name, &Policies::default()).unwrap_err();
            assert!(matches!(error, PreviewError::Rejected(_)), "{error:?}");
        }
        assert!(t.calls.is_empty());
    }
    let mut replies = tf(&["Z_FUNC|SAPLSENT|17"]);
    replies.extend(dw(&[]));
    replies.extend(dw(&[]));
    let mut t = ScriptedTransport::replies(replies);
    let state = object_state(&mut t, Kind::Func, "z_func", &Policies::default()).unwrap();
    assert_eq!(state.inactive, [NONE]);
    assert_eq!(t.calls.len(), 6);
}

#[test]
fn status_function_module_with_a_bad_or_failed_tfdir_read_is_unknown() {
    let cases: Vec<Vec<Reply>> = vec![
        tf(&["Z_FUNC|SAPLOTHER|17", "Z_FUNC|SAPLSENT|17"]),
        tf(&["Z_FUNC|ZPROG|17"]),
        tf(&["Z_FUNC|SAPLSENT|17A"]),
        vec![dd02l("TFDIR"), Ok(Response::text(500, "boom"))],
    ];
    for replies in cases {
        let mut t = ScriptedTransport::replies(replies);
        let state = object_state(&mut t, Kind::Func, "Z_FUNC", &Policies::default()).unwrap();
        assert_eq!(state.inactive.len(), 1, "{:?}", state.inactive);
        assert!(
            state.inactive[0].starts_with("INACTIVE: UNKNOWN: "),
            "{:?}",
            state.inactive
        );
        assert_eq!(t.calls.len(), 2);
    }
}
