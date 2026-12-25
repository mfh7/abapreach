//! `fields::read` on a scripted transport: the three statements, the text and the error cases.

mod common;

use abapreach::backend::Failure;
use abapreach::operation::dictionary::PreviewError;
use abapreach::operation::fields::{FieldsError, read};
use abapreach::operation::read_table::CLI_MAX_ROWS;
use abapreach::operation::sql::FREESTYLE_URI;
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

fn empty(columns: &[&str]) -> Reply {
    let columns: Vec<(&str, &[&str])> = columns.iter().map(|name| (*name, &[][..])).collect();
    rows(&columns)
}

fn one_field() -> Reply {
    rows(&[
        ("FIELDNAME", &["FIELD"]),
        ("KEYFLAG", &[""]),
        ("DATATYPE", &["CHAR"]),
        ("LENG", &["000001"]),
        ("DECIMALS", &["000000"]),
        ("ROLLNAME", &[""]),
    ])
}

fn fields_at_limit() -> Reply {
    let count = CLI_MAX_ROWS as usize;
    let names: Vec<Option<&str>> = vec![Some("FIELD"); count];
    let flags: Vec<Option<&str>> = vec![None; count];
    let types: Vec<Option<&str>> = vec![Some("CHAR"); count];
    let lengths: Vec<Option<&str>> = vec![Some("000001"); count];
    let decimals: Vec<Option<&str>> = vec![None; count];
    let rollnames: Vec<Option<&str>> = vec![Some("ZDE_DATA"); count];

    ok(preview(&[
        ("FIELDNAME", names.as_slice()),
        ("KEYFLAG", flags.as_slice()),
        ("DATATYPE", types.as_slice()),
        ("LENG", lengths.as_slice()),
        ("DECIMALS", decimals.as_slice()),
        ("ROLLNAME", rollnames.as_slice()),
    ]))
}

fn texts_at_limit() -> Reply {
    let count = CLI_MAX_ROWS as usize;
    let names: Vec<Option<&str>> = vec![Some("FIELD"); count];
    let texts: Vec<Option<&str>> = vec![Some("Text"); count];

    ok(preview(&[
        ("FIELDNAME", names.as_slice()),
        ("DDTEXT", texts.as_slice()),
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
fn fields_prints_one_line_per_field_with_the_english_description() {
    let mut transport = ScriptedTransport::replies(vec![
        dd02l("DD03L"),
        rows(&[
            (
                "FIELDNAME",
                &["ZDE_FIELD", "KEYFIELD", "NO_TEXT", ".INCLUDE"],
            ),
            ("KEYFLAG", &["", "X", "", ""]),
            ("DATATYPE", &["CHAR", "NUMC", "CHAR", "CHAR"]),
            ("LENG", &["000010", "000004", "", ""]),
            ("DECIMALS", &["000000", "000000", "", ""]),
            ("ROLLNAME", &["ZDE_DATA", "", "ZDE_NO_EN", ""]),
        ]),
        dd02l("DD03L"),
        dd02l("DD04T"),
        rows(&[
            ("FIELDNAME", &["ZDE_FIELD"]),
            ("DDTEXT", &["  Data element\ttext\n"]),
        ]),
        dd02l("DD03T"),
        rows(&[("FIELDNAME", &["KEYFIELD"]), ("DDTEXT", &["Key text"])]),
    ]);

    let output = read(&mut transport, "ztest", &Policies::default()).unwrap();

    assert_eq!(
        output,
        "FIELDNAME|KEY|DATATYPE|LENG|DECIMALS|DESCRIPTION\n\
         ZDE_FIELD||CHAR|10|0|Data element text\n\
         KEYFIELD|X|NUMC|4|0|Key text\n\
         NO_TEXT||CHAR|0|0|\n"
    );
    assert_eq!(transport.calls.len(), 7);
    assert_eq!(
        freestyle_bodies(&transport),
        vec![
            "SELECT FIELDNAME, KEYFLAG, DATATYPE, LENG, DECIMALS, ROLLNAME FROM DD03L WHERE TABNAME = 'ZTEST' AND AS4LOCAL = 'A' ORDER BY POSITION",
            "SELECT DD03L~FIELDNAME, DD04T~DDTEXT FROM DD03L INNER JOIN DD04T ON DD03L~ROLLNAME = DD04T~ROLLNAME WHERE DD03L~TABNAME = 'ZTEST' AND DD03L~AS4LOCAL = 'A' AND DD04T~DDLANGUAGE = 'E' AND DD04T~AS4LOCAL = 'A'",
            "SELECT FIELDNAME, DDTEXT FROM DD03T WHERE TABNAME = 'ZTEST' AND DDLANGUAGE = 'E' AND AS4LOCAL = 'A'",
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
    transport.assert_finished();
}

#[test]
fn fields_without_active_fields_is_an_error_and_sends_no_further_statement() {
    let mut transport = ScriptedTransport::replies(vec![
        dd02l("DD03L"),
        empty(&[
            "FIELDNAME",
            "KEYFLAG",
            "DATATYPE",
            "LENG",
            "DECIMALS",
            "ROLLNAME",
        ]),
    ]);

    let error = read(&mut transport, "ZTEST", &Policies::default()).unwrap_err();

    assert_eq!(
        error,
        FieldsError::Unusable("ZTEST has no active fields in DD03L".to_owned())
    );
    assert_eq!(transport.calls.len(), 2);
    transport.assert_finished();
}

#[test]
fn fields_refuses_a_field_list_at_the_row_limit() {
    let expected =
        FieldsError::Unusable("the field list of ZTEST may be cut at 5000 rows".to_owned());

    let mut transport = ScriptedTransport::replies(vec![dd02l("DD03L"), fields_at_limit()]);
    assert_eq!(
        read(&mut transport, "ZTEST", &Policies::default()).unwrap_err(),
        expected
    );
    assert_eq!(transport.calls.len(), 2);
    transport.assert_finished();

    let mut transport = ScriptedTransport::replies(vec![
        dd02l("DD03L"),
        one_field(),
        dd02l("DD03L"),
        dd02l("DD04T"),
        texts_at_limit(),
    ]);
    assert_eq!(
        read(&mut transport, "ZTEST", &Policies::default()).unwrap_err(),
        expected
    );
    assert_eq!(transport.calls.len(), 5);
    transport.assert_finished();

    let mut transport = ScriptedTransport::replies(vec![
        dd02l("DD03L"),
        one_field(),
        dd02l("DD03L"),
        dd02l("DD04T"),
        empty(&["FIELDNAME", "DDTEXT"]),
        dd02l("DD03T"),
        texts_at_limit(),
    ]);
    assert_eq!(
        read(&mut transport, "ZTEST", &Policies::default()).unwrap_err(),
        expected
    );
    assert_eq!(transport.calls.len(), 7);
    transport.assert_finished();
}

#[test]
fn fields_stops_before_any_request_for_a_bad_name() {
    for name in ["bad name", "Z-TEST", "", "/ZNS/"] {
        let mut transport = ScriptedTransport::replies(Vec::new());

        let error = read(&mut transport, name, &Policies::default()).unwrap_err();

        match error {
            FieldsError::Stop(message) => assert!(
                message.contains("is not a DDIC identifier"),
                "{name:?}: {message}"
            ),
            other => panic!("{name:?}: {other:?}"),
        }
        assert!(transport.calls.is_empty(), "{name:?}");
    }
}

#[test]
fn fields_keeps_the_failure_class_of_a_failed_preview() {
    let mut transport = ScriptedTransport::replies(vec![
        dd02l("DD03L"),
        Err(TransportError::Authorization("logon refused".to_owned())),
    ]);

    let error = read(&mut transport, "ZTEST", &Policies::default()).unwrap_err();

    match error {
        FieldsError::Read(PreviewError::Failed { failure, .. }) => {
            assert_eq!(failure, Failure::Authorization);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(transport.calls.len(), 2);
    transport.assert_finished();
}
