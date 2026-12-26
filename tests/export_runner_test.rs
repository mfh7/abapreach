//! `export::export_package_with_runner` on a scripted export session and the runner fake: one
//! temporary class for the DDIC objects and text pools of one export, the close under the write
//! guard, a leftover report through the announcer, a deferred signal at the first runner session
//! and the package with nothing for the runner to read. No SAP.

mod common;

use abapreach::backend::{BackendKind, Failure};
use abapreach::config::Connection;
use abapreach::operation::delete_adt::Opener;
use abapreach::operation::deploy::{CancelFlag, InterruptAction};
use abapreach::operation::export::{
    CollectError, ExportError, LanguageOpener, MasterLogon, RunnerExport,
    export_package_with_runner,
};
use abapreach::operation::manifest::{self, Entry, FILE};
use abapreach::operation::session_renewal::RenewingSession;
use abapreach::policy::Policies;
use abapreach::transport::{Request, Response, SadtTransport, TransportError};
use common::runner_fake::{PostReply, Shared, World, http_session, new_sap};
use common::{ScriptedTransport, preview};
use std::cell::{Cell, RefCell};
use std::fs;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

type Reply = Result<Response, TransportError>;

const DTEL_XML: &str = include_str!("fixtures/m6/read_dtel.xml");
const DTEL_HASH: &str = "20039b6579a46ebe9fa56621124d686a39cc568aa00aa1545705cfb6faa2c9b3";
const TEXT_XML: &str = include_str!("fixtures/m6/text_pool.xml");
const TEXT_HASH: &str = "b9b0c87dc25bbeb1a333ef02b8a96808814cad07f361f214300b2a4a5278d9c8";
const PAYLOAD_PREFIX: &str = "    lv_b64 = lv_b64 && '";

const PRESENT: World = World {
    definition: true,
    directory: true,
    inactive: false,
    broken: false,
};

// ---- the export session -----------------------------------------------------------------------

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

// ---- the runner fake --------------------------------------------------------------------------

fn sap(stateful: bool) -> Shared {
    new_sap(
        stateful,
        &Rc::new(Cell::new(Duration::ZERO)),
        Box::new(|_| PRESENT),
    )
}

type Script = Rc<dyn Fn(&str) -> PostReply>;

/// The reply of a successful run of a fixture: the normalized rows plus the trailing blanks and
/// empty rows that the client rule cuts.
fn fixture_reply(xml: &'static str, hash: &'static str) -> Script {
    Rc::new(move |nonce| {
        let rows: Vec<String> = xml
            .trim_end_matches('\n')
            .split('\n')
            .map(str::to_owned)
            .collect();
        let mut sent = rows.clone();

        sent[2].push_str("  ");
        sent.push(String::new());
        sent.push(String::new());
        let hex =
            |text: &str| -> String { text.bytes().map(|byte| format!("{byte:02X}")).collect() };
        let mut body: Vec<String> = sent
            .iter()
            .map(|row| format!("LINE:{}", hex(row)))
            .collect();

        body.push(format!("FACT:HASH:{}", hex(hash)));
        let mut lines = vec!["BEGIN:READ".to_owned()];

        lines.extend(body);
        lines.push("STATUS:OK".to_owned());
        lines.push(format!("END:{}", lines.len()));
        let output: String = lines
            .iter()
            .map(|rest| format!("ABAPREACH:{nonce}:{rest}\n\n"))
            .collect();

        PostReply::Output(output)
    })
}

fn counted_script(build: impl Fn(usize, &str) -> PostReply + 'static) -> Script {
    let count = Cell::new(0usize);
    Rc::new(move |nonce| {
        let index = count.get();
        count.set(index + 1);
        build(index, nonce)
    })
}

fn base64_decode(text: &str) -> String {
    let value = |byte: u8| -> u32 {
        u32::from(match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => panic!("not base64: {byte}"),
        })
    };
    let mut out = Vec::new();

    for chunk in text.trim_end_matches('=').as_bytes().chunks(4) {
        let bits = chunk.iter().enumerate().fold(0u32, |bits, (index, byte)| {
            bits | value(*byte) << (18 - 6 * index)
        });

        out.extend((0..chunk.len() - 1).map(|index| (bits >> (16 - 8 * index)) as u8));
    }

    String::from_utf8(out).unwrap()
}

/// The payload document of the generated class source the product wrote.
fn payload_text(source: &str) -> String {
    let encoded: String = source
        .lines()
        .filter_map(|line| line.strip_prefix(PAYLOAD_PREFIX)?.strip_suffix("'."))
        .collect();

    base64_decode(&encoded)
}

fn nonce_of(payload: &str) -> String {
    payload
        .lines()
        .find_map(|line| line.strip_prefix("NONCE="))
        .unwrap_or_default()
        .to_owned()
}

/// Wraps a runner session: on the classrun POST it reads the nonce from the class source the
/// product wrote and queues the scripted reply for it before the fake answers.
struct Responder {
    inner: Box<dyn SadtTransport>,
    sap: Shared,
    script: Script,
}

impl SadtTransport for Responder {
    fn request(&mut self, request: Request) -> Result<Response, TransportError> {
        if request.method == "POST"
            && let Some(name) = request.uri.strip_prefix("/sap/bc/adt/oo/classrun/")
        {
            let source = self
                .sap
                .borrow()
                .classes
                .get(&name.to_ascii_uppercase())
                .cloned()
                .unwrap_or_default();
            let reply = (self.script)(&nonce_of(&payload_text(&source)));

            self.sap.borrow_mut().post_replies.push_back(reply);
        }

        self.inner.request(request)
    }

    fn close(&mut self) -> Result<(), TransportError> {
        self.inner.close()
    }

    fn stateful_supported(&self) -> Option<bool> {
        self.inner.stateful_supported()
    }
}

fn scripted_opener(sap: Shared, script: Script) -> Box<Opener<'static>> {
    Box::new(move || {
        Ok(Box::new(Responder {
            inner: http_session(&sap)?,
            sap: sap.clone(),
            script: script.clone(),
        }))
    })
}

fn runner_creates(sap: &Shared) -> usize {
    sap.borrow()
        .log
        .iter()
        .filter(|(_, line)| line == "POST /sap/bc/adt/oo/classes")
        .count()
}

// ---- the announcer ----------------------------------------------------------------------------

thread_local! {
    static ANNOUNCED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

fn record_announcement(line: &str) {
    ANNOUNCED.with(|seen| seen.borrow_mut().push(line.to_owned()));
}

fn quiet_announcement(_: &str) {}

// ---- the call ---------------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn run_runner_export(
    transport: &mut ScriptedTransport,
    package: &str,
    dir: &Path,
    text: bool,
    connection: &Connection,
    open: &mut Opener<'_>,
    cancel: &CancelFlag,
    announce: fn(&str),
) -> RunnerExport {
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
    let result = export_package_with_runner(
        &mut session,
        package,
        dir,
        false,
        "DEV_100",
        "2026-01-01T00:00:00Z",
        &mut logon,
        &Policies::default(),
        text,
        connection,
        BackendKind::AdtHttp,
        open,
        cancel,
        announce,
    );
    drop(session);

    result
}

// ---- tests ------------------------------------------------------------------------------------

#[test]
fn export_runner_writes_ddic_and_text_and_removes_the_class() {
    let dir = tempfile::tempdir().unwrap();
    let connection = Connection::test_insecure();
    let cancel = CancelFlag::new();
    let sap = sap(true);
    let replies = [
        fixture_reply(DTEL_XML, DTEL_HASH),
        fixture_reply(TEXT_XML, TEXT_HASH),
    ];
    let script = counted_script(move |index, nonce| replies[index](nonce));
    let mut open = scripted_opener(sap.clone(), script);
    let mut transport = package_replies(vec![
        tadir(&[("DTEL", "ZDTEL"), ("PROG", "ZPROG_A")]),
        ok("REPORT zprog_a.\n"),
    ]);

    let result = run_runner_export(
        &mut transport,
        "ZPKG",
        dir.path(),
        true,
        &connection,
        &mut *open,
        &cancel,
        quiet_announcement,
    );
    let exported = result.exported.unwrap();

    assert!(result.notes.is_empty(), "{:?}", result.notes);
    assert!(!result.class_left);
    assert!(!result.interrupted);
    assert!(exported.passed);
    assert!(exported.manifest.runner);
    assert!(exported.manifest.text);
    assert!(exported.manifest.failed.is_empty());
    assert!(exported.manifest.skipped.is_empty());
    assert_eq!(
        exported.manifest.objects.get("DTEL ZDTEL"),
        Some(&Entry {
            file: "zdtel.dtel.xml".to_owned(),
            hash: DTEL_HASH.to_owned(),
        })
    );
    assert_eq!(
        exported.manifest.objects.get("TEXT ZPROG_A PROG"),
        Some(&Entry {
            file: "zprog_a.prog.text.xml".to_owned(),
            hash: TEXT_HASH.to_owned(),
        })
    );
    let folder = dir.path().join("zpkg");
    assert_eq!(
        fs::read(folder.join("zdtel.dtel.xml")).unwrap(),
        DTEL_XML.as_bytes()
    );
    assert_eq!(
        fs::read(folder.join("zprog_a.prog.text.xml")).unwrap(),
        TEXT_XML.as_bytes()
    );
    assert_eq!(
        fs::read(folder.join("zprog_a.prog.abap")).unwrap(),
        b"REPORT zprog_a.\n"
    );
    assert_eq!(
        manifest::parse(&fs::read(folder.join(FILE)).unwrap()).unwrap(),
        exported.manifest
    );
    assert_eq!(
        runner_creates(&sap),
        1,
        "one temporary class for both reads"
    );
    assert!(sap.borrow().classes.is_empty(), "no class after the close");
    transport.assert_finished();
}

#[test]
fn export_runner_reports_a_class_that_stays_through_the_announcer() {
    let dir = tempfile::tempdir().unwrap();
    let connection = Connection::test_insecure();
    let cancel = CancelFlag::new();
    let sap = sap(true);
    sap.borrow_mut().failing_deletes = 10;
    let script = fixture_reply(DTEL_XML, DTEL_HASH);
    let mut open = scripted_opener(sap.clone(), script);
    let mut transport = package_replies(vec![tadir(&[("DTEL", "ZDTEL")])]);
    ANNOUNCED.with(|seen| seen.borrow_mut().clear());

    let result = run_runner_export(
        &mut transport,
        "ZPKG",
        dir.path(),
        false,
        &connection,
        &mut *open,
        &cancel,
        record_announcement,
    );
    let exported = result.exported.unwrap();
    let announced: Vec<String> = ANNOUNCED.with(|seen| seen.borrow().clone());

    assert!(exported.passed);
    assert!(result.class_left, "the failed close leaves the class");
    assert_eq!(sap.borrow().classes.len(), 1);
    let leftover: Vec<&String> = announced
        .iter()
        .filter(|line| line.starts_with("RUNNER_LEFTOVER: "))
        .collect();
    let name = sap.borrow().classes.keys().next().unwrap().clone();
    assert_eq!(leftover.len(), 1, "{announced:?}");
    assert!(
        leftover[0].starts_with(&format!("RUNNER_LEFTOVER: {name}")),
        "{announced:?}"
    );
    assert!(
        result
            .notes
            .iter()
            .all(|line| !line.contains("RUNNER_LEFTOVER")),
        "the returned lines hold no leftover report: {:?}",
        result.notes
    );
    transport.assert_finished();
}

#[test]
fn export_runner_defers_a_signal_from_the_first_runner_read() {
    let dir = tempfile::tempdir().unwrap();
    let connection = Connection::test_insecure();
    let cancel = CancelFlag::new();
    let sap = sap(true);
    let probe = cancel.clone();
    let actions = Rc::new(RefCell::new(Vec::new()));
    let seen = actions.clone();
    let fired = Rc::new(Cell::new(false));
    let opener_sap = sap.clone();
    let mut open: Box<Opener<'_>> = Box::new(move || {
        if !fired.replace(true) {
            seen.borrow_mut().push(probe.on_interrupt());
        }
        http_session(&opener_sap)
    });
    let mut transport = package_replies(vec![tadir(&[("DTEL", "ZDTEL")])]);

    let result = run_runner_export(
        &mut transport,
        "ZPKG",
        dir.path(),
        false,
        &connection,
        &mut *open,
        &cancel,
        quiet_announcement,
    );

    assert_eq!(*actions.borrow(), [InterruptAction::Deferred]);
    assert!(
        result.interrupted,
        "a signal that arrived on the guard is reported"
    );
    assert!(!result.class_left);
    assert!(
        matches!(
            &result.exported,
            Err(ExportError::Collect(CollectError::Read(read))) if read.failure == Failure::Validation
        ),
        "{:?}",
        result.exported
    );
    assert_eq!(runner_creates(&sap), 0, "no class was created");
    assert!(sap.borrow().classes.is_empty());
    assert!(!dir.path().join("zpkg").exists(), "no file was written");
    transport.assert_finished();
}

#[test]
fn export_runner_without_ddic_or_text_creates_no_class() {
    let dir = tempfile::tempdir().unwrap();
    let connection = Connection::test_insecure();
    let cancel = CancelFlag::new();
    let sap = sap(true);
    let mut open: Box<Opener<'_>> = Box::new(|| panic!("the runner opener must not be called"));
    let mut transport =
        package_replies(vec![tadir(&[("PROG", "ZPROG_A")]), ok("REPORT zprog_a.\n")]);

    let result = run_runner_export(
        &mut transport,
        "ZPKG",
        dir.path(),
        false,
        &connection,
        &mut *open,
        &cancel,
        quiet_announcement,
    );
    let exported = result.exported.unwrap();

    assert!(exported.passed);
    assert!(exported.manifest.runner);
    assert!(!exported.manifest.text);
    assert!(result.notes.is_empty(), "{:?}", result.notes);
    assert!(!result.class_left);
    assert!(!result.interrupted);
    assert_eq!(runner_creates(&sap), 0, "no runner class was created");
    assert!(sap.borrow().classes.is_empty());
    assert_eq!(
        fs::read(dir.path().join("zpkg").join("zprog_a.prog.abap")).unwrap(),
        b"REPORT zprog_a.\n"
    );
    transport.assert_finished();
}
