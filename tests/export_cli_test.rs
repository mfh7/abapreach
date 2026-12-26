//! `export --package <PACKAGE> <DIR>`: the CLI command, the folder check before any connection, the
//! report and the exit code, the errors, the message class master language session and the RFC
//! fallback.

mod common;

use abapreach::config::Connection;
use abapreach::operation::deploy::CancelFlag;
use abapreach::operation::manifest::{self, FILE};
use abapreach::transport::{Response, TransportError};
use abapreach::{Exit, Factories, RfcLibraryInfo, run};
use common::{CloseFails, ScriptedTransport, preview};
use std::cell::Cell;
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::path::Path;

type Reply = Result<Response, TransportError>;

const CONFIG_WRITE_OFF: &str = r#"{"policies":{"write":"off"},"servers":[{"systemId":"DEV","host":"example.com","port":443,"clients":["100"],"rfc":{"ashost":"example.com","sysnr":"00"}}]}"#;
const CONFIG_ADT: &str =
    r#"{"servers":[{"systemId":"DEV","host":"example.com","port":443,"clients":["100"]}]}"#;

struct Fake {
    adt: VecDeque<Result<Vec<Reply>, TransportError>>,
    rfc: VecDeque<Result<Vec<Reply>, TransportError>>,
    adt_opened: usize,
    rfc_opened: usize,
    calls: Cell<usize>,
    adt_languages: Vec<Option<String>>,
    adt_close_fails: VecDeque<bool>,
}

impl Default for Fake {
    fn default() -> Self {
        Self {
            adt: VecDeque::new(),
            rfc: VecDeque::new(),
            adt_opened: 0,
            rfc_opened: 0,
            calls: Cell::new(0),
            adt_languages: Vec::new(),
            adt_close_fails: VecDeque::new(),
        }
    }
}

impl Fake {
    fn adt_scripts(scripts: Vec<Vec<Reply>>) -> Self {
        Self {
            adt: scripts.into_iter().map(Ok).collect(),
            ..Self::default()
        }
    }
}

impl Factories for Fake {
    fn adt(&mut self, connection: &Connection) -> abapreach::Opened {
        self.calls.set(self.calls.get() + 1);
        self.adt_opened += 1;
        self.adt_languages.push(connection.http_language.clone());

        match self.adt.pop_front() {
            Some(Ok(replies)) => {
                let transport = ScriptedTransport::replies(replies);
                if self.adt_close_fails.pop_front() == Some(true) {
                    Ok(Box::new(CloseFails {
                        inner: transport,
                        error: TransportError::PreSendConnectivity("logoff refused".to_owned()),
                    }))
                } else {
                    Ok(Box::new(transport))
                }
            }
            Some(Err(error)) => Err(error),
            None => panic!("unexpected ADT open"),
        }
    }

    fn rfc(&mut self, _: &Connection) -> abapreach::Opened {
        self.calls.set(self.calls.get() + 1);
        self.rfc_opened += 1;

        match self.rfc.pop_front() {
            Some(Ok(replies)) => Ok(Box::new(ScriptedTransport::replies(replies))),
            Some(Err(error)) => Err(error),
            None => panic!("unexpected RFC open"),
        }
    }

    fn rfc_library(&mut self, _: &Connection) -> Result<RfcLibraryInfo, String> {
        panic!("unexpected RFC library probe")
    }

    fn rfc_ping(&mut self, _: &Connection) -> Result<(), TransportError> {
        panic!("unexpected RFC ping")
    }

    fn cancel(&self) -> CancelFlag {
        self.calls.set(self.calls.get() + 1);

        CancelFlag::default()
    }
}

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

fn package_replies(tail: Vec<Reply>) -> Vec<Reply> {
    let mut replies = vec![dd02l("TDEVC"), tdevc(&[("ZPKG", "")]), dd02l("TADIR")];
    replies.extend(tail);
    replies
}

fn msag_xml(name: &str, language: &str, master: &str, rows: &[(&str, &str)]) -> String {
    let messages: String = rows
        .iter()
        .map(|(number, text)| {
            format!(
                r#"<mc:messages mc:msgno="{number}" mc:msgtext="{text}" mc:selfexplainatory="false"/>"#
            )
        })
        .collect();

    format!(
        r#"<mc:messageClass xmlns:mc="http://www.sap.com/adt/MessageClass" xmlns:adtcore="http://www.sap.com/adt/core" adtcore:name="{name}" adtcore:description="Text" adtcore:language="{language}" adtcore:masterLanguage="{master}">{messages}</mc:messageClass>"#
    )
}

fn go(rest: &[&str], config: &str, directory: &Path, fake: &mut Fake) -> Exit {
    let path = directory.join("connections.json");

    fs::write(&path, config).unwrap();
    let env = BTreeMap::from([
        ("ABAP_CONNECTIONS".to_owned(), path.display().to_string()),
        ("DEV_100_USER".to_owned(), "user".to_owned()),
        ("DEV_100_PASS".to_owned(), "secret-pw".to_owned()),
    ]);
    let mut args: Vec<String> = ["abapreach", "export"]
        .iter()
        .map(|arg| (*arg).to_owned())
        .collect();
    args.extend(rest.iter().map(|arg| (*arg).to_owned()));
    args.extend(["--conn".to_owned(), "dev_100".to_owned()]);

    run(args, env, fake)
}

const MSAG_WARNING: &str = "W: the files hold the master language only; translations, long texts and self-explanatory flags are not in them; read MSAG counts them";

#[test]
fn export_command_writes_the_export_and_prints_the_lines() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out");
    fs::create_dir(&out).unwrap();
    let out_arg = out.to_str().unwrap();
    let mut fake = Fake::adt_scripts(vec![package_replies(vec![
        tadir(&[("PROG", "ZPROG_A"), ("DTEL", "ZDTEL")]),
        ok("REPORT zprog_a.\n"),
    ])]);

    let exit = go(
        &["--package", "ZPKG", out_arg],
        CONFIG_WRITE_OFF,
        directory.path(),
        &mut fake,
    );

    let folder = out.join("zpkg");
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(
        exit.stdout,
        format!(
            "SKIPPED DTEL 1: not read yet\nSKIPPED TEXT 1: not read yet\nSUMMARY: 1 files, 0 failed, 2 skipped, folder {}",
            folder.display()
        )
    );
    assert_eq!(exit.stderr, "");
    assert_eq!(fake.rfc_opened, 0);
    assert_eq!(
        fs::read(folder.join("zprog_a.prog.abap")).unwrap(),
        b"REPORT zprog_a.\n"
    );
    let manifest = manifest::parse(&fs::read(folder.join(FILE)).unwrap()).unwrap();
    assert_eq!(manifest.conn, "DEV_100");
    assert!(
        manifest.exported_at.ends_with('Z'),
        "{}",
        manifest.exported_at
    );
}

#[test]
fn export_command_with_no_text_leaves_text_pools_out() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out");
    fs::create_dir(&out).unwrap();
    let out_arg = out.to_str().unwrap();
    let mut fake = Fake::adt_scripts(vec![package_replies(vec![
        tadir(&[("PROG", "ZPROG_A"), ("DTEL", "ZDTEL")]),
        ok("REPORT zprog_a.\n"),
    ])]);

    let exit = go(
        &["--package", "ZPKG", out_arg, "--no-text"],
        CONFIG_WRITE_OFF,
        directory.path(),
        &mut fake,
    );

    let folder = out.join("zpkg");
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(
        exit.stdout,
        format!(
            "SKIPPED DTEL 1: not read yet\nSUMMARY: 1 files, 0 failed, 1 skipped, folder {}",
            folder.display()
        )
    );
    assert_eq!(exit.stderr, "");
    let manifest = manifest::parse(&fs::read(folder.join(FILE)).unwrap()).unwrap();
    assert!(!manifest.text);
    assert!(
        manifest.skipped.keys().all(|key| !key.starts_with("TEXT ")),
        "{:?}",
        manifest.skipped
    );
}

#[test]
fn export_command_exits_1_when_an_object_failed() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out");
    fs::create_dir(&out).unwrap();
    let out_arg = out.to_str().unwrap();
    let mut fake = Fake::adt_scripts(vec![package_replies(vec![
        tadir(&[("CLAS", "ZCL_X")]),
        ok("CLASS zcl_x DEFINITION.\nENDCLASS.\n"),
        Ok(Response::empty(403)),
        Ok(Response::empty(404)),
        Ok(Response::empty(404)),
        Ok(Response::empty(404)),
    ])]);

    let exit = go(
        &["--package", "ZPKG", out_arg],
        CONFIG_ADT,
        directory.path(),
        &mut fake,
    );

    let folder = out.join("zpkg");
    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(exit.stderr, "");
    let failed: Vec<&str> = exit
        .stdout
        .lines()
        .filter(|line| line.starts_with("FAILED "))
        .collect();
    assert_eq!(failed.len(), 1, "{}", exit.stdout);
    assert_eq!(
        failed[0],
        "FAILED CLAS ZCL_X CCDEF: read CLAS ZCL_X CCDEF: HTTP 403"
    );
    assert_eq!(
        fs::read(folder.join("zcl_x.clas.abap")).unwrap(),
        b"CLASS zcl_x DEFINITION.\nENDCLASS.\n"
    );
}

#[test]
fn export_command_reports_a_failed_listing_read_and_write() {
    // A listing preview read answers 500.
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out");
    fs::create_dir(&out).unwrap();
    let out_arg = out.to_str().unwrap();
    let mut fake = Fake::adt_scripts(vec![package_replies(vec![Ok(Response::empty(500))])]);
    let exit = go(
        &["--package", "ZPKG", out_arg],
        CONFIG_ADT,
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert!(exit.stderr.starts_with("ERROR: "), "{}", exit.stderr);
    assert!(exit.stderr.contains("HTTP 500"), "{}", exit.stderr);
    assert!(!exit.stdout.contains("SUMMARY:"), "{}", exit.stdout);

    // A PROG source read answers 401.
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out");
    fs::create_dir(&out).unwrap();
    let out_arg = out.to_str().unwrap();
    let mut fake = Fake::adt_scripts(vec![package_replies(vec![
        tadir(&[("PROG", "ZPROG_A")]),
        Ok(Response::empty(401)),
    ])]);
    let exit = go(
        &["--package", "ZPKG", out_arg],
        CONFIG_ADT,
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert!(exit.stderr.starts_with("ERROR: "), "{}", exit.stderr);
    assert!(exit.stderr.contains("401"), "{}", exit.stderr);
    assert!(!exit.stdout.contains("SUMMARY:"), "{}", exit.stdout);
    assert_eq!(fake.rfc_opened, 0);

    // The write of a file lands on a directory with --force.
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out");
    fs::create_dir_all(out.join("zpkg").join("zprog_a.prog.abap")).unwrap();
    let out_arg = out.to_str().unwrap();
    let mut fake = Fake::adt_scripts(vec![package_replies(vec![
        tadir(&[("PROG", "ZPROG_A")]),
        ok("REPORT zprog_a.\n"),
    ])]);
    let exit = go(
        &["--package", "ZPKG", out_arg, "--force"],
        CONFIG_ADT,
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert!(exit.stderr.starts_with("ERROR: "), "{}", exit.stderr);
    assert!(exit.stderr.contains("zprog_a.prog.abap"), "{}", exit.stderr);
    assert!(!exit.stdout.contains("SUMMARY:"), "{}", exit.stdout);
    assert!(!out.join("zpkg").join(FILE).exists());
}

#[test]
fn export_command_stops_for_a_folder_name_or_package_refusal() {
    // An existing package folder without --force.
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out");
    fs::create_dir_all(out.join("zpkg")).unwrap();
    let out_arg = out.to_str().unwrap();
    let mut fake = Fake::default();
    let exit = go(
        &["--package", "ZPKG", out_arg],
        CONFIG_ADT,
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 2, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert!(exit.stderr.starts_with("STOP: "), "{}", exit.stderr);
    assert!(exit.stderr.contains("already exists"), "{}", exit.stderr);
    assert_eq!(fake.calls.get(), 0, "a Factories call was made");

    // An invalid package name.
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out");
    fs::create_dir(&out).unwrap();
    let out_arg = out.to_str().unwrap();
    let mut fake = Fake::default();
    let exit = go(
        &["--package", "Z PKG", out_arg],
        CONFIG_ADT,
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 2, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert!(exit.stderr.starts_with("STOP: "), "{}", exit.stderr);
    assert!(exit.stderr.contains("is not valid"), "{}", exit.stderr);
    assert_eq!(fake.calls.get(), 0, "a Factories call was made");

    // An unknown package.
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out");
    fs::create_dir(&out).unwrap();
    let out_arg = out.to_str().unwrap();
    let mut fake = Fake::adt_scripts(vec![vec![dd02l("TDEVC"), tdevc(&[])]]);
    let exit = go(
        &["--package", "ZPKG", out_arg],
        CONFIG_ADT,
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 2, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert_eq!(exit.stderr, "STOP: package ZPKG does not exist");
    assert!(!out.join("zpkg").exists());
}

#[test]
fn export_command_reads_a_message_class_in_its_master_language() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out");
    fs::create_dir(&out).unwrap();
    let out_arg = out.to_str().unwrap();
    let first = msag_xml("ZMSG", "EN", "DE", &[("001", "First")]);
    let second = msag_xml("ZMSG", "DE", "DE", &[("001", "Erste")]);
    let mut fake = Fake::adt_scripts(vec![
        package_replies(vec![tadir(&[("MSAG", "ZMSG")]), ok(&first)]),
        vec![ok(&second)],
    ]);

    let exit = go(
        &["--package", "ZPKG", out_arg],
        CONFIG_ADT,
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(fake.adt_opened, 2);
    assert_eq!(
        fake.adt_languages,
        [None, Some("DE".to_owned())],
        "the second open must log on in the master language"
    );
    assert_eq!(exit.stderr, MSAG_WARNING);
    assert!(
        exit.stdout
            .starts_with("SUMMARY: 1 files, 0 failed, 0 skipped, folder "),
        "{}",
        exit.stdout
    );
    assert!(out.join("zpkg").join("zmsg.msag.xml").exists());
}

#[test]
fn export_command_with_backend_rfc_opens_rfc_only() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out");
    fs::create_dir(&out).unwrap();
    let out_arg = out.to_str().unwrap();
    let mut fake = Fake {
        rfc: VecDeque::from([Ok(package_replies(vec![
            tadir(&[("PROG", "ZPROG_A")]),
            ok("REPORT zprog_a.\n"),
        ]))]),
        ..Fake::default()
    };

    let exit = go(
        &["--package", "ZPKG", out_arg, "--backend", "rfc"],
        CONFIG_WRITE_OFF,
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stderr, "");
    assert_eq!(fake.adt_opened, 0);
    assert_eq!(fake.rfc_opened, 1);
    assert_eq!(
        fs::read(out.join("zpkg").join("zprog_a.prog.abap")).unwrap(),
        b"REPORT zprog_a.\n"
    );
}

#[test]
fn export_command_falls_back_to_rfc_when_adt_cannot_connect() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out");
    fs::create_dir(&out).unwrap();
    let out_arg = out.to_str().unwrap();
    let xml = msag_xml("ZMSG", "EN", "EN", &[("001", "One")]);
    let mut fake = Fake {
        adt: VecDeque::from([Err(TransportError::PreSendConnectivity(
            "no route".to_owned(),
        ))]),
        rfc: VecDeque::from([Ok(package_replies(vec![
            tadir(&[("MSAG", "ZMSG")]),
            ok(&xml),
        ]))]),
        ..Fake::default()
    };

    let exit = go(
        &["--package", "ZPKG", out_arg],
        CONFIG_WRITE_OFF,
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(fake.adt_opened, 1);
    assert_eq!(
        fake.rfc_opened, 1,
        "the master language equals the logon language, so no language session opens"
    );
    assert!(out.join("zpkg").join("zmsg.msag.xml").exists());
}

#[test]
fn export_command_reports_the_warnings_of_a_renewed_session() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out");
    fs::create_dir(&out).unwrap();
    let out_arg = out.to_str().unwrap();
    let names: Vec<String> = (0..14).map(|index| format!("ZPROG_{index:02}")).collect();
    let rows: Vec<(&str, &str)> = names.iter().map(|name| ("PROG", name.as_str())).collect();
    let mut replies = package_replies(vec![tadir(&rows)]);
    for index in 0..names.len() {
        replies.push(ok(format!("REPORT zprog_{index:02}.\n")));
    }
    let second = replies.split_off(16);
    let mut fake = Fake::adt_scripts(vec![replies, second]);
    fake.adt_close_fails.push_back(true);

    let exit = go(
        &["--package", "ZPKG", out_arg],
        CONFIG_ADT,
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(fake.adt_opened, 2);
    assert!(
        exit.stderr.contains("W: session close failed:"),
        "{}",
        exit.stderr
    );
    for name in &names {
        let file = format!("{}.prog.abap", name.to_ascii_lowercase());
        assert!(out.join("zpkg").join(&file).exists(), "{file}");
    }
}
