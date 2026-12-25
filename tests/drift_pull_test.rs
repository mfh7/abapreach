//! `drift::pull`: the live source and hash of each `SAP` row written to its file and the
//! manifest, the report it feeds and the failures of a file write or a manifest save.

mod common;

use abapreach::backend::BackendKind;
use abapreach::operation::delete_adt::Opener;
use abapreach::operation::drift::{Compared, Row, Status, classify, compare, load, pull, report};
use abapreach::operation::export::{
    CollectError, Collected, ExportError, Exported, LanguageOpener, MasterLogon, export_package,
};
use abapreach::operation::manifest::{self, Entry, FILE, Manifest};
use abapreach::operation::session_renewal::RenewingSession;
use abapreach::policy::Policies;
use abapreach::transport::{Response, TransportError};
use common::{ScriptedTransport, preview};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

type Reply = Result<Response, TransportError>;
type Files = BTreeMap<String, Result<Option<String>, String>>;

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

fn class_replies(ccdef: &str) -> ScriptedTransport {
    package_replies(vec![
        tadir(&[("CLAS", "ZCL_X")]),
        ok("CLASS zcl_x DEFINITION.\nENDCLASS.\n"),
        ok(ccdef),
        Ok(Response::empty(404)),
        Ok(Response::empty(404)),
        Ok(Response::empty(404)),
    ])
}

fn object(file: &str, hash: &str) -> Entry {
    Entry {
        file: file.to_owned(),
        hash: hash.to_owned(),
    }
}

fn manifest(objects: BTreeMap<String, Entry>) -> Manifest {
    Manifest {
        format: 1,
        conn: "DEV_100".to_owned(),
        package: "ZPKG".to_owned(),
        exported_at: "2026-01-01T00:00:00Z".to_owned(),
        runner: false,
        text: false,
        objects,
        failed: BTreeMap::new(),
        skipped: BTreeMap::new(),
    }
}

fn collected(objects: BTreeMap<String, Entry>, files: &[(&str, &[u8])]) -> Collected {
    Collected {
        files: files
            .iter()
            .map(|(name, bytes)| ((*name).to_owned(), bytes.to_vec()))
            .collect(),
        objects,
        failed: BTreeMap::new(),
        skipped: BTreeMap::new(),
        other: BTreeMap::new(),
        groups: 0,
        warnings: Vec::new(),
    }
}

fn file_hashes(entries: &[(&str, Option<&str>)]) -> Files {
    entries
        .iter()
        .map(|(key, hash)| ((*key).to_owned(), Ok(hash.map(|hash| hash.to_owned()))))
        .collect()
}

fn statuses(rows: &[Row]) -> BTreeMap<String, Status> {
    rows.iter()
        .map(|row| (row.key.clone(), row.status))
        .collect()
}

fn manifest_keys(content: &[u8]) -> Vec<String> {
    let value: serde_json::Value = serde_json::from_slice(content).unwrap();
    let mut keys: Vec<String> = value
        .as_object()
        .unwrap()
        .keys()
        .map(String::to_owned)
        .collect();
    keys.sort();
    keys
}

#[test]
fn drift_pull_writes_only_sap_entries_and_their_hashes() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("zpkg");
    fs::create_dir(&folder).unwrap();
    let old_manifest = manifest(BTreeMap::from([
        (
            "PROG ZBOTH".to_owned(),
            object("zboth.prog.abap", "both-manifest"),
        ),
        (
            "PROG ZLOCAL".to_owned(),
            object("zlocal.prog.abap", "local-hash"),
        ),
        ("PROG ZSAP".to_owned(), object("zsap.prog.abap", "sap-old")),
    ]));
    fs::write(folder.join("zboth.prog.abap"), b"both bytes\n").unwrap();
    fs::write(folder.join("zlocal.prog.abap"), b"local bytes\n").unwrap();
    fs::write(folder.join("zsap.prog.abap"), b"old sap bytes\n").unwrap();
    let initial = serde_json::to_vec_pretty(&old_manifest).unwrap();
    fs::write(folder.join(FILE), [initial.as_slice(), b"\n"].concat()).unwrap();

    let live = collected(
        BTreeMap::from([
            (
                "PROG ZBOTH".to_owned(),
                object("zboth.prog.abap", "both-live"),
            ),
            (
                "PROG ZLOCAL".to_owned(),
                object("zlocal.prog.abap", "local-hash"),
            ),
            ("PROG ZSAP".to_owned(), object("zsap.prog.abap", "sap-new")),
        ]),
        &[
            ("zboth.prog.abap", b"both bytes\n"),
            ("zlocal.prog.abap", b"local bytes\n"),
            ("zsap.prog.abap", b"new sap bytes\n"),
        ],
    );
    let files = file_hashes(&[
        ("PROG ZBOTH", Some("both-live")),
        ("PROG ZLOCAL", Some("local-file")),
        ("PROG ZSAP", Some("sap-old")),
    ]);
    let rows = classify(&old_manifest, &live, &files);
    let mut compared = Compared {
        manifest: old_manifest.clone(),
        live,
        rows,
    };
    assert_eq!(
        statuses(&compared.rows),
        BTreeMap::from([
            ("PROG ZBOTH".to_owned(), Status::Both),
            ("PROG ZLOCAL".to_owned(), Status::Local),
            ("PROG ZSAP".to_owned(), Status::Sap),
        ])
    );

    pull(&folder, &mut compared);

    assert_eq!(
        statuses(&compared.rows),
        BTreeMap::from([
            ("PROG ZBOTH".to_owned(), Status::Both),
            ("PROG ZLOCAL".to_owned(), Status::Local),
            ("PROG ZSAP".to_owned(), Status::Pulled),
        ])
    );
    assert_eq!(
        fs::read(folder.join("zsap.prog.abap")).unwrap(),
        b"new sap bytes\n"
    );
    assert_eq!(
        fs::read(folder.join("zlocal.prog.abap")).unwrap(),
        b"local bytes\n"
    );
    assert_eq!(
        fs::read(folder.join("zboth.prog.abap")).unwrap(),
        b"both bytes\n"
    );
    assert_eq!(compared.manifest.objects["PROG ZSAP"].hash, "sap-new");
    assert_eq!(compared.manifest.objects["PROG ZLOCAL"].hash, "local-hash");
    assert_eq!(
        compared.manifest.objects["PROG ZBOTH"].hash,
        "both-manifest"
    );
    assert_eq!(compared.manifest.exported_at, old_manifest.exported_at);

    let content = fs::read(folder.join(FILE)).unwrap();
    assert_eq!(manifest::parse(&content).unwrap(), compared.manifest);
    assert_eq!(
        manifest_keys(&content),
        [
            "conn",
            "exported_at",
            "failed",
            "format",
            "objects",
            "package",
            "runner",
            "skipped",
            "text"
        ]
    );
    let result = report(
        &compared.manifest,
        &compared.rows,
        &compared.live.other,
        compared.live.groups,
    );
    assert!(!result.passed);
    assert!(result.lines.contains(&"PULLED PROG ZSAP".to_owned()));
}

#[test]
fn drift_pull_passes_and_the_next_compare_is_ok() {
    let dir = tempfile::tempdir().unwrap();
    let old_include = "CLASS zcl_x DEFINITION DEFERRED.\n";
    let new_include = "CLASS zcl_x DEFINITION DEFERRED.\n* changed\n";
    let mut export_transport = class_replies(old_include);
    let exported = run_export(&mut export_transport, dir.path(), false).unwrap();
    let folder = exported.folder.clone();

    let old_manifest = load(&folder).unwrap();
    let mut compare_transport = class_replies(new_include);
    let mut compared = run_compare(&mut compare_transport, &folder, old_manifest).unwrap();
    assert_eq!(
        statuses(&compared.rows),
        BTreeMap::from([
            ("CLAS ZCL_X".to_owned(), Status::Ok),
            ("CLAS ZCL_X CCDEF".to_owned(), Status::Sap),
        ])
    );

    pull(&folder, &mut compared);

    let pulled = report(
        &compared.manifest,
        &compared.rows,
        &compared.live.other,
        compared.live.groups,
    );
    assert_eq!(
        pulled.lines,
        ["PULLED CLAS ZCL_X CCDEF", "DRIFT: 1 OK, 1 PULLED",]
    );
    assert!(pulled.passed);
    assert_eq!(
        fs::read(folder.join("zcl_x.clas.locals_def.abap")).unwrap(),
        new_include.as_bytes()
    );

    let mut next_transport = class_replies(new_include);
    let next = run_compare(&mut next_transport, &folder, load(&folder).unwrap()).unwrap();
    assert_eq!(
        statuses(&next.rows),
        BTreeMap::from([
            ("CLAS ZCL_X".to_owned(), Status::Ok),
            ("CLAS ZCL_X CCDEF".to_owned(), Status::Ok),
        ])
    );
    let next_report = report(
        &next.manifest,
        &next.rows,
        &next.live.other,
        next.live.groups,
    );
    assert_eq!(next_report.lines, ["DRIFT: 2 OK"]);
    assert!(next_report.passed);
}

#[test]
fn drift_pull_reports_a_write_failure_and_goes_on() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("zpkg");
    fs::create_dir(&folder).unwrap();
    fs::create_dir(folder.join("za.prog.abap")).unwrap();
    fs::write(folder.join("zb.prog.abap"), b"old b\n").unwrap();
    let old_manifest = manifest(BTreeMap::from([
        ("PROG ZA".to_owned(), object("za.prog.abap", "a-old")),
        ("PROG ZB".to_owned(), object("zb.prog.abap", "b-old")),
    ]));
    let live = collected(
        BTreeMap::from([
            ("PROG ZA".to_owned(), object("za.prog.abap", "a-live")),
            ("PROG ZB".to_owned(), object("zb.prog.abap", "b-live")),
        ]),
        &[("za.prog.abap", b"new a\n"), ("zb.prog.abap", b"new b\n")],
    );
    let files = file_hashes(&[("PROG ZA", Some("a-old")), ("PROG ZB", Some("b-old"))]);
    let mut compared = Compared {
        manifest: old_manifest.clone(),
        rows: classify(&old_manifest, &live, &files),
        live,
    };

    pull(&folder, &mut compared);

    assert_eq!(
        statuses(&compared.rows),
        BTreeMap::from([
            ("PROG ZA".to_owned(), Status::Error),
            ("PROG ZB".to_owned(), Status::Pulled),
        ])
    );
    let detail = compared.rows[0].detail.as_deref().unwrap();
    assert!(detail.contains("cannot write za.prog.abap"), "{detail}");
    assert_eq!(compared.manifest.objects["PROG ZA"].hash, "a-old");
    assert_eq!(compared.manifest.objects["PROG ZB"].hash, "b-live");
    assert_eq!(fs::read(folder.join("zb.prog.abap")).unwrap(), b"new b\n");
    let content = fs::read(folder.join(FILE)).unwrap();
    let saved = abapreach::operation::manifest::parse(&content).unwrap();
    assert_eq!(saved.objects["PROG ZA"].hash, "a-old");
    assert_eq!(saved.objects["PROG ZB"].hash, "b-live");
}

#[test]
fn drift_pull_reverts_the_hash_on_a_manifest_save_failure() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("zpkg");
    fs::create_dir(&folder).unwrap();
    fs::create_dir(folder.join(FILE)).unwrap();
    fs::write(folder.join("zx.prog.abap"), b"old x\n").unwrap();
    let old_manifest = manifest(BTreeMap::from([(
        "PROG ZX".to_owned(),
        object("zx.prog.abap", "x-old"),
    )]));
    let live = collected(
        BTreeMap::from([("PROG ZX".to_owned(), object("zx.prog.abap", "x-live"))]),
        &[("zx.prog.abap", b"new x\n")],
    );
    let files = file_hashes(&[("PROG ZX", Some("x-old"))]);
    let mut compared = Compared {
        manifest: old_manifest.clone(),
        rows: classify(&old_manifest, &live, &files),
        live,
    };

    pull(&folder, &mut compared);

    assert_eq!(
        statuses(&compared.rows),
        BTreeMap::from([("PROG ZX".to_owned(), Status::Error)])
    );
    let detail = compared.rows[0].detail.as_deref().unwrap();
    assert!(detail.contains(FILE), "{detail}");
    assert_eq!(fs::read(folder.join("zx.prog.abap")).unwrap(), b"new x\n");
    assert_eq!(compared.manifest.objects["PROG ZX"].hash, "x-old");
}
