//! `transport_check::read_request` on a scripted transport: its lines, entries and failure cases.

mod common;

use abapreach::backend::Failure;
use abapreach::operation::dictionary::PreviewError;
use abapreach::operation::read_table::CLI_MAX_ROWS;
use abapreach::operation::sql::FREESTYLE_URI;
use abapreach::operation::transport_check::{
    CheckError, Conflicts, Entry, Owner, Owners, Part, Request, object_conflicts, owners,
    read_request,
};
use abapreach::policy::Policies;
use abapreach::transport::{Response, TransportError};
use common::{ScriptedTransport, preview};

const TR: &str = "DEVK900001";
const TASK_A: &str = "DEVK900002";
const TASK_B: &str = "DEVK900003";
const USER: &str = "USER";
const OTHER: &str = "OTHER";
const OTHER_TR: &str = "DEVK900010";
const OTHER_TASK: &str = "DEVK900011";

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

fn e070(rows: &[(&str, &str, &str, &str, &str, &str)]) -> Reply {
    let trkorr: Vec<Option<&str>> = rows.iter().map(|row| Some(row.0)).collect();
    let strkorr: Vec<Option<&str>> = rows.iter().map(|row| Some(row.1)).collect();
    let function: Vec<Option<&str>> = rows.iter().map(|row| Some(row.2)).collect();
    let status: Vec<Option<&str>> = rows.iter().map(|row| Some(row.3)).collect();
    let owner: Vec<Option<&str>> = rows.iter().map(|row| Some(row.4)).collect();
    let date: Vec<Option<&str>> = rows.iter().map(|row| Some(row.5)).collect();
    ok(preview(&[
        ("TRKORR", &trkorr),
        ("STRKORR", &strkorr),
        ("TRFUNCTION", &function),
        ("TRSTATUS", &status),
        ("AS4USER", &owner),
        ("AS4DATE", &date),
    ]))
}

fn e07t(rows: &[(&str, &str)]) -> Reply {
    let languages: Vec<Option<&str>> = rows.iter().map(|row| Some(row.0)).collect();
    let texts: Vec<Option<&str>> = rows.iter().map(|row| Some(row.1)).collect();
    ok(preview(&[("LANGU", &languages), ("AS4TEXT", &texts)]))
}

fn e071(rows: &[(&str, &str, &str, &str)]) -> Reply {
    let trkorr: Vec<Option<&str>> = rows.iter().map(|row| Some(row.0)).collect();
    let pgmid: Vec<Option<&str>> = rows.iter().map(|row| Some(row.1)).collect();
    let object: Vec<Option<&str>> = rows.iter().map(|row| Some(row.2)).collect();
    let name: Vec<Option<&str>> = rows.iter().map(|row| Some(row.3)).collect();
    ok(preview(&[
        ("TRKORR", &trkorr),
        ("PGMID", &pgmid),
        ("OBJECT", &object),
        ("OBJ_NAME", &name),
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

fn empty(columns: &[&str]) -> Reply {
    let columns: Vec<(&str, &[&str])> = columns.iter().map(|name| (*name, &[][..])).collect();
    rows(&columns)
}

fn entry(pgmid: &str, object: &str, name: &str) -> Entry {
    Entry {
        pgmid: pgmid.to_owned(),
        object: object.to_owned(),
        name: name.to_owned(),
        holder: TR.to_owned(),
    }
}

fn request(entries: Vec<Entry>) -> Request {
    Request {
        lines: Vec::new(),
        own: vec![TR.to_owned()],
        entries,
        incomplete: Vec::new(),
    }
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

fn freestyle_bodies(transport: &ScriptedTransport) -> Vec<String> {
    transport
        .calls
        .iter()
        .filter(|call| call.uri.starts_with(FREESTYLE_URI))
        .map(|call| String::from_utf8(call.body.clone()).unwrap())
        .collect()
}

#[test]
fn request_read_prints_the_request_its_tasks_and_each_object_once() {
    let mut transport = ScriptedTransport::replies(vec![
        dd02l("E070"),
        e070(&[
            (TR, "", "K", "D", USER, "20240115"),
            (TASK_B, TR, "K", "L", OTHER, "20240115"),
            (TASK_A, TR, "K", "D", USER, "20240115"),
        ]),
        dd02l("E07T"),
        e07t(&[("Z", "Other text"), ("E", "Request text")]),
        dd02l("E071"),
        e071(&[
            (TASK_B, "R3TR", "PROG", "ZSHARED"),
            (TR, "R3TR", "PROG", "ZSHARED"),
            (TASK_B, "LIMU", "METH", "ZCL====CM001"),
            (TASK_A, "LIMU", "METH", "ZCL====CM001"),
            (TASK_A, "R3TR", "CLAS", "ZCL_ONE"),
            (TR, "R3TR", "CLAS", "ZCL_ONE"),
        ]),
    ]);

    let request = read_request(&mut transport, "devk900001", &Policies::default()).unwrap();

    assert_eq!(
        request.lines,
        [
            format!("TRANSPORT {TR} K status=D owner={USER} date=20240115 Request text"),
            format!("TASK {TASK_A} owner={USER} status=D"),
            format!("TASK {TASK_B} owner={OTHER} status=L"),
            format!("OBJECT LIMU METH ZCL====CM001 task={TASK_A}"),
            format!("OBJECT R3TR CLAS ZCL_ONE task={TR}"),
            format!("OBJECT R3TR PROG ZSHARED task={TR}"),
        ]
    );
    assert_eq!(request.own, [TR, TASK_A, TASK_B]);
    assert_eq!(
        request.entries,
        [
            Entry {
                pgmid: "LIMU".to_owned(),
                object: "METH".to_owned(),
                name: "ZCL====CM001".to_owned(),
                holder: TASK_A.to_owned(),
            },
            Entry {
                pgmid: "R3TR".to_owned(),
                object: "CLAS".to_owned(),
                name: "ZCL_ONE".to_owned(),
                holder: TR.to_owned(),
            },
            Entry {
                pgmid: "R3TR".to_owned(),
                object: "PROG".to_owned(),
                name: "ZSHARED".to_owned(),
                holder: TR.to_owned(),
            },
        ]
    );
    assert!(request.incomplete.is_empty());
    assert_eq!(
        freestyle_bodies(&transport),
        [
            format!(
                "SELECT TRKORR, STRKORR, TRFUNCTION, TRSTATUS, AS4USER, AS4DATE FROM E070 WHERE TRKORR = '{TR}' OR STRKORR = '{TR}'"
            ),
            format!("SELECT LANGU, AS4TEXT FROM E07T WHERE TRKORR = '{TR}'"),
            format!(
                "SELECT TRKORR, PGMID, OBJECT, OBJ_NAME FROM E071 WHERE TRKORR IN ( '{TR}', '{TASK_A}', '{TASK_B}' )"
            ),
        ]
    );
    for call in transport
        .calls
        .iter()
        .filter(|call| call.uri.starts_with(FREESTYLE_URI))
    {
        assert_eq!(
            call.uri,
            format!("{FREESTYLE_URI}?rowNumber={CLI_MAX_ROWS}")
        );
    }
    assert_eq!(transport.calls.len(), 6);
    transport.assert_finished();
}

#[test]
fn request_read_stops_on_an_unknown_request_and_on_a_task_number() {
    let mut transport = ScriptedTransport::replies(Vec::new());
    let error = read_request(&mut transport, "DEVK00001", &Policies::default()).unwrap_err();
    assert!(
        matches!(&error, CheckError::Stop(message) if message.contains("TR number must be")),
        "{error:?}"
    );
    assert!(transport.calls.is_empty());

    let mut transport = ScriptedTransport::replies(vec![dd02l("E070"), e070(&[])]);
    let error = read_request(&mut transport, TR, &Policies::default()).unwrap_err();
    assert_eq!(
        error,
        CheckError::Stop(format!("transport request {TR} does not exist"))
    );
    assert_eq!(freestyle_bodies(&transport).len(), 1);
    transport.assert_finished();

    let mut transport = ScriptedTransport::replies(vec![
        dd02l("E070"),
        e070(&[(TASK_A, TR, "K", "D", USER, "20240115")]),
    ]);
    let error = read_request(&mut transport, TASK_A, &Policies::default()).unwrap_err();
    assert_eq!(
        error,
        CheckError::Stop(format!("{TASK_A} is a task of request {TR}"))
    );
    assert_eq!(freestyle_bodies(&transport).len(), 1);
    transport.assert_finished();
}

#[test]
fn request_read_warns_for_a_status_other_than_d_or_l() {
    let mut transport = ScriptedTransport::replies(vec![
        dd02l("E070"),
        e070(&[(TR, "", "K", "R", USER, "20240115")]),
        dd02l("E07T"),
        e07t(&[]),
        dd02l("E071"),
        e071(&[(TR, "R3TR", "PROG", "ZONE")]),
    ]);

    let request = read_request(&mut transport, TR, &Policies::default()).unwrap();

    assert_eq!(
        request.lines,
        [
            format!("TRANSPORT {TR} K status=R owner={USER} date=20240115"),
            format!("W: request {TR} has status R, not D or L"),
            format!("OBJECT R3TR PROG ZONE task={TR}"),
        ]
    );
    transport.assert_finished();

    let mut transport = ScriptedTransport::replies(vec![
        dd02l("E070"),
        e070(&[(TR, "", "K", "L", USER, "20240115")]),
        dd02l("E07T"),
        e07t(&[]),
        dd02l("E071"),
        e071(&[]),
    ]);

    let request = read_request(&mut transport, TR, &Policies::default()).unwrap();

    assert_eq!(
        request.lines,
        [format!(
            "TRANSPORT {TR} K status=L owner={USER} date=20240115"
        )]
    );
    transport.assert_finished();
}

#[test]
fn request_read_at_the_row_limit_is_incomplete_and_a_failed_query_keeps_its_failure_class() {
    let count = CLI_MAX_ROWS as usize;
    let names: Vec<String> = (0..count).map(|index| format!("ZOBJ{index:05}")).collect();
    let trkorr: Vec<Option<&str>> = vec![Some(TR); count];
    let pgmid: Vec<Option<&str>> = vec![Some("R3TR"); count];
    let object: Vec<Option<&str>> = vec![Some("PROG"); count];
    let name: Vec<Option<&str>> = names.iter().map(|name| Some(name.as_str())).collect();
    let full = ok(preview(&[
        ("TRKORR", &trkorr),
        ("PGMID", &pgmid),
        ("OBJECT", &object),
        ("OBJ_NAME", &name),
    ]));
    let mut transport = ScriptedTransport::replies(vec![
        dd02l("E070"),
        e070(&[(TR, "", "K", "D", USER, "20240115")]),
        dd02l("E07T"),
        e07t(&[]),
        dd02l("E071"),
        full,
    ]);

    let request = read_request(&mut transport, TR, &Policies::default()).unwrap();

    assert_eq!(
        request.incomplete,
        [format!(
            "E071: the reply reached the {CLI_MAX_ROWS} row limit"
        )]
    );
    assert_eq!(request.entries.len(), count);
    assert_eq!(
        request
            .lines
            .iter()
            .filter(|line| line.starts_with("OBJECT "))
            .count(),
        count
    );
    transport.assert_finished();

    let mut transport = ScriptedTransport::replies(vec![
        dd02l("E070"),
        Err(TransportError::Authorization("logon refused".to_owned())),
    ]);

    let error = read_request(&mut transport, TR, &Policies::default()).unwrap_err();

    match error {
        CheckError::Read(PreviewError::Failed { failure, .. }) => {
            assert_eq!(failure, Failure::Authorization);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(transport.calls.len(), 2);
    transport.assert_finished();
}

#[test]
fn owners_place_each_own_entry_on_its_object() {
    let meth = format!("{:<30}CM001", "ZCL_SPACE");
    let include = format!("{:=<30}CM001", "ZCL_POOL");
    let request = request(vec![
        entry("LIMU", "METH", &meth),
        entry("LIMU", "REPS", &include),
        entry("LIMU", "DYNP", "SAPLZFG 0100"),
        entry("LIMU", "WAPP", "ZWAPP_ONE"),
        entry("LIMU", "FUNC", "Z_FUNC"),
    ]);
    let mut transport = ScriptedTransport::replies(vec![
        dd02l("TFDIR"),
        rows(&[("FUNCNAME", &["Z_FUNC"]), ("PNAME", &["/NS/SAPLZG"])]),
        dd02l("TLIBG"),
        rows(&[("AREA", &["ZFG"])]),
        dd02l("TADIR"),
        rows(&[("OBJ_NAME", &["ZCL_POOL", "ZCL_SPACE"])]),
        dd02l("TADIR"),
        rows(&[("OBJ_NAME", &["/NS/ZG", "ZFG"])]),
        dd02l("TADIR"),
        rows(&[("OBJ_NAME", &["ZWAPP_ONE"])]),
    ]);

    let result = owners(&mut transport, &request, &Policies::default()).unwrap();

    assert_eq!(
        result,
        Owners {
            whole: Vec::new(),
            parts: vec![
                part("DYNP", "SAPLZFG 0100", "FUGR", "ZFG"),
                part("FUNC", "Z_FUNC", "FUGR", "/NS/ZG"),
                part("METH", &meth, "CLAS", "ZCL_SPACE"),
                part("REPS", &include, "CLAS", "ZCL_POOL"),
                part("WAPP", "ZWAPP_ONE", "WAPA", "ZWAPP_ONE"),
            ],
            groups: vec!["ZFG".to_owned()],
            not_checked: Vec::new(),
            incomplete: Vec::new(),
        }
    );
    assert_eq!(
        freestyle_bodies(&transport),
        [
            "SELECT FUNCNAME, PNAME FROM TFDIR WHERE FUNCNAME IN ( 'Z_FUNC' )".to_owned(),
            "SELECT AREA FROM TLIBG WHERE AREA IN ( 'ZFG' )".to_owned(),
            "SELECT OBJ_NAME FROM TADIR WHERE PGMID = 'R3TR' AND OBJECT = 'CLAS' AND OBJ_NAME IN ( 'ZCL_POOL', 'ZCL_SPACE' )".to_owned(),
            "SELECT OBJ_NAME FROM TADIR WHERE PGMID = 'R3TR' AND OBJECT = 'FUGR' AND OBJ_NAME IN ( '/NS/ZG', 'ZFG' )".to_owned(),
            "SELECT OBJ_NAME FROM TADIR WHERE PGMID = 'R3TR' AND OBJECT = 'WAPA' AND OBJ_NAME IN ( 'ZWAPP_ONE' )".to_owned(),
        ]
    );
    transport.assert_finished();
}

#[test]
fn owners_place_limu_msad_and_limu_mess_with_and_without_a_number_on_their_message_class() {
    let request = request(vec![
        entry("LIMU", "MSAD", "ZMSAD_ONE"),
        entry("LIMU", "MESS", "ZMESS_ONE001"),
        entry("LIMU", "MESS", "ZMESS_TWO"),
    ]);
    let mut transport = ScriptedTransport::replies(vec![
        dd02l("TADIR"),
        rows(&[("OBJ_NAME", &["ZMESS_ONE", "ZMESS_TWO", "ZMSAD_ONE"])]),
    ]);

    let result = owners(&mut transport, &request, &Policies::default()).unwrap();

    assert_eq!(
        result.parts,
        [
            part("MESS", "ZMESS_ONE001", "MSAG", "ZMESS_ONE"),
            part("MESS", "ZMESS_TWO", "MSAG", "ZMESS_TWO"),
            part("MSAD", "ZMSAD_ONE", "MSAG", "ZMSAD_ONE"),
        ]
    );
    assert!(result.whole.is_empty() && result.not_checked.is_empty());
    assert!(result.incomplete.is_empty());
    assert_eq!(
        freestyle_bodies(&transport),
        [
            "SELECT OBJ_NAME FROM TADIR WHERE PGMID = 'R3TR' AND OBJECT = 'MSAG' AND OBJ_NAME IN ( 'ZMESS_ONE', 'ZMESS_TWO', 'ZMSAD_ONE' )"
        ]
    );
    transport.assert_finished();
}

#[test]
fn owners_print_every_unplaced_entry_as_not_checked() {
    let request = request(vec![
        entry("R3TR", "TABU", "ZTAB"),
        entry("R3TR", "PROG", "ZPROG"),
        entry("LIMU", "COMM", "ZCL_A"),
        entry("LIMU", "METH", "ZCL'BAD"),
        entry("LIMU", "FUNC", "ZMISSING"),
        entry("LIMU", "REPS", "ZINC"),
    ]);
    let mut transport = ScriptedTransport::replies(vec![
        dd02l("TFDIR"),
        empty(&["FUNCNAME", "PNAME"]),
        dd02l("TADIR"),
        rows(&[("OBJ_NAME", &["ZPROG"])]),
        dd02l("TADIR"),
        empty(&["OBJ_NAME"]),
    ]);

    let result = owners(&mut transport, &request, &Policies::default()).unwrap();

    assert_eq!(result.whole, [owner("PROG", "ZPROG")]);
    assert!(result.parts.is_empty());
    assert!(result.groups.is_empty());
    assert_eq!(
        result.not_checked,
        [
            "NOT-CHECKED LIMU COMM ZCL_A".to_owned(),
            "NOT-CHECKED LIMU FUNC ZMISSING".to_owned(),
            "NOT-CHECKED LIMU METH ZCL'BAD".to_owned(),
            "NOT-CHECKED LIMU REPS ZINC".to_owned(),
            "NOT-CHECKED R3TR TABU ZTAB".to_owned(),
        ]
    );
    assert!(result.incomplete.is_empty());
    assert_eq!(
        freestyle_bodies(&transport),
        [
            "SELECT FUNCNAME, PNAME FROM TFDIR WHERE FUNCNAME IN ( 'ZMISSING' )".to_owned(),
            "SELECT OBJ_NAME FROM TADIR WHERE PGMID = 'R3TR' AND OBJECT = 'PROG' AND OBJ_NAME IN ( 'ZINC', 'ZPROG' )".to_owned(),
            "SELECT OBJ_NAME FROM TADIR WHERE PGMID = 'R3TR' AND OBJECT = 'TABU' AND OBJ_NAME IN ( 'ZTAB' )".to_owned(),
        ]
    );
    transport.assert_finished();
}

#[test]
fn owners_split_long_name_lists_into_statements_within_the_limits() {
    let functions: Vec<String> = (0..31).map(|index| format!("ZF{index:028}")).collect();
    let includes: Vec<String> = (0..31).map(|index| format!("SAPL{index:036}")).collect();
    let groups: Vec<String> = (0..31).map(|index| format!("{index:036}")).collect();
    let mut entries = Vec::new();
    for name in &functions {
        entries.push(entry("LIMU", "FUNC", name));
    }
    for name in &includes {
        entries.push(entry("LIMU", "REPS", name));
    }
    let request = request(entries);
    let mut replies = Vec::new();
    for _ in 0..2 {
        replies.push(dd02l("TFDIR"));
        replies.push(empty(&["FUNCNAME", "PNAME"]));
    }
    for _ in 0..2 {
        replies.push(dd02l("TLIBG"));
        replies.push(empty(&["AREA"]));
    }
    for _ in 0..2 {
        replies.push(dd02l("TADIR"));
        replies.push(empty(&["OBJ_NAME"]));
    }
    let mut transport = ScriptedTransport::replies(replies);

    let result = owners(&mut transport, &request, &Policies::default()).unwrap();

    assert!(result.whole.is_empty());
    assert!(result.parts.is_empty());
    assert!(result.groups.is_empty());
    assert!(result.incomplete.is_empty());
    assert_eq!(result.not_checked.len(), functions.len() + includes.len());
    assert!(
        result
            .not_checked
            .iter()
            .all(|line| line.starts_with("NOT-CHECKED "))
    );
    let list = |names: &[String]| {
        names
            .iter()
            .map(|name| format!("'{name}'"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let expected = vec![
        format!(
            "SELECT FUNCNAME, PNAME FROM TFDIR WHERE FUNCNAME IN ( {} )",
            list(&functions[..30])
        ),
        format!(
            "SELECT FUNCNAME, PNAME FROM TFDIR WHERE FUNCNAME IN ( {} )",
            list(&functions[30..])
        ),
        format!(
            "SELECT AREA FROM TLIBG WHERE AREA IN ( {} )",
            list(&groups[..30])
        ),
        format!(
            "SELECT AREA FROM TLIBG WHERE AREA IN ( {} )",
            list(&groups[30..])
        ),
        format!(
            "SELECT OBJ_NAME FROM TADIR WHERE PGMID = 'R3TR' AND OBJECT = 'PROG' AND OBJ_NAME IN ( {} )",
            list(&includes[..30])
        ),
        format!(
            "SELECT OBJ_NAME FROM TADIR WHERE PGMID = 'R3TR' AND OBJECT = 'PROG' AND OBJ_NAME IN ( {} )",
            list(&includes[30..])
        ),
    ];
    let bodies = freestyle_bodies(&transport);
    let unwrapped: Vec<String> = bodies
        .iter()
        .map(|body| body.replace("\r\n", " "))
        .collect();
    assert_eq!(unwrapped, expected);
    for body in &bodies {
        assert!(body.len() < 1500, "statement too long: {}", body.len());
    }
    transport.assert_finished();
}

#[test]
fn owners_at_the_row_limit_are_incomplete_and_a_failed_lookup_keeps_its_class() {
    let request = request(vec![entry("R3TR", "PROG", "ZPROG")]);
    let count = CLI_MAX_ROWS as usize;
    let names: Vec<Option<&str>> = vec![Some("ZPROG"); count];
    let full = ok(preview(&[("OBJ_NAME", names.as_slice())]));
    let mut transport = ScriptedTransport::replies(vec![dd02l("TADIR"), full]);

    let result = owners(&mut transport, &request, &Policies::default()).unwrap();

    assert_eq!(result.whole, [owner("PROG", "ZPROG")]);
    assert!(result.not_checked.is_empty());
    assert_eq!(
        result.incomplete,
        [format!(
            "TADIR: the reply reached the {CLI_MAX_ROWS} row limit"
        )]
    );
    assert_eq!(transport.calls.len(), 2);
    transport.assert_finished();

    let mut transport = ScriptedTransport::replies(vec![
        dd02l("TADIR"),
        Err(TransportError::Authorization("logon refused".to_owned())),
    ]);

    let error = owners(&mut transport, &request, &Policies::default()).unwrap_err();

    match error {
        CheckError::Read(PreviewError::Failed { failure, .. }) => {
            assert_eq!(failure, Failure::Authorization);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(transport.calls.len(), 2);
    transport.assert_finished();
}

type CRow<'a> = [&'a str; 7];
type S = &'static str;

fn list(ns: &[String]) -> String {
    let items: Vec<String> = ns.iter().map(|n| format!("'{n}'")).collect();
    items.join(", ")
}

fn conflict_reply(data: &[CRow<'_>]) -> Reply {
    let names = [
        "TRKORR", "PGMID", "OBJECT", "OBJ_NAME", "AS4USER", "TRSTATUS", "STRKORR",
    ];
    let cols: Vec<Vec<&str>> = (0..7)
        .map(|i| data.iter().map(|r| r[i]).collect())
        .collect();
    let named: Vec<(&str, &[&str])> = names
        .iter()
        .copied()
        .zip(cols.iter().map(Vec::as_slice))
        .collect();
    rows(&named)
}

macro_rules! join {
    ($($row:expr),* $(,)?) => {
        vec![dd02l("E071"), dd02l("E070"), conflict_reply(&[$($row),*])]
    };
}

fn frow(p: &'static str, o: &'static str, n: &'static str) -> CRow<'static> {
    [OTHER_TR, p, o, n, OTHER, "D", ""]
}

fn trow(tr: S, p: S, o: S, n: S, parent: S) -> CRow<'static> {
    [tr, p, o, n, OTHER, "D", parent]
}

fn oline(owner: (&str, &str), via: &str) -> String {
    format!(
        "CONFLICT R3TR {} {} in={OTHER_TR} request={OTHER_TR} owner={OTHER} status=D via={via}",
        owner.0, owner.1
    )
}

fn nline(p: &str, o: &str, n: &str, request: &str) -> String {
    format!("NOT-CHECKED {p} {o} {n} request={request}")
}

fn tadir(names: &[&str]) -> Vec<Reply> {
    vec![dd02l("TADIR"), rows(&[("OBJ_NAME", names)])]
}

fn run_bodies(request: &Request, replies: Vec<Reply>) -> (Conflicts, Vec<String>) {
    let mut transport = ScriptedTransport::replies(replies);
    let placed = owners(&mut transport, request, &Policies::default()).unwrap();
    let result = object_conflicts(&mut transport, request, &placed, &Policies::default()).unwrap();
    transport.assert_finished();
    (result, freestyle_bodies(&transport))
}

#[test]
fn conflicts_of_an_own_whole_object_find_the_object_and_its_parts_elsewhere() {
    let request = request(vec![entry("R3TR", "FUGR", "/NS/ZG")]);
    let mut replies = tadir(&["/NS/ZG"]);
    replies.extend([
        dd02l("TFDIR"),
        rows(&[("FUNCNAME", &["Z_FUNC"]), ("PNAME", &["/NS/SAPLZG"])]),
    ]);
    replies.extend(join![frow("R3TR", "FUGR", "/NS/ZG")]);
    replies.extend(join![frow("LIMU", "FUNC", "Z_FUNC")]);
    replies.extend(join![
        frow("LIMU", "REPS", "/NS/LZG001"),
        frow("LIMU", "DYNP", "/NS/SAPLZG 0100"),
    ]);
    let (result, bodies) = run_bodies(&request, replies);
    assert_eq!(
        result.lines,
        [
            oline(("FUGR", "/NS/ZG"), "LIMU DYNP /NS/SAPLZG 0100"),
            oline(("FUGR", "/NS/ZG"), "LIMU FUNC Z_FUNC"),
            oline(("FUGR", "/NS/ZG"), "LIMU REPS /NS/LZG001"),
            oline(("FUGR", "/NS/ZG"), "R3TR FUGR /NS/ZG"),
        ]
    );
    assert!(result.not_checked.is_empty() && result.incomplete.is_empty());
    let p = "PNAME IN ( '/NS/SAPLZG' )";
    assert!(bodies.iter().any(|b| b.contains(p)));
}

#[test]
fn conflicts_of_an_own_part_find_the_same_part_and_the_whole_object_but_no_sibling() {
    let meth = format!("{:=<30}CM001", "ZCL");
    let sibling = format!("{:=<30}CM002", "ZCL");
    let request = request(vec![entry("LIMU", "METH", &meth)]);
    let mut replies = tadir(&["ZCL"]);
    replies.extend(join![frow("R3TR", "CLAS", "ZCL")]);
    replies.extend(join![
        [OTHER_TR, "LIMU", "METH", meth.as_str(), OTHER, "D", ""],
        [OTHER_TR, "LIMU", "METH", sibling.as_str(), OTHER, "D", ""],
    ]);
    let result = run_bodies(&request, replies).0;
    assert_eq!(
        result.lines,
        [
            oline(("CLAS", "ZCL"), &format!("LIMU METH {meth}")),
            oline(("CLAS", "ZCL"), "R3TR CLAS ZCL"),
        ]
    );
    assert!(result.lines.iter().all(|line| !line.contains(&sibling)));
    assert!(result.not_checked.is_empty() && result.incomplete.is_empty());
}

#[test]
fn conflicts_report_msad_and_unnumbered_mess_rows_of_other_requests() {
    let request = request(vec![entry("R3TR", "MSAG", "ZMSGOBJ")]);
    let mut replies = tadir(&["ZMSGOBJ"]);
    replies.extend(join![]);
    replies.extend(join![
        frow("LIMU", "MSAD", "ZMSGOBJ"),
        frow("LIMU", "MESS", "ZMSGOBJ"),
    ]);
    let result = run_bodies(&request, replies).0;
    assert_eq!(
        result.lines,
        [
            oline(("MSAG", "ZMSGOBJ"), "LIMU MESS ZMSGOBJ"),
            oline(("MSAG", "ZMSGOBJ"), "LIMU MSAD ZMSGOBJ"),
        ]
    );
    assert!(result.not_checked.is_empty() && result.incomplete.is_empty());
}

#[test]
fn conflicts_never_name_the_request_or_its_own_tasks() {
    let mut request = request(vec![entry("R3TR", "PROG", "ZPROG")]);
    request.own = vec![TR.to_owned(), TASK_A.to_owned()];
    let mut replies = tadir(&["ZPROG"]);
    replies.extend(join![
        [TR, "R3TR", "PROG", "ZPROG", USER, "D", ""],
        [TASK_A, "R3TR", "PROG", "ZPROG", USER, "D", TR],
    ]);
    replies.extend(join![
        [TR, "LIMU", "DYNP", "ZPROG 0100", USER, "D", ""],
        [TASK_A, "LIMU", "DYNP", "ZPROG 0100", USER, "D", TR],
    ]);
    let result = run_bodies(&request, replies).0;
    assert!(
        result.lines.is_empty() && result.not_checked.is_empty() && result.incomplete.is_empty()
    );
}

#[test]
fn conflicts_print_a_row_without_an_owner_rule_as_not_checked_with_its_request() {
    let request = request(vec![entry("R3TR", "PROG", "ZPROG")]);
    let mut replies = tadir(&["ZPROG"]);
    replies.extend(join![]);
    replies.extend(join![
        frow("LIMU", "COMM", "ZPROG"),
        trow(OTHER_TASK, "LIMU", "COMM", "ZPROG=EXTRA", OTHER_TR),
    ]);
    let result = run_bodies(&request, replies).0;
    assert!(result.lines.is_empty() && result.incomplete.is_empty());
    assert_eq!(
        result.not_checked,
        [
            nline("LIMU", "COMM", "ZPROG", OTHER_TR),
            nline("LIMU", "COMM", "ZPROG=EXTRA", OTHER_TR),
        ]
    );
}

#[test]
fn conflicts_replace_control_characters_in_every_printed_line() {
    let mut transport = ScriptedTransport::replies(vec![
        dd02l("E070"),
        e070(&[(TR, "", "K", "D", USER, "20240115")]),
        dd02l("E07T"),
        e07t(&[("E", "Text\tHere")]),
        dd02l("E071"),
        e071(&[(TR, "LIMU", "COMM", "ZBAD\nX")]),
    ]);
    let read = read_request(&mut transport, TR, &Policies::default()).unwrap();
    assert!(
        read.lines[0].ends_with("Text?Here") && read.lines[1].ends_with("ZBAD?X task=DEVK900001")
    );
    transport.assert_finished();
    let entries = request(vec![
        entry("LIMU", "COMM", "ZCL\tBAD"),
        entry("R3TR", "PROG", "ZP\nROG"),
    ]);
    let mut transport = ScriptedTransport::replies(Vec::new());
    let placed = owners(&mut transport, &entries, &Policies::default()).unwrap();
    assert_eq!(
        placed.not_checked.join("|"),
        "NOT-CHECKED LIMU COMM ZCL?BAD|NOT-CHECKED R3TR PROG ZP?ROG"
    );
    let request = request(vec![entry("R3TR", "PROG", "ZPROG")]);
    let mut replies = tadir(&["ZPROG"]);
    replies.extend(join![[
        OTHER_TR, "R3TR", "PROG", "ZPROG", "US\tER", "D", ""
    ]]);
    replies.extend(join![[
        OTHER_TR, "LIMU", "COMM", "ZPROG", OTHER, "D", "DE\tVK"
    ]]);
    let result = run_bodies(&request, replies).0;
    assert_eq!(
        result.lines,
        [format!(
            "CONFLICT R3TR PROG ZPROG in={OTHER_TR} request={OTHER_TR} owner=US?ER status=D via=R3TR PROG ZPROG"
        )]
    );
    assert_eq!(
        result.not_checked,
        [nline("LIMU", "COMM", "ZPROG", "DE?VK")]
    );
}

#[test]
fn conflicts_split_part_names_and_patterns_within_the_limits() {
    let cls: Vec<String> = (0..15).map(|i| format!("ZCL_{i:03}")).collect();
    let parts: Vec<String> = cls
        .iter()
        .map(|c| format!("{c:30}{}", "X".repeat(90)))
        .collect();
    let whole: Vec<String> = (0..21).map(|i| format!("ZWHOLE_{i:03}")).collect();
    let crefs: Vec<&str> = cls.iter().map(String::as_str).collect();
    let wrefs: Vec<&str> = whole.iter().map(String::as_str).collect();
    let mut entries: Vec<Entry> = parts.iter().map(|n| entry("LIMU", "METH", n)).collect();
    entries.extend(whole.iter().map(|n| entry("R3TR", "PROG", n)));
    let request = request(entries);
    let mut replies = tadir(&crefs);
    replies.extend(tadir(&wrefs));
    for _ in 0..6 {
        replies.extend(join![]);
    }
    let (result, bodies) = run_bodies(&request, replies);
    assert!(
        result.lines.is_empty() && result.not_checked.is_empty() && result.incomplete.is_empty()
    );
    let all: Vec<String> = bodies.iter().map(|b| b.replace("\r\n", " ")).collect();
    let j: Vec<&String> = all
        .iter()
        .filter(|b| b.contains(" INNER JOIN E070 "))
        .collect();
    let m: Vec<&String> = j
        .iter()
        .copied()
        .filter(|b| b.contains("OBJECT = 'METH'"))
        .collect();
    assert_eq!(m.len(), 2);
    assert!(m[0].contains(&list(&parts[..14])) && m[1].contains(&list(&parts[14..])));
    let p: Vec<&String> = j
        .iter()
        .copied()
        .filter(|b| b.contains(" LIKE '"))
        .collect();
    assert_eq!(p.len(), 2);
    assert_eq!(p[0].matches(" LIKE '").count(), 20);
    assert_eq!(p[1].matches(" LIKE '").count(), 1);
    assert!(p[0].contains(whole[0].as_str()) && p[1].contains(whole[20].as_str()));
    for b in &j {
        assert!(b.len() < 4000 && b.split_once(" WHERE ").unwrap().1.len() < 2000);
    }
}

#[test]
fn conflicts_find_an_own_sicf_name_with_blanks_elsewhere() {
    let sicf = "Z_SICF NAME";
    let spaced = request(vec![entry("R3TR", "SICF", sicf)]);
    let mut transport = ScriptedTransport::replies(tadir(&[sicf]));
    let placed = owners(&mut transport, &spaced, &Policies::default()).unwrap();
    assert_eq!(placed.whole, [owner("SICF", sicf)]);
    assert!(placed.not_checked.is_empty());
    transport.assert_finished();

    let mut replies = tadir(&[sicf]);
    replies.extend(join![frow("R3TR", "SICF", sicf)]);
    replies.extend(join![]);
    let (result, _bodies) = run_bodies(&spaced, replies);
    assert_eq!(
        result.lines,
        [oline(("SICF", sicf), &format!("R3TR SICF {sicf}"))]
    );
    assert!(result.not_checked.is_empty() && result.incomplete.is_empty());

    let quoted = "Z'BAD";
    let long = "Z".repeat(41);
    let bad = request(vec![
        entry("R3TR", "SICF", quoted),
        entry("R3TR", "SICF", &long),
    ]);
    let (result, bodies) = run_bodies(&bad, Vec::new());
    assert!(bodies.is_empty() && result.lines.is_empty());
    assert!(result.incomplete.is_empty());
    assert_eq!(
        result.not_checked,
        [
            format!("NOT-CHECKED R3TR SICF {quoted}"),
            format!("NOT-CHECKED R3TR SICF {long}"),
        ]
    );
}

#[test]
fn conflicts_at_the_row_limit_are_incomplete_not_empty() {
    let request = request(vec![entry("R3TR", "PROG", "ZPROG")]);
    let held = vec![[OTHER_TR, "R3TR", "PROG", "ZPROG", OTHER, "D", ""]; CLI_MAX_ROWS as usize];
    let mut replies = tadir(&["ZPROG"]);
    replies.extend([dd02l("E071"), dd02l("E070"), conflict_reply(&held)]);
    replies.extend(join![]);
    let result = run_bodies(&request, replies).0;
    assert_eq!(result.lines, [oline(("PROG", "ZPROG"), "R3TR PROG ZPROG")]);
    let limit = format!("E071: the reply reached the {CLI_MAX_ROWS} row limit");
    assert_eq!(result.incomplete, [limit]);
    let mut transport = ScriptedTransport::replies(vec![
        dd02l("TADIR"),
        rows(&[("OBJ_NAME", &["ZPROG"])]),
        dd02l("E071"),
        dd02l("E070"),
        Err(TransportError::Authorization("logon refused".to_owned())),
    ]);
    let placed = owners(&mut transport, &request, &Policies::default()).unwrap();
    let error =
        object_conflicts(&mut transport, &request, &placed, &Policies::default()).unwrap_err();
    match error {
        CheckError::Read(PreviewError::Failed { failure, .. }) => {
            assert_eq!(failure, Failure::Authorization)
        }
        other => panic!("{other:?}"),
    }
    transport.assert_finished();
}
