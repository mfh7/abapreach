//! `drift::load` and `drift::compare` on scripted replies and real export folders: the manifest
//! read, the live read of the package, the hashes of the files on disk and the failures that give
//! no rows.

mod common;

use abapreach::backend::{BackendKind, Failure};
use abapreach::operation::delete_adt::Opener;
use abapreach::operation::drift::{Compared, Row, Status, compare, load};
use abapreach::operation::export::{
    CollectError, ExportError, Exported, LanguageOpener, MasterLogon, export_package,
};
use abapreach::operation::manifest::{Entry, FILE, Manifest};
use abapreach::operation::session_renewal::RenewingSession;
use abapreach::policy::Policies;
use abapreach::transport::{Response, TransportError};
use common::{ScriptedTransport, preview};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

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

fn unused_language() -> Box<LanguageOpener<'static>> {
    Box::new(|_| Err(TransportError::Protocol("not used".to_owned())))
}

fn run_export(
    transport: &mut ScriptedTransport,
    dir: &Path,
    force: bool,
) -> Result<Exported, ExportError> {
    let mut open: Box<Opener<'_>> =
        Box::new(|| Err(TransportError::Protocol("not used".to_owned())));
    let mut session = RenewingSession::new(transport, &mut *open);
    let mut language = unused_language();
    let mut logon = MasterLogon {
        backend: BackendKind::AdtHttp,
        language: "EN",
        open: &mut *language,
    };

    export_package(
        &mut session,
        "ZPKG",
        dir,
        force,
        "DEV_100",
        "2026-01-01T00:00:00Z",
        &mut logon,
        &Policies::default(),
    )
}

fn run_compare(
    transport: &mut ScriptedTransport,
    folder: &Path,
    manifest: Manifest,
) -> Result<Compared, CollectError> {
    let mut open: Box<Opener<'_>> =
        Box::new(|| Err(TransportError::Protocol("not used".to_owned())));
    let mut session = RenewingSession::new(transport, &mut *open);
    let mut language = unused_language();
    let mut logon = MasterLogon {
        backend: BackendKind::AdtHttp,
        language: "EN",
        open: &mut *language,
    };

    compare(
        &mut session,
        folder,
        manifest,
        &mut logon,
        &Policies::default(),
    )
}

/// Every file name and its bytes below `folder`, for the check that a compare wrote nothing.
fn snapshot(folder: &Path) -> BTreeMap<String, Vec<u8>> {
    fs::read_dir(folder)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let name = entry.file_name().to_string_lossy().into_owned();
            (name, fs::read(entry.path()).unwrap())
        })
        .collect()
}

fn statuses(rows: &[Row]) -> BTreeMap<String, Status> {
    rows.iter()
        .map(|row| (row.key.clone(), row.status))
        .collect()
}

#[test]
fn drift_load_refuses_a_missing_or_invalid_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("zpkg");
    fs::create_dir(&folder).unwrap();

    let error = load(&folder).unwrap_err();
    assert!(
        error.contains(&folder.join(FILE).display().to_string()),
        "{error}"
    );

    fs::write(folder.join(FILE), b"{broken").unwrap();
    let error = load(&folder).unwrap_err();
    assert!(error.contains("invalid manifest JSON"), "{error}");

    let manifest = Manifest {
        format: 1,
        conn: "DEV_100".to_owned(),
        package: "ZPKG".to_owned(),
        exported_at: "2026-01-01T00:00:00Z".to_owned(),
        runner: false,
        text: false,
        objects: BTreeMap::from([(
            "PROG ZX".to_owned(),
            Entry {
                file: "../x".to_owned(),
                hash: "0".repeat(64),
            },
        )]),
        failed: BTreeMap::new(),
        skipped: BTreeMap::new(),
    };
    fs::write(folder.join(FILE), serde_json::to_vec(&manifest).unwrap()).unwrap();
    let error = load(&folder).unwrap_err();
    assert!(error.contains("../x"), "{error}");
}

#[test]
fn drift_compare_gives_ok_for_an_unchanged_export() {
    let dir = tempfile::tempdir().unwrap();
    let export_replies = || {
        package_replies(vec![
            tadir(&[("CLAS", "ZCL_X"), ("PROG", "ZPROG_A")]),
            ok("CLASS zcl_x DEFINITION.\nENDCLASS.\n"),
            ok(""),
            Ok(Response::empty(404)),
            Ok(Response::empty(404)),
            Ok(Response::empty(404)),
            ok("REPORT zprog_a.\n"),
        ])
    };
    let mut export_transport = export_replies();
    let exported = run_export(&mut export_transport, dir.path(), false).unwrap();
    let folder = exported.folder.clone();

    let prog = folder.join("zprog_a.prog.abap");
    let lf = fs::read_to_string(&prog).unwrap();
    fs::write(&prog, lf.replace('\n', "\r\n")).unwrap();

    let manifest = load(&folder).unwrap();
    let mut transport = export_replies();
    let compared = run_compare(&mut transport, &folder, manifest).unwrap();

    assert_eq!(
        statuses(&compared.rows),
        BTreeMap::from([
            ("CLAS ZCL_X".to_owned(), Status::Ok),
            ("CLAS ZCL_X CCDEF".to_owned(), Status::Ok),
            ("PROG ZPROG_A".to_owned(), Status::Ok),
        ])
    );
    transport.assert_finished();
}

#[test]
fn drift_compare_sees_changes_on_both_sides() {
    let dir = tempfile::tempdir().unwrap();
    let export_replies = || {
        package_replies(vec![
            tadir(&[("PROG", "ZGONE"), ("PROG", "ZLOCAL"), ("PROG", "ZSAP")]),
            ok("REPORT zgone.\n"),
            ok("REPORT zlocal.\n"),
            ok("REPORT zsap.\n"),
        ])
    };
    let mut export_transport = export_replies();
    let exported = run_export(&mut export_transport, dir.path(), false).unwrap();
    let folder = exported.folder.clone();

    fs::write(
        folder.join("zlocal.prog.abap"),
        b"REPORT zlocal.\nWRITE 'x'.\n",
    )
    .unwrap();
    fs::remove_file(folder.join("zgone.prog.abap")).unwrap();
    let before = snapshot(&folder);
    let manifest = load(&folder).unwrap();

    let mut transport = package_replies(vec![
        tadir(&[("PROG", "ZGONE"), ("PROG", "ZLOCAL"), ("PROG", "ZSAP")]),
        ok("REPORT zgone.\n"),
        ok("REPORT zlocal.\n"),
        ok("REPORT zsap.\nWRITE 'changed'.\n"),
    ]);
    let compared = run_compare(&mut transport, &folder, manifest).unwrap();

    assert_eq!(
        statuses(&compared.rows),
        BTreeMap::from([
            ("PROG ZGONE".to_owned(), Status::MissingLocal),
            ("PROG ZLOCAL".to_owned(), Status::Local),
            ("PROG ZSAP".to_owned(), Status::Sap),
        ])
    );
    assert_eq!(snapshot(&folder), before);
    transport.assert_finished();
}

#[test]
fn drift_compare_gives_no_rows_when_a_read_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("zpkg");
    fs::create_dir(&folder).unwrap();
    let manifest = Manifest {
        format: 1,
        conn: "DEV_100".to_owned(),
        package: "ZPKG".to_owned(),
        exported_at: "2026-01-01T00:00:00Z".to_owned(),
        runner: false,
        text: false,
        objects: BTreeMap::from([(
            "PROG ZFIRST".to_owned(),
            Entry {
                file: "zfirst.prog.abap".to_owned(),
                hash: "0".repeat(64),
            },
        )]),
        failed: BTreeMap::new(),
        skipped: BTreeMap::new(),
    };
    fs::write(folder.join("zfirst.prog.abap"), b"REPORT zfirst.\n").unwrap();
    let mut transport = package_replies(vec![
        tadir(&[("PROG", "ZFIRST"), ("PROG", "ZSECOND")]),
        Ok(Response::empty(401)),
    ]);

    let error = run_compare(&mut transport, &folder, manifest).unwrap_err();

    assert!(
        matches!(
            &error,
            CollectError::Read(read) if read.failure == Failure::Authorization
        ),
        "{error:?}"
    );
    assert!(
        transport
            .calls
            .iter()
            .all(|call| !call.uri.contains("zsecond")),
        "the second object was requested"
    );
    transport.assert_finished();
}
