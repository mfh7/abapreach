//! `drift <DIR> [--pull]`: the CLI command, the checks before any connection, the report and its
//! exit code, `--pull` writing bytes only when asked, failed listing and read, and the message
//! class master language session. The fakes are as in `tests/gate_cli_test.rs`.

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

fn go(command: &str, rest: &[&str], config: &str, directory: &Path, fake: &mut Fake) -> Exit {
    let path = directory.join("connections.json");

    fs::write(&path, config).unwrap();
    let env = BTreeMap::from([
        ("ABAP_CONNECTIONS".to_owned(), path.display().to_string()),
        ("DEV_100_USER".to_owned(), "user".to_owned()),
        ("DEV_100_PASS".to_owned(), "secret-pw".to_owned()),
    ]);
    let mut args: Vec<String> = ["abapreach", command]
        .iter()
        .map(|arg| (*arg).to_owned())
        .collect();
    args.extend(rest.iter().map(|arg| (*arg).to_owned()));
    args.extend(["--conn".to_owned(), "dev_100".to_owned()]);

    run(args, env, fake)
}

/// Runs `export --package ZPKG` over `replies` into `out` and returns the package folder.
fn export_into(out: &Path, directory: &Path, replies: Vec<Reply>) -> std::path::PathBuf {
    let out_arg = out.to_str().unwrap();
    let mut fake = Fake::adt_scripts(vec![replies]);
    let exit = go(
        "export",
        &["--package", "ZPKG", out_arg, "--no-text"],
        CONFIG_WRITE_OFF,
        directory,
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stderr, "");

    out.join("zpkg")
}

#[test]
fn drift_command_prints_only_the_summary_for_an_unchanged_export() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out");
    fs::create_dir(&out).unwrap();
    let replies = || package_replies(vec![tadir(&[("PROG", "ZPROG_A")]), ok("REPORT zprog_a.\n")]);
    let folder = export_into(&out, directory.path(), replies());
    let folder_arg = folder.to_str().unwrap();
    let mut fake = Fake::adt_scripts(vec![replies()]);

    let exit = go(
        "drift",
        &[folder_arg],
        CONFIG_WRITE_OFF,
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stderr, "");
    assert_eq!(exit.stdout, "DRIFT: 1 OK");
    assert_eq!(fake.adt_opened, 1);
    assert_eq!(fake.rfc_opened, 0);
}

#[test]
fn drift_command_writes_files_only_with_pull() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out");
    fs::create_dir(&out).unwrap();
    let folder = export_into(
        &out,
        directory.path(),
        package_replies(vec![tadir(&[("PROG", "ZPROG_A")]), ok("REPORT zprog_a.\n")]),
    );
    let folder_arg = folder.to_str().unwrap();
    let prog = folder.join("zprog_a.prog.abap");
    let changed = package_replies(vec![
        tadir(&[("PROG", "ZPROG_A")]),
        ok("REPORT zprog_a.\nWRITE 'changed'.\n"),
    ]);

    let mut fake = Fake::adt_scripts(vec![changed.clone()]);
    let exit = go(
        "drift",
        &[folder_arg],
        CONFIG_WRITE_OFF,
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(exit.stderr, "");
    assert_eq!(exit.stdout.lines().next(), Some("SAP PROG ZPROG_A"));
    assert_eq!(exit.stdout.lines().last(), Some("DRIFT: 0 OK, 1 SAP"));
    assert_eq!(fs::read(&prog).unwrap(), b"REPORT zprog_a.\n");

    let mut fake = Fake::adt_scripts(vec![changed]);
    let exit = go(
        "drift",
        &[folder_arg, "--pull"],
        CONFIG_WRITE_OFF,
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stderr, "");
    assert_eq!(exit.stdout.lines().next(), Some("PULLED PROG ZPROG_A"));
    assert_eq!(exit.stdout.lines().last(), Some("DRIFT: 0 OK, 1 PULLED"));
    assert_eq!(
        fs::read(&prog).unwrap(),
        b"REPORT zprog_a.\nWRITE 'changed'.\n"
    );
    let saved = manifest::parse(&fs::read(folder.join(FILE)).unwrap()).unwrap();
    assert_eq!(saved.objects["PROG ZPROG_A"].file, "zprog_a.prog.abap");
}

#[test]
fn drift_command_stops_before_any_connection() {
    // No manifest in the folder: `drift::load` fails before any open.
    let directory = tempfile::tempdir().unwrap();
    let folder = directory.path().join("empty");
    fs::create_dir(&folder).unwrap();
    let folder_arg = folder.to_str().unwrap();
    let mut fake = Fake::default();
    let exit = go(
        "drift",
        &[folder_arg],
        CONFIG_ADT,
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 2, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert!(exit.stderr.starts_with("STOP: "), "{}", exit.stderr);
    assert!(
        exit.stderr.contains(FILE),
        "the STOP names the manifest path: {}",
        exit.stderr
    );
    assert_eq!(fake.calls.get(), 0, "a Factories call was made");

    // A manifest of another connection stops before any open too.
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out");
    fs::create_dir(&out).unwrap();
    let folder = export_into(
        &out,
        directory.path(),
        package_replies(vec![tadir(&[("PROG", "ZPROG_A")]), ok("REPORT zprog_a.\n")]),
    );
    let mut manifest = manifest::parse(&fs::read(folder.join(FILE)).unwrap()).unwrap();
    manifest.conn = "OTHER_200".to_owned();
    manifest::save(&folder, &manifest).unwrap();
    let folder_arg = folder.to_str().unwrap();
    let mut fake = Fake::default();
    let exit = go(
        "drift",
        &[folder_arg],
        CONFIG_ADT,
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 2, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        "STOP: manifest is from connection OTHER_200, not DEV_100"
    );
    assert_eq!(fake.calls.get(), 0, "a Factories call was made");
}

#[test]
fn drift_command_reports_a_failed_listing_and_read() {
    // An unknown package: the listing stops with exit 2 and no DRIFT line.
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out");
    fs::create_dir(&out).unwrap();
    let folder = export_into(
        &out,
        directory.path(),
        package_replies(vec![tadir(&[("PROG", "ZPROG_A")]), ok("REPORT zprog_a.\n")]),
    );
    let folder_arg = folder.to_str().unwrap();
    let mut fake = Fake::adt_scripts(vec![vec![dd02l("TDEVC"), tdevc(&[])]]);
    let exit = go(
        "drift",
        &[folder_arg],
        CONFIG_ADT,
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 2, "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert_eq!(exit.stderr, "STOP: package ZPKG does not exist");

    // A PROG source read answers 401: one ERROR row, exit 1, no file changed.
    let mut fake = Fake::adt_scripts(vec![package_replies(vec![
        tadir(&[("PROG", "ZPROG_A")]),
        Ok(Response::empty(401)),
    ])]);
    let exit = go(
        "drift",
        &[folder_arg],
        CONFIG_ADT,
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert!(exit.stderr.starts_with("ERROR: "), "{}", exit.stderr);
    assert!(exit.stderr.contains("401"), "{}", exit.stderr);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        fs::read(folder.join("zprog_a.prog.abap")).unwrap(),
        b"REPORT zprog_a.\n"
    );
}

#[test]
fn drift_command_reads_a_message_class_in_its_master_language() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out");
    fs::create_dir(&out).unwrap();
    let first = msag_xml("ZMSG", "EN", "DE", &[("001", "First")]);
    let second = msag_xml("ZMSG", "DE", "DE", &[("001", "Erste")]);
    let out_arg = out.to_str().unwrap();
    let mut export_fake = Fake::adt_scripts(vec![
        package_replies(vec![tadir(&[("MSAG", "ZMSG")]), ok(&first)]),
        vec![ok(&second)],
    ]);
    let exported = go(
        "export",
        &["--package", "ZPKG", out_arg],
        CONFIG_WRITE_OFF,
        directory.path(),
        &mut export_fake,
    );
    assert_eq!(exported.code, 0, "{}", exported.stderr);
    let folder = out.join("zpkg");
    let folder_arg = folder.to_str().unwrap();
    let mut fake = Fake::adt_scripts(vec![
        package_replies(vec![tadir(&[("MSAG", "ZMSG")]), ok(&first)]),
        vec![ok(&second)],
    ]);

    let exit = go(
        "drift",
        &[folder_arg],
        CONFIG_ADT,
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stderr, "");
    assert_eq!(exit.stdout, "DRIFT: 1 OK");
    assert_eq!(fake.adt_opened, 2);
    assert_eq!(
        fake.adt_languages,
        [None, Some("DE".to_owned())],
        "the second open must log on in the master language"
    );
}

#[test]
fn drift_command_with_backend_rfc_opens_rfc_only() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out");
    fs::create_dir(&out).unwrap();
    let replies = || package_replies(vec![tadir(&[("PROG", "ZPROG_A")]), ok("REPORT zprog_a.\n")]);
    let folder = export_into(&out, directory.path(), replies());
    let folder_arg = folder.to_str().unwrap();
    let mut fake = Fake {
        rfc: VecDeque::from([Ok(replies())]),
        ..Fake::default()
    };

    let exit = go(
        "drift",
        &[folder_arg, "--backend", "rfc"],
        CONFIG_WRITE_OFF,
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stderr, "");
    assert_eq!(exit.stdout, "DRIFT: 1 OK");
    assert_eq!(fake.adt_opened, 0);
    assert_eq!(fake.rfc_opened, 1);
}

#[test]
fn drift_command_falls_back_to_rfc_when_adt_cannot_connect() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out");
    fs::create_dir(&out).unwrap();
    let xml = msag_xml("ZMSG", "EN", "EN", &[("001", "One")]);
    let replies = || package_replies(vec![tadir(&[("MSAG", "ZMSG")]), ok(&xml)]);
    let out_arg = out.to_str().unwrap();
    let mut export_fake = Fake::adt_scripts(vec![replies(), vec![ok(&xml)]]);
    let exported = go(
        "export",
        &["--package", "ZPKG", out_arg],
        CONFIG_WRITE_OFF,
        directory.path(),
        &mut export_fake,
    );
    assert_eq!(exported.code, 0, "{}", exported.stderr);
    let folder = out.join("zpkg");
    let folder_arg = folder.to_str().unwrap();
    let mut fake = Fake {
        adt: VecDeque::from([Err(TransportError::PreSendConnectivity(
            "no route".to_owned(),
        ))]),
        rfc: VecDeque::from([Ok(replies())]),
        ..Fake::default()
    };

    let exit = go(
        "drift",
        &[folder_arg],
        CONFIG_WRITE_OFF,
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stdout, "DRIFT: 1 OK");
    assert_eq!(fake.adt_opened, 1);
    assert_eq!(
        fake.rfc_opened, 1,
        "the master language equals the logon language, so no language session opens"
    );
}

#[test]
fn drift_command_reports_the_warnings_of_a_renewed_session() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out");
    fs::create_dir(&out).unwrap();
    let names: Vec<String> = (0..14).map(|index| format!("ZPROG_{index:02}")).collect();
    let rows: Vec<(&str, &str)> = names.iter().map(|name| ("PROG", name.as_str())).collect();
    let replies = || {
        let mut replies = package_replies(vec![tadir(&rows)]);
        for index in 0..names.len() {
            replies.push(ok(format!("REPORT zprog_{index:02}.\n")));
        }
        replies
    };
    let out_arg = out.to_str().unwrap();
    let mut first = replies();
    let second = first.split_off(16);
    let mut export_fake = Fake::adt_scripts(vec![first.clone(), second.clone()]);
    let exported = go(
        "export",
        &["--package", "ZPKG", out_arg, "--no-text"],
        CONFIG_WRITE_OFF,
        directory.path(),
        &mut export_fake,
    );
    assert_eq!(exported.code, 0, "{}", exported.stderr);
    let folder = out.join("zpkg");
    let folder_arg = folder.to_str().unwrap();

    let mut first = replies();
    let second = first.split_off(16);
    let mut fake = Fake::adt_scripts(vec![first, second]);
    fake.adt_close_fails.push_back(true);

    let exit = go(
        "drift",
        &[folder_arg],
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
        assert!(
            folder
                .join(format!("{}.prog.abap", name.to_ascii_lowercase()))
                .exists()
        );
    }
}
