//! `fields::read` on a scripted transport: the three statements, the text and the error cases.

mod common;

use abapreach::backend::Failure;
use abapreach::config::Connection;
use abapreach::operation::deploy::CancelFlag;
use abapreach::operation::dictionary::PreviewError;
use abapreach::operation::fields::{FieldsError, read};
use abapreach::operation::read_table::CLI_MAX_ROWS;
use abapreach::operation::sql::FREESTYLE_URI;
use abapreach::policy::Policies;
use abapreach::transport::{Request, Response, SadtTransport, TransportError};
use abapreach::{Exit, Factories, Opened, RfcLibraryInfo, run};
use common::{ScriptedTransport, preview};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::rc::Rc;

type Reply = Result<Response, TransportError>;
type Shared = Rc<RefCell<ScriptedTransport>>;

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

struct FieldTransport {
    inner: Shared,
    fail_first: bool,
}

impl SadtTransport for FieldTransport {
    fn request(&mut self, request: Request) -> Result<Response, TransportError> {
        if std::mem::take(&mut self.fail_first) {
            return Err(TransportError::PreSendConnectivity("no route".to_owned()));
        }

        self.inner.borrow_mut().request(request)
    }

    fn close(&mut self) -> Result<(), TransportError> {
        self.inner.borrow_mut().close()
    }
}

struct Fake {
    adt: Shared,
    rfc: Shared,
    fail_adt_first: bool,
    opened: (usize, usize),
}

impl Factories for Fake {
    fn adt(&mut self, _: &Connection) -> Opened {
        self.opened.0 += 1;
        Ok(Box::new(FieldTransport {
            inner: self.adt.clone(),
            fail_first: self.fail_adt_first,
        }))
    }

    fn rfc(&mut self, _: &Connection) -> Opened {
        self.opened.1 += 1;
        Ok(Box::new(FieldTransport {
            inner: self.rfc.clone(),
            fail_first: false,
        }))
    }

    fn rfc_library(&mut self, _: &Connection) -> Result<RfcLibraryInfo, String> {
        panic!("fields loads no RFC library")
    }

    fn rfc_ping(&mut self, _: &Connection) -> Result<(), TransportError> {
        panic!("fields makes no RfcPing")
    }

    fn cancel(&self) -> CancelFlag {
        CancelFlag::new()
    }
}

/// The replies of the three statements for `ZTEST`, with a plain field and a text from DD03T.
fn command_replies() -> Vec<Reply> {
    vec![
        dd02l("DD03L"),
        rows(&[
            ("FIELDNAME", &["ZDE_FIELD", "KEYFIELD"]),
            ("KEYFLAG", &["", "X"]),
            ("DATATYPE", &["CHAR", "NUMC"]),
            ("LENG", &["000010", "000004"]),
            ("DECIMALS", &["000000", "000000"]),
            ("ROLLNAME", &["ZDE_DATA", ""]),
        ]),
        dd02l("DD03L"),
        dd02l("DD04T"),
        rows(&[
            ("FIELDNAME", &["ZDE_FIELD"]),
            ("DDTEXT", &["Data element text"]),
        ]),
        dd02l("DD03T"),
        rows(&[("FIELDNAME", &["KEYFIELD"]), ("DDTEXT", &["Key text"])]),
    ]
}

const EXPECTED_FIELDS: &str = "FIELDNAME|KEY|DATATYPE|LENG|DECIMALS|DESCRIPTION\n\
ZDE_FIELD||CHAR|10|0|Data element text\n\
KEYFIELD|X|NUMC|4|0|Key text";

fn env_in(dir: &Path) -> BTreeMap<String, String> {
    let config = concat!(
        r#"{"servers":[{"systemId":"DEV","host":"example.com","port":443,"clients":["100"],"#,
        r#""rfc":{"ashost":"example.com","sysnr":"00"}}]}"#,
    );

    fs::write(dir.join("connections.json"), config).unwrap();

    BTreeMap::from([
        (
            "ABAP_CONNECTIONS".to_owned(),
            dir.join("connections.json").display().to_string(),
        ),
        ("DEV_100_USER".to_owned(), "user".to_owned()),
        ("DEV_100_PASS".to_owned(), "secret-pw".to_owned()),
    ])
}

struct Done {
    exit: Exit,
    opened: (usize, usize),
    adt: Shared,
    rfc: Shared,
}

fn fields_command(name: &str, adt: Vec<Reply>, rfc: Vec<Reply>, fail_adt_first: bool) -> Done {
    let directory = tempfile::tempdir().unwrap();
    let adt = Rc::new(RefCell::new(ScriptedTransport::replies(adt)));
    let rfc = Rc::new(RefCell::new(ScriptedTransport::replies(rfc)));
    let mut fake = Fake {
        adt: adt.clone(),
        rfc: rfc.clone(),
        fail_adt_first,
        opened: (0, 0),
    };
    let exit = run(
        ["abapreach", "fields", name, "--conn", "DEV_100"]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        env_in(directory.path()),
        &mut fake,
    );

    Done {
        exit,
        opened: fake.opened,
        adt,
        rfc,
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

#[test]
fn fields_command_prints_the_field_list_and_exits_zero() {
    let done = fields_command("ztest", command_replies(), Vec::new(), false);

    assert_eq!(done.exit.code, 0, "{}", done.exit.stderr);
    assert_eq!(done.exit.stdout, EXPECTED_FIELDS);
    assert!(!done.exit.stdout.ends_with('\n'));
    assert_eq!(done.exit.stderr, "");
    assert_eq!(done.opened, (1, 0));
    assert_eq!(done.adt.borrow().calls.len(), 7);
    assert_eq!(done.adt.borrow().closes, 1);
}

#[test]
fn fields_command_falls_back_to_rfc_when_adt_cannot_be_reached() {
    let done = fields_command("ZTEST", Vec::new(), command_replies(), true);

    assert_eq!(done.exit.code, 0, "{}", done.exit.stderr);
    assert_eq!(done.exit.stdout, EXPECTED_FIELDS);
    assert_eq!(done.opened, (1, 1));
    assert!(
        done.exit.stderr.contains(
            "NOTE: ADT HTTP failed before anything was written; falling back to RFC SADT"
        ),
        "{}",
        done.exit.stderr
    );
    assert_eq!(done.rfc.borrow().calls.len(), 7);
    assert_eq!(done.rfc.borrow().closes, 1);
}

#[test]
fn fields_command_stops_before_any_connection_for_a_bad_name() {
    let done = fields_command("bad name", Vec::new(), Vec::new(), false);

    assert_eq!(done.exit.code, 2);
    assert_eq!(done.exit.stdout, "");
    assert!(
        done.exit.stderr.starts_with("STOP: "),
        "{}",
        done.exit.stderr
    );
    assert!(
        done.exit.stderr.contains("is not a DDIC identifier"),
        "{}",
        done.exit.stderr
    );
    assert_eq!(done.opened, (0, 0));
}
