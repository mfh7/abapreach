//! Package export of a listed message class: the master language session, the RFC shortcut, the
//! failed entries that let the read go on, the failures that end it and the close warning.

mod common;

use abapreach::adt::parse_message_class;
use abapreach::backend::{BackendKind, Failure};
use abapreach::operation::delete_adt::Opener;
use abapreach::operation::export::{
    CollectError, Collected, LanguageOpener, MasterLogon, collect, export_package,
};
use abapreach::operation::manifest::{self, FILE};
use abapreach::operation::msag::render;
use abapreach::operation::read::ReadError;
use abapreach::operation::session_renewal::RenewingSession;
use abapreach::policy::Policies;
use abapreach::transport::{Request, Response, SadtTransport, TransportError};
use common::{ScriptedTransport, preview};
use std::cell::RefCell;
use std::fs;
use std::rc::Rc;

type Reply = Result<Response, TransportError>;
type Opened = Result<Box<dyn SadtTransport>, TransportError>;

fn ok(body: impl AsRef<str>) -> Reply {
    Ok(Response::text(200, body.as_ref()))
}

fn package_replies(rows: &[(&str, &str)], tail: Vec<Reply>) -> ScriptedTransport {
    let objects: Vec<Option<&str>> = rows.iter().map(|row| Some(row.0)).collect();
    let names: Vec<Option<&str>> = rows.iter().map(|row| Some(row.1)).collect();
    let table = |name| {
        ok(preview(&[
            ("TABNAME", &[Some(name)]),
            ("TABCLASS", &[Some("TRANSP")]),
            ("VIEWCLASS", &[None]),
        ]))
    };
    let mut replies = vec![
        table("TDEVC"),
        ok(preview(&[
            ("DEVCLASS", &[Some("ZPKG")]),
            ("PARENTCL", &[Some("")]),
        ])),
        table("TADIR"),
        ok(preview(&[("OBJECT", &objects), ("OBJ_NAME", &names)])),
    ];
    replies.extend(tail);
    ScriptedTransport::replies(replies)
}

fn msag_xml(name: &str, language: &str, master: &str, rows: &[(&str, &str)]) -> String {
    let messages: String = rows
        .iter()
        .map(|(number, text)| format!(r#"<mc:messages mc:msgno="{number}" mc:msgtext="{text}" mc:selfexplainatory="false"/>"#))
        .collect();
    format!(
        r#"<mc:messageClass xmlns:mc="http://www.sap.com/adt/MessageClass" xmlns:adtcore="http://www.sap.com/adt/core" adtcore:name="{name}" adtcore:description="Text" adtcore:language="{language}" adtcore:masterLanguage="{master}">{messages}</mc:messageClass>"#
    )
}

fn rendered(xml: &str) -> (Vec<u8>, String) {
    let file = render(&parse_message_class(xml).unwrap()).unwrap();
    (
        format!("{}\n", file.lines.join("\n")).into_bytes(),
        file.hash,
    )
}

fn unused_export_opener() -> Box<Opener<'static>> {
    Box::new(|| Err(TransportError::Protocol("not used".to_owned())))
}

fn forbidden_opener() -> Box<LanguageOpener<'static>> {
    Box::new(|_| panic!("the language session must not open"))
}

fn scripted(replies: Vec<Reply>) -> Opened {
    Ok(Box::new(ScriptedTransport::replies(replies)))
}

fn opener<'a>(
    log: &Rc<RefCell<Vec<String>>>,
    mut next: impl FnMut(&str) -> Opened + 'a,
) -> Box<LanguageOpener<'a>> {
    let log = Rc::clone(log);
    Box::new(move |language| {
        log.borrow_mut().push(language.to_owned());
        next(language)
    })
}

fn run_collect<'a>(
    transport: &mut ScriptedTransport,
    language_open: &'a mut LanguageOpener<'a>,
    backend: BackendKind,
    language: &'a str,
) -> Result<Collected, CollectError> {
    let mut open = unused_export_opener();
    let mut session = RenewingSession::new(transport, &mut *open);
    let mut logon = MasterLogon {
        backend,
        language,
        open: language_open,
    };
    collect(&mut session, "ZPKG", &mut logon, &Policies::default())
}

fn read_error(error: CollectError) -> ReadError {
    match error {
        CollectError::Read(read) => read,
        other => panic!("expected a read error: {other:?}"),
    }
}

struct FailingClose {
    reply: String,
    error: TransportError,
}
impl SadtTransport for FailingClose {
    fn request(&mut self, _request: Request) -> Result<Response, TransportError> {
        Ok(Response::text(200, &self.reply))
    }
    fn close(&mut self) -> Result<(), TransportError> {
        Err(self.error.clone())
    }
}

#[test]
fn export_collect_reads_a_message_class_in_its_master_language() {
    let first = msag_xml("ZMSG", "EN", "DE", &[("001", "First")]);
    let second = msag_xml("ZMSG", "DE", "DE", &[("001", "Erste"), ("002", "Zweite")]);
    let mut transport = package_replies(&[("MSAG", "ZMSG")], vec![ok(&first)]);
    let opened = Rc::new(RefCell::new(Vec::new()));
    let expected = rendered(&second).0;
    let hash = "fffd9a82607c90a74260893fca9397231499ffdbcd5a4b152d4acb8e6615763e";
    let mut open = opener(&opened, move |_| scripted(vec![ok(&second)]));
    let collected = run_collect(&mut transport, &mut *open, BackendKind::AdtHttp, "EN").unwrap();
    assert_eq!(*opened.borrow(), ["DE"]);
    assert_eq!(collected.objects["MSAG ZMSG"].file, "zmsg.msag.xml");
    assert_eq!(collected.objects["MSAG ZMSG"].hash, hash);
    let files = vec![("zmsg.msag.xml".to_owned(), expected)];
    assert_eq!(collected.files, files);
}

#[test]
fn export_collect_uses_the_rfc_session_in_the_master_language() {
    let reply = msag_xml("ZMSG", "EN", "EN", &[("001", "One")]);
    let expected = rendered(&reply).0;
    let mut transport = package_replies(&[("MSAG", "ZMSG")], vec![ok(&reply)]);
    let mut open = forbidden_opener();
    let collected = run_collect(&mut transport, &mut *open, BackendKind::RfcSadt, "en").unwrap();
    let files = vec![("zmsg.msag.xml".to_owned(), expected)];
    assert_eq!(collected.files, files);
}

#[test]
fn export_collect_records_an_unreadable_message_class_and_reads_on() {
    let first = msag_xml("ZWRONG", "EN", "DE", &[]);
    let second = first.clone();
    let mut transport = package_replies(
        &[
            ("MSAG", "ZGONE"),
            ("MSAG", "ZNOACCESS"),
            ("MSAG", "ZWRONG"),
            ("PROG", "ZPROG"),
        ],
        vec![
            Ok(Response::empty(404)),
            Ok(Response::empty(403)),
            ok(&first),
            ok("REPORT zprog.\n"),
        ],
    );
    let opened = Rc::new(RefCell::new(Vec::new()));
    let mut open = opener(&opened, move |_| scripted(vec![ok(&second)]));
    let collected = run_collect(&mut transport, &mut *open, BackendKind::AdtHttp, "EN").unwrap();
    let missing = "message class ZGONE does not exist";
    assert_eq!(collected.failed["MSAG ZGONE"], missing);
    let forbidden = "the message class read answered HTTP 403";
    assert_eq!(collected.failed["MSAG ZNOACCESS"], forbidden);
    let language = "adtcore:language \"EN\" != DE; the system did not answer in the master language DE, which may not be installed there";
    assert_eq!(collected.failed["MSAG ZWRONG"], language);
    let files = vec![("zprog.prog.abap".to_owned(), b"REPORT zprog.\n".to_vec())];
    assert_eq!(collected.files, files);
}

#[test]
fn export_collect_refuses_a_namespaced_message_class_without_a_request() {
    let mut transport = package_replies(&[("MSAG", "/NS/ZMSG")], vec![]);
    let mut open = forbidden_opener();
    let collected = run_collect(&mut transport, &mut *open, BackendKind::AdtHttp, "EN").unwrap();
    assert_eq!(collected.failed.len(), 1);
    let reason = "a namespaced MSAG name is not supported yet: /NS/ZMSG";
    assert_eq!(collected.failed["MSAG /NS/ZMSG"], reason);
    assert_eq!(transport.calls.len(), 4);
}

#[test]
fn export_collect_ends_when_a_message_class_logon_or_read_is_refused() {
    let first = msag_xml("ZFIRST", "EN", "DE", &[]);
    let mut transport =
        package_replies(&[("MSAG", "ZFIRST"), ("PROG", "ZSECOND")], vec![ok(&first)]);
    let opened = Rc::new(RefCell::new(Vec::new()));
    let refusal = TransportError::PreSendConnectivity("no route".to_owned());
    let mut open = opener(&opened, {
        let refusal = refusal.clone();
        move |_| Err(refusal.clone())
    });
    let error = run_collect(&mut transport, &mut *open, BackendKind::AdtHttp, "EN").unwrap_err();
    let read = read_error(error);
    assert_eq!(read.failure, Failure::PreSendConnectivity);
    assert_eq!(read.message, refusal.to_string());
    assert_eq!(transport.calls.len(), 5);

    let mut transport = package_replies(
        &[("MSAG", "ZFIRST"), ("PROG", "ZSECOND")],
        vec![Ok(Response::empty(401))],
    );
    let mut open = forbidden_opener();
    let error = run_collect(&mut transport, &mut *open, BackendKind::AdtHttp, "EN").unwrap_err();
    let read = read_error(error);
    assert_eq!(read.failure, Failure::Authorization);
    assert_eq!(transport.calls.len(), 5);
}

#[test]
fn export_collect_tries_a_refused_language_once() {
    let a = msag_xml("ZA", "EN", "DE", &[("001", "A")]);
    let b = msag_xml("ZB", "EN", "DE", &[("001", "B")]);
    let mut transport = package_replies(
        &[("MSAG", "ZA"), ("MSAG", "ZB"), ("PROG", "ZP")],
        vec![ok(&a), ok(&b), ok("REPORT zp.\n")],
    );
    let opened = Rc::new(RefCell::new(Vec::new()));
    let mut open = opener(&opened, |_| {
        Err(TransportError::Authorization("HTTP 401".to_owned()))
    });
    let collected = run_collect(&mut transport, &mut *open, BackendKind::AdtHttp, "EN").unwrap();
    let reason = "logon in language DE was refused: authorization failed: HTTP 401";
    assert_eq!(*opened.borrow(), ["DE"]);
    assert_eq!(collected.failed["MSAG ZA"], reason);
    assert_eq!(collected.failed["MSAG ZB"], reason);
    let files = vec![("zp.prog.abap".to_owned(), b"REPORT zp.\n".to_vec())];
    assert_eq!(collected.files, files);
}

#[test]
fn export_collect_stops_when_the_renewal_falls_on_a_message_class() {
    let names: Vec<String> = (1..=12).map(|index| format!("ZI{index:02}")).collect();
    let mut rows: Vec<(&str, &str)> = names.iter().map(|name| ("INTF", name.as_str())).collect();
    rows.push(("MSAG", "ZMSG"));
    let tail: Vec<Reply> = (0..12).map(|_| ok("INTERFACE zif_x.\n")).collect();
    let mut transport = package_replies(&rows, tail);
    let calls = Rc::new(RefCell::new(0usize));
    let refusal = TransportError::Protocol("renewal refused".to_owned());
    let mut export_open: Box<Opener<'_>> = Box::new({
        let calls = Rc::clone(&calls);
        let refusal = refusal.clone();
        move || {
            *calls.borrow_mut() += 1;
            Err(refusal.clone())
        }
    });
    let mut session = RenewingSession::new(&mut transport, &mut *export_open);
    let mut open = forbidden_opener();
    let mut logon = MasterLogon {
        backend: BackendKind::AdtHttp,
        language: "EN",
        open: &mut *open,
    };
    let read =
        read_error(collect(&mut session, "ZPKG", &mut logon, &Policies::default()).unwrap_err());
    drop(session);
    assert_eq!(read.failure, Failure::Validation);
    assert_eq!(read.message, refusal.to_string());
    assert_eq!(*calls.borrow(), 1);
    assert_eq!(transport.calls.len(), 16);
}

#[test]
fn export_package_writes_the_message_class_file() {
    let dir = tempfile::tempdir().unwrap();
    let first = msag_xml("ZMSG", "EN", "DE", &[("001", "First")]);
    let second = msag_xml("ZMSG", "DE", "DE", &[("001", "Erste")]);
    let bytes = rendered(&second).0;
    let mut transport = package_replies(&[("MSAG", "ZMSG")], vec![ok(&first)]);
    let mut export_open = unused_export_opener();
    let mut session = RenewingSession::new(&mut transport, &mut *export_open);
    let close_error = TransportError::Protocol("logoff failed".to_owned());
    let warning = format!("W: session close failed: {close_error}");
    let mut language_open: Box<LanguageOpener<'_>> = Box::new({
        let close_error = close_error.clone();
        move |language: &str| -> Opened {
            assert_eq!(language, "DE");
            Ok(Box::new(FailingClose {
                reply: second.clone(),
                error: close_error.clone(),
            }))
        }
    });
    let mut logon = MasterLogon {
        backend: BackendKind::AdtHttp,
        language: "EN",
        open: &mut *language_open,
    };
    let exported = export_package(
        &mut session,
        "ZPKG",
        dir.path(),
        false,
        "DEV_100",
        "2026-01-01T00:00:00Z",
        &mut logon,
        &Policies::default(),
    )
    .unwrap();
    drop(session);
    assert!(exported.passed);
    assert_eq!(exported.manifest.objects["MSAG ZMSG"].file, "zmsg.msag.xml");
    assert_eq!(exported.warnings, vec![warning]);
    let folder = dir.path().join("zpkg");
    assert_eq!(fs::read(folder.join("zmsg.msag.xml")).unwrap(), bytes);
    assert_eq!(
        manifest::parse(&fs::read(folder.join(FILE)).unwrap()).unwrap(),
        exported.manifest
    );
}
