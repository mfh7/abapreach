//! `transport_inactive::inactive_objects` on a scripted transport: the own inactive lines, the
//! rows it cannot place and its failure cases.

mod common;

use abapreach::backend::Failure;
use abapreach::operation::dictionary::PreviewError;
use abapreach::operation::read_table::CLI_MAX_ROWS;
use abapreach::operation::sql::FREESTYLE_URI;
use abapreach::operation::transport_check::{CheckError, Owner, Owners, Part};
use abapreach::operation::transport_inactive::{Inactive, inactive_objects};
use abapreach::policy::Policies;
use abapreach::transport::{Response, TransportError};
use common::{ScriptedTransport, preview};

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
    ok(preview(&named))
}

fn inactive_rows(rows_in: &[(&str, &str, &str)]) -> Reply {
    let objects: Vec<&str> = rows_in.iter().map(|row| row.0).collect();
    let names: Vec<&str> = rows_in.iter().map(|row| row.1).collect();
    let users: Vec<&str> = rows_in.iter().map(|row| row.2).collect();
    rows(&[
        ("OBJECT", &objects),
        ("OBJ_NAME", &names),
        ("UNAME", &users),
    ])
}

fn owner(object: &str, name: &str) -> Owner {
    Owner {
        object: object.to_owned(),
        name: name.to_owned(),
    }
}

fn part(object: &str, name: &str, owner_object: &str, owner_name: &str) -> Part {
    Part {
        object: object.to_owned(),
        name: name.to_owned(),
        owner: owner(owner_object, owner_name),
    }
}

fn owners(whole: Vec<Owner>, parts: Vec<Part>) -> Owners {
    Owners {
        whole,
        parts,
        groups: Vec::new(),
        not_checked: Vec::new(),
        incomplete: Vec::new(),
    }
}

fn run(owners: &Owners, replies: Vec<Reply>) -> (Inactive, Vec<String>) {
    let mut transport = ScriptedTransport::replies(replies);
    let result = inactive_objects(&mut transport, owners, &Policies::default()).unwrap();
    let bodies: Vec<String> = transport
        .calls
        .iter()
        .filter(|call| call.uri.starts_with(FREESTYLE_URI))
        .map(|call| String::from_utf8(call.body.clone()).unwrap())
        .collect();
    transport.assert_finished();
    (result, bodies)
}

fn padded(code: &str) -> String {
    format!("{code:=<30}")
}

#[test]
fn inactive_objects_of_a_whole_object_include_its_parts_and_every_user() {
    let owners = owners(
        vec![owner("PROG", "ZPROG")],
        vec![part("DYNP", "ZPROG 0100", "PROG", "ZPROG")],
    );
    let (result, bodies) = run(
        &owners,
        vec![
            dd02l("DWINACTIV"),
            inactive_rows(&[
                ("DYNP", "ZPROG 0100", "USER"),
                ("DYNP", "ZPROG 0100", "USER"),
                ("DYNP", "ZPROG 0100", "US\tER"),
                ("REPS", "ZPROG", "OTHER"),
                ("DTEL", "ZPROGX", "OTHER"),
            ]),
        ],
    );
    assert_eq!(
        result.lines.join("|"),
        "INACTIVE DYNP ZPROG 0100 user=US?ER|INACTIVE DYNP ZPROG 0100 user=USER|INACTIVE REPS ZPROG user=OTHER"
    );
    assert!(result.not_checked.is_empty() && result.incomplete.is_empty());
    assert_eq!(
        bodies,
        ["SELECT OBJECT, OBJ_NAME, UNAME FROM DWINACTIV WHERE OBJ_NAME LIKE 'ZPROG%'"]
    );
}

#[test]
fn inactive_objects_of_an_own_part_leave_out_its_siblings() {
    let owners = owners(
        Vec::new(),
        vec![part("REPS", "ZINC_ONE", "PROG", "ZINC_ONE")],
    );
    let (result, _bodies) = run(
        &owners,
        vec![
            dd02l("DWINACTIV"),
            inactive_rows(&[
                ("REPS", "ZINC_ONE", "USER"),
                ("REPS", "ZINC_ONE_SIBLING", "USER"),
            ]),
        ],
    );
    assert_eq!(result.lines, ["INACTIVE REPS ZINC_ONE user=USER"]);
    assert!(result.not_checked.is_empty() && result.incomplete.is_empty());
}

#[test]
fn inactive_methods_are_matched_by_tmdir_index_and_never_active_methods_count_the_unexplained_includes()
 {
    let active = format!("{:<30}GET_PERCENTAGE", "ZCL_TCHGB");
    let never = format!("{:<30}NEW_METHOD", "ZCL_NEW");
    let owners = owners(
        Vec::new(),
        vec![
            part("METH", &active, "CLAS", "ZCL_TCHGB"),
            part("METH", &never, "CLAS", "ZCL_NEW"),
        ],
    );
    let wanted = format!("{}CM014", padded("ZCL_TCHGB"));
    let sibling = format!("{}CM015", padded("ZCL_TCHGB"));
    let explained = format!("{}CM003", padded("ZCL_NEW"));
    let unexplained = format!("{}CM00A", padded("ZCL_NEW"));
    let (result, bodies) = run(
        &owners,
        vec![
            dd02l("TMDIR"),
            rows(&[
                ("CLASSNAME", &["ZCL_TCHGB", "ZCL_NEW", "ZCL_NEW"]),
                ("METHODINDX", &["00040", "00003", "00000"]),
                ("METHODNAME", &["GET_PERCENTAGE", "OTHER_ACTIVE", ""]),
            ]),
            dd02l("DWINACTIV"),
            inactive_rows(&[
                ("METH", &wanted, "USER"),
                ("METH", &sibling, "USER"),
                ("METH", &explained, "USER"),
                ("METH", &unexplained, "USER"),
            ]),
        ],
    );
    assert_eq!(
        result.lines.join("|"),
        format!("INACTIVE METH {unexplained} user=USER|INACTIVE METH {wanted} user=USER")
    );
    assert!(result.not_checked.is_empty() && result.incomplete.is_empty());
    assert_eq!(
        bodies,
        [
            "SELECT CLASSNAME, METHODINDX, METHODNAME FROM TMDIR WHERE CLASSNAME IN ( 'ZCL_NEW', 'ZCL_TCHGB' )",
            "SELECT OBJECT, OBJ_NAME, UNAME FROM DWINACTIV WHERE OBJ_NAME LIKE 'ZCL_NEW%' OR OBJ_NAME LIKE 'ZCL_TCHGB%'",
        ]
    );
}

#[test]
fn inactive_dictionary_parts_match_the_row_type_dwinactiv_uses() {
    let owners = owners(
        vec![owner("DTEL", "ZWHOLE")],
        vec![
            part("DTED", "ZDTEL", "DTEL", "ZDTEL"),
            part("DOMD", "ZDOMA", "DOMA", "ZDOMA"),
            part("TABD", "ZTABL", "TABL", "ZTABL"),
            part("TABT", "ZTABT", "TABL", "ZTABT"),
            part("TTYD", "ZTTYP", "TTYP", "ZTTYP"),
            part("VIED", "ZVIEW", "VIEW", "ZVIEW"),
        ],
    );
    let (result, _bodies) = run(
        &owners,
        vec![
            dd02l("DWINACTIV"),
            inactive_rows(&[
                ("DTEL", "ZDTEL", "USER"),
                ("DOMA", "ZDOMA", "USER"),
                ("TABL", "ZTABL", "USER"),
                ("TABT", "ZTABT", "USER"),
                ("TTYP", "ZTTYP", "USER"),
                ("VIEW", "ZVIEW", "USER"),
                ("DTEL", "ZWHOLE", "OTHER"),
            ]),
        ],
    );
    assert_eq!(
        result.lines.join("|"),
        "INACTIVE DOMA ZDOMA user=USER|INACTIVE DTEL ZDTEL user=USER|INACTIVE DTEL ZWHOLE user=OTHER|INACTIVE TABL ZTABL user=USER|INACTIVE TABT ZTABT user=USER|INACTIVE TTYP ZTTYP user=USER|INACTIVE VIEW ZVIEW user=USER"
    );
    assert!(result.not_checked.is_empty() && result.incomplete.is_empty());
}

#[test]
fn inactive_modules_of_an_own_whole_group_are_found() {
    let owners = owners(vec![owner("FUGR", "/NS/ZG")], Vec::new());
    let (result, bodies) = run(
        &owners,
        vec![
            dd02l("TFDIR"),
            rows(&[("FUNCNAME", &["Z_FUNC"]), ("PNAME", &["/NS/SAPLZG"])]),
            dd02l("DWINACTIV"),
            inactive_rows(&[("FUNC", "Z_FUNC", "USER"), ("REPS", "/NS/LZG001", "USER")]),
            dd02l("DWINACTIV"),
            inactive_rows(&[("FUNC", "Z_FUNC", "USER")]),
        ],
    );
    assert_eq!(
        result.lines.join("|"),
        "INACTIVE FUNC Z_FUNC user=USER|INACTIVE REPS /NS/LZG001 user=USER"
    );
    assert!(result.not_checked.is_empty() && result.incomplete.is_empty());
    assert_eq!(
        bodies,
        [
            "SELECT FUNCNAME, PNAME FROM TFDIR WHERE PNAME IN ( '/NS/SAPLZG' )",
            "SELECT OBJECT, OBJ_NAME, UNAME FROM DWINACTIV WHERE OBJ_NAME LIKE '/NS/LZG%' OR OBJ_NAME LIKE '/NS/SAPLZG%' OR OBJ_NAME LIKE '/NS/ZG%'",
            "SELECT OBJECT, OBJ_NAME, UNAME FROM DWINACTIV WHERE OBJECT = 'FUNC' AND OBJ_NAME IN ( 'Z_FUNC' )",
        ]
    );
}

#[test]
fn inactive_rows_of_an_unknown_type_under_an_own_object_are_not_checked() {
    let owners = owners(vec![owner("PROG", "ZPROG")], Vec::new());
    let (result, _bodies) = run(
        &owners,
        vec![
            dd02l("DWINACTIV"),
            inactive_rows(&[
                ("COMM", "ZPROG", "USER"),
                ("COMM", "ZPROG=EXTRA", "OTHER"),
                ("COMM", "ZOTHER", "USER"),
            ]),
        ],
    );
    assert!(result.lines.is_empty() && result.incomplete.is_empty());
    assert_eq!(
        result.not_checked.join("|"),
        "NOT-CHECKED INACTIVE COMM ZPROG user=USER|NOT-CHECKED INACTIVE COMM ZPROG=EXTRA user=OTHER"
    );
}

#[test]
fn inactive_objects_at_the_row_limit_are_incomplete_and_a_failed_read_is_an_error() {
    let owners = owners(vec![owner("PROG", "ZPROG")], Vec::new());
    let count = CLI_MAX_ROWS as usize;
    let held: Vec<(&str, &str, &str)> = vec![("REPS", "ZPROG", "USER"); count];
    let full = inactive_rows(&held);
    let (result, _bodies) = run(&owners, vec![dd02l("DWINACTIV"), full]);
    assert_eq!(result.lines, ["INACTIVE REPS ZPROG user=USER"]);
    let limit = format!("DWINACTIV: the reply reached the {CLI_MAX_ROWS} row limit");
    assert_eq!(result.incomplete, [limit]);
    let mut transport = ScriptedTransport::replies(vec![
        dd02l("DWINACTIV"),
        Err(TransportError::Authorization("logon refused".to_owned())),
    ]);
    let error = inactive_objects(&mut transport, &owners, &Policies::default()).unwrap_err();
    match error {
        CheckError::Read(PreviewError::Failed { failure, .. }) => {
            assert_eq!(failure, Failure::Authorization);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(transport.calls.len(), 2);
    transport.assert_finished();
}
