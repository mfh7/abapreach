//! `export::collect` on a scripted transport: whole package read into memory, its files, hashes,
//! failed and skipped entries, the listing counts and the failures that end the run.

mod common;

use abapreach::backend::{BackendKind, Failure};
use abapreach::cli::Owner;
use abapreach::operation::delete_adt::Opener;
use abapreach::operation::export::{
    CollectError, LanguageOpener, MasterLogon, collect, collect_with,
};
use abapreach::operation::manifest::Entry;
use abapreach::operation::payload::Kind;
use abapreach::operation::read::ReadError;
use abapreach::operation::read_ddic::RunnerRead;
use abapreach::operation::session_renewal::RenewingSession;
use abapreach::policy::Policies;
use abapreach::transport::{Response, TransportError};
use common::{ScriptedTransport, preview};
use std::cell::Cell;
use std::collections::BTreeMap;

type Reply = Result<Response, TransportError>;

const SEARCH_XML: &str = r#"<adtcore:objectReferences xmlns:adtcore="http://www.sap.com/adt/core"><adtcore:objectReference uri="/sap/bc/adt/functions/groups/zfg/fmodules/z_func_x" adtcore:type="FUGR/FF" adtcore:name="Z_FUNC_X"/></adtcore:objectReferences>"#;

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

fn tfdir(rows: &[(&str, &str)]) -> Reply {
    let functions: Vec<Option<&str>> = rows.iter().map(|row| Some(row.0)).collect();
    let programs: Vec<Option<&str>> = rows.iter().map(|row| Some(row.1)).collect();
    ok(preview(&[("FUNCNAME", &functions), ("PNAME", &programs)]))
}

fn package_replies(tail: Vec<Reply>) -> ScriptedTransport {
    let mut replies = vec![dd02l("TDEVC"), tdevc(&[("ZPKG", "")]), dd02l("TADIR")];
    replies.extend(tail);
    ScriptedTransport::replies(replies)
}

fn entry(file: &str, hash: &str) -> Entry {
    Entry {
        file: file.to_owned(),
        hash: hash.to_owned(),
    }
}

fn master_logon<'a>(open: &'a mut LanguageOpener<'a>, language: &'a str) -> MasterLogon<'a> {
    MasterLogon {
        backend: BackendKind::AdtHttp,
        language,
        open,
    }
}

fn unused_language() -> Box<LanguageOpener<'static>> {
    Box::new(|_| Err(TransportError::Protocol("not used".to_owned())))
}

#[test]
fn export_collect_keeps_each_source_as_a_file_with_its_hash() {
    let mut transport = package_replies(vec![
        tadir(&[("CLAS", "ZCL_X"), ("PROG", "ZPROG_A"), ("FUGR", "ZFG")]),
        dd02l("TFDIR"),
        tfdir(&[("Z_FUNC_X", "SAPLZFG")]),
        ok("CLASS zcl_x DEFINITION.\nENDCLASS.\n"),
        Ok(Response::empty(404)),
        ok(""),
        Ok(Response::empty(404)),
        Ok(Response::empty(404)),
        ok(SEARCH_XML),
        ok("FUNCTION z_func_x.\nENDFUNCTION.\n"),
        ok("REPORT zprog_a.\r\nWRITE 'x'.\r\n"),
    ]);
    let mut open: Box<Opener<'_>> =
        Box::new(|| Err(TransportError::Protocol("not used".to_owned())));
    let mut session = RenewingSession::new(&mut transport, &mut *open);
    let mut language = unused_language();
    let mut logon = master_logon(&mut *language, "EN");

    let collected = collect(&mut session, "ZPKG", &mut logon, &Policies::default()).unwrap();
    drop(session);

    assert_eq!(
        collected.objects,
        BTreeMap::from([
            (
                "CLAS ZCL_X".to_owned(),
                entry(
                    "zcl_x.clas.abap",
                    "815f773d56820dfa1ac520e80e6a693f1d8d4e5b1896979982bc12bbcd303eb9",
                ),
            ),
            (
                "CLAS ZCL_X CCIMP".to_owned(),
                entry(
                    "zcl_x.clas.locals_imp.abap",
                    "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
                ),
            ),
            (
                "FUNC Z_FUNC_X".to_owned(),
                entry(
                    "zfg.fugr.z_func_x.abap",
                    "1f0efb4cf4a2cce0f8d49e2ff7f066d3067ab1a43372097ff2510431a7eb5398",
                ),
            ),
            (
                "PROG ZPROG_A".to_owned(),
                entry(
                    "zprog_a.prog.abap",
                    "6223acca8d607c63c5e2d0706163964c1c2b15918db86013fe5f4a6889fb3901",
                ),
            ),
        ])
    );
    assert_eq!(
        collected.files,
        vec![
            (
                "zcl_x.clas.abap".to_owned(),
                b"CLASS zcl_x DEFINITION.\nENDCLASS.\n".to_vec(),
            ),
            ("zcl_x.clas.locals_imp.abap".to_owned(), Vec::new()),
            (
                "zfg.fugr.z_func_x.abap".to_owned(),
                b"FUNCTION z_func_x.\nENDFUNCTION.\n".to_vec(),
            ),
            (
                "zprog_a.prog.abap".to_owned(),
                b"REPORT zprog_a.\nWRITE 'x'.\n".to_vec(),
            ),
        ]
    );
    assert!(collected.failed.is_empty());
    assert!(collected.skipped.is_empty());
    assert!(collected.other.is_empty());
    assert_eq!(collected.groups, 1);
    assert_eq!(transport.calls.len(), 14);
    transport.assert_finished();
}

#[test]
fn export_collect_records_failed_parts_and_names_and_reads_on() {
    let mut transport = package_replies(vec![
        tadir(&[
            ("CLAS", "ZCL_X"),
            ("PROG", "CON"),
            ("PROG", "Z BAD"),
            ("PROG", "ZGOOD"),
        ]),
        ok("CLASS zcl_x DEFINITION.\nENDCLASS.\n"),
        Ok(Response::empty(403)),
        Ok(Response::empty(404)),
        Ok(Response::empty(404)),
        Ok(Response::empty(404)),
        ok("REPORT zgood.\n"),
    ]);
    let mut open: Box<Opener<'_>> =
        Box::new(|| Err(TransportError::Protocol("not used".to_owned())));
    let mut session = RenewingSession::new(&mut transport, &mut *open);
    let mut language = unused_language();
    let mut logon = master_logon(&mut *language, "EN");

    let collected = collect(&mut session, "ZPKG", &mut logon, &Policies::default()).unwrap();
    drop(session);

    assert_eq!(
        collected.failed,
        BTreeMap::from([
            (
                "CLAS ZCL_X CCDEF".to_owned(),
                "read CLAS ZCL_X CCDEF: HTTP 403".to_owned(),
            ),
            (
                "PROG CON".to_owned(),
                "the name con is reserved by Windows and cannot be a file name".to_owned(),
            ),
            (
                "PROG Z BAD".to_owned(),
                "object name must be 40 characters or less of A-Z 0-9 _ with an optional \
                 /NAMESPACE/ prefix: Z BAD"
                    .to_owned(),
            ),
        ])
    );
    assert_eq!(
        collected
            .objects
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["CLAS ZCL_X", "PROG ZGOOD"]
    );
    let files: Vec<&str> = collected
        .files
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    assert_eq!(files, ["zcl_x.clas.abap", "zgood.prog.abap"]);
    let good = collected
        .files
        .iter()
        .find(|(name, _)| name == "zgood.prog.abap")
        .unwrap();
    assert_eq!(good.1, b"REPORT zgood.\n");
    assert!(
        transport
            .calls
            .iter()
            .all(|call| !call.uri.contains("/con/")),
        "CON was requested"
    );
    assert_eq!(transport.calls.len(), 10);
    transport.assert_finished();
}

#[test]
fn export_collect_skips_the_ddic_names_and_counts_other_types() {
    let mut transport = package_replies(vec![
        tadir(&[
            ("DTEL", "ZDTEL"),
            ("TABL", "ZTABL"),
            ("ENQU", "ZENQU1"),
            ("ENQU", "ZENQU2"),
            ("VIEW", "ZVIEW"),
            ("FUGR", "ZFG_EMPTY"),
        ]),
        dd02l("TFDIR"),
        tfdir(&[]),
    ]);
    let mut open: Box<Opener<'_>> =
        Box::new(|| Err(TransportError::Protocol("not used".to_owned())));
    let mut session = RenewingSession::new(&mut transport, &mut *open);
    let mut language = unused_language();
    let mut logon = master_logon(&mut *language, "EN");

    let collected = collect(&mut session, "ZPKG", &mut logon, &Policies::default()).unwrap();
    drop(session);

    assert_eq!(
        collected.skipped,
        BTreeMap::from([
            (
                "DTEL ZDTEL".to_owned(),
                "not read (export without --runner)".to_owned()
            ),
            (
                "TABL ZTABL".to_owned(),
                "not read (export without --runner)".to_owned()
            ),
        ])
    );
    assert_eq!(
        collected.other,
        BTreeMap::from([("ENQU".to_owned(), 2), ("VIEW".to_owned(), 1)])
    );
    assert_eq!(collected.groups, 1);
    assert!(collected.objects.is_empty());
    assert!(collected.files.is_empty());
    assert!(collected.failed.is_empty());
    assert_eq!(transport.calls.len(), 6);
    transport.assert_finished();
}

#[test]
fn export_collect_writes_the_ddic_objects_of_a_runner_source() {
    let mut transport = package_replies(vec![tadir(&[
        ("DTEL", "ZDTEL"),
        ("DOMA", "ZDOMA"),
        ("TABL", "ZTABL"),
        ("TTYP", "ZTTYP"),
    ])]);
    let mut open: Box<Opener<'_>> =
        Box::new(|| Err(TransportError::Protocol("not used".to_owned())));
    let mut session = RenewingSession::new(&mut transport, &mut *open);
    let mut language = unused_language();
    let mut logon = master_logon(&mut *language, "EN");
    let mut calls = Vec::new();
    let mut source = |kind: Kind, name: &str, owner: Option<Owner>| {
        calls.push((kind, name.to_owned(), owner));
        let (lines, hash) = match kind {
            Kind::Doma => (
                vec!["<DOMA>", "  <name>ZDOMA</name>", "</DOMA>"],
                "1111111111111111111111111111111111111111111111111111111111111111",
            ),
            Kind::Dtel => (
                vec!["<DTEL>", "  <name>ZDTEL</name>", "</DTEL>"],
                "2222222222222222222222222222222222222222222222222222222222222222",
            ),
            Kind::Tabl => (
                vec!["<TABL>", "  <name>ZTABL</name>", "</TABL>"],
                "3333333333333333333333333333333333333333333333333333333333333333",
            ),
            Kind::Ttyp => (
                vec!["<TTYP>", "  <name>ZTTYP</name>", "</TTYP>"],
                "4444444444444444444444444444444444444444444444444444444444444444",
            ),
            other => panic!("unexpected kind {}", other.token()),
        };
        RunnerRead::Read {
            lines: lines.into_iter().map(str::to_owned).collect(),
            hash: hash.to_owned(),
        }
    };

    let collected = collect_with(
        &mut session,
        "ZPKG",
        &mut logon,
        &Policies::default(),
        false,
        Some(&mut source),
    )
    .unwrap();
    drop(source);
    drop(session);

    assert_eq!(
        collected.objects,
        BTreeMap::from([
            (
                "DOMA ZDOMA".to_owned(),
                entry(
                    "zdoma.doma.xml",
                    "1111111111111111111111111111111111111111111111111111111111111111",
                ),
            ),
            (
                "DTEL ZDTEL".to_owned(),
                entry(
                    "zdtel.dtel.xml",
                    "2222222222222222222222222222222222222222222222222222222222222222",
                ),
            ),
            (
                "TABL ZTABL".to_owned(),
                entry(
                    "ztabl.tabl.xml",
                    "3333333333333333333333333333333333333333333333333333333333333333",
                ),
            ),
            (
                "TTYP ZTTYP".to_owned(),
                entry(
                    "zttyp.ttyp.xml",
                    "4444444444444444444444444444444444444444444444444444444444444444",
                ),
            ),
        ])
    );
    assert_eq!(
        collected.files,
        vec![
            (
                "zdoma.doma.xml".to_owned(),
                b"<DOMA>\n  <name>ZDOMA</name>\n</DOMA>\n".to_vec(),
            ),
            (
                "zdtel.dtel.xml".to_owned(),
                b"<DTEL>\n  <name>ZDTEL</name>\n</DTEL>\n".to_vec(),
            ),
            (
                "ztabl.tabl.xml".to_owned(),
                b"<TABL>\n  <name>ZTABL</name>\n</TABL>\n".to_vec(),
            ),
            (
                "zttyp.ttyp.xml".to_owned(),
                b"<TTYP>\n  <name>ZTTYP</name>\n</TTYP>\n".to_vec(),
            ),
        ]
    );
    assert!(collected.failed.is_empty());
    assert!(collected.skipped.is_empty());
    assert_eq!(
        calls,
        vec![
            (Kind::Doma, "ZDOMA".to_owned(), None),
            (Kind::Dtel, "ZDTEL".to_owned(), None),
            (Kind::Tabl, "ZTABL".to_owned(), None),
            (Kind::Ttyp, "ZTTYP".to_owned(), None),
        ]
    );
    assert_eq!(transport.calls.len(), 4);
    transport.assert_finished();
}

#[test]
fn export_collect_records_a_failed_runner_read_and_reads_on() {
    let mut transport = package_replies(vec![tadir(&[("DTEL", "ZBAD"), ("DTEL", "ZGOOD")])]);
    let mut open: Box<Opener<'_>> =
        Box::new(|| Err(TransportError::Protocol("not used".to_owned())));
    let mut session = RenewingSession::new(&mut transport, &mut *open);
    let mut language = unused_language();
    let mut logon = master_logon(&mut *language, "EN");
    let mut calls = Vec::new();
    let mut source = |kind: Kind, name: &str, _owner: Option<Owner>| {
        calls.push((kind, name.to_owned()));
        match name {
            "ZBAD" => {
                RunnerRead::Failed("read DTEL ZBAD: NOT_FOUND (no active version)".to_owned())
            }
            "ZGOOD" => RunnerRead::Read {
                lines: vec!["<DTEL>ZGOOD</DTEL>".to_owned()],
                hash: "5555555555555555555555555555555555555555555555555555555555555555".to_owned(),
            },
            other => panic!("unexpected name {other}"),
        }
    };

    let collected = collect_with(
        &mut session,
        "ZPKG",
        &mut logon,
        &Policies::default(),
        false,
        Some(&mut source),
    )
    .unwrap();
    drop(source);
    drop(session);

    assert_eq!(
        collected.failed,
        BTreeMap::from([(
            "DTEL ZBAD".to_owned(),
            "read DTEL ZBAD: NOT_FOUND (no active version)".to_owned(),
        )])
    );
    assert_eq!(
        collected.objects,
        BTreeMap::from([(
            "DTEL ZGOOD".to_owned(),
            entry(
                "zgood.dtel.xml",
                "5555555555555555555555555555555555555555555555555555555555555555",
            ),
        )])
    );
    assert_eq!(
        collected.files,
        vec![(
            "zgood.dtel.xml".to_owned(),
            b"<DTEL>ZGOOD</DTEL>\n".to_vec(),
        )]
    );
    assert!(collected.skipped.is_empty());
    assert_eq!(
        calls,
        vec![
            (Kind::Dtel, "ZBAD".to_owned()),
            (Kind::Dtel, "ZGOOD".to_owned()),
        ]
    );
    assert_eq!(transport.calls.len(), 4);
    transport.assert_finished();
}

#[test]
fn export_collect_ends_when_the_runner_source_ends_the_run() {
    let mut transport = package_replies(vec![tadir(&[("DTEL", "ZFIRST"), ("DTEL", "ZSECOND")])]);
    let mut open: Box<Opener<'_>> =
        Box::new(|| Err(TransportError::Protocol("not used".to_owned())));
    let mut session = RenewingSession::new(&mut transport, &mut *open);
    let mut language = unused_language();
    let mut logon = master_logon(&mut *language, "EN");
    let end = ReadError {
        failure: Failure::Authorization,
        message: "read DTEL ZFIRST: the runner logon was refused".to_owned(),
        stop: false,
    };
    let expected = end.clone();
    let mut calls = Vec::new();
    let mut source = |kind: Kind, name: &str, _owner: Option<Owner>| {
        calls.push((kind, name.to_owned()));
        RunnerRead::End(end.clone())
    };

    let error = collect_with(
        &mut session,
        "ZPKG",
        &mut logon,
        &Policies::default(),
        false,
        Some(&mut source),
    )
    .unwrap_err();
    drop(source);
    drop(session);

    assert_eq!(error, CollectError::Read(expected));
    let CollectError::Read(read) = &error else {
        panic!("expected a read error: {error:?}");
    };
    assert_eq!(read.failure, Failure::Authorization);
    assert_eq!(calls, vec![(Kind::Dtel, "ZFIRST".to_owned())]);
    assert_eq!(transport.calls.len(), 4);
    transport.assert_finished();
}

#[test]
fn export_collect_ends_on_a_fatal_read() {
    let mut transport = package_replies(vec![
        tadir(&[("PROG", "ZFIRST"), ("PROG", "ZSECOND")]),
        Ok(Response::empty(401)),
    ]);
    let mut open: Box<Opener<'_>> =
        Box::new(|| Err(TransportError::Protocol("not used".to_owned())));
    let mut session = RenewingSession::new(&mut transport, &mut *open);
    let mut language = unused_language();
    let mut logon = master_logon(&mut *language, "EN");

    let error = collect(&mut session, "ZPKG", &mut logon, &Policies::default()).unwrap_err();
    drop(session);

    let CollectError::Read(error) = &error else {
        panic!("expected a read error: {error:?}");
    };
    assert_eq!(error.failure, Failure::Authorization);
    assert_eq!(transport.calls.len(), 5);
    assert!(
        transport
            .calls
            .iter()
            .all(|call| !call.uri.contains("zsecond")),
        "the second object was requested"
    );
    transport.assert_finished();
}

#[test]
fn export_collect_stops_when_a_session_renewal_fails() {
    let names: Vec<String> = (1..=14).map(|index| format!("ZP{index:02}")).collect();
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
    let mut language = unused_language();
    let mut logon = master_logon(&mut *language, "EN");

    let error = collect(&mut session, "ZPKG", &mut logon, &Policies::default()).unwrap_err();
    drop(session);

    let CollectError::Read(error) = &error else {
        panic!("expected a read error: {error:?}");
    };
    assert_eq!(error.failure, Failure::Validation);
    assert_eq!(error.message, refusal.to_string());
    assert_eq!(opener_calls.get(), 1);
    assert_eq!(transport.calls.len(), 16);
    transport.assert_finished();
}

fn text_owner_replies() -> ScriptedTransport {
    package_replies(vec![
        tadir(&[("CLAS", "ZSAME"), ("PROG", "ZSAME"), ("FUGR", "ZFG_EMPTY")]),
        dd02l("TFDIR"),
        tfdir(&[]),
        ok("CLASS zsame DEFINITION.\nENDCLASS.\n"),
        Ok(Response::empty(404)),
        Ok(Response::empty(404)),
        Ok(Response::empty(404)),
        Ok(Response::empty(404)),
        ok("REPORT zsame.\n"),
    ])
}

#[test]
fn export_collect_reads_the_text_pool_of_every_owner() {
    let mut transport = text_owner_replies();
    let mut open: Box<Opener<'_>> =
        Box::new(|| Err(TransportError::Protocol("not used".to_owned())));
    let mut session = RenewingSession::new(&mut transport, &mut *open);
    let mut language = unused_language();
    let mut logon = master_logon(&mut *language, "EN");
    let prog_hash = "1".repeat(64);
    let clas_hash = "2".repeat(64);
    let empty_hash = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".to_owned();
    let mut calls = Vec::new();
    let mut source = |kind: Kind, name: &str, owner: Option<Owner>| {
        calls.push((kind, name.to_owned(), owner));
        let (lines, hash) = match owner {
            Some(Owner::Prog) => (vec!["PROG POOL"], prog_hash.clone()),
            Some(Owner::Clas) => (vec!["CLASS POOL"], clas_hash.clone()),
            Some(Owner::Fugr) => (Vec::new(), empty_hash.clone()),
            None => panic!("unexpected read {kind:?} {name}"),
        };
        RunnerRead::Read {
            lines: lines.into_iter().map(str::to_owned).collect(),
            hash,
        }
    };

    let collected = collect_with(
        &mut session,
        "ZPKG",
        &mut logon,
        &Policies::default(),
        true,
        Some(&mut source),
    )
    .unwrap();
    drop(source);
    drop(session);

    assert_eq!(
        calls,
        vec![
            (Kind::Text, "ZSAME".to_owned(), Some(Owner::Prog)),
            (Kind::Text, "ZSAME".to_owned(), Some(Owner::Clas)),
            (Kind::Text, "ZFG_EMPTY".to_owned(), Some(Owner::Fugr)),
        ]
    );
    assert_eq!(
        collected
            .objects
            .iter()
            .filter(|(key, _)| key.starts_with("TEXT "))
            .map(|(key, entry)| (key.as_str(), entry.clone()))
            .collect::<Vec<_>>(),
        vec![
            (
                "TEXT ZFG_EMPTY FUGR",
                Entry {
                    file: "zfg_empty.fugr.text.xml".to_owned(),
                    hash: empty_hash,
                },
            ),
            (
                "TEXT ZSAME CLAS",
                Entry {
                    file: "zsame.clas.text.xml".to_owned(),
                    hash: clas_hash,
                },
            ),
            (
                "TEXT ZSAME PROG",
                Entry {
                    file: "zsame.prog.text.xml".to_owned(),
                    hash: prog_hash,
                },
            ),
        ]
    );
    assert_eq!(
        collected
            .files
            .iter()
            .filter(|(file, _)| file.ends_with(".text.xml"))
            .cloned()
            .collect::<Vec<_>>(),
        vec![
            ("zsame.prog.text.xml".to_owned(), b"PROG POOL\n".to_vec(),),
            ("zsame.clas.text.xml".to_owned(), b"CLASS POOL\n".to_vec(),),
            ("zfg_empty.fugr.text.xml".to_owned(), Vec::new()),
        ]
    );
    assert!(collected.failed.is_empty());
    assert!(collected.skipped.is_empty());
    assert_eq!(transport.calls.len(), 12);
    transport.assert_finished();
}

#[test]
fn export_collect_lists_text_pools_as_skipped_without_a_runner_source() {
    let mut transport = text_owner_replies();
    let mut open: Box<Opener<'_>> =
        Box::new(|| Err(TransportError::Protocol("not used".to_owned())));
    let mut session = RenewingSession::new(&mut transport, &mut *open);
    let mut language = unused_language();
    let mut logon = master_logon(&mut *language, "EN");

    let collected = collect_with(
        &mut session,
        "ZPKG",
        &mut logon,
        &Policies::default(),
        true,
        None,
    )
    .unwrap();
    drop(session);

    assert_eq!(
        collected.skipped,
        BTreeMap::from([
            (
                "TEXT ZFG_EMPTY FUGR".to_owned(),
                "not read (export without --runner)".to_owned()
            ),
            (
                "TEXT ZSAME CLAS".to_owned(),
                "not read (export without --runner)".to_owned()
            ),
            (
                "TEXT ZSAME PROG".to_owned(),
                "not read (export without --runner)".to_owned()
            ),
        ])
    );
    assert!(
        collected
            .objects
            .keys()
            .all(|key| !key.starts_with("TEXT "))
    );
    assert!(
        collected
            .files
            .iter()
            .all(|(file, _)| !file.ends_with(".text.xml"))
    );
    assert_eq!(transport.calls.len(), 12);
    transport.assert_finished();
}

#[test]
fn export_collect_without_text_reads_no_pool() {
    let mut transport = text_owner_replies();
    let mut open: Box<Opener<'_>> =
        Box::new(|| Err(TransportError::Protocol("not used".to_owned())));
    let mut session = RenewingSession::new(&mut transport, &mut *open);
    let mut language = unused_language();
    let mut logon = master_logon(&mut *language, "EN");
    let mut calls = Vec::new();
    let mut source = |kind: Kind, name: &str, owner: Option<Owner>| {
        calls.push((kind, name.to_owned(), owner));
        RunnerRead::Failed("unexpected runner read".to_owned())
    };

    let collected = collect_with(
        &mut session,
        "ZPKG",
        &mut logon,
        &Policies::default(),
        false,
        Some(&mut source),
    )
    .unwrap();
    drop(source);
    drop(session);

    assert!(calls.is_empty(), "{calls:?}");
    assert!(
        collected
            .objects
            .keys()
            .all(|key| !key.starts_with("TEXT "))
    );
    assert!(collected.skipped.is_empty());
    assert!(
        collected
            .files
            .iter()
            .all(|(file, _)| !file.ends_with(".text.xml"))
    );
    assert_eq!(transport.calls.len(), 12);
    transport.assert_finished();
}
