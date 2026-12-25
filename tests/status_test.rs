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
const RC: &str = "PROGNAME R3STATE UNAM UDAT UTIME";
const TC: &str = "FUNCNAME PNAME INCLUDE";
const DC: &str = "AS4LOCAL AS4USER AS4DATE AS4TIME";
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

fn rc(rows_in: &[&str]) -> Vec<Reply> {
    read("REPOSRC", RC, rows_in)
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
    format!(
        "{}#{}#{}",
        state.inactive.join("|"),
        state.last_change.join("|"),
        bodies.join("|")
    )
}

fn check(kind: Kind, name: &str, replies: Vec<Reply>, want: &str) {
    let (state, bodies) = run(kind, name, &Policies::default(), replies);
    assert_eq!(flat(&state, &bodies), want);
}

fn padded(name: &str) -> String {
    format!("{name:=<30}")
}

#[test]
fn status_of_a_program_lists_the_inactive_rows_and_the_newest_change() {
    let mut replies = dw(&[
        "REPS|ZPROG|USER",
        "REPS|ZPROG|OTHER\tUSER",
        "DYNP|ZPROG 0100|THIRD",
    ]);
    replies.extend(rc(&[
        "ZPROG|I|OLD|20250101|090000",
        "ZPROG|A|ACTIVE|20260102|120000",
        "ZPROG|A|NEWER|20260103|080000",
    ]));
    let want = "INACTIVE: listed in SAP's list of inactive objects (DWINACTIV)|INACTIVE DYNP ZPROG 0100 user=THIRD|INACTIVE REPS ZPROG user=OTHER?USER|INACTIVE REPS ZPROG user=USER#LAST CHANGE active: 2026-01-03 08:00:00 by NEWER|LAST CHANGE inactive: 2025-01-01 09:00:00 by OLD#SELECT OBJECT, OBJ_NAME, UNAME FROM DWINACTIV WHERE OBJ_NAME LIKE 'ZPROG%'|SELECT PROGNAME, R3STATE, UNAM, UDAT, UTIME FROM REPOSRC WHERE PROGNAME = 'ZPROG'";
    check(Kind::Prog, "zprog", replies, want);
}

#[test]
fn status_of_a_class_keeps_only_the_includes_of_its_own_pool() {
    let pool = padded("ZCL_A_B");
    let foreign = format!("ZCL_AxB{}CP", "=".repeat(23));
    let mut replies = dw(&[]);
    replies.extend(rc(&[
        &format!("{pool}CP|A|OWNER|20260101|100000"),
        &format!("{foreign}|A|FOREIGN|20260102|110000"),
        &format!("{pool}CO|I|INACTIVE|20260103|120000"),
    ]));
    let want = format!(
        "INACTIVE: no entry in SAP's list of inactive objects (DWINACTIV)#LAST CHANGE active: 2026-01-01 10:00:00 by OWNER|LAST CHANGE inactive: 2026-01-03 12:00:00 by INACTIVE#SELECT OBJECT, OBJ_NAME, UNAME FROM DWINACTIV WHERE OBJ_NAME LIKE 'ZCL_A_B%'|SELECT PROGNAME, R3STATE, UNAM, UDAT, UTIME FROM REPOSRC WHERE PROGNAME LIKE '{pool}%'"
    );
    check(Kind::Clas, "ZCL_A_B", replies, &want);
}

#[test]
fn status_of_a_function_module_reads_its_include_also_in_a_namespace() {
    let mut replies = tf(&["Z_FUNC|/NS/SAPLX|17"]);
    replies.extend(dw(&["FUNC|Z_FUNC|USER"]));
    replies.extend(dw(&[]));
    replies.extend(rc(&[
        "/NS/LXU17|I|CHANGER|20260104|101112",
        "/NS/LXU17|A|ACTIVE|20260105|131415",
    ]));
    let want = "INACTIVE: listed in SAP's list of inactive objects (DWINACTIV)|INACTIVE FUNC Z_FUNC user=USER#LAST CHANGE active: 2026-01-05 13:14:15 by ACTIVE|LAST CHANGE inactive: 2026-01-04 10:11:12 by CHANGER#SELECT FUNCNAME, PNAME, INCLUDE FROM TFDIR WHERE FUNCNAME = 'Z_FUNC'|SELECT OBJECT, OBJ_NAME, UNAME FROM DWINACTIV WHERE OBJ_NAME LIKE '/NS/LX%' OR OBJ_NAME LIKE '/NS/SAPLX%' OR OBJ_NAME LIKE '/NS/X%'|SELECT OBJECT, OBJ_NAME, UNAME FROM DWINACTIV WHERE OBJECT = 'FUNC' AND OBJ_NAME IN ( 'Z_FUNC' )|SELECT PROGNAME, R3STATE, UNAM, UDAT, UTIME FROM REPOSRC WHERE PROGNAME = '/NS/LXU17'";
    check(Kind::Func, "Z_FUNC", replies, want);
    let mut plain = tf(&["Z_FUNC|SAPLSENT|17"]);
    plain.extend(dw(&[]));
    plain.extend(dw(&[]));
    plain.extend(rc(&["LSENTU17|A|USER|20260101|000000"]));
    let want = "INACTIVE: no entry in SAP's list of inactive objects (DWINACTIV)#LAST CHANGE active: 2026-01-01 00:00:00 by USER|LAST CHANGE inactive: no row#SELECT FUNCNAME, PNAME, INCLUDE FROM TFDIR WHERE FUNCNAME = 'Z_FUNC'|SELECT OBJECT, OBJ_NAME, UNAME FROM DWINACTIV WHERE OBJ_NAME LIKE 'LSENT%' OR OBJ_NAME LIKE 'SAPLSENT%' OR OBJ_NAME LIKE 'SENT%'|SELECT OBJECT, OBJ_NAME, UNAME FROM DWINACTIV WHERE OBJECT = 'FUNC' AND OBJ_NAME IN ( 'Z_FUNC' )|SELECT PROGNAME, R3STATE, UNAM, UDAT, UTIME FROM REPOSRC WHERE PROGNAME = 'LSENTU17'";
    check(Kind::Func, "Z_FUNC", plain, want);
}

#[test]
fn status_of_a_dictionary_object_names_the_active_the_new_and_any_other_state() {
    let mut replies = dw(&[]);
    replies.extend(read(
        "DD02L",
        DC,
        &[
            "A|ACTIVE|20260101|100000",
            "N|NEW|20260102|110000",
            "L|LOCAL|20260103|120000",
        ],
    ));
    let want = "INACTIVE: no entry in SAP's list of inactive objects (DWINACTIV)#LAST CHANGE active: 2026-01-01 10:00:00 by ACTIVE|LAST CHANGE inactive: 2026-01-02 11:00:00 by NEW|LAST CHANGE state L: 2026-01-03 12:00:00 by LOCAL#SELECT OBJECT, OBJ_NAME, UNAME FROM DWINACTIV WHERE OBJ_NAME LIKE 'ZTCH9_CARGO%'|SELECT AS4LOCAL, AS4USER, AS4DATE, AS4TIME FROM DD02L WHERE TABNAME = 'ZTCH9_CARGO'";
    check(Kind::Tabl, "ZTCH9_CARGO", replies, want);
}

#[test]
fn status_takes_the_newest_row_of_each_state() {
    let mut replies = dw(&[]);
    replies.extend(read(
        "DD40L",
        DC,
        &[
            "N|OLD|20240101|100000",
            "N|NEWEST|20250101|090000",
            "N|MIDDLE|20240601|120000",
            "A|OLD_A|20230101|100000",
            "A|NEW_A|20240102|120000",
            "L|OLD_L|20200101|100000",
            "L|NEW_L|20210101|100000",
        ],
    ));
    let (state, _) = run(Kind::Ttyp, "ZTYP", &Policies::default(), replies);
    let want = "LAST CHANGE active: 2024-01-02 12:00:00 by NEW_A|LAST CHANGE inactive: 2025-01-01 09:00:00 by NEWEST|LAST CHANGE state L: 2021-01-01 10:00:00 by NEW_L";
    assert_eq!(state.last_change.join("|"), want);
}

#[test]
fn status_prints_a_malformed_date_or_time_as_received() {
    let mut replies = dw(&[]);
    replies.extend(rc(&[
        "ZPROG|A|USER|2026010|090000",
        "ZPROG|I|USER|20260101|09000",
    ]));
    let want = "INACTIVE: no entry in SAP's list of inactive objects (DWINACTIV)#LAST CHANGE active: 2026010 09:00:00 by USER|LAST CHANGE inactive: 2026-01-01 09000 by USER#SELECT OBJECT, OBJ_NAME, UNAME FROM DWINACTIV WHERE OBJ_NAME LIKE 'ZPROG%'|SELECT PROGNAME, R3STATE, UNAM, UDAT, UTIME FROM REPOSRC WHERE PROGNAME = 'ZPROG'";
    check(Kind::Prog, "ZPROG", replies, want);
}

#[test]
fn status_unknown_part_leaves_the_other_part_printed() {
    let mut p = Policies::default();
    p.read_table_denied.push("REPOSRC".to_owned());
    let (state, bodies) = run(Kind::Prog, "ZPROG", &p, dw(&["REPS|ZPROG|USER"]));
    let want = "INACTIVE: listed in SAP's list of inactive objects (DWINACTIV)|INACTIVE REPS ZPROG user=USER#LAST CHANGE: UNKNOWN: table REPOSRC is on the read_table_denied list#SELECT OBJECT, OBJ_NAME, UNAME FROM DWINACTIV WHERE OBJ_NAME LIKE 'ZPROG%'";
    assert_eq!(flat(&state, &bodies), want);
    let mut p = Policies::default();
    p.read_table_denied.push("DWINACTIV".to_owned());
    let (state, bodies) = run(
        Kind::Prog,
        "ZPROG",
        &p,
        rc(&["ZPROG|A|USER|20260101|100000"]),
    );
    let want = "INACTIVE: UNKNOWN: table DWINACTIV is on the read_table_denied list#LAST CHANGE active: 2026-01-01 10:00:00 by USER|LAST CHANGE inactive: no row#SELECT PROGNAME, R3STATE, UNAM, UDAT, UTIME FROM REPOSRC WHERE PROGNAME = 'ZPROG'";
    assert_eq!(flat(&state, &bodies), want);
}

#[test]
fn status_at_the_row_limit_is_unknown_not_partial() {
    let held: Vec<&str> = vec!["REPS|ZPROG|USER"; CLI_MAX_ROWS as usize];
    let mut replies = dw(&held);
    replies.extend(rc(&[
        "ZPROG|A|USER|20260101|100000",
        "ZPROG|I|USER|20260102|100000",
    ]));
    let want = format!(
        "INACTIVE: UNKNOWN: DWINACTIV: the reply reached the {CLI_MAX_ROWS} row limit#LAST CHANGE active: 2026-01-01 10:00:00 by USER|LAST CHANGE inactive: 2026-01-02 10:00:00 by USER#SELECT OBJECT, OBJ_NAME, UNAME FROM DWINACTIV WHERE OBJ_NAME LIKE 'ZPROG%'|SELECT PROGNAME, R3STATE, UNAM, UDAT, UTIME FROM REPOSRC WHERE PROGNAME = 'ZPROG'"
    );
    check(Kind::Prog, "ZPROG", replies, &want);
    let held: Vec<&str> = vec!["ZPROG|A|USER|20260101|100000"; CLI_MAX_ROWS as usize];
    let mut replies = dw(&[]);
    replies.extend(rc(&held));
    let want = format!(
        "INACTIVE: no entry in SAP's list of inactive objects (DWINACTIV)#LAST CHANGE: UNKNOWN: REPOSRC: the reply reached the {CLI_MAX_ROWS} row limit#SELECT OBJECT, OBJ_NAME, UNAME FROM DWINACTIV WHERE OBJ_NAME LIKE 'ZPROG%'|SELECT PROGNAME, R3STATE, UNAM, UDAT, UTIME FROM REPOSRC WHERE PROGNAME = 'ZPROG'"
    );
    check(Kind::Prog, "ZPROG", replies, &want);
}

#[test]
fn status_without_a_row_says_so() {
    let mut replies = dw(&[]);
    replies.extend(rc(&[]));
    let want = "INACTIVE: no entry in SAP's list of inactive objects (DWINACTIV)#LAST CHANGE active: no row|LAST CHANGE inactive: no row#SELECT OBJECT, OBJ_NAME, UNAME FROM DWINACTIV WHERE OBJ_NAME LIKE 'ZPROG%'|SELECT PROGNAME, R3STATE, UNAM, UDAT, UTIME FROM REPOSRC WHERE PROGNAME = 'ZPROG'";
    check(Kind::Prog, "ZPROG", replies, want);
    let want = "INACTIVE: no entry in SAP's list of inactive objects (DWINACTIV)#LAST CHANGE active: no row|LAST CHANGE inactive: no row#SELECT FUNCNAME, PNAME, INCLUDE FROM TFDIR WHERE FUNCNAME = 'Z_FUNC'";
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
    let replies = vec![
        dd02l("DWINACTIV"),
        rows(IC, &[]),
        dd02l("REPOSRC"),
        Err(TransportError::Authorization("logon refused".to_owned())),
        Ok(Response::text(200, "must not be sent")),
    ];
    let mut t = ScriptedTransport::replies(replies);
    let error = object_state(&mut t, Kind::Prog, "ZPROG", &Policies::default()).unwrap_err();
    assert!(matches!(
        error,
        PreviewError::Failed {
            failure: Failure::Authorization,
            ..
        }
    ));
    assert_eq!(t.calls.len(), 4);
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
    replies.extend(rc(&["LSENTU17|A|USER|20260101|000000"]));
    let mut t = ScriptedTransport::replies(replies);
    let state = object_state(&mut t, Kind::Func, "z_func", &Policies::default()).unwrap();
    assert_eq!(state.inactive, [NONE]);
    assert_eq!(
        state.last_change,
        [
            "LAST CHANGE active: 2026-01-01 00:00:00 by USER",
            "LAST CHANGE inactive: no row"
        ]
    );
    assert_eq!(t.calls.len(), 8);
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
        assert_eq!(state.last_change.len(), 1, "{:?}", state.last_change);
        assert!(
            state.last_change[0].starts_with("LAST CHANGE: UNKNOWN: "),
            "{:?}",
            state.last_change
        );
        assert_eq!(t.calls.len(), 2);
    }
}
