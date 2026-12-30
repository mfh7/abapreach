//! `export --package <PACKAGE> <DIR>` and `drift --runner`: the CLI command, the folder check
//! before any connection, the report and the exit code, the errors, the message class master
//! language session and the RFC fallback.

mod common;

use abapreach::config::Connection;
use abapreach::hash::{local_source_lines, source_hash};
use abapreach::operation::deploy::{CancelFlag, InterruptAction};
use abapreach::operation::manifest::{self, FILE};
use abapreach::operation::runner::STATELESS;
use abapreach::operation::runner_template::payload_literal;
use abapreach::transport::{Request, Response, SadtTransport, TransportError};
use abapreach::{Exit, Factories, RfcLibraryInfo, run};
use common::runner_fake::{Shared, World, http_session, new_sap, rfc_session};
use common::{CloseFails, ScriptedTransport, preview};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

type Reply = Result<Response, TransportError>;

const CONFIG_WRITE_OFF: &str = r#"{"policies":{"write":"off"},"servers":[{"systemId":"DEV","host":"example.com","port":443,"clients":["100"],"rfc":{"ashost":"example.com","sysnr":"00"}}]}"#;
const CONFIG_WRITE_OFF_NO_RFC: &str = r#"{"policies":{"write":"off"},"servers":[{"systemId":"DEV","host":"example.com","port":443,"clients":["100"]}]}"#;
const CONFIG_ADT: &str =
    r#"{"servers":[{"systemId":"DEV","host":"example.com","port":443,"clients":["100"]}]}"#;
const CONFIG_ADT_RFC: &str = r#"{"servers":[{"systemId":"DEV","host":"example.com","port":443,"clients":["100"],"rfc":{"ashost":"example.com","sysnr":"00"}}]}"#;

const DTEL_XML: &str = include_str!("fixtures/m6/read_dtel.xml");
const DTEL_HASH: &str = "20039b6579a46ebe9fa56621124d686a39cc568aa00aa1545705cfb6faa2c9b3";
const PRESENT: World = World {
    definition: true,
    directory: true,
    inactive: false,
    broken: false,
};

fn base64_decode(text: &str) -> String {
    let mut out = Vec::new();

    for chunk in text.trim_end_matches('=').as_bytes().chunks(4) {
        let bits = chunk.iter().enumerate().fold(0u32, |bits, (index, byte)| {
            let value = match byte {
                b'A'..=b'Z' => byte - b'A',
                b'a'..=b'z' => byte - b'a' + 26,
                b'0'..=b'9' => byte - b'0' + 52,
                b'+' => 62,
                _ => 63,
            };

            bits | u32::from(value) << (18 - 6 * index)
        });

        out.extend((0..chunk.len() - 1).map(|index| (bits >> (16 - 8 * index)) as u8));
    }

    String::from_utf8(out).unwrap()
}

/// The classrun output of a successful DTEL read, for the nonce in the generated class source.
fn dtel_output(source: &str) -> String {
    let encoded: String = source.lines().filter_map(payload_literal).collect();
    let payload = base64_decode(&encoded);
    let nonce = payload
        .lines()
        .find_map(|line| line.strip_prefix("NONCE="))
        .unwrap_or_default();
    let hex = |text: &str| -> String { text.bytes().map(|b| format!("{b:02X}")).collect() };
    let mut rows: Vec<String> = DTEL_XML.lines().map(str::to_owned).collect();

    rows[2].push_str("  ");
    rows.push(String::new());
    rows.push(String::new());
    let mut out = vec!["BEGIN:READ".to_owned()];
    out.extend(rows.iter().map(|row| format!("LINE:{}", hex(row))));
    out.push(format!("FACT:HASH:{}", hex(DTEL_HASH)));
    out.push("STATUS:OK".to_owned());
    out.push(format!("END:{}", out.len()));

    out.iter()
        .map(|rest| format!("ABAPREACH:{nonce}:{rest}\n\n"))
        .collect()
}

#[derive(Clone, Default)]
struct RunnerCtl {
    /// The next runner session open: 0 session, 1 signal then session, 2 fail, 3 fail with signal.
    next_open: Rc<Cell<u8>>,
    fail_after_post: Rc<Cell<bool>>,
    stateless_after_post: bool,
    signal_on_delete: bool,
}

struct Responder {
    inner: Box<dyn SadtTransport>,
    sap: Shared,
    ctl: RunnerCtl,
    cancel: CancelFlag,
}

impl SadtTransport for Responder {
    fn request(&mut self, request: Request) -> Result<Response, TransportError> {
        let post = request.method == "POST" && request.uri.starts_with("/sap/bc/adt/oo/classrun/");

        if request.method == "DELETE" && self.ctl.signal_on_delete && !self.cancel.is_set() {
            self.cancel.on_interrupt();
        }
        let result = self.inner.request(request);
        if post {
            if self.ctl.stateless_after_post {
                self.sap.borrow_mut().stateful = false;
            }
            if self.ctl.fail_after_post.replace(false) {
                self.ctl.next_open.set(2);
            }
        }
        result
    }

    fn close(&mut self) -> Result<(), TransportError> {
        self.inner.close()
    }

    fn stateful_supported(&self) -> Option<bool> {
        self.inner.stateful_supported()
    }
}

fn runner_sap(stateful: bool) -> Shared {
    let sap = new_sap(
        stateful,
        &Rc::new(Cell::new(Duration::ZERO)),
        Box::new(|_| PRESENT),
    );
    sap.borrow_mut().reply_with = Some(Box::new(dtel_output));
    sap
}

fn runner_creates(sap: &Shared) -> usize {
    sap.borrow()
        .log
        .iter()
        .filter(|(_, line)| line == "POST /sap/bc/adt/oo/classes")
        .count()
}

fn temp_out() -> (tempfile::TempDir, std::path::PathBuf) {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out");
    fs::create_dir(&out).unwrap();
    (directory, out)
}

fn dtels(names: &[&str]) -> Vec<Vec<Reply>> {
    let rows: Vec<(&str, &str)> = names.iter().map(|name| ("DTEL", *name)).collect();
    vec![package_replies(vec![tadir(&rows)])]
}

fn runner_fake(adt: Vec<Vec<Reply>>, rfc: Vec<Vec<Reply>>, sap: &Shared) -> Fake {
    Fake {
        adt: adt.into_iter().map(Ok).collect(),
        rfc: rfc.into_iter().map(Ok).collect(),
        runner_sap: Some(sap.clone()),
        ..Fake::default()
    }
}

fn export_runner(
    flags: &[&str],
    directory: &Path,
    out: &Path,
    config: &str,
    fake: &mut Fake,
) -> Exit {
    let out = out.to_str().unwrap();
    let mut rest = vec!["--package", "ZPKG", out];
    rest.extend(flags);
    go("export", &rest, config, directory, fake)
}

/// Exports `ZPKG` with the runner for `names` DTELs into `out/zpkg` and answers that folder.
fn export_runner_folder(
    names: &[&str],
    directory: &Path,
    out: &Path,
    config: &str,
) -> std::path::PathBuf {
    let sap = runner_sap(true);
    let mut fake = runner_fake(dtels(names), Vec::new(), &sap);
    let exit = export_runner(
        &["--runner", "--no-text"],
        directory,
        out,
        config,
        &mut fake,
    );
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    out.join("zpkg")
}

/// Makes the exported DTEL ZDTEL older than the live one: its file and manifest hash agree with
/// each other and differ from the DTEL XML the runner answers.
fn old_dtel(folder: &Path) {
    let old = "OLD DTEL\n";
    fs::write(folder.join("zdtel.dtel.xml"), old).unwrap();
    let mut manifest = manifest::parse(&fs::read(folder.join(FILE)).unwrap()).unwrap();
    manifest.objects.get_mut("DTEL ZDTEL").unwrap().hash = source_hash(&local_source_lines(old));
    manifest::save(folder, &manifest).unwrap();
}

/// Runs `drift <flags> <FOLDER>` with the shared fake.
fn drift_command(
    flags: &[&str],
    folder: &Path,
    config: &str,
    directory: &Path,
    fake: &mut Fake,
) -> Exit {
    let folder = folder.to_str().unwrap();
    let mut rest = vec![folder];
    rest.extend(flags);
    go("drift", &rest, config, directory, fake)
}

struct Fake {
    adt: VecDeque<Result<Vec<Reply>, TransportError>>,
    rfc: VecDeque<Result<Vec<Reply>, TransportError>>,
    adt_opened: usize,
    rfc_opened: usize,
    calls: Cell<usize>,
    adt_languages: Vec<Option<String>>,
    adt_close_fails: VecDeque<bool>,
    cancel: CancelFlag,
    runner_sap: Option<Shared>,
    ctl: RunnerCtl,
    interrupts: Rc<RefCell<Vec<InterruptAction>>>,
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
            cancel: CancelFlag::default(),
            runner_sap: None,
            ctl: RunnerCtl::default(),
            interrupts: Rc::new(RefCell::new(Vec::new())),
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

    fn runner_open(&mut self, adt: bool) -> Option<abapreach::Opened> {
        let sap = self.runner_sap.clone()?;
        let action = self.ctl.next_open.replace(0);

        if matches!(action, 1 | 3) {
            let interrupt = self.cancel.on_interrupt();
            self.interrupts.borrow_mut().push(interrupt);
        }
        if action >= 2 {
            return Some(Err(TransportError::PreSendConnectivity(
                "no route".to_owned(),
            )));
        }
        let inner = if adt {
            http_session(&sap)
        } else {
            rfc_session(&sap)
        };
        Some(inner.map(|inner| {
            Box::new(Responder {
                inner,
                sap: sap.clone(),
                ctl: self.ctl.clone(),
                cancel: self.cancel.clone(),
            }) as Box<dyn SadtTransport>
        }))
    }
}

impl Factories for Fake {
    fn adt(&mut self, connection: &Connection) -> abapreach::Opened {
        self.calls.set(self.calls.get() + 1);
        self.adt_languages.push(connection.http_language.clone());

        if let Some(script) = self.adt.pop_front() {
            self.adt_opened += 1;
            return script.map(|replies| {
                let transport = ScriptedTransport::replies(replies);
                if self.adt_close_fails.pop_front() == Some(true) {
                    Box::new(CloseFails {
                        inner: transport,
                        error: TransportError::PreSendConnectivity("logoff refused".to_owned()),
                    }) as Box<dyn SadtTransport>
                } else {
                    Box::new(transport) as Box<dyn SadtTransport>
                }
            });
        }
        if let Some(opened) = self.runner_open(true) {
            return opened;
        }
        panic!("unexpected ADT open")
    }

    fn rfc(&mut self, _: &Connection) -> abapreach::Opened {
        self.calls.set(self.calls.get() + 1);

        if let Some(script) = self.rfc.pop_front() {
            self.rfc_opened += 1;
            return script.map(|replies| {
                Box::new(ScriptedTransport::replies(replies)) as Box<dyn SadtTransport>
            });
        }
        if let Some(opened) = self.runner_open(false) {
            return opened;
        }
        panic!("unexpected RFC open")
    }

    fn rfc_library(&mut self, _: &Connection) -> Result<RfcLibraryInfo, String> {
        panic!("unexpected RFC library probe")
    }

    fn rfc_ping(&mut self, _: &Connection) -> Result<(), TransportError> {
        panic!("unexpected RFC ping")
    }

    fn cancel(&self) -> CancelFlag {
        self.calls.set(self.calls.get() + 1);

        self.cancel.clone()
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
        "export",
        &["--package", "ZPKG", out_arg],
        CONFIG_WRITE_OFF_NO_RFC,
        directory.path(),
        &mut fake,
    );

    let folder = out.join("zpkg");
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(
        exit.stdout,
        format!(
            "SKIPPED DTEL 1: not read (export without --runner)\nSKIPPED TEXT 1: not read (export without --runner)\nSUMMARY: 1 files, 0 failed, 2 skipped, folder {}",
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
        "export",
        &["--package", "ZPKG", out_arg, "--no-text"],
        CONFIG_WRITE_OFF_NO_RFC,
        directory.path(),
        &mut fake,
    );

    let folder = out.join("zpkg");
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(
        exit.stdout,
        format!(
            "SKIPPED DTEL 1: not read (export without --runner)\nSUMMARY: 1 files, 0 failed, 1 skipped, folder {}",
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
        "export",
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
        "export",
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
        "export",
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
        "export",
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
        "export",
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
        "export",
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
        "export",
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
        "export",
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
fn export_command_with_backend_adt_opens_no_reader() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out");
    fs::create_dir(&out).unwrap();
    let out_arg = out.to_str().unwrap();
    let mut fake = Fake::adt_scripts(vec![package_replies(vec![
        tadir(&[("PROG", "ZPROG_A"), ("DTEL", "ZDTEL")]),
        ok("REPORT zprog_a.\n"),
    ])]);

    let exit = go(
        "export",
        &["--package", "ZPKG", out_arg, "--backend", "adt"],
        CONFIG_WRITE_OFF,
        directory.path(),
        &mut fake,
    );

    let folder = out.join("zpkg");
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(
        exit.stdout,
        format!(
            "SKIPPED DTEL 1: not read (export without --runner)\nSKIPPED TEXT 1: not read (export without --runner)\nSUMMARY: 1 files, 0 failed, 2 skipped, folder {}",
            folder.display()
        )
    );
    assert_eq!(exit.stderr, "");
    assert_eq!(fake.rfc_opened, 0);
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
        "export",
        &[
            "--package",
            "ZPKG",
            out_arg,
            "--backend",
            "rfc",
            "--no-text",
        ],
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
        "export",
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
        "export",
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

#[test]
fn export_command_with_runner_writes_ddic_objects_and_honours_no_text() {
    let (directory, out) = temp_out();
    let sap = runner_sap(true);
    let mut fake = runner_fake(
        vec![package_replies(vec![
            tadir(&[("DTEL", "ZDTEL"), ("PROG", "ZPROG_A")]),
            ok("REPORT zprog_a.\n"),
        ])],
        Vec::new(),
        &sap,
    );
    let exit = export_runner(
        &["--runner", "--no-text"],
        directory.path(),
        &out,
        CONFIG_ADT,
        &mut fake,
    );
    let folder = out.join("zpkg");
    let manifest = manifest::parse(&fs::read(folder.join(FILE)).unwrap()).unwrap();

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(runner_creates(&sap), 1);
    assert_eq!(
        fs::read(folder.join("zdtel.dtel.xml")).unwrap(),
        DTEL_XML.as_bytes()
    );
    assert!(manifest.runner && !manifest.text);
    assert!(
        manifest
            .objects
            .keys()
            .chain(manifest.skipped.keys())
            .all(|key| !key.starts_with("TEXT "))
    );
}

#[test]
fn export_command_with_runner_is_stop_on_a_write_off_connection() {
    let (directory, out) = temp_out();
    let mut fake = Fake::default();
    let exit = export_runner(
        &["--runner"],
        directory.path(),
        &out,
        CONFIG_WRITE_OFF,
        &mut fake,
    );

    assert_eq!((exit.code, exit.stdout.as_str()), (2, ""));
    assert_eq!(
        exit.stderr,
        "STOP: export --runner is refused for DEV_100 (policy write: off)"
    );
    assert_eq!(fake.calls.get(), 0, "a Factories call was made");
}

#[test]
fn export_command_with_runner_exits_1_when_a_class_stayed_and_130_after_a_signal() {
    let (directory, out) = temp_out();
    let sap = runner_sap(true);
    sap.borrow_mut().failing_deletes = 100;
    let mut fake = runner_fake(dtels(&["ZDTEL"]), Vec::new(), &sap);
    let exit = export_runner(&["--runner"], directory.path(), &out, CONFIG_ADT, &mut fake);
    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(sap.borrow().classes.len(), 1, "the class stays");

    let (directory, out) = temp_out();
    let sap = runner_sap(true);
    let mut fake = runner_fake(dtels(&["ZDTEL"]), Vec::new(), &sap);
    fake.ctl.next_open.set(1);
    let exit = export_runner(&["--runner"], directory.path(), &out, CONFIG_ADT, &mut fake);
    assert_eq!(exit.code, 130, "{}", exit.stderr);
    assert!(
        exit.stderr
            .contains("CANCELED: interrupted before the classrun POST; nothing ran"),
        "{}",
        exit.stderr
    );
    assert_eq!(runner_creates(&sap), 0);
    assert_eq!(*fake.interrupts.borrow(), [InterruptAction::Deferred]);

    let (directory, out) = temp_out();
    let sap = runner_sap(true);
    sap.borrow_mut().failing_deletes = 100;
    let mut fake = runner_fake(dtels(&["ZDTEL"]), Vec::new(), &sap);
    fake.ctl.signal_on_delete = true;
    let exit = export_runner(&["--runner"], directory.path(), &out, CONFIG_ADT, &mut fake);
    assert_eq!(exit.code, 130, "{}", exit.stderr);
    assert_eq!(sap.borrow().classes.len(), 1, "the class stays too");
    assert!(out.join("zpkg").join("zdtel.dtel.xml").exists());
}

#[test]
fn export_command_with_runner_falls_back_to_rfc_on_a_stateless_session() {
    let (directory, out) = temp_out();
    let sap = runner_sap(false);
    let mut fake = runner_fake(dtels(&["ZDTEL"]), dtels(&["ZDTEL"]), &sap);
    let exit = export_runner(
        &["--runner"],
        directory.path(),
        &out,
        CONFIG_ADT_RFC,
        &mut fake,
    );
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(
        fs::read(out.join("zpkg").join("zdtel.dtel.xml")).unwrap(),
        DTEL_XML.as_bytes()
    );
    assert_eq!(fake.rfc_opened, 1);
    assert!(
        exit.stderr.contains("falling back to RFC SADT"),
        "{}",
        exit.stderr
    );

    let (directory, out) = temp_out();
    let sap = runner_sap(false);
    let mut fake = runner_fake(dtels(&["ZDTEL"]), Vec::new(), &sap);
    let exit = export_runner(
        &["--runner", "--backend", "adt"],
        directory.path(),
        &out,
        CONFIG_ADT_RFC,
        &mut fake,
    );
    assert_eq!((exit.code, fake.rfc_opened), (2, 0), "{}", exit.stderr);
    assert_eq!(exit.stderr, format!("STOP: {STATELESS}"));

    let (directory, out) = temp_out();
    let sap = runner_sap(false);
    let mut fake = runner_fake(dtels(&["ZDTEL"]), Vec::new(), &sap);
    let exit = export_runner(&["--runner"], directory.path(), &out, CONFIG_ADT, &mut fake);
    assert_eq!(exit.code, 2, "{}", exit.stderr);
    assert_eq!(
        exit.stderr,
        "STOP: read DTEL needs a stateful ADT session or the RFC path"
    );
}

#[test]
fn export_command_with_runner_falls_back_to_rfc_on_presend_only_without_class_or_signal() {
    let (directory, out) = temp_out();
    let sap = runner_sap(true);
    let mut fake = runner_fake(dtels(&["ZDTEL"]), dtels(&["ZDTEL"]), &sap);
    fake.ctl.next_open.set(2);
    let exit = export_runner(
        &["--runner"],
        directory.path(),
        &out,
        CONFIG_ADT_RFC,
        &mut fake,
    );
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(
        fs::read(out.join("zpkg").join("zdtel.dtel.xml")).unwrap(),
        DTEL_XML.as_bytes()
    );
    assert_eq!(fake.rfc_opened, 1, "the export repeats once over RFC");
    assert!(
        exit.stderr.contains("falling back to RFC SADT"),
        "{}",
        exit.stderr
    );

    let (directory, out) = temp_out();
    let sap = runner_sap(true);
    sap.borrow_mut().failing_deletes = 100;
    let mut fake = runner_fake(dtels(&["ZDTEL_A", "ZDTEL_B"]), Vec::new(), &sap);
    fake.ctl.fail_after_post.set(true);
    let exit = export_runner(
        &["--runner"],
        directory.path(),
        &out,
        CONFIG_ADT_RFC,
        &mut fake,
    );
    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(fake.rfc_opened, 0, "RFC is not opened");
    assert_eq!(sap.borrow().classes.len(), 1, "the class stays");

    let (directory, out) = temp_out();
    let sap = runner_sap(true);
    let mut fake = runner_fake(dtels(&["ZDTEL"]), dtels(&["ZDTEL"]), &sap);
    fake.ctl.next_open.set(3);
    let exit = export_runner(
        &["--runner"],
        directory.path(),
        &out,
        CONFIG_ADT_RFC,
        &mut fake,
    );
    assert_eq!(exit.code, 130, "{}", exit.stderr);
    assert_eq!(fake.rfc_opened, 0, "RFC is not opened");
    assert!(sap.borrow().classes.is_empty());
}

#[test]
fn export_command_with_runner_class_stayed_under_a_stop_exits_1() {
    let (directory, out) = temp_out();
    let sap = runner_sap(true);
    sap.borrow_mut().failing_deletes = 100;
    let mut fake = runner_fake(dtels(&["ZDTEL_A", "ZDTEL_B"]), Vec::new(), &sap);
    fake.ctl.stateless_after_post = true;
    let exit = export_runner(
        &["--runner", "--backend", "adt"],
        directory.path(),
        &out,
        CONFIG_ADT_RFC,
        &mut fake,
    );
    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert!(
        exit.stderr.starts_with(&format!("STOP: {STATELESS}")),
        "{}",
        exit.stderr
    );
    assert_eq!(sap.borrow().classes.len(), 1, "the class stays");
    assert_eq!(fake.rfc_opened, 0);
}

#[test]
fn runner_export_and_drift_log_on_in_the_connection_language() {
    const CONFIG_ADT_DE: &str = r#"{"servers":[{"systemId":"DEV","host":"example.com","port":443,"clients":["100"],"lang":"DE"}]}"#;
    let (directory, out) = temp_out();
    let sap = runner_sap(true);
    let mut fake = runner_fake(dtels(&["ZDTEL"]), Vec::new(), &sap);
    let export = export_runner(
        &["--runner", "--no-text"],
        directory.path(),
        &out,
        CONFIG_ADT_DE,
        &mut fake,
    );

    assert_eq!(export.code, 0, "{}", export.stderr);
    assert!(
        !fake.adt_languages.is_empty(),
        "export --runner opened no ADT session"
    );
    assert!(
        fake.adt_languages
            .iter()
            .all(|language| language.as_deref() == Some("DE")),
        "{:?}",
        fake.adt_languages
    );

    let (directory, out) = temp_out();
    let folder = export_runner_folder(&["ZDTEL"], directory.path(), &out, CONFIG_ADT);
    let sap = runner_sap(true);
    let mut fake = runner_fake(dtels(&["ZDTEL"]), Vec::new(), &sap);
    let drift = drift_command(
        &["--runner"],
        &folder,
        CONFIG_ADT_DE,
        directory.path(),
        &mut fake,
    );

    assert_eq!(drift.code, 0, "{}", drift.stderr);
    assert!(
        !fake.adt_languages.is_empty(),
        "drift --runner opened no ADT session"
    );
    assert!(
        fake.adt_languages
            .iter()
            .all(|language| language.as_deref() == Some("DE")),
        "{:?}",
        fake.adt_languages
    );
}

#[test]
fn drift_command_with_runner_compares_and_pulls_a_ddic_object() {
    let (directory, out) = temp_out();
    let folder = export_runner_folder(&["ZDTEL"], directory.path(), &out, CONFIG_ADT);
    old_dtel(&folder);

    let sap = runner_sap(true);
    let mut fake = runner_fake(dtels(&["ZDTEL"]), Vec::new(), &sap);
    let exit = drift_command(
        &["--runner", "--pull"],
        &folder,
        CONFIG_ADT,
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(runner_creates(&sap), 1);
    assert_eq!(exit.stdout, "PULLED DTEL ZDTEL\nDRIFT: 0 OK, 1 PULLED");
    assert_eq!(
        fs::read(folder.join("zdtel.dtel.xml")).unwrap(),
        DTEL_XML.as_bytes()
    );
    let saved = manifest::parse(&fs::read(folder.join(FILE)).unwrap()).unwrap();
    assert_eq!(saved.objects["DTEL ZDTEL"].hash, DTEL_HASH);
}

#[test]
fn drift_command_with_runner_is_stop_on_a_write_off_connection() {
    let (directory, out) = temp_out();
    let mut fake = Fake::default();
    let exit = drift_command(
        &["--runner"],
        &out,
        CONFIG_WRITE_OFF,
        directory.path(),
        &mut fake,
    );

    assert_eq!((exit.code, exit.stdout.as_str()), (2, ""));
    assert_eq!(
        exit.stderr,
        "STOP: drift --runner is refused for DEV_100 (policy write: off)"
    );
    assert_eq!(fake.calls.get(), 0, "a Factories call was made");
}

#[test]
fn drift_command_with_runner_exits_1_when_a_class_stayed_and_130_after_a_signal() {
    let (directory, out) = temp_out();
    let folder = export_runner_folder(&["ZDTEL"], directory.path(), &out, CONFIG_ADT);
    let sap = runner_sap(true);
    sap.borrow_mut().failing_deletes = 100;
    let mut fake = runner_fake(dtels(&["ZDTEL"]), Vec::new(), &sap);
    let exit = drift_command(
        &["--runner"],
        &folder,
        CONFIG_ADT,
        directory.path(),
        &mut fake,
    );
    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(sap.borrow().classes.len(), 1, "the class stays");

    let (directory, out) = temp_out();
    let folder = export_runner_folder(&["ZDTEL"], directory.path(), &out, CONFIG_ADT);
    old_dtel(&folder);
    let before = fs::read(folder.join("zdtel.dtel.xml")).unwrap();
    let manifest_before = fs::read(folder.join(FILE)).unwrap();
    let sap = runner_sap(true);
    let mut fake = runner_fake(dtels(&["ZDTEL"]), Vec::new(), &sap);
    fake.ctl.signal_on_delete = true;
    let exit = drift_command(
        &["--runner", "--pull"],
        &folder,
        CONFIG_ADT,
        directory.path(),
        &mut fake,
    );
    assert_eq!(exit.code, 130, "{}", exit.stderr);
    assert_eq!(exit.stdout, "SAP DTEL ZDTEL\nDRIFT: 0 OK, 1 SAP");
    assert!(!exit.stdout.contains("PULLED"));
    assert_eq!(fs::read(folder.join("zdtel.dtel.xml")).unwrap(), before);
    assert_eq!(fs::read(folder.join(FILE)).unwrap(), manifest_before);
}

#[test]
fn drift_command_with_runner_falls_back_to_rfc_on_a_stateless_session() {
    let (directory, out) = temp_out();
    let folder = export_runner_folder(&["ZDTEL"], directory.path(), &out, CONFIG_ADT);

    let sap = runner_sap(false);
    let mut fake = runner_fake(dtels(&["ZDTEL"]), dtels(&["ZDTEL"]), &sap);
    let exit = drift_command(
        &["--runner"],
        &folder,
        CONFIG_ADT_RFC,
        directory.path(),
        &mut fake,
    );
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stdout, "DRIFT: 1 OK");
    assert_eq!(fake.rfc_opened, 1);
    assert!(
        exit.stderr.contains("falling back to RFC SADT"),
        "{}",
        exit.stderr
    );

    let sap = runner_sap(false);
    let mut fake = runner_fake(dtels(&["ZDTEL"]), Vec::new(), &sap);
    let exit = drift_command(
        &["--runner", "--backend", "adt"],
        &folder,
        CONFIG_ADT_RFC,
        directory.path(),
        &mut fake,
    );
    assert_eq!((exit.code, fake.rfc_opened), (2, 0), "{}", exit.stderr);
    assert_eq!(exit.stderr, format!("STOP: {STATELESS}"));

    let sap = runner_sap(false);
    let mut fake = runner_fake(dtels(&["ZDTEL"]), Vec::new(), &sap);
    let exit = drift_command(
        &["--runner"],
        &folder,
        CONFIG_ADT,
        directory.path(),
        &mut fake,
    );
    assert_eq!(exit.code, 2, "{}", exit.stderr);
    assert_eq!(
        exit.stderr,
        "STOP: read DTEL needs a stateful ADT session or the RFC path"
    );
}

#[test]
fn drift_command_with_runner_falls_back_to_rfc_on_presend_only_without_class_or_signal() {
    let (directory, out) = temp_out();
    let folder = export_runner_folder(&["ZDTEL"], directory.path(), &out, CONFIG_ADT);
    let sap = runner_sap(true);
    let mut fake = runner_fake(dtels(&["ZDTEL"]), dtels(&["ZDTEL"]), &sap);
    fake.ctl.next_open.set(2);
    let exit = drift_command(
        &["--runner"],
        &folder,
        CONFIG_ADT_RFC,
        directory.path(),
        &mut fake,
    );
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stdout, "DRIFT: 1 OK");
    assert_eq!(fake.rfc_opened, 1, "the compare repeats once over RFC");
    assert!(
        exit.stderr.contains("falling back to RFC SADT"),
        "{}",
        exit.stderr
    );

    let (directory, out) = temp_out();
    let folder = export_runner_folder(&["ZDTEL_A", "ZDTEL_B"], directory.path(), &out, CONFIG_ADT);
    let sap = runner_sap(true);
    sap.borrow_mut().failing_deletes = 100;
    let mut fake = runner_fake(dtels(&["ZDTEL_A", "ZDTEL_B"]), Vec::new(), &sap);
    fake.ctl.fail_after_post.set(true);
    let exit = drift_command(
        &["--runner"],
        &folder,
        CONFIG_ADT_RFC,
        directory.path(),
        &mut fake,
    );
    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(fake.rfc_opened, 0, "RFC is not opened");
    assert_eq!(sap.borrow().classes.len(), 1, "the class stays");

    let (directory, out) = temp_out();
    let folder = export_runner_folder(&["ZDTEL"], directory.path(), &out, CONFIG_ADT);
    let sap = runner_sap(true);
    let mut fake = runner_fake(dtels(&["ZDTEL"]), dtels(&["ZDTEL"]), &sap);
    fake.ctl.next_open.set(3);
    let exit = drift_command(
        &["--runner"],
        &folder,
        CONFIG_ADT_RFC,
        directory.path(),
        &mut fake,
    );
    assert_eq!(exit.code, 130, "{}", exit.stderr);
    assert_eq!(fake.rfc_opened, 0, "RFC is not opened");
    assert!(sap.borrow().classes.is_empty());
}
