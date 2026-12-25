//! `transport_check::read_request` on a scripted transport: its lines, entries and failure cases.

mod common;

use abapreach::backend::Failure;
use abapreach::operation::dictionary::PreviewError;
use abapreach::operation::read_table::CLI_MAX_ROWS;
use abapreach::operation::sql::FREESTYLE_URI;
use abapreach::operation::transport_check::{CheckError, Entry, read_request};
use abapreach::policy::Policies;
use abapreach::transport::{Response, TransportError};
use common::{ScriptedTransport, preview};

const TR: &str = "DEVK900001";
const TASK_A: &str = "DEVK900002";
const TASK_B: &str = "DEVK900003";
const USER: &str = "USER";
const OTHER: &str = "OTHER";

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
