//! `drift::compare_with_runner` on a scripted export session and the runner fake. No SAP.

mod common;

use abapreach::backend::{BackendKind, Failure};
use abapreach::config::Connection;
use abapreach::hash::{local_source_lines, source_hash};
use abapreach::operation::delete_adt::Opener;
use abapreach::operation::deploy::CancelFlag;
use abapreach::operation::drift::{Compared, RunnerCompare, Status, compare_with_runner};
use abapreach::operation::export::{CollectError, LanguageOpener, MasterLogon};
use abapreach::operation::manifest::{Entry, Manifest};
use abapreach::operation::session_renewal::RenewingSession;
use abapreach::policy::Policies;
use abapreach::transport::{Response, TransportError};
use common::runner_fake::{Shared, World, http_session, new_sap};
use common::{ScriptedTransport, preview};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

type Reply = Result<Response, TransportError>;

const DTEL_XML: &str = include_str!("fixtures/m6/read_dtel.xml");
const DTEL_HASH: &str = "20039b6579a46ebe9fa56621124d686a39cc568aa00aa1545705cfb6faa2c9b3";
const TEXT_XML: &str = include_str!("fixtures/m6/text_pool.xml");
const TEXT_HASH: &str = "b9b0c87dc25bbeb1a333ef02b8a96808814cad07f361f214300b2a4a5278d9c8";

const PRESENT: World = World {
    definition: true,
    directory: true,
    inactive: false,
    broken: false,
};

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

fn manifest_of(objects: BTreeMap<String, Entry>) -> Manifest {
    Manifest {
        format: 1,
        conn: "DEV_100".to_owned(),
        package: "ZPKG".to_owned(),
        exported_at: "2026-01-01T00:00:00Z".to_owned(),
        runner: true,
        text: true,
        objects,
        failed: BTreeMap::new(),
        skipped: BTreeMap::new(),
    }
}

fn entry(file: &str, hash: &str) -> Entry {
    Entry {
        file: file.to_owned(),
        hash: hash.to_owned(),
    }
}

fn creates(sap: &Shared) -> usize {
    sap.borrow()
        .log
        .iter()
        .filter(|(_, line)| line == "POST /sap/bc/adt/oo/classes")
        .count()
}

fn fake_sap(replies: impl Fn(&str, usize) -> String + 'static) -> Shared {
    let sap = new_sap(
        true,
        &Rc::new(Cell::new(Duration::ZERO)),
        Box::new(|_| PRESENT),
    );
    let count = Cell::new(0usize);
    sap.borrow_mut().reply_with = Some(Box::new(move |source| {
        let index = count.get();
        count.set(index + 1);
        replies(&nonce_of(source), index)
    }));
    sap
}

fn hex(text: &str) -> String {
    text.bytes().map(|byte| format!("{byte:02X}")).collect()
}

fn run_output(nonce: &str, body: &[String], status: &str) -> String {
    let mut lines = vec!["BEGIN:READ".to_owned()];
    lines.extend(body.iter().cloned());
    lines.push(format!("STATUS:{status}"));
    let count = lines.len();
    lines.push(format!("END:{count}"));
    lines
        .iter()
        .map(|rest| format!("ABAPREACH:{nonce}:{rest}\n\n"))
        .collect()
}

fn fixture_output(nonce: &str, xml: &str, hash: &str) -> String {
    let mut body: Vec<String> = xml
        .trim_end_matches('\n')
        .split('\n')
        .map(|row| format!("LINE:{}", hex(row)))
        .collect();
    body.push(format!("FACT:HASH:{}", hex(hash)));
    run_output(nonce, &body, "OK")
}

fn nonce_of(source: &str) -> String {
    const PREFIX: &str = "    lv_b64 = lv_b64 && '";
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let encoded: String = source
        .lines()
        .filter_map(|line| line.strip_prefix(PREFIX)?.strip_suffix("'."))
        .collect();
    let (mut bytes, mut buffer, mut bits) = (Vec::new(), 0u32, 0);
    for ch in encoded.bytes().filter(|b| *b != b'=') {
        buffer = (buffer << 6) | CHARS.iter().position(|k| *k == ch).unwrap() as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    String::from_utf8(bytes)
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("NONCE=").map(str::to_owned))
        .expect("nonce")
}

fn run_compare(
    transport: &mut ScriptedTransport,
    folder: &Path,
    manifest: Manifest,
    open: &mut Opener<'_>,
) -> RunnerCompare {
    let connection = Connection::test_insecure();
    let cancel = CancelFlag::new();
    let mut renew: Box<Opener<'_>> =
        Box::new(|| Err(TransportError::Protocol("not used".to_owned())));
    let mut session = RenewingSession::new(transport, &mut *renew);
    let mut language: Box<LanguageOpener<'_>> =
        Box::new(|_| Err(TransportError::Protocol("not used".to_owned())));
    let mut logon = MasterLogon {
        backend: BackendKind::AdtHttp,
        language: "EN",
        open: &mut *language,
    };
    let result = compare_with_runner(
        &mut session,
        folder,
        manifest,
        &mut logon,
        &Policies::default(),
        &connection,
        BackendKind::AdtHttp,
        open,
        &cancel,
        |_| {},
    );
    drop(session);

    result
}

fn status(compared: &Compared, key: &str) -> Status {
    compared
        .rows
        .iter()
        .find(|row| row.key == key)
        .unwrap()
        .status
}

#[test]
fn drift_runner_compares_ddic_objects_and_text_pools_with_one_class() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("zpkg");
    fs::create_dir(&folder).unwrap();
    let old_text = "OLD POOL\n";
    fs::write(folder.join("zdtel.dtel.xml"), DTEL_XML).unwrap();
    fs::write(folder.join("zprog_a.prog.abap"), "REPORT zprog_a.\n").unwrap();
    fs::write(folder.join("zprog_a.prog.text.xml"), old_text).unwrap();
    let old_hash = source_hash(&local_source_lines(old_text));
    let prog_hash = source_hash(&local_source_lines("REPORT zprog_a.\n"));
    let manifest = manifest_of(BTreeMap::from([
        ("DTEL ZDTEL".to_owned(), entry("zdtel.dtel.xml", DTEL_HASH)),
        (
            "PROG ZPROG_A".to_owned(),
            entry("zprog_a.prog.abap", &prog_hash),
        ),
        (
            "TEXT ZPROG_A PROG".to_owned(),
            entry("zprog_a.prog.text.xml", &old_hash),
        ),
    ]));
    let sap = fake_sap(|nonce, index| match index {
        0 => fixture_output(nonce, DTEL_XML, DTEL_HASH),
        _ => fixture_output(nonce, TEXT_XML, TEXT_HASH),
    });
    let handle = sap.clone();
    let mut open: Box<Opener<'_>> = Box::new(move || http_session(&handle));
    let mut transport = package_replies(vec![
        tadir(&[("DTEL", "ZDTEL"), ("PROG", "ZPROG_A")]),
        ok("REPORT zprog_a.\n"),
    ]);

    let result = run_compare(&mut transport, &folder, manifest, &mut *open);
    let compared = result.compared.unwrap();

    assert!(result.notes.is_empty());
    assert!(!result.class_left);
    assert_eq!(compared.rows.len(), 3);
    assert_eq!(status(&compared, "DTEL ZDTEL"), Status::Ok);
    assert_eq!(status(&compared, "PROG ZPROG_A"), Status::Ok);
    assert_eq!(status(&compared, "TEXT ZPROG_A PROG"), Status::Sap);
    assert_eq!(
        compared.live.objects.get("TEXT ZPROG_A PROG"),
        Some(&entry("zprog_a.prog.text.xml", TEXT_HASH))
    );
    assert!(compared.live.files.contains(&(
        "zprog_a.prog.text.xml".to_owned(),
        TEXT_XML.as_bytes().to_vec()
    )));
    assert_eq!(creates(&sap), 1);
    assert_eq!(sap.borrow().posts, 2);
    assert!(sap.borrow().classes.is_empty());
    transport.assert_finished();
}

#[test]
fn drift_runner_reads_only_listed_manifest_entries() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("zpkg");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("zgone.prog.text.xml"), "OLD\n").unwrap();
    let manifest = manifest_of(BTreeMap::from([(
        "TEXT ZGONE PROG".to_owned(),
        entry("zgone.prog.text.xml", "old-hash"),
    )]));
    let mut open: Box<Opener<'_>> = Box::new(|| panic!("the runner opener must not be called"));
    let mut transport = package_replies(vec![tadir(&[("TABL", "ZTNEW")])]);

    let result = run_compare(&mut transport, &folder, manifest, &mut *open);
    let compared = result.compared.unwrap();

    assert!(result.notes.is_empty());
    assert!(!result.class_left);
    assert_eq!(compared.rows.len(), 2);
    assert_eq!(status(&compared, "TABL ZTNEW"), Status::NewSap);
    assert_eq!(status(&compared, "TEXT ZGONE PROG"), Status::MissingSap);
    transport.assert_finished();
}

#[test]
fn drift_runner_reports_a_failed_read_and_ends_on_no_session() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("zpkg");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("zmiss.dtel.xml"), "OLD\n").unwrap();
    fs::write(folder.join("znext.dtel.xml"), DTEL_XML).unwrap();
    let manifest = manifest_of(BTreeMap::from([
        ("DTEL ZMISS".to_owned(), entry("zmiss.dtel.xml", "old")),
        ("DTEL ZNEXT".to_owned(), entry("znext.dtel.xml", DTEL_HASH)),
    ]));
    let sap = fake_sap(|nonce, index| match index {
        0 => run_output(
            nonce,
            &[format!(
                "MSG:E:{}",
                hex("DTEL ZMISS active version not found")
            )],
            "NOT_FOUND",
        ),
        _ => fixture_output(nonce, DTEL_XML, DTEL_HASH),
    });
    let handle = sap.clone();
    let mut open: Box<Opener<'_>> = Box::new(move || http_session(&handle));
    let mut transport = package_replies(vec![tadir(&[("DTEL", "ZMISS"), ("DTEL", "ZNEXT")])]);

    let result = run_compare(&mut transport, &folder, manifest, &mut *open);
    let compared = result.compared.unwrap();

    assert_eq!(status(&compared, "DTEL ZMISS"), Status::Error);
    assert_eq!(status(&compared, "DTEL ZNEXT"), Status::Ok);
    let error = compared
        .rows
        .iter()
        .find(|row| row.key == "DTEL ZMISS")
        .unwrap();
    assert!(error.detail.as_deref().unwrap().contains("NOT_FOUND"));
    assert_eq!(creates(&sap), 1);
    assert_eq!(sap.borrow().posts, 2);
    assert!(sap.borrow().classes.is_empty());
    transport.assert_finished();

    let mut transport = package_replies(vec![tadir(&[("DTEL", "ZDTEL")])]);
    let mut refused: Box<Opener<'_>> =
        Box::new(|| Err(TransportError::Authorization("HTTP 401".to_owned())));
    let result = run_compare(
        &mut transport,
        &folder,
        manifest_of(BTreeMap::from([(
            "DTEL ZDTEL".to_owned(),
            entry("zdtel.dtel.xml", DTEL_HASH),
        )])),
        &mut *refused,
    );

    assert!(matches!(
        &result.compared,
        Err(CollectError::Read(read)) if read.failure == Failure::Authorization
    ));
    assert!(!result.class_left);
    assert!(result.notes.is_empty());
    transport.assert_finished();
}
