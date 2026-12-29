//! `export::export_package` on a scripted transport: the folder check, the package read, the
//! files and manifest written, and the errors that leave them absent or unchanged.

mod common;

use abapreach::app::RfcProbe;
use abapreach::backend::{BackendKind, Failure};
use abapreach::cli::Owner;
use abapreach::operation::ddic_reader::ExportReader;
use abapreach::operation::delete_adt::Opener;
use abapreach::operation::export::{
    CollectError, ExportError, Exported, LanguageOpener, MasterLogon, RunnerSource, export_package,
    export_package_with, export_package_with_reader,
};
use abapreach::operation::manifest::{self, Entry, FILE, Manifest};
use abapreach::operation::payload::Kind;
use abapreach::operation::read_ddic::RunnerRead;
use abapreach::operation::session_renewal::RenewingSession;
use abapreach::policy::Policies;
use abapreach::transport::rfc::{
    AbapType, Direction, FieldType, FunctionApi, FunctionCall, FunctionInfo, FunctionResult,
    TypedCall, TypedFunction, TypedParameter, TypedResult, TypedValue,
};
use abapreach::transport::{Response, TransportError};
use common::{ScriptedTransport, preview};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::rc::Rc;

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

fn tdevc(rows: &[(&str, &str)]) -> Reply {
    let devclass: Vec<Option<&str>> = rows.iter().map(|row| Some(row.0)).collect();
    let parent: Vec<Option<&str>> = rows.iter().map(|row| Some(row.1)).collect();
    ok(preview(&[("DEVCLASS", &devclass), ("PARENTCL", &parent)]))
}

fn tadir(rows: &[(&str, &str)]) -> Reply {
    let objects: Vec<Option<&str>> = rows.iter().map(|row| Some(row.0)).collect();
    let names: Vec<Option<&str>> = rows.iter().map(|row| Some(row.1)).collect();
    ok(preview(&[("OBJECT", &objects), ("OBJ_NAME", &names)]))
}

fn package_replies(tail: Vec<Reply>) -> ScriptedTransport {
    let mut replies = vec![dd02l("TDEVC"), tdevc(&[("ZPKG", "")]), dd02l("TADIR")];
    replies.extend(tail);
    ScriptedTransport::replies(replies)
}

struct TextApi;

fn text_scalar(name: &str, length: u32) -> TypedParameter {
    TypedParameter {
        name: name.to_owned(),
        direction: Direction::Import,
        abap_type: AbapType::Char,
        length,
        decimals: 0,
        optional: false,
        fields: Vec::new(),
    }
}

fn text_description() -> TypedFunction {
    TypedFunction {
        name: "RPY_PROGRAM_READ".to_owned(),
        parameters: vec![
            text_scalar("PROGRAM_NAME", 40),
            text_scalar("LANGUAGE", 1),
            text_scalar("ONLY_TEXTS", 1),
            TypedParameter {
                name: "TEXTELEMENTS".to_owned(),
                direction: Direction::Tables,
                abap_type: AbapType::Table,
                length: 0,
                decimals: 0,
                optional: false,
                fields: vec![
                    FieldType {
                        name: "ID".to_owned(),
                        abap_type: AbapType::Char,
                        length: 1,
                        decimals: 0,
                    },
                    FieldType {
                        name: "KEY".to_owned(),
                        abap_type: AbapType::Char,
                        length: 1,
                        decimals: 0,
                    },
                ],
            },
        ],
    }
}

impl FunctionApi for TextApi {
    fn describe_function(&mut self, _: &str) -> Result<Option<FunctionInfo>, TransportError> {
        panic!("the text reader does not call describe_function")
    }

    fn describe_function_types(
        &mut self,
        name: &str,
    ) -> Result<Option<TypedFunction>, TransportError> {
        match name {
            "RPY_PROGRAM_READ" => Ok(Some(text_description())),
            other => panic!("the text reader described an unexpected module {other}"),
        }
    }

    fn call_function(&mut self, _: &FunctionCall) -> Result<FunctionResult, TransportError> {
        panic!("the text reader does not call call_function")
    }

    fn call_function_typed(&mut self, call: &TypedCall) -> Result<TypedResult, TransportError> {
        match call.function.as_str() {
            "RFC_SYSTEM_INFO" => Ok(TypedResult {
                outputs: vec![(
                    "RFCSI_EXPORT".to_owned(),
                    TypedValue::Structure(vec![(
                        "RFCSAPRL".to_owned(),
                        TypedValue::Text("758".to_owned()),
                    )]),
                )],
            }),
            "RPY_PROGRAM_READ" => Ok(TypedResult {
                outputs: vec![("TEXTELEMENTS".to_owned(), TypedValue::Table(Vec::new()))],
            }),
            other => panic!("the text reader called an unexpected module {other}"),
        }
    }
}

fn text_probe() -> RfcProbe {
    RfcProbe {
        ping: Ok(()),
        function: Some(Ok(Box::new(TextApi))),
    }
}

fn run(
    transport: &mut ScriptedTransport,
    package: &str,
    dir: &Path,
    force: bool,
) -> Result<Exported, ExportError> {
    let mut open: Box<Opener<'_>> =
        Box::new(|| Err(TransportError::Protocol("not used".to_owned())));
    let mut session = RenewingSession::new(transport, &mut *open);
    let mut language: Box<LanguageOpener<'_>> =
        Box::new(|_| Err(TransportError::Protocol("not used".to_owned())));
    let mut logon = MasterLogon {
        backend: BackendKind::AdtHttp,
        language: "EN",
        open: &mut *language,
    };

    export_package(
        &mut session,
        package,
        dir,
        force,
        "DEV_100",
        "2026-01-01T00:00:00Z",
        &mut logon,
        &Policies::default(),
    )
}

fn run_with(
    transport: &mut ScriptedTransport,
    package: &str,
    dir: &Path,
    force: bool,
    text: bool,
    runner: Option<&mut RunnerSource<'_>>,
) -> Result<Exported, ExportError> {
    let mut open: Box<Opener<'_>> =
        Box::new(|| Err(TransportError::Protocol("not used".to_owned())));
    let mut session = RenewingSession::new(transport, &mut *open);
    let mut language: Box<LanguageOpener<'_>> =
        Box::new(|_| Err(TransportError::Protocol("not used".to_owned())));
    let mut logon = MasterLogon {
        backend: BackendKind::AdtHttp,
        language: "EN",
        open: &mut *language,
    };

    export_package_with(
        &mut session,
        package,
        dir,
        force,
        "DEV_100",
        "2026-01-01T00:00:00Z",
        &mut logon,
        &Policies::default(),
        text,
        runner,
    )
}

fn run_with_reader(
    transport: &mut ScriptedTransport,
    package: &str,
    dir: &Path,
    text: bool,
    reader: &mut ExportReader<'_>,
) -> Result<Exported, ExportError> {
    let mut open: Box<Opener<'_>> =
        Box::new(|| Err(TransportError::Protocol("not used".to_owned())));
    let mut session = RenewingSession::new(transport, &mut *open);
    let mut language: Box<LanguageOpener<'_>> =
        Box::new(|_| Err(TransportError::Protocol("not used".to_owned())));
    let mut logon = MasterLogon {
        backend: BackendKind::AdtHttp,
        language: "EN",
        open: &mut *language,
    };

    export_package_with_reader(
        &mut session,
        package,
        dir,
        false,
        "DEV_100",
        "2026-01-01T00:00:00Z",
        &mut logon,
        &Policies::default(),
        text,
        reader,
    )
}

fn old_manifest() -> Manifest {
    Manifest {
        format: 1,
        conn: "OLD_CONN".to_owned(),
        package: "ZPKG".to_owned(),
        exported_at: "2025-01-01T00:00:00Z".to_owned(),
        runner: false,
        text: false,
        objects: BTreeMap::from([(
            "PROG ZOLD".to_owned(),
            Entry {
                file: "zold.prog.abap".to_owned(),
                hash: "0".repeat(64),
            },
        )]),
        failed: BTreeMap::new(),
        skipped: BTreeMap::new(),
    }
}

#[test]
fn export_package_refuses_an_existing_folder_before_any_request() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("zpkg");
    fs::create_dir(&folder).unwrap();
    let mut transport = ScriptedTransport::replies(Vec::new());

    let error = run(&mut transport, "ZPKG", dir.path(), false).unwrap_err();

    assert!(
        matches!(&error, ExportError::Folder(message) if message.contains("already exists")),
        "{error:?}"
    );
    assert!(transport.calls.is_empty(), "a request was sent");
    assert!(folder.is_dir());
}

#[test]
fn export_package_writes_the_files_and_the_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let mut transport = package_replies(vec![
        tadir(&[("PROG", "ZPROG_A"), ("DTEL", "ZDTEL")]),
        ok("REPORT zprog_a.\n"),
    ]);

    let exported = run(&mut transport, "zpkg", dir.path(), false).unwrap();

    let expected = Manifest {
        format: 1,
        conn: "DEV_100".to_owned(),
        package: "ZPKG".to_owned(),
        exported_at: "2026-01-01T00:00:00Z".to_owned(),
        runner: false,
        text: false,
        objects: BTreeMap::from([(
            "PROG ZPROG_A".to_owned(),
            Entry {
                file: "zprog_a.prog.abap".to_owned(),
                hash: "1e785bc0fccd172f903f7620d27cd94408f09e9155428558fe960541e6223a3c".to_owned(),
            },
        )]),
        failed: BTreeMap::new(),
        skipped: BTreeMap::from([(
            "DTEL ZDTEL".to_owned(),
            "not read (export without --runner)".to_owned(),
        )]),
    };
    let folder = dir.path().join("zpkg");
    assert_eq!(exported.folder, folder);
    assert_eq!(exported.manifest, expected);
    assert_eq!(exported.other, BTreeMap::new());
    assert_eq!(exported.groups, 0);
    assert!(exported.warnings.is_empty(), "{:?}", exported.warnings);
    assert!(exported.passed);
    assert_eq!(
        fs::read(folder.join("zprog_a.prog.abap")).unwrap(),
        b"REPORT zprog_a.\n"
    );
    assert_eq!(
        manifest::parse(&fs::read(folder.join(FILE)).unwrap()).unwrap(),
        expected
    );
    assert_eq!(transport.calls.len(), 5);
    transport.assert_finished();
}

#[test]
fn export_write_marks_a_runner_run_in_the_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let mut transport = package_replies(vec![tadir(&[("DTEL", "ZDTEL")])]);
    let hash = "6666666666666666666666666666666666666666666666666666666666666666";
    let mut source = |kind: Kind, name: &str, owner: Option<Owner>| {
        assert_eq!(kind, Kind::Dtel);
        assert_eq!(name, "ZDTEL");
        assert_eq!(owner, None);
        RunnerRead::Read {
            lines: vec![
                "<DTEL>".to_owned(),
                "  <name>ZDTEL</name>".to_owned(),
                "</DTEL>".to_owned(),
            ],
            hash: hash.to_owned(),
        }
    };
    let mut open: Box<Opener<'_>> =
        Box::new(|| Err(TransportError::Protocol("not used".to_owned())));
    let mut session = RenewingSession::new(&mut transport, &mut *open);
    let mut language: Box<LanguageOpener<'_>> =
        Box::new(|_| Err(TransportError::Protocol("not used".to_owned())));
    let mut logon = MasterLogon {
        backend: BackendKind::AdtHttp,
        language: "EN",
        open: &mut *language,
    };

    let exported = export_package_with(
        &mut session,
        "ZPKG",
        dir.path(),
        false,
        "DEV_100",
        "2026-01-01T00:00:00Z",
        &mut logon,
        &Policies::default(),
        false,
        Some(&mut source),
    )
    .unwrap();
    drop(session);

    assert!(exported.manifest.runner);
    assert!(!exported.manifest.text);
    assert!(exported.passed);
    assert!(exported.manifest.skipped.is_empty());
    assert!(exported.manifest.failed.is_empty());
    assert_eq!(
        exported.manifest.objects,
        BTreeMap::from([(
            "DTEL ZDTEL".to_owned(),
            Entry {
                file: "zdtel.dtel.xml".to_owned(),
                hash: hash.to_owned(),
            },
        )])
    );
    let folder = dir.path().join("zpkg");
    assert_eq!(
        fs::read(folder.join("zdtel.dtel.xml")).unwrap(),
        b"<DTEL>\n  <name>ZDTEL</name>\n</DTEL>\n"
    );
    assert_eq!(
        manifest::parse(&fs::read(folder.join(FILE)).unwrap()).unwrap(),
        exported.manifest
    );
    assert_eq!(transport.calls.len(), 4);
    transport.assert_finished();
}

#[test]
fn export_write_marks_text_pools_in_the_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let mut transport =
        package_replies(vec![tadir(&[("PROG", "ZPROG_A")]), ok("REPORT zprog_a.\n")]);
    let hash = "7777777777777777777777777777777777777777777777777777777777777777".to_owned();
    let expected_hash = hash.clone();
    let mut source = |kind: Kind, name: &str, owner: Option<Owner>| {
        assert_eq!(kind, Kind::Text);
        assert_eq!(name, "ZPROG_A");
        assert_eq!(owner, Some(Owner::Prog));
        RunnerRead::Read {
            lines: vec!["<TEXTPOOL>".to_owned(), "</TEXTPOOL>".to_owned()],
            hash: hash.clone(),
        }
    };

    let exported = run_with(
        &mut transport,
        "ZPKG",
        dir.path(),
        false,
        true,
        Some(&mut source),
    )
    .unwrap();

    assert!(exported.manifest.text);
    assert!(exported.manifest.runner);
    assert_eq!(
        exported.manifest.objects.get("TEXT ZPROG_A PROG"),
        Some(&Entry {
            file: "zprog_a.prog.text.xml".to_owned(),
            hash: expected_hash,
        })
    );
    let folder = dir.path().join("zpkg");
    assert_eq!(
        fs::read(folder.join("zprog_a.prog.text.xml")).unwrap(),
        b"<TEXTPOOL>\n</TEXTPOOL>\n"
    );
    assert_eq!(
        manifest::parse(&fs::read(folder.join(FILE)).unwrap()).unwrap(),
        exported.manifest
    );
    assert_eq!(transport.calls.len(), 5);
    transport.assert_finished();

    let dir = tempfile::tempdir().unwrap();
    let mut transport =
        package_replies(vec![tadir(&[("PROG", "ZPROG_A")]), ok("REPORT zprog_a.\n")]);

    let exported = run_with(&mut transport, "ZPKG", dir.path(), false, true, None).unwrap();

    assert!(!exported.manifest.text);
    assert!(!exported.manifest.runner);
    assert_eq!(
        exported.manifest.skipped,
        BTreeMap::from([(
            "TEXT ZPROG_A PROG".to_owned(),
            "not read (export without --runner)".to_owned(),
        )])
    );
    assert!(
        !dir.path()
            .join("zpkg")
            .join("zprog_a.prog.text.xml")
            .exists()
    );
    assert_eq!(transport.calls.len(), 5);
    transport.assert_finished();

    let dir = tempfile::tempdir().unwrap();
    let mut transport =
        package_replies(vec![tadir(&[("PROG", "ZPROG_A")]), ok("REPORT zprog_a.\n")]);

    let exported = run_with(&mut transport, "ZPKG", dir.path(), false, false, None).unwrap();

    assert!(!exported.manifest.text);
    assert!(!exported.manifest.runner);
    assert!(exported.manifest.skipped.is_empty());
    assert!(
        !dir.path()
            .join("zpkg")
            .join("zprog_a.prog.text.xml")
            .exists()
    );
    assert_eq!(transport.calls.len(), 5);
    transport.assert_finished();
}

#[test]
fn export_with_a_reader_that_cannot_log_on_skips_ddic_and_probes_once() {
    #[derive(Clone, Copy)]
    enum Logon {
        Refused,
        Down,
    }

    let cases = [
        (
            Logon::Refused,
            "not read over RFC without --runner (authorization failed: sentinel_denied)",
        ),
        (
            Logon::Down,
            "not read over RFC without --runner (the RFC logon failed)",
        ),
    ];

    for (logon, reason) in cases {
        let dir = tempfile::tempdir().unwrap();
        let mut transport = package_replies(vec![tadir(&[("DTEL", "ZDTEL"), ("DOMA", "ZDOMA")])]);
        let probes = Rc::new(Cell::new(0));
        let probe_count = Rc::clone(&probes);
        let mut reader = ExportReader::new("EN", move || {
            probe_count.set(probe_count.get() + 1);
            RfcProbe {
                ping: Err(match logon {
                    Logon::Refused => TransportError::Authorization("sentinel_denied".to_owned()),
                    Logon::Down => TransportError::PreSendConnectivity("sentinel_down".to_owned()),
                }),
                function: None,
            }
        });

        let exported =
            run_with_reader(&mut transport, "ZPKG", dir.path(), false, &mut reader).unwrap();

        assert!(exported.passed);
        assert!(!exported.manifest.runner);
        assert!(!exported.manifest.text);
        assert!(exported.manifest.objects.is_empty());
        assert!(exported.manifest.failed.is_empty());
        assert_eq!(
            exported.manifest.skipped,
            BTreeMap::from([
                ("DOMA ZDOMA".to_owned(), reason.to_owned()),
                ("DTEL ZDTEL".to_owned(), reason.to_owned()),
            ])
        );
        assert_eq!(probes.get(), 1);
        assert_eq!(transport.calls.len(), 4);
        transport.assert_finished();
    }
}

#[test]
fn export_with_a_reader_skips_text_pools_and_marks_text() {
    let dir = tempfile::tempdir().unwrap();
    let mut transport =
        package_replies(vec![tadir(&[("PROG", "ZPROG_A")]), ok("REPORT zprog_a.\n")]);
    let mut reader = ExportReader::new("EN", || RfcProbe {
        ping: Err(TransportError::Authorization("sentinel_denied".to_owned())),
        function: None,
    });

    let exported = run_with_reader(&mut transport, "ZPKG", dir.path(), true, &mut reader).unwrap();

    assert!(exported.manifest.text);
    assert!(!exported.manifest.runner);
    assert_eq!(
        exported.manifest.skipped,
        BTreeMap::from([(
            "TEXT ZPROG_A PROG".to_owned(),
            "not read over RFC without --runner (authorization failed: sentinel_denied)".to_owned(),
        )])
    );
    assert_eq!(transport.calls.len(), 5);
    assert!(
        transport.calls.iter().all(|call| {
            !String::from_utf8_lossy(&call.body).contains("TRDIR")
                && !String::from_utf8_lossy(&call.body).contains("REPOTEXT")
        }),
        "an owner preview was sent"
    );
    transport.assert_finished();
}

#[test]
fn export_with_a_reader_writes_the_text_pool() {
    let dir = tempfile::tempdir().unwrap();
    let mut transport = package_replies(vec![
        tadir(&[("PROG", "ZPROG_A")]),
        ok("REPORT zprog_a.\n"),
        ok(preview(&[("NAME", &[Some("ZPROG_A")])])),
        ok(preview(&[("PROGNAME", &[])])),
    ]);
    let mut reader = ExportReader::new("EN", text_probe);

    let exported = run_with_reader(&mut transport, "ZPKG", dir.path(), true, &mut reader).unwrap();

    assert!(exported.manifest.text);
    assert!(!exported.manifest.runner);
    let entry = exported
        .manifest
        .objects
        .get("TEXT ZPROG_A PROG")
        .expect("the text pool object");
    assert_eq!(entry.file, "zprog_a.prog.text.xml");
    let folder = dir.path().join("zpkg");
    let xml = fs::read_to_string(folder.join("zprog_a.prog.text.xml")).unwrap();
    assert!(xml.lines().any(|line| line == "   <TPOOL/>"), "{xml}");
    assert_eq!(transport.calls.len(), 7);
    transport.assert_finished();
}

#[test]
fn export_with_a_reader_ends_the_run_when_a_renewal_fails_in_a_text_lookup() {
    let names: Vec<String> = (1..=12).map(|index| format!("ZP{index:02}")).collect();
    let rows: Vec<(&str, &str)> = names.iter().map(|name| ("PROG", name.as_str())).collect();
    let mut replies = vec![
        dd02l("TDEVC"),
        tdevc(&[("ZPKG", "")]),
        dd02l("TADIR"),
        tadir(&rows),
    ];
    replies.extend((0..12).map(|_| ok("REPORT zp.\n")));
    let mut transport = ScriptedTransport::replies(replies);
    let opener_calls = Cell::new(0usize);
    let refusal = TransportError::Protocol("renewal refused".to_owned());
    let mut open: Box<Opener<'_>> = Box::new({
        let opener_calls = &opener_calls;
        let refusal = refusal.clone();
        move || {
            opener_calls.set(opener_calls.get() + 1);
            Err(refusal.clone())
        }
    });
    let mut session = RenewingSession::new(&mut transport, &mut *open);
    let mut language: Box<LanguageOpener<'_>> =
        Box::new(|_| Err(TransportError::Protocol("not used".to_owned())));
    let mut logon = MasterLogon {
        backend: BackendKind::AdtHttp,
        language: "EN",
        open: &mut *language,
    };
    let mut reader = ExportReader::new("EN", text_probe);
    let dir = tempfile::tempdir().unwrap();

    let error = export_package_with_reader(
        &mut session,
        "ZPKG",
        dir.path(),
        false,
        "DEV_100",
        "2026-01-01T00:00:00Z",
        &mut logon,
        &Policies::default(),
        true,
        &mut reader,
    )
    .unwrap_err();
    drop(session);

    let ExportError::Collect(CollectError::Read(read)) = &error else {
        panic!("expected a read error: {error:?}");
    };
    assert_eq!(read.failure, Failure::Validation);
    assert_eq!(read.message, refusal.to_string());
    assert_eq!(opener_calls.get(), 1);
    assert_eq!(transport.calls.len(), 16);
    assert!(!dir.path().join("zpkg").exists());
    transport.assert_finished();
}

#[test]
fn export_package_does_not_pass_when_an_object_failed() {
    let dir = tempfile::tempdir().unwrap();
    let mut transport = package_replies(vec![
        tadir(&[("CLAS", "ZCL_X")]),
        ok("CLASS zcl_x DEFINITION.\nENDCLASS.\n"),
        Ok(Response::empty(403)),
        Ok(Response::empty(404)),
        Ok(Response::empty(404)),
        Ok(Response::empty(404)),
    ]);

    let exported = run(&mut transport, "ZPKG", dir.path(), false).unwrap();

    assert!(!exported.passed);
    assert_eq!(
        exported.manifest.failed,
        BTreeMap::from([(
            "CLAS ZCL_X CCDEF".to_owned(),
            "read CLAS ZCL_X CCDEF: HTTP 403".to_owned(),
        )])
    );
    assert!(exported.manifest.skipped.is_empty());
    let folder = dir.path().join("zpkg");
    assert_eq!(
        fs::read(folder.join("zcl_x.clas.abap")).unwrap(),
        b"CLASS zcl_x DEFINITION.\nENDCLASS.\n"
    );
    assert!(!folder.join("zcl_x.clas.locals_def.abap").exists());
    assert_eq!(
        manifest::parse(&fs::read(folder.join(FILE)).unwrap()).unwrap(),
        exported.manifest
    );
    assert_eq!(transport.calls.len(), 9);
    transport.assert_finished();
}

#[test]
fn export_package_writes_nothing_when_a_read_is_fatal() {
    let dir = tempfile::tempdir().unwrap();
    let mut transport =
        package_replies(vec![tadir(&[("PROG", "ZFIRST")]), Ok(Response::empty(401))]);

    let error = run(&mut transport, "ZPKG", dir.path(), false).unwrap_err();

    assert!(
        matches!(
            &error,
            ExportError::Collect(CollectError::Read(read))
                if read.failure == Failure::Authorization
        ),
        "{error:?}"
    );
    assert!(!dir.path().join("zpkg").exists());
    transport.assert_finished();

    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("zpkg");
    fs::create_dir(&folder).unwrap();
    let old = old_manifest();
    let old_content = serde_json::to_vec(&old).unwrap();
    fs::write(folder.join(FILE), &old_content).unwrap();
    fs::write(folder.join("zold.prog.abap"), b"old source\n").unwrap();
    let mut transport =
        package_replies(vec![tadir(&[("PROG", "ZFIRST")]), Ok(Response::empty(401))]);

    let error = run(&mut transport, "ZPKG", dir.path(), true).unwrap_err();

    assert!(
        matches!(
            &error,
            ExportError::Collect(CollectError::Read(read))
                if read.failure == Failure::Authorization
        ),
        "{error:?}"
    );
    assert_eq!(fs::read(folder.join(FILE)).unwrap(), old_content);
    assert_eq!(
        fs::read(folder.join("zold.prog.abap")).unwrap(),
        b"old source\n"
    );
    let mut names: Vec<String> = fs::read_dir(&folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, [FILE.to_owned(), "zold.prog.abap".to_owned()]);
    transport.assert_finished();
}

#[test]
fn export_package_returns_the_warning_for_a_file_it_did_not_write() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("zpkg");
    fs::create_dir(&folder).unwrap();
    let old = old_manifest();
    fs::write(folder.join(FILE), serde_json::to_vec(&old).unwrap()).unwrap();
    fs::write(folder.join("zold.prog.abap"), b"old source\n").unwrap();
    let mut transport = package_replies(vec![tadir(&[("PROG", "ZNEW")]), ok("REPORT znew.\n")]);

    let exported = run(&mut transport, "ZPKG", dir.path(), true).unwrap();

    assert_eq!(exported.warnings.len(), 1, "{:?}", exported.warnings);
    let line = &exported.warnings[0];
    assert!(line.starts_with("W:"), "{line}");
    assert!(line.contains("zold.prog.abap"), "{line}");
    assert!(exported.passed);
    assert_eq!(
        fs::read(folder.join("zold.prog.abap")).unwrap(),
        b"old source\n"
    );
    assert_eq!(
        fs::read(folder.join("znew.prog.abap")).unwrap(),
        b"REPORT znew.\n"
    );
    assert_eq!(
        manifest::parse(&fs::read(folder.join(FILE)).unwrap()).unwrap(),
        exported.manifest
    );
    transport.assert_finished();
}

#[test]
fn export_package_leaves_no_manifest_when_a_write_fails() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("zpkg");
    fs::create_dir(&folder).unwrap();
    let old = old_manifest();
    fs::write(folder.join(FILE), serde_json::to_vec(&old).unwrap()).unwrap();
    fs::create_dir(folder.join("zprog_a.prog.abap")).unwrap();
    let mut transport =
        package_replies(vec![tadir(&[("PROG", "ZPROG_A")]), ok("REPORT zprog_a.\n")]);

    let error = run(&mut transport, "ZPKG", dir.path(), true).unwrap_err();

    assert!(
        matches!(&error, ExportError::Write(message) if message.contains("zprog_a.prog.abap")),
        "{error:?}"
    );
    assert!(!folder.join(FILE).exists());
    assert!(folder.join("zprog_a.prog.abap").is_dir());
    transport.assert_finished();
}
