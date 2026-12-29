//! `read MSAG` on the command line and in MCP: the master language session, the file and its
//! hash, the local option rules, and the refusals of every other command and write tool.

mod common;

use abapreach::adt::{MessageClass, MessageClassMessage, parse_message_class};
use abapreach::backend::BackendKind;
use abapreach::cli::{DeleteKind, DeleteTarget};
use abapreach::config::{Config, ConfigPaths, Connection};
use abapreach::mcp::{Answer, Form, ToolHandler, ToolResult, holds_slot, tool_list};
use abapreach::mcp_read::ReadTools;
use abapreach::mcp_write::{
    Limits, McpTools, Operation, Ticket, TokenGate, WriteGate, confirmation_summary,
};
use abapreach::operation::delete::{
    Context, DeleteStatus, execute as delete_execute, simulate as delete_simulate,
};
use abapreach::operation::deploy::{CancelFlag, INTERRUPT_EXIT_CODE, InterruptAction};
use abapreach::operation::msag::{dokil_select, render};
use abapreach::operation::msag_create::create as mc;
use abapreach::operation::msag_delete::MsagDelete;
use abapreach::operation::msag_deploy::{deploy, deploy_with_runner};
use abapreach::operation::msag_plan::{FileMessage, ParsedFile};
use abapreach::operation::msag_route::Outcome;
use abapreach::operation::msag_runner::{self, MsagWrite};
use abapreach::operation::msag_simulate::simulate;
use abapreach::operation::runner::STATELESS;
use abapreach::operation::runner_reconcile::Clock;
use abapreach::policy::{Confirmer, Policies};
use abapreach::transport::http::HttpTransport;
use abapreach::transport::{Request, Response, SadtTransport, TransportError};
use abapreach::{Exit, Factories, RfcLibraryInfo, run};
use common::runner_fake::{
    PostReply, Shared, World, http_session, msag_reply_with, new_sap, payload_of,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

const SECRET_REJECTED: &str = "REJECTED: payload contains a configured secret";

const NOTE_RFC_SWITCH: &str = "NOTE: ADT HTTP keeps no stateful session; using RFC SADT";

const NOTE_NEEDS_RFC: &str = "NOTE: ADT HTTP keeps no stateful session; deploy needs --backend rfc";

const NOTE_NO_RFC: &str =
    "NOTE: ADT HTTP keeps no stateful session; deploy needs an RFC connection, none is configured";

const NOTE_DELETE_NEEDS_RFC: &str = "NOTE: ADT HTTP keeps no stateful session; delete needs RFC: simulate the delete again (command line: with --backend rfc)";

const NOTE_DELETE_NO_RFC: &str =
    "NOTE: ADT HTTP keeps no stateful session; delete needs an RFC connection, none is configured";

const DELETE_NEEDS_RFC: &str = "ADT HTTP keeps no stateful session; delete needs RFC: simulate the delete again (command line: with --backend rfc)";

const DELETE_NEEDS_NO_RFC: &str =
    "ADT HTTP keeps no stateful session; delete needs an RFC connection, none is configured";

const STOP_CHANGED: &str = "STOP: the message class, its translations or its long texts changed since the first read: nothing was written";

const CHANGED_LINE: &str = r#"changed 001: "Old" -> "New""#;

const TR: &str = "DEVK900001";

const STOP_NO_REQUEST: &str = "STOP: the object is not local but the lock returned no transport request; pass --tr <request> to add the object to a modifiable request of yours";

type Reply = Result<Response, TransportError>;

type Opened = Result<Box<dyn SadtTransport>, TransportError>;

type OpenHook = Box<dyn Fn(&CancelFlag)>;

type RequestHook = Box<dyn Fn(&Request)>;

#[derive(Clone, Default)]
struct Log {
    calls: Rc<RefCell<Vec<Request>>>,
    closes: Rc<Cell<usize>>,
    adt: Rc<RefCell<Vec<Option<String>>>>,
    rfc: Rc<RefCell<Vec<String>>>,
}

struct Session {
    replies: VecDeque<Reply>,
    log: Log,
    stateful: Option<bool>,
    cancel_on_dokil: Option<CancelFlag>,
    fail_close: bool,
    on_request: Option<RequestHook>,
}

impl SadtTransport for Session {
    fn request(&mut self, request: Request) -> Reply {
        let dokil = String::from_utf8_lossy(&request.body).contains("FROM DOKIL");
        if dokil && let Some(cancel) = &self.cancel_on_dokil {
            cancel.set();
        }
        if let Some(hook) = &self.on_request {
            hook(&request);
        }
        self.log.calls.borrow_mut().push(request);
        self.replies.pop_front().expect("request without a reply")
    }

    fn close(&mut self) -> Result<(), TransportError> {
        self.log.closes.set(self.log.closes.get() + 1);
        if self.fail_close {
            return Err(TransportError::Protocol("logoff failed".into()));
        }
        Ok(())
    }

    fn stateful_supported(&self) -> Option<bool> {
        self.stateful
    }
}

struct Recorded {
    inner: Box<dyn SadtTransport>,
    log: Log,
    cancel_on_inactive: Option<CancelFlag>,
}

impl SadtTransport for Recorded {
    fn request(&mut self, request: Request) -> Reply {
        self.log.calls.borrow_mut().push(request.clone());
        if let Some(cancel) = &self.cancel_on_inactive
            && request.method == "GET"
            && request.uri.ends_with("/source/main?version=inactive")
        {
            cancel.set();
        }
        self.inner.request(request)
    }

    fn close(&mut self) -> Result<(), TransportError> {
        self.log.closes.set(self.log.closes.get() + 1);
        self.inner.close()
    }

    fn stateful_supported(&self) -> Option<bool> {
        self.inner.stateful_supported()
    }
}

#[derive(Default)]
struct Fake {
    adt: VecDeque<Opened>,
    rfc: VecDeque<Opened>,
    log: Log,
    cancel: CancelFlag,
    /// Called with the cancel flag whenever a session opens.
    on_open: Option<OpenHook>,
}

impl Factories for Fake {
    fn adt(&mut self, c: &Connection) -> Opened {
        self.log.adt.borrow_mut().push(c.http_language.clone());
        if let Some(hook) = &self.on_open {
            hook(&self.cancel);
        }
        self.adt.pop_front().unwrap_or_else(|| {
            Err(TransportError::PreSendConnectivity(
                "unexpected ADT connect".into(),
            ))
        })
    }

    fn rfc(&mut self, c: &Connection) -> Opened {
        self.log.rfc.borrow_mut().push(c.lang.clone());
        if let Some(hook) = &self.on_open {
            hook(&self.cancel);
        }
        self.rfc.pop_front().unwrap_or_else(|| {
            Err(TransportError::PreSendConnectivity(
                "unexpected RFC connect".into(),
            ))
        })
    }

    fn rfc_library(&mut self, _: &Connection) -> Result<RfcLibraryInfo, String> {
        unreachable!("no library")
    }

    fn rfc_ping(&mut self, _: &Connection) -> Result<(), TransportError> {
        unreachable!("no ping")
    }

    fn cancel(&self) -> CancelFlag {
        self.cancel.clone()
    }
}

struct Rig {
    fake: Fake,
    env: BTreeMap<String, String>,
    dir: tempfile::TempDir,
}

fn make_rig(policies: &str) -> Rig {
    make_rig_rfc(policies, true)
}

fn make_rig_rfc(policies: &str, with_rfc: bool) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("connections.json");
    let rfc = if with_rfc {
        r#","rfc":{"ashost":"example.com","sysnr":"00"}"#
    } else {
        ""
    };
    fs::write(
        &path,
        format!(
            r#"{{"servers":[{{"systemId":"DEV","host":"example.com","port":443,"clients":["100"]{rfc},"adt":{{}},"policies":{policies}}}]}}"#
        ),
    )
    .unwrap();
    Rig {
        fake: Fake::default(),
        dir,
        env: BTreeMap::from([
            ("ABAP_CONNECTIONS".to_owned(), path.display().to_string()),
            ("DEV_100_USER".to_owned(), "user".to_owned()),
            ("DEV_100_PASS".to_owned(), "secret-pw".to_owned()),
        ]),
    }
}

impl Rig {
    fn session(&self, replies: Vec<Reply>) -> Opened {
        self.session_stateful(replies, None)
    }

    fn session_stateful(&self, replies: Vec<Reply>, stateful: Option<bool>) -> Opened {
        Ok(Box::new(Session {
            replies: replies.into(),
            log: self.fake.log.clone(),
            stateful,
            cancel_on_dokil: None,
            fail_close: false,
            on_request: None,
        }))
    }

    fn adt(&mut self, reply: Reply) {
        let s = self.session(vec![reply]);
        self.fake.adt.push_back(s);
    }

    fn runner_sessions(&mut self, sap: &Shared, sessions: usize) {
        for _ in 0..sessions {
            let opened = http_session(sap).map(|inner| {
                Box::new(Recorded {
                    inner,
                    log: self.fake.log.clone(),
                    cancel_on_inactive: None,
                }) as Box<dyn SadtTransport>
            });
            self.fake.adt.push_back(opened);
        }
    }

    fn runner_sessions_cancelling_on_inactive_get(&mut self, sap: &Shared, sessions: usize) {
        for _ in 0..sessions {
            let cancel = self.fake.cancel.clone();
            let opened = http_session(sap).map(|inner| {
                Box::new(Recorded {
                    inner,
                    log: self.fake.log.clone(),
                    cancel_on_inactive: Some(cancel),
                }) as Box<dyn SadtTransport>
            });
            self.fake.adt.push_back(opened);
        }
    }

    fn rfc(&mut self, reply: Reply) {
        let s = self.session(vec![reply]);
        self.fake.rfc.push_back(s);
    }

    fn adt_replies(&mut self, replies: Vec<Reply>) {
        let s = self.session(replies);
        self.fake.adt.push_back(s);
    }

    fn adt_replies_stateful(&mut self, replies: Vec<Reply>, stateful: Option<bool>) {
        let s = self.session_stateful(replies, stateful);
        self.fake.adt.push_back(s);
    }

    fn rfc_replies(&mut self, replies: Vec<Reply>) {
        let s = self.session(replies);
        self.fake.rfc.push_back(s);
    }

    fn rfc_replies_stateful(&mut self, replies: Vec<Reply>, stateful: Option<bool>) {
        let s = self.session_stateful(replies, stateful);
        self.fake.rfc.push_back(s);
    }

    fn cancel_on_open(&mut self, nth: usize) {
        let opens = Rc::new(Cell::new(0));
        self.fake.on_open = Some(Box::new(move |cancel: &CancelFlag| {
            opens.set(opens.get() + 1);
            if opens.get() == nth {
                cancel.set();
            }
        }));
    }

    fn cli(&mut self, args: &[&str]) -> Exit {
        let mut argv = vec!["abapreach".to_owned()];
        argv.extend(args.iter().map(|arg| (*arg).to_owned()));
        run(argv, self.env.clone(), &mut self.fake)
    }

    fn config(&self) -> Config {
        Config::load(ConfigPaths::from_env(&self.env).unwrap(), &self.env).unwrap()
    }

    fn read(&mut self, arguments: Value) -> ToolResult {
        let mut tools = ReadTools::new(self.config(), self.env.clone(), &mut self.fake);
        tools.call("abap_read_source", arguments.as_object().unwrap())
    }

    fn write(&mut self, name: &str, arguments: Value) -> ToolResult {
        self.write_with_limits(name, arguments, Limits::default())
    }

    fn write_with_limits(&mut self, name: &str, arguments: Value, limits: Limits) -> ToolResult {
        let mut tools = McpTools::new(
            ReadTools::new(self.config(), self.env.clone(), &mut self.fake),
            TokenGate::new(),
        )
        .with_limits(limits);
        tools.call(name, arguments.as_object().unwrap())
    }

    fn write_with_gate(&mut self, gate: RecordingGate, name: &str, arguments: Value) -> ToolResult {
        let mut tools = McpTools::new(
            ReadTools::new(self.config(), self.env.clone(), &mut self.fake),
            gate,
        );
        tools.call(name, arguments.as_object().unwrap())
    }

    fn simulate_then_deploy(
        &mut self,
        arguments: Value,
        edit: impl FnOnce(&mut Value),
    ) -> (ToolResult, ToolResult) {
        let mut tools = McpTools::new(
            ReadTools::new(self.config(), self.env.clone(), &mut self.fake),
            TokenGate::new(),
        );
        let first = tools.call("abap_simulate", arguments.as_object().unwrap());
        let token = first.structured["plan_token"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let mut deploy = arguments;
        deploy["plan_token"] = json!(token);
        edit(&mut deploy);
        let second = tools.call("abap_deploy", deploy.as_object().unwrap());
        (first, second)
    }

    fn simulate_then_create(
        &mut self,
        arguments: Value,
        edit: impl FnOnce(&mut Value),
    ) -> (ToolResult, ToolResult) {
        let mut tools = McpTools::new(
            ReadTools::new(self.config(), self.env.clone(), &mut self.fake),
            TokenGate::new(),
        );
        let first = tools.call("abap_create_simulate", arguments.as_object().unwrap());
        let token = first.structured["plan_token"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let mut create = arguments;
        create["plan_token"] = json!(token);
        edit(&mut create);
        let second = tools.call("abap_create", create.as_object().unwrap());
        (first, second)
    }

    fn out(&self) -> PathBuf {
        self.dir.path().join("zmsg.msag.xml")
    }

    fn none_opened(&self) -> bool {
        self.fake.log.adt.borrow().is_empty() && self.fake.log.rfc.borrow().is_empty()
    }
}

fn msg(number: &str, text: &str) -> String {
    format!(r#"<mc:messages mc:msgno="{number}" mc:msgtext="{text}"/>"#)
}

fn reply_xml(name: &str, language: &str, master: &str, messages: &str) -> String {
    format!(
        r#"<mc:messageClass xmlns:mc="http://www.sap.com/adt/MessageClass" xmlns:adtcore="http://www.sap.com/adt/core" adtcore:name="{name}" adtcore:description="Text" adtcore:language="{language}" adtcore:masterLanguage="{master}">{messages}</mc:messageClass>"#
    )
}

fn class_with_package(text: &str) -> String {
    let messages = flagged("001", text, "false");
    format!(
        r#"<mc:messageClass xmlns:mc="http://www.sap.com/adt/MessageClass" xmlns:adtcore="http://www.sap.com/adt/core" adtcore:name="ZMSG" adtcore:description="Text" adtcore:language="EN" adtcore:masterLanguage="EN"><adtcore:packageRef adtcore:name="ZPKG"/>{messages}</mc:messageClass>"#
    )
}

fn class_of(rows: &[(&str, &str, &str)]) -> String {
    class_named("Text", rows)
}

fn class_named(description: &str, rows: &[(&str, &str, &str)]) -> String {
    let messages: String = rows
        .iter()
        .map(|(number, text, flag)| flagged(number, text, flag))
        .collect();
    format!(
        r#"<mc:messageClass xmlns:mc="http://www.sap.com/adt/MessageClass" xmlns:adtcore="http://www.sap.com/adt/core" adtcore:name="ZMSG" adtcore:description="{description}" adtcore:language="EN" adtcore:masterLanguage="EN"><adtcore:packageRef adtcore:name="ZPKG"/>{messages}</mc:messageClass>"#
    )
}

fn reply_with_package(package: &str) -> String {
    format!(
        r#"<mc:messageClass xmlns:mc="http://www.sap.com/adt/MessageClass" xmlns:adtcore="http://www.sap.com/adt/core" adtcore:name="ZMSG" adtcore:description="Text" adtcore:language="EN" adtcore:masterLanguage="EN">{package}</mc:messageClass>"#
    )
}

#[test]
fn a_message_class_reply_gives_its_package_name() {
    let named = reply_with_package(r#"<adtcore:packageRef adtcore:name="ZPKG"/>"#);
    assert_eq!(
        parse_message_class(&named).unwrap().package.as_deref(),
        Some("ZPKG")
    );
    let absent = reply_with_package("");
    assert_eq!(parse_message_class(&absent).unwrap().package, None);
    let empty = reply_with_package(r#"<adtcore:packageRef adtcore:name=""/>"#);
    assert_eq!(parse_message_class(&empty).unwrap().package, None);
}

fn ok(body: impl AsRef<str>) -> Reply {
    Ok(Response::text(200, body))
}

fn dd02l(table: &str) -> Reply {
    ok(common::preview(&[
        ("TABNAME", &[Some(table)]),
        ("TABCLASS", &[Some("TRANSP")]),
        ("VIEWCLASS", &[None]),
    ]))
}

fn statement(table: &str, reply: Reply) -> Vec<Reply> {
    vec![dd02l(table), reply]
}

fn empty(columns: &[&str]) -> Reply {
    let none: &[Option<&str>] = &[];
    let columns: Vec<(&str, &[Option<&str>])> = columns.iter().map(|name| (*name, none)).collect();
    ok(common::preview(&columns))
}

fn w_line(t: &str, o: &str, f: &str, l: &str, n: &str) -> String {
    format!(
        "W: not in the file: translations {t}, numbers only in other languages {o}, self-explanatory flags {f}, long texts {l}, numbers that are not 3 digits {n}"
    )
}

fn zero_line() -> String {
    w_line("0", "0", "0", "0", "0")
}

fn rendered(xml: &str) -> abapreach::operation::msag::MsagFile {
    render(&parse_message_class(xml).unwrap()).unwrap()
}

fn msag_xml(name: &str, master: &str, rows: &[(&str, &str)]) -> String {
    let class = MessageClass {
        name: name.to_owned(),
        description: "Text".to_owned(),
        language: master.to_owned(),
        master_language: master.to_owned(),
        package: None,
        messages: rows
            .iter()
            .map(|(number, text)| MessageClassMessage {
                number: (*number).to_owned(),
                text: Some((*text).to_owned()),
                self_explainatory: Some("false".to_owned()),
                documented: None,
            })
            .collect(),
    };

    render(&class).unwrap().lines.join("\n")
}

fn write_msag(rig: &Rig, name: &str, text: &str) -> String {
    let path = rig.dir.path().join(name);
    fs::write(&path, text).unwrap();
    path.to_str().unwrap().to_owned()
}

fn t100_rows(numbers: &[&str]) -> Reply {
    let cells: Vec<Option<&str>> = numbers.iter().map(|number| Some(*number)).collect();
    ok(common::preview(&[("MSGNR", &cells)]))
}

fn t100u_rows(rows: &[(&str, &str)]) -> Reply {
    let numbers: Vec<Option<&str>> = rows.iter().map(|(number, _)| Some(*number)).collect();
    let flags: Vec<Option<&str>> = rows.iter().map(|(_, flag)| Some(*flag)).collect();
    ok(common::preview(&[("MSGNR", &numbers), ("SELFDEF", &flags)]))
}

fn dokil_rows(rows: &[(&str, &str, &str, &str)]) -> Reply {
    let objects: Vec<Option<&str>> = rows.iter().map(|(object, ..)| Some(*object)).collect();
    let languages: Vec<Option<&str>> = rows.iter().map(|(_, langu, ..)| Some(*langu)).collect();
    let states: Vec<Option<&str>> = rows.iter().map(|(_, _, state, _)| Some(*state)).collect();
    let flags: Vec<Option<&str>> = rows.iter().map(|(_, _, _, flag)| Some(*flag)).collect();
    ok(common::preview(&[
        ("OBJECT", &objects),
        ("LANGU", &languages),
        ("DOKSTATE", &states),
        ("SELFDEF", &flags),
    ]))
}

fn doc_header_rows(rows: &[(&str, &str, &str)]) -> Reply {
    let objects: Vec<Option<&str>> = rows.iter().map(|(object, ..)| Some(*object)).collect();
    let languages: Vec<Option<&str>> = rows.iter().map(|(_, langu, _)| Some(*langu)).collect();
    let states: Vec<Option<&str>> = rows.iter().map(|(_, _, state)| Some(*state)).collect();
    ok(common::preview(&[
        ("OBJECT", &objects),
        ("LANGU", &languages),
        ("DOKSTATE", &states),
    ]))
}

fn doc_line_rows(rows: &[(&str, &str, &str)]) -> Reply {
    let objects: Vec<Option<&str>> = rows.iter().map(|(object, ..)| Some(*object)).collect();
    let languages: Vec<Option<&str>> = rows.iter().map(|(_, langu, _)| Some(*langu)).collect();
    let counts: Vec<Option<&str>> = rows.iter().map(|(_, _, count)| Some(*count)).collect();
    ok(common::preview(&[
        ("OBJECT", &objects),
        ("LANGU", &languages),
        ("CNT", &counts),
    ]))
}

fn translation_rows(rows: &[(&str, &str, &str)]) -> Reply {
    let numbers: Vec<Option<&str>> = rows.iter().map(|(number, ..)| Some(*number)).collect();
    let languages: Vec<Option<&str>> = rows
        .iter()
        .map(|(_, language, _)| Some(*language))
        .collect();
    let texts: Vec<Option<&str>> = rows.iter().map(|(_, _, text)| Some(*text)).collect();
    ok(common::preview(&[
        ("MSGNR", &numbers),
        ("SPRSL", &languages),
        ("TEXT", &texts),
    ]))
}

fn evidence_replies(
    headers: &[(&str, &str, &str)],
    lines: &[(&str, &str, &str)],
    translations: &[(&str, &str, &str)],
    flags: &[(&str, &str)],
) -> Vec<Reply> {
    let mut replies = Vec::new();
    replies.extend(statement("DOKHL", doc_header_rows(headers)));
    replies.extend(statement("DOKTL", doc_line_rows(lines)));
    replies.extend(statement("T100", translation_rows(translations)));
    replies.extend(statement("T100U", t100u_rows(flags)));

    replies
}

fn evidence_for_one() -> Vec<Reply> {
    evidence_replies(&[], &[], &[], &[("001", "1")])
}

fn flagged(number: &str, text: &str, flag: &str) -> String {
    format!(
        r#"<mc:messages mc:msgno="{number}" mc:msgtext="{text}" mc:selfexplainatory="{flag}"/>"#
    )
}

fn parsed(master: &str, description: &str, rows: &[(&str, &str)]) -> ParsedFile {
    ParsedFile {
        master_language: master.to_owned(),
        description: description.to_owned(),
        messages: rows
            .iter()
            .map(|(number, text)| FileMessage((*number).to_owned(), (*text).to_owned()))
            .collect(),
    }
}

fn connect(rig: &Rig) -> Connection {
    rig.config().resolve("DEV_100", &rig.env).unwrap()
}

fn sha256(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[derive(Clone, Default)]
struct RecordingGate(Rc<RefCell<Vec<Ticket>>>);

impl WriteGate for RecordingGate {
    fn issue(&mut self, ticket: Ticket) -> Option<String> {
        self.0.borrow_mut().push(ticket);
        Some("tok-1".to_owned())
    }

    fn admit(&mut self, _: &str, _: &Ticket) -> Result<Ticket, String> {
        Err("no deploy in this test".to_owned())
    }
}

fn simulate_http(
    rig: &mut Rig,
    live: &str,
    file: &ParsedFile,
    replies: Vec<Reply>,
    base: Option<&str>,
) -> Exit {
    rig.adt(ok(reply_xml("ZMSG", "EN", "DE", "")));
    let mut all = vec![ok(live)];
    all.extend(replies);
    rig.adt_replies(all);
    let connection = connect(rig);
    simulate(&connection, &mut rig.fake, None, "ZMSG", file, base)
}

fn lookup_ok_for_one() -> Vec<Reply> {
    let mut replies = Vec::new();
    replies.extend(statement("T100", empty(&["MSGNR", "SPRSL"])));
    replies.extend(statement("T100U", empty(&["MSGNR", "SELFDEF"])));
    replies.extend(statement(
        "DOKIL",
        empty(&["OBJECT", "LANGU", "DOKSTATE", "SELFDEF"]),
    ));
    replies
}

fn lock_reply(handle: &str, local: bool, corrnr: &str) -> Reply {
    let flag = if local { "X" } else { "" };
    let body = format!(
        r#"<DATA><LOCK_HANDLE>{handle}</LOCK_HANDLE><CORRNR>{corrnr}</CORRNR><IS_LOCAL>{flag}</IS_LOCAL></DATA>"#
    );
    ok(body)
}

fn open_request(tr: &str, status: &str, owner: &str) -> Reply {
    let no_strkorr: Option<&str> = None;
    ok(common::preview(&[
        ("TRKORR", &[Some(tr)]),
        ("STRKORR", &[no_strkorr]),
        ("TRFUNCTION", &[Some("K")]),
        ("TRSTATUS", &[Some(status)]),
        ("AS4USER", &[Some(owner)]),
    ]))
}

fn e070_rows(rows: &[(&str, &str)]) -> Reply {
    let trkorr: Vec<Option<&str>> = rows.iter().map(|row| Some(row.0)).collect();
    let strkorr: Vec<Option<&str>> = rows.iter().map(|row| Some(row.1)).collect();
    ok(common::preview(&[
        ("TRKORR", &trkorr),
        ("STRKORR", &strkorr),
    ]))
}

fn e071_rows(rows: &[(&str, &str, &str)]) -> Reply {
    let pgmid: Vec<Option<&str>> = rows.iter().map(|row| Some(row.0)).collect();
    let object: Vec<Option<&str>> = rows.iter().map(|row| Some(row.1)).collect();
    let names: Vec<Option<&str>> = rows.iter().map(|row| Some(row.2)).collect();
    ok(common::preview(&[
        ("PGMID", &pgmid),
        ("OBJECT", &object),
        ("OBJ_NAME", &names),
    ]))
}

fn proof_steps(e070: Reply, e071: Reply) -> Vec<Reply> {
    let mut replies = long_texts(&[]);
    replies.extend(statement("E070", e070));
    replies.extend(statement("E071", e071));
    replies
}

fn recording_steps(e070: Reply, e071: Reply) -> Vec<Reply> {
    let mut replies = statement("E070", e070);
    replies.extend(statement("E071", e071));
    replies
}

fn a_replies(live: &str) -> Vec<Reply> {
    let mut r = vec![ok(live)];
    r.extend(lookup_ok_for_one());
    r
}

fn b_replies(lock: Reply, live: &str) -> Vec<Reply> {
    let mut r = vec![lock, ok(live)];
    r.extend(lookup_ok_for_one());
    r.push(ok(""));
    r
}

fn b_write_replies(lock: Reply, live: &str, put: Reply, back: Reply) -> Vec<Reply> {
    let mut r = vec![lock, ok(live)];
    r.extend(lookup_ok_for_one());
    r.push(put);
    r.push(back);
    r.push(ok(""));
    r
}

fn long_texts(rows: &[(&str, &str, &str, &str)]) -> Vec<Reply> {
    statement("DOKIL", dokil_rows(rows))
}

fn lookup_with(changed: bool, rows: &[(&str, &str, &str, &str)]) -> Vec<Reply> {
    let mut r = Vec::new();
    r.extend(statement("T100", empty(&["MSGNR", "SPRSL"])));
    if changed {
        r.extend(statement("T100U", empty(&["MSGNR", "SELFDEF"])));
    }
    r.extend(long_texts(rows));
    r
}

fn deleted_lookup(rows: &[(&str, &str, &str, &str)]) -> Vec<Reply> {
    let mut r = lookup_with(false, rows);
    r.extend(statement(
        "DOKIL",
        empty(&["OBJECT", "ID", "LANGU", "DOKSTATE", "SELFDEF"]),
    ));
    r
}

fn deleted_other_id_lookup() -> Vec<Reply> {
    let mut r = lookup_with(false, &[]);
    r.extend(statement(
        "DOKIL",
        ok(common::preview(&[
            ("OBJECT", &[Some("ZMSG001")]),
            ("ID", &[Some("Z1")]),
            ("LANGU", &[Some("E")]),
            ("DOKSTATE", &[Some("A")]),
            ("SELFDEF", &[Some("")]),
        ])),
    ));
    r
}

fn deploy_call(
    rig: &mut Rig,
    file: &ParsedFile,
    backend: Option<BackendKind>,
    tr: Option<&str>,
) -> Exit {
    let connection = connect(rig);
    deploy(&connection, &mut rig.fake, backend, "ZMSG", file, None, tr)
}

fn rfc_deploy(live: &str, file: &ParsedFile, b: Vec<Reply>) -> (Rig, Exit) {
    let mut rig = make_rig("{}");
    rig.rfc_replies(a_replies(live));
    rig.rfc_replies(b);
    let exit = deploy_call(&mut rig, file, Some(BackendKind::RfcSadt), None);
    (rig, exit)
}

fn logged(rig: &Rig) -> Vec<Request> {
    rig.fake.log.calls.borrow().clone()
}

fn assert_exit(exit: &Exit, code: i32, stderr: &str) {
    assert_eq!(exit.code, code, "{exit:?}");
    assert_eq!(exit.stderr, stderr, "{exit:?}");
}

fn has(calls: &[Request], part: &str) -> bool {
    calls.iter().any(|call| call.uri.contains(part))
}

fn simulate_replies(rig: &mut Rig, live: &str) {
    rig.adt(ok(live));
    let mut replies = vec![ok(live)];
    replies.extend(lookup_ok_for_one());
    rig.adt_replies(replies);
}

#[allow(clippy::too_many_arguments)]
fn deploy_replies(
    rig: &mut Rig,
    live: &str,
    lock: Reply,
    request: Option<Reply>,
    put: Reply,
    back: Reply,
    proof: Vec<Reply>,
) {
    rig.adt(ok(live));
    let mut replies = vec![ok(live)];
    replies.extend(lookup_ok_for_one());
    rig.adt_replies(replies);
    rig.adt_replies(b_write_replies(lock, live, put, back));
    if let Some(request) = request {
        rig.adt(request);
    }
    rig.adt_replies(proof);
}

fn many_live(count: usize) -> String {
    let messages: String = (0..count)
        .map(|number| flagged(&format!("{number:03}"), &format!("Old {number}"), "false"))
        .collect();
    reply_xml("ZMSG", "EN", "EN", &messages)
}

fn many_file(count: usize) -> ParsedFile {
    let messages: Vec<FileMessage> = (0..count)
        .map(|number| FileMessage(format!("{number:03}"), format!("New {number}")))
        .collect();
    ParsedFile {
        master_language: "E".to_owned(),
        description: "Text".to_owned(),
        messages,
    }
}

fn changed_replies(count: usize) -> Vec<Reply> {
    let chunks = count.div_ceil(100);
    let mut replies = Vec::new();
    for _ in 0..chunks {
        replies.extend(statement("T100", empty(&["MSGNR", "SPRSL"])));
    }
    replies.extend(statement("T100U", empty(&["MSGNR", "SELFDEF"])));
    for _ in 0..chunks {
        replies.extend(statement(
            "DOKIL",
            empty(&["OBJECT", "LANGU", "DOKSTATE", "SELFDEF"]),
        ));
    }
    replies
}

fn added_replies(count: usize) -> Vec<Reply> {
    let chunks = count.div_ceil(100);
    let mut replies = Vec::new();
    for _ in 0..chunks {
        replies.extend(statement("T100", empty(&["MSGNR", "SPRSL"])));
    }
    for _ in 0..chunks {
        replies.extend(statement(
            "DOKIL",
            empty(&["OBJECT", "LANGU", "DOKSTATE", "SELFDEF"]),
        ));
    }
    replies
}

fn select_count(calls: &[Request]) -> usize {
    calls
        .iter()
        .map(|call| String::from_utf8_lossy(&call.body).into_owned())
        .filter(|body| body.contains("SELECT") && !body.contains("DD02L"))
        .count()
}

fn read_cli(rig: &mut Rig) -> (Exit, PathBuf) {
    let out = rig.out();
    let out_arg = out.to_str().unwrap().to_owned();
    (
        rig.cli(&["read", "MSAG", "ZMSG", &out_arg, "--conn", "DEV_100"]),
        out,
    )
}

fn assert_failed(exit: &Exit, out: &Path, fragments: &[&str]) {
    assert_ne!(exit.code, 0, "{exit:?}");
    assert!(!out.exists(), "{} was written", out.display());
    let text = format!("{}\n{}", exit.stdout, exit.stderr);
    for f in fragments {
        assert!(text.contains(f), "{f:?} missing in {text}");
    }
}

#[test]
fn read_msag_writes_the_file_from_a_second_session_in_the_master_language() {
    let mut rig = make_rig("{}");
    let first = reply_xml("ZMSG", "EN", "DE", &msg("001", "First"));
    let second = reply_xml(
        "ZMSG",
        "DE",
        "DE",
        &[msg("001", "Erste"), msg("002", "Zweite")].join(""),
    );
    rig.adt(ok(&first));
    let mut replies = vec![ok(&second)];
    replies.extend(statement("T100", empty(&["MSGNR"])));
    replies.extend(statement("T100U", empty(&["MSGNR", "SELFDEF"])));
    replies.extend(statement(
        "DOKIL",
        empty(&["OBJECT", "LANGU", "DOKSTATE", "SELFDEF"]),
    ));
    rig.adt_replies(replies);
    let out = rig.out();
    let out_arg = out.to_str().unwrap().to_owned();
    let exit = rig.cli(&["read", "MSAG", "zmsg", &out_arg, "--conn", "DEV_100"]);
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(
        rig.fake.log.adt.borrow().as_slice(),
        &[None, Some("DE".to_owned())]
    );
    assert!(rig.fake.log.rfc.borrow().is_empty());
    let file = rendered(&second);
    assert_eq!(
        fs::read_to_string(&out).unwrap(),
        format!("{}\n", file.lines.join("\n"))
    );
    assert_eq!(
        exit.stdout,
        format!(
            "{} lines -> {out_arg}\nhash {}",
            file.lines.len(),
            file.hash
        )
    );
    assert_eq!(exit.stderr, zero_line());
    let calls = rig.fake.log.calls.borrow();
    assert_eq!(calls.len(), 8);
    assert_eq!(calls[0].method, "GET");
    assert_eq!(calls[0].uri, "/sap/bc/adt/messageclass/zmsg");
    assert_eq!(calls[0].headers["Accept"], "*/*");
    assert_eq!(calls[1].uri, calls[0].uri);
    assert_eq!(rig.fake.log.closes.get(), 2);
}

#[test]
fn rfc_uses_one_session_when_the_logon_language_is_the_master_language() {
    let mut rig = make_rig("{}");
    let mut replies = vec![ok(reply_xml("ZMSG", "EN", "EN", &msg("001", "One")))];
    replies.extend(statement("T100", empty(&["MSGNR"])));
    replies.extend(statement("T100U", empty(&["MSGNR", "SELFDEF"])));
    replies.extend(statement(
        "DOKIL",
        empty(&["OBJECT", "LANGU", "DOKSTATE", "SELFDEF"]),
    ));
    rig.rfc_replies(replies);
    let out = rig.out();
    let out_arg = out.to_str().unwrap().to_owned();
    let exit = rig.cli(&[
        "read",
        "MSAG",
        "ZMSG",
        &out_arg,
        "--conn",
        "DEV_100",
        "--backend",
        "rfc",
    ]);
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(rig.fake.log.rfc.borrow().as_slice(), &["EN"]);
    assert!(rig.fake.log.adt.borrow().is_empty());
    assert_eq!(rig.fake.log.calls.borrow().len(), 7);
    assert_eq!(rig.fake.log.closes.get(), 1);
    assert_eq!(exit.stderr, zero_line());
    assert!(out.exists());
    let mut rig = make_rig("{}");
    rig.rfc(ok(reply_xml("ZMSG", "EN", "DE", "")));
    let mut replies = vec![ok(reply_xml("ZMSG", "DE", "DE", ""))];
    replies.extend(statement("T100", empty(&["MSGNR"])));
    replies.extend(statement("T100U", empty(&["MSGNR", "SELFDEF"])));
    rig.rfc_replies(replies);
    let out = rig.out();
    let out_arg = out.to_str().unwrap().to_owned();
    let exit = rig.cli(&[
        "read",
        "MSAG",
        "ZMSG",
        &out_arg,
        "--conn",
        "DEV_100",
        "--backend",
        "rfc",
    ]);
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(rig.fake.log.rfc.borrow().as_slice(), &["EN", "DE"]);
    assert_eq!(exit.stderr, zero_line());
    assert!(out.exists());
}

#[test]
fn a_wrong_reply_language_or_master_language_or_refused_logon_writes_no_file() {
    let d = || ok(reply_xml("ZMSG", "EN", "DE", ""));
    let cases: Vec<(Reply, Option<Reply>, Vec<&str>, usize)> = vec![
        (
            d(),
            Some(ok(reply_xml("ZMSG", "EN", "DE", ""))),
            vec!["adtcore:language"],
            2,
        ),
        (
            d(),
            Some(ok(reply_xml("ZMSG", "EN", "EN", ""))),
            vec!["master language"],
            2,
        ),
        (
            ok(reply_xml("ZOTHER", "EN", "DE", "")),
            None,
            vec!["adtcore:name", "ZOTHER"],
            1,
        ),
        (
            ok(reply_xml("", "EN", "DE", "")),
            None,
            vec!["adtcore:name"],
            1,
        ),
        (
            d(),
            Some(Ok(Response {
                status: 200,
                headers: BTreeMap::new(),
                body: vec![0xff, 0xfe],
            })),
            vec!["UTF-8"],
            2,
        ),
        (
            ok(reply_xml("ZMSG", "EN", "", "")),
            None,
            vec!["adtcore:masterLanguage"],
            1,
        ),
        (ok(reply_xml("ZMSG", "EN", "XX", "")), None, vec!["XX"], 1),
        (
            d(),
            Some(Ok(Response::text(401, "<exc/>"))),
            vec!["DE", "refused"],
            2,
        ),
    ];
    for (first, second, fragments, sessions) in cases {
        let mut rig = make_rig("{}");
        rig.adt(first);
        if let Some(second) = second {
            rig.adt(second);
        }
        let (exit, out) = read_cli(&mut rig);
        assert_failed(&exit, &out, &fragments);
        assert_eq!(rig.fake.log.adt.borrow().len(), sessions);
    }
    let mut rig = make_rig("{}");
    rig.adt(ok(reply_xml("ZMSG", "EN", "DE", "")));
    rig.fake
        .adt
        .push_back(Err(TransportError::Authorization("HTTP 401".into())));
    let (exit, out) = read_cli(&mut rig);
    assert_failed(&exit, &out, &["DE", "refused"]);
    assert_eq!(rig.fake.log.adt.borrow().len(), 2);
}

#[test]
fn an_unknown_message_class_writes_no_file() {
    for first in [
        Ok(Response::text(404, "<exc/>")),
        Ok(Response::text(200, "")),
    ] {
        let mut rig = make_rig("{}");
        rig.adt(first);
        let (exit, out) = read_cli(&mut rig);
        assert_failed(&exit, &out, &["does not exist", "ZMSG"]);
        assert_eq!(rig.fake.log.adt.borrow().len(), 1);
        assert_eq!(rig.fake.log.closes.get(), 1);
    }
}

#[test]
fn the_source_options_are_refused_before_connect_for_msag() {
    let cases: [(&[&str], &str); 8] = [
        (&["--lines", "1-2"], "--lines does not apply to MSAG"),
        (&["--include", "CCIMP"], "--include is only valid for CLAS"),
        (&["--fugr", "ZFG"], "--fugr is only valid for FUNC"),
        (&["--main", "ZPROG"], "--main is only valid for PROG"),
        (&["--owner", "PROG"], "--owner applies only to TEXT"),
        (
            &["--version", "00001"],
            "--version applies only to PROG, FUNC, CLAS and INTF",
        ),
        (
            &["--version", "00001", "--diff"],
            "--version applies only to PROG, FUNC, CLAS and INTF",
        ),
        (&["--diff"], "--version"),
    ];
    for (extra, fragment) in cases {
        let mut rig = make_rig("{}");
        let out = rig.out();
        let out_arg = out.to_str().unwrap().to_owned();
        let mut args = vec!["read", "MSAG", "ZMSG", &out_arg, "--conn", "DEV_100"];
        args.extend_from_slice(extra);
        let exit = rig.cli(&args);
        assert_eq!(exit.code, 2, "{extra:?}: {exit:?}");
        assert!(exit.stderr.contains(fragment), "{extra:?}: {}", exit.stderr);
        assert!(rig.none_opened() && !out.exists());
    }
    let mcp_cases = [
        (json!({"lines": "1-2"}), "--lines does not apply to MSAG"),
        (
            json!({"include": "CCIMP"}),
            "--include is only valid for CLAS",
        ),
        (json!({"fugr": "ZFG"}), "--fugr is only valid for FUNC"),
        (json!({"main": "ZPROG"}), "--main is only valid for PROG"),
        (json!({"owner": "PROG"}), "owner only applies to TEXT"),
    ];
    for (extra, fragment) in mcp_cases {
        let mut rig = make_rig("{}");
        let mut arguments = json!({"conn": "DEV_100", "type": "MSAG", "name": "ZMSG"});
        for (k, v) in extra.as_object().unwrap() {
            arguments[k] = v.clone();
        }
        let result = rig.read(arguments);
        assert!(
            result.is_error && result.text.contains(fragment),
            "{fragment:?} in {}",
            result.text
        );
        assert!(rig.none_opened());
    }
}

#[test]
fn deploy_msag_without_simulate_checks_the_options_and_the_file_before_connect() {
    let mut rig = make_rig("{}");
    let missing = rig.dir.path().join("missing.msag.xml");
    let missing = missing.to_str().unwrap();
    let exit = rig.cli(&["deploy", "MSAG", "ZMSG", missing, "--conn", "DEV_100"]);
    assert_eq!(exit.code, 2, "{exit:?}");
    assert!(
        exit.stderr.starts_with("STOP: cannot read "),
        "{}",
        exit.stderr
    );
    assert!(exit.stderr.contains("missing.msag.xml"), "{}", exit.stderr);
    assert!(rig.none_opened());

    let mut rig = make_rig("{}");
    let path = write_msag(&rig, "zmsg.msag.xml", &msag_xml("ZMSG", "DE", &[]));
    let exit = rig.cli(&[
        "deploy",
        "MSAG",
        "ZMSG",
        &path,
        "--include",
        "CCIMP",
        "--conn",
        "DEV_100",
    ]);
    assert_eq!(exit.code, 2, "{exit:?}");
    assert_eq!(exit.stderr, "STOP: --include is only valid for CLAS");
    assert!(rig.none_opened());
}

#[test]
fn deploy_msag_writes_the_class_and_sends_tr_from_the_command_line() {
    let live = class_with_package("Old");
    let updated = class_with_package("New");
    let file = msag_xml("ZMSG", "EN", &[("001", "New")]);
    let mut rig = make_rig("{}");
    let path = write_msag(&rig, "zmsg.msag.xml", &file);
    rig.rfc_replies(a_replies(&live));
    rig.rfc_replies(b_write_replies(
        lock_reply("h1", false, TR),
        &live,
        ok(""),
        ok(&updated),
    ));
    rig.rfc_replies(vec![open_request(TR, "D", "user")]);
    rig.rfc_replies(proof_steps(
        e070_rows(&[(TR, "")]),
        e071_rows(&[("R3TR", "MSAG", "ZMSG")]),
    ));
    let exit = rig.cli(&[
        "deploy",
        "MSAG",
        "ZMSG",
        &path,
        "--tr",
        TR,
        "--backend",
        "rfc",
        "--conn",
        "DEV_100",
    ]);
    let want = format!(
        "{CHANGED_LINE}\nlive hash {}\ntransport request {TR}\nACTIVE\nhash {}",
        rendered(&live).hash,
        rendered(&updated).hash
    );
    assert_exit(&exit, 0, "");
    assert_eq!(exit.stdout, want);
    let calls = logged(&rig);
    let puts: Vec<&Request> = calls.iter().filter(|call| call.method == "PUT").collect();
    assert_eq!(puts.len(), 1, "{calls:?}");
    assert_eq!(
        puts[0].uri,
        format!("/sap/bc/adt/messageclass/zmsg?lockHandle=h1&corrNr={TR}")
    );
    assert!(has(&calls, "_action=LOCK"));
}

#[test]
fn deploy_msag_passes_base_and_backend_to_the_write() {
    let live = reply_xml("ZMSG", "EN", "EN", &flagged("001", "Old", "false"));
    let file = msag_xml("ZMSG", "EN", &[("001", "New")]);
    let mut rig = make_rig("{}");
    let path = write_msag(&rig, "zmsg.msag.xml", &file);
    rig.rfc(ok(&live));
    let base = "0".repeat(64);
    let exit = rig.cli(&[
        "deploy",
        "MSAG",
        "ZMSG",
        &path,
        "--base",
        &base,
        "--backend",
        "rfc",
        "--conn",
        "DEV_100",
    ]);
    assert_eq!(exit.code, 2, "{exit:?}");
    assert!(
        exit.stderr.starts_with("STOP: live changed"),
        "{}",
        exit.stderr
    );
    assert_eq!(rig.fake.log.rfc.borrow().as_slice(), &["EN"]);
    assert!(rig.fake.log.adt.borrow().is_empty());
    let calls = logged(&rig);
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(!has(&calls, "_action=LOCK"));
    assert!(!has(&calls, "PUT"));
}

#[test]
fn msag_simulate_and_deploy_accept_only_z_and_y_names() {
    let z_live = reply_xml("ZMSG", "EN", "EN", &flagged("001", "Same", "false"));
    let z_file = msag_xml("ZMSG", "EN", &[("001", "Same")]);
    let mut rig = make_rig("{}");
    let path = write_msag(&rig, "zmsg.msag.xml", &z_file);
    rig.rfc(ok(&z_live));
    let exit = rig.cli(&[
        "deploy",
        "MSAG",
        "zmsg",
        &path,
        "--simulate",
        "--backend",
        "rfc",
        "--conn",
        "DEV_100",
    ]);
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stdout, "no changes");
    assert_eq!(rig.fake.log.rfc.borrow().len(), 1);

    let y_live = reply_xml("YMSG", "EN", "EN", &flagged("001", "Same", "false"));
    let y_file = msag_xml("YMSG", "EN", &[("001", "Same")]);
    let mut rig = make_rig("{}");
    let path = write_msag(&rig, "ymsg.msag.xml", &y_file);
    rig.rfc(ok(&y_live));
    let exit = rig.cli(&[
        "deploy",
        "MSAG",
        "YMSG",
        &path,
        "--backend",
        "rfc",
        "--conn",
        "DEV_100",
    ]);
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stdout, "no changes");
    assert_eq!(rig.fake.log.rfc.borrow().len(), 1);

    let refused = "STOP: write and delete accept only Z and Y names: SMSG";
    let source = msag_xml("SMSG", "EN", &[]);
    let mut rig = make_rig("{}");
    let path = write_msag(&rig, "smsg.msag.xml", &source);
    let exit = rig.cli(&[
        "deploy",
        "MSAG",
        "SMSG",
        &path,
        "--simulate",
        "--conn",
        "DEV_100",
    ]);
    assert_eq!(exit.code, 2, "{exit:?}");
    assert_eq!(exit.stdout, "");
    assert_eq!(exit.stderr, refused);
    assert!(rig.none_opened());

    let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
    let result = rig.write(
        "abap_simulate",
        json!({"conn": "DEV_100", "type": "MSAG", "name": "SMSG", "source": source}),
    );
    assert!(result.is_error, "{}", result.text);
    assert_eq!(result.text, refused);
    assert!(rig.none_opened());

    let mut rig = make_rig("{}");
    let exit = rig.cli(&["deploy", "MSAG", "SMSG", &path, "--conn", "DEV_100"]);
    assert_eq!(exit.code, 2, "{exit:?}");
    assert_eq!(exit.stdout, "");
    assert_eq!(exit.stderr, refused);
    assert!(rig.none_opened());
}

#[test]
fn deploy_msag_simulate_refuses_each_foreign_option_before_connect() {
    let cases: [(&[&str], &str); 6] = [
        (&["--tr", "ZREQ"], "--tr does not apply to MSAG"),
        (&["--include", "CCIMP"], "--include is only valid for CLAS"),
        (
            &["--create-include"],
            "--create-include requires CLAS with --include",
        ),
        (&["--fugr", "ZFG"], "--fugr is only valid for FUNC"),
        (&["--main", "ZPROG"], "--main is only valid for PROG"),
        (&["--owner", "PROG"], "--owner applies only to TEXT"),
    ];
    for (extra, fragment) in cases {
        let mut rig = make_rig("{}");
        let path = write_msag(&rig, "zmsg.msag.xml", &msag_xml("ZMSG", "DE", &[]));
        let mut args = vec![
            "deploy",
            "MSAG",
            "ZMSG",
            &path,
            "--simulate",
            "--conn",
            "DEV_100",
        ];
        args.extend_from_slice(extra);
        let exit = rig.cli(&args);
        assert_eq!(exit.code, 2, "{extra:?}: {exit:?}");
        assert!(exit.stderr.contains(fragment), "{extra:?}: {}", exit.stderr);
        assert!(rig.none_opened());
    }
}

#[test]
fn deploy_msag_simulate_refuses_a_bad_name_or_file_before_connect() {
    let mut rig = make_rig("{}");
    let file = write_msag(&rig, "zmsg.msag.xml", &msag_xml("ZMSG", "DE", &[]));
    let missing = rig.dir.path().join("missing.msag.xml");
    let missing = missing.to_str().unwrap();
    let other = write_msag(&rig, "other.msag.xml", &msag_xml("ZOTHER", "DE", &[]));
    let cases: [(&str, &str, &str); 3] = [
        (
            "/NS/ZMSG",
            &file,
            "a namespaced MSAG name is not supported yet: /NS/ZMSG",
        ),
        ("ZMSG", missing, "cannot read"),
        ("ZMSG", &other, r#"T100A ARBGB "ZOTHER" is not ZMSG"#),
    ];
    for (name, path, fragment) in cases {
        let exit = rig.cli(&[
            "deploy",
            "MSAG",
            name,
            path,
            "--simulate",
            "--conn",
            "DEV_100",
        ]);
        assert_eq!(exit.code, 2, "{name}: {exit:?}");
        assert!(exit.stderr.contains(fragment), "{name}: {}", exit.stderr);
        assert!(rig.none_opened());
    }
}

#[test]
fn deploy_msag_simulate_upper_cases_the_name_and_passes_the_result_through() {
    let live = reply_xml("ZMSG", "DE", "DE", &flagged("001", "Old", "false"));
    let file = msag_xml("ZMSG", "DE", &[("001", "New")]);
    let mut rig = make_rig("{}");
    let path = write_msag(&rig, "zmsg.msag.xml", &file);
    rig.adt(ok(&live));
    let mut replies = vec![ok(&live)];
    replies.extend(lookup_ok_for_one());
    rig.adt_replies(replies);
    let exit = rig.cli(&[
        "deploy",
        "MSAG",
        "zmsg",
        &path,
        "--simulate",
        "--conn",
        "DEV_100",
    ]);
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert!(exit.stdout.ends_with("SIMULATED_OK"), "{}", exit.stdout);
    assert!(rig.fake.log.rfc.borrow().is_empty());

    let mut rig = make_rig("{}");
    let path = write_msag(&rig, "zmsg.msag.xml", &file);
    rig.adt(ok(&live));
    rig.adt(ok(&live));
    let base = "0".repeat(64);
    let exit = rig.cli(&[
        "deploy",
        "MSAG",
        "ZMSG",
        &path,
        "--simulate",
        "--base",
        &base,
        "--conn",
        "DEV_100",
    ]);
    assert_eq!(exit.code, 2, "{}", exit.stderr);
    assert!(
        exit.stderr.starts_with("STOP: live changed"),
        "{}",
        exit.stderr
    );

    let live_en = reply_xml("ZMSG", "EN", "EN", &flagged("001", "Old", "false"));
    let same = msag_xml("ZMSG", "EN", &[("001", "Old")]);
    let mut rig = make_rig("{}");
    let path = write_msag(&rig, "zmsg.msag.xml", &same);
    rig.rfc(ok(&live_en));
    let exit = rig.cli(&[
        "deploy",
        "MSAG",
        "ZMSG",
        &path,
        "--simulate",
        "--backend",
        "rfc",
        "--conn",
        "DEV_100",
    ]);
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stdout, "no changes");
    assert!(rig.fake.log.adt.borrow().is_empty());
    assert_eq!(rig.fake.log.rfc.borrow().as_slice(), &["EN"]);
}

#[test]
fn msag_is_refused_by_every_other_command_and_write_tool() {
    let cli_cases: [(&[&str], &str); 2] = [
        (&["versions", "MSAG", "ZMSG", "--conn", "DEV_100"], "MSAG"),
        (&["activate", "MSAG/N:ZMSG", "--conn", "DEV_100"], "MSAG/N"),
    ];
    for (args, fragment) in cli_cases {
        let mut rig = make_rig("{}");
        let exit = rig.cli(args);
        assert_eq!(exit.code, 2, "{args:?}: {exit:?}");
        assert!(exit.stderr.contains(fragment), "{args:?}: {}", exit.stderr);
        assert!(rig.none_opened());
    }
    let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
    let mut kind = |tool: &str, extra: Value| {
        let mut a = json!({"conn": "DEV_100", "type": "MSAG", "name": "ZMSG"});
        for (k, v) in extra.as_object().unwrap() {
            a[k] = v.clone();
        }
        rig.write(tool, a)
    };
    for (tool, extra) in [
        (
            "abap_activate_simulate",
            json!({"objects": ["MSAG/N:ZMSG"]}),
        ),
        (
            "abap_activate",
            json!({"objects": ["MSAG/N:ZMSG"], "plan_token": "t"}),
        ),
    ] {
        let result = kind(tool, extra);
        assert!(result.is_error, "{tool}: {}", result.text);
    }
    assert!(rig.none_opened());
}

#[test]
fn abap_read_source_reads_msag_without_the_write_tools_with_the_cli_hash() {
    let first = reply_xml("ZMSG", "EN", "DE", &msg("001", "First"));
    let second = reply_xml("ZMSG", "DE", "DE", &msg("001", "Erste"));
    let expected = rendered(&second);
    let mut mcp_rig = make_rig("{}");
    mcp_rig.adt(ok(&first));
    let mut replies = vec![ok(&second)];
    replies.extend(statement("T100", empty(&["MSGNR"])));
    replies.extend(statement("T100U", empty(&["MSGNR", "SELFDEF"])));
    replies.extend(statement(
        "DOKIL",
        empty(&["OBJECT", "LANGU", "DOKSTATE", "SELFDEF"]),
    ));
    mcp_rig.adt_replies(replies.clone());
    let arguments = json!({"conn": "DEV_100", "type": "MSAG", "name": "zmsg"});
    let result = mcp_rig.read(arguments.clone());
    assert!(!result.is_error, "{}", result.text);
    assert_eq!(result.structured["source"], expected.lines.join("\n"));
    assert_eq!(result.structured["hash"], expected.hash);
    assert_eq!(result.structured["lines"], expected.lines.len());
    assert_eq!(result.structured["status"], "ACTIVE");
    assert_eq!(result.structured["partial"], false);
    assert!(
        result.structured["notes"]
            .as_str()
            .unwrap()
            .contains(&zero_line())
    );
    assert_eq!(
        mcp_rig.fake.log.adt.borrow().as_slice(),
        &[None, Some("DE".to_owned())]
    );
    assert!(!holds_slot("abap_read_source", arguments.as_object()));
    let tools = tool_list(false);
    assert!(tools.iter().any(|tool| tool["name"] == "abap_read_source"));
    assert!(tools.iter().all(|tool| tool["name"] != "abap_deploy"));
    let mut cli_rig = make_rig("{}");
    cli_rig.adt(ok(&first));
    cli_rig.adt_replies(replies);
    let out = cli_rig.out();
    let out_arg = out.to_str().unwrap().to_owned();
    let exit = cli_rig.cli(&["read", "MSAG", "ZMSG", &out_arg, "--conn", "DEV_100"]);
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert!(exit.stdout.contains(&expected.hash), "{}", exit.stdout);
    assert_eq!(exit.stderr, zero_line());
    assert_eq!(
        fs::read_to_string(&out).unwrap(),
        format!("{}\n", expected.lines.join("\n"))
    );
}

#[test]
fn read_msag_counts_what_the_file_leaves_out() {
    let mut rig = make_rig("{}");
    let first = reply_xml("ZMSG", "EN", "DE", &msg("001", "First"));
    let messages = [
        msg("001", "Erste"),
        msg("002", "Zweite"),
        msg("003", "Dritte"),
    ]
    .join("");
    let second = reply_xml("ZMSG", "DE", "DE", &messages);
    rig.adt(ok(&first));
    let mut replies = vec![ok(&second)];
    replies.extend(statement("T100", t100_rows(&["001", "001", "009", "DEE"])));
    replies.extend(statement(
        "T100U",
        t100u_rows(&[("001", "X"), ("002", " "), ("009", "X")]),
    ));
    let dokil = [
        ("ZMSG002", "E", "A", "X"),
        ("ZMSG002", "D", "N", ""),
        ("ZMSG001", "E", "A", ""),
        ("ZMSG003", "D", "N", ""),
    ];
    replies.extend(statement("DOKIL", dokil_rows(&dokil)));
    rig.adt_replies(replies);
    let out = rig.out();
    let out_arg = out.to_str().unwrap().to_owned();
    let exit = rig.cli(&["read", "MSAG", "ZMSG", &out_arg, "--conn", "DEV_100"]);
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stderr, w_line("1", "1", "2", "2", "1"));
    let file = rendered(&second);
    let written = fs::read_to_string(&out).unwrap();
    assert_eq!(written, format!("{}\n", file.lines.join("\n")));
    let calls = rig.fake.log.calls.borrow();
    assert_eq!(calls.len(), 8);
    let all: Vec<String> = calls
        .iter()
        .map(|call| {
            String::from_utf8_lossy(&call.body)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    let all = all.join("\n");
    assert!(all.contains("SELECT DISTINCT MSGNR FROM T100 WHERE ARBGB = 'ZMSG' AND SPRSL <> 'D'"));
    assert!(all.contains("SELECT MSGNR, SELFDEF FROM T100U WHERE ARBGB = 'ZMSG'"));
    assert!(all.contains("SELECT OBJECT, LANGU, DOKSTATE, SELFDEF FROM DOKIL WHERE ID = 'NA' AND TYP = 'E' AND OBJECT IN ( 'ZMSG001', 'ZMSG002', 'ZMSG003' )"));
}

#[test]
fn an_unknown_select_reads_not_checked_and_still_writes_the_file() {
    let first = reply_xml("ZMSG", "EN", "DE", &msg("001", "First"));
    let second = reply_xml("ZMSG", "DE", "DE", &msg("001", "Erste"));
    let file = rendered(&second);
    let run = |rig: &mut Rig, replies: Vec<Reply>| {
        rig.adt(ok(&first));
        rig.adt_replies(replies);
        let out = rig.out();
        let out_arg = out.to_str().unwrap().to_owned();
        let exit = rig.cli(&["read", "MSAG", "ZMSG", &out_arg, "--conn", "DEV_100"]);
        assert_eq!(exit.code, 0, "{}", exit.stderr);
        let written = fs::read_to_string(&out).unwrap();
        assert_eq!(written, format!("{}\n", file.lines.join("\n")));
        exit
    };
    // A denied table: T100 is refused before any request.
    let mut rig = make_rig(r#"{"read_table_denied":["T100"]}"#);
    let mut replies = vec![ok(&second)];
    replies.extend(statement("T100U", t100u_rows(&[("001", "X")])));
    replies.extend(statement("DOKIL", dokil_rows(&[("ZMSG001", "E", "A", "")])));
    let exit = run(&mut rig, replies);
    assert_eq!(
        exit.stderr,
        w_line("not checked", "not checked", "1", "1", "not checked")
    );

    // A failed reply: T100U answers HTTP 500.
    let mut rig = make_rig("{}");
    let mut replies = vec![ok(&second)];
    replies.extend(statement("T100", t100_rows(&["001"])));
    replies.extend(statement("T100U", Ok(Response::text(500, "<exc/>"))));
    replies.extend(statement("DOKIL", dokil_rows(&[("ZMSG001", "E", "A", "")])));
    let exit = run(&mut rig, replies);
    assert_eq!(exit.stderr, w_line("1", "0", "not checked", "1", "0"));

    // 5000 rows: the T100 statement reached its row limit.
    let mut rig = make_rig("{}");
    let many: Vec<Option<&str>> = vec![Some("001"); 5000];
    let mut replies = vec![ok(&second)];
    replies.extend(statement("T100", ok(common::preview(&[("MSGNR", &many)]))));
    replies.extend(statement("T100U", t100u_rows(&[("001", " ")])));
    replies.extend(statement(
        "DOKIL",
        dokil_rows(&[("ZMSG001", "E", "A", "X")]),
    ));
    let exit = run(&mut rig, replies);
    assert_eq!(
        exit.stderr,
        w_line("not checked", "not checked", "1", "1", "not checked")
    );
}

#[test]
fn a_lost_reply_sends_no_further_statement() {
    for error in [
        TransportError::PreSendConnectivity("down".into()),
        TransportError::PostSendUncertain("lost".into()),
    ] {
        let mut rig = make_rig("{}");
        let first = reply_xml("ZMSG", "EN", "DE", &msg("001", "First"));
        let second = reply_xml("ZMSG", "DE", "DE", &msg("001", "Erste"));
        rig.adt(ok(&first));
        rig.adt_replies(vec![ok(&second), Err(error)]);
        let out = rig.out();
        let out_arg = out.to_str().unwrap().to_owned();
        let exit = rig.cli(&["read", "MSAG", "ZMSG", &out_arg, "--conn", "DEV_100"]);
        assert_eq!(exit.code, 0, "{}", exit.stderr);
        assert_eq!(
            exit.stderr,
            w_line(
                "not checked",
                "not checked",
                "not checked",
                "not checked",
                "not checked"
            )
        );
        let file = rendered(&second);
        let written = fs::read_to_string(&out).unwrap();
        assert_eq!(written, format!("{}\n", file.lines.join("\n")));
        assert_eq!(rig.fake.log.calls.borrow().len(), 3);
        assert_eq!(rig.fake.log.closes.get(), 2);
    }
}

#[test]
fn dokil_takes_100_numbers_per_statement() {
    // No message in the file: no DOKIL statement.
    let mut rig = make_rig("{}");
    rig.adt(ok(reply_xml("ZMSG", "EN", "DE", "")));
    let mut replies = vec![ok(reply_xml("ZMSG", "DE", "DE", ""))];
    replies.extend(statement("T100", empty(&["MSGNR"])));
    replies.extend(statement("T100U", empty(&["MSGNR", "SELFDEF"])));
    rig.adt_replies(replies);
    let out = rig.out();
    let out_arg = out.to_str().unwrap().to_owned();
    let exit = rig.cli(&["read", "MSAG", "ZMSG", &out_arg, "--conn", "DEV_100"]);
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stderr, zero_line());
    assert_eq!(rig.fake.log.calls.borrow().len(), 6);
    let calls = rig.fake.log.calls.borrow();
    assert!(
        calls
            .iter()
            .all(|call| !String::from_utf8_lossy(&call.body).contains("DOKIL"))
    );

    // 101 messages: one DOKIL statement of 100 numbers and one of 1.
    let mut rig = make_rig("{}");
    let messages: String = (1..=101)
        .map(|number| msg(&format!("{number:03}"), "Text"))
        .collect();
    rig.adt(ok(reply_xml("ZMSG", "EN", "DE", "")));
    let mut replies = vec![ok(reply_xml("ZMSG", "DE", "DE", &messages))];
    replies.extend(statement("T100", empty(&["MSGNR"])));
    replies.extend(statement("T100U", empty(&["MSGNR", "SELFDEF"])));
    replies.extend(statement(
        "DOKIL",
        empty(&["OBJECT", "LANGU", "DOKSTATE", "SELFDEF"]),
    ));
    replies.extend(statement(
        "DOKIL",
        empty(&["OBJECT", "LANGU", "DOKSTATE", "SELFDEF"]),
    ));
    rig.adt_replies(replies);
    let out = rig.out();
    let out_arg = out.to_str().unwrap().to_owned();
    let exit = rig.cli(&["read", "MSAG", "ZMSG", &out_arg, "--conn", "DEV_100"]);
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stderr, zero_line());
    let calls = rig.fake.log.calls.borrow();
    assert_eq!(calls.len(), 10);
    let dokil: Vec<String> = calls
        .iter()
        .map(|call| String::from_utf8_lossy(&call.body).into_owned())
        .filter(|body| body.starts_with("SELECT OBJECT, LANGU, DOKSTATE, SELFDEF FROM DOKIL"))
        .collect();
    assert_eq!(dokil.len(), 2);
    assert_eq!(dokil[0].matches("'ZMSG").count(), 100);
    assert!(dokil[0].contains("'ZMSG001'"), "{}", dokil[0]);
    assert!(dokil[0].contains("'ZMSG100'"), "{}", dokil[0]);
    assert!(!dokil[0].contains("'ZMSG101'"), "{}", dokil[0]);
    assert_eq!(dokil[1].matches("'ZMSG").count(), 1);
    assert!(dokil[1].contains("'ZMSG101'"), "{}", dokil[1]);
}

#[test]
fn the_dokil_select_for_deletions_has_no_id_or_typ_filter() {
    let numbers = vec!["001".to_owned(), "002".to_owned()];
    let deletion = dokil_select("ZMSG", &numbers, true);
    assert_eq!(
        deletion,
        "SELECT object, id, langu, dokstate, selfdef FROM dokil WHERE object IN ('ZMSG001', 'ZMSG002')"
    );
    assert_eq!(
        dokil_select("ZMSG", &numbers, false),
        "SELECT object, langu, dokstate, selfdef FROM dokil WHERE id = 'NA' AND typ = 'E' AND object IN ('ZMSG001', 'ZMSG002')"
    );
}

#[test]
fn an_adt_http_reply_in_another_language_names_the_master_language() {
    let first = reply_xml("ZMSG", "EN", "PL", &msg("001", "One"));
    let second = reply_xml("ZMSG", "EN", "PL", &msg("001", "One"));
    let mut rig = make_rig("{}");
    rig.adt(ok(&first));
    rig.adt(ok(&second));
    let (exit, out) = read_cli(&mut rig);
    assert_failed(
        &exit,
        &out,
        &[
            "adtcore:language \"EN\" != PL",
            "the system did not answer in the master language PL, which may not be installed there",
        ],
    );
    assert_eq!(rig.fake.log.adt.borrow().len(), 2);

    let mut rig = make_rig("{}");
    rig.rfc(ok(&first));
    rig.rfc(ok(&second));
    let out = rig.out();
    let out_arg = out.to_str().unwrap().to_owned();
    let exit = rig.cli(&[
        "read",
        "MSAG",
        "ZMSG",
        &out_arg,
        "--conn",
        "DEV_100",
        "--backend",
        "rfc",
    ]);
    assert_failed(&exit, &out, &["adtcore:language \"EN\" != PL"]);
    assert!(
        !exit.stderr.contains("may not be installed"),
        "{}",
        exit.stderr
    );
    assert_eq!(rig.fake.log.rfc.borrow().as_slice(), &["EN", "PL"]);
}

#[test]
fn a_simulate_with_changes_prints_the_report_the_live_hash_and_simulated_ok() {
    let mut rig = make_rig("{}");
    let live = reply_xml("ZMSG", "DE", "DE", &flagged("001", "Old", "false"));
    let file = parsed("D", "Text", &[("001", "New")]);
    let exit = simulate_http(&mut rig, &live, &file, lookup_ok_for_one(), None);
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(
        exit.stdout.lines().collect::<Vec<_>>(),
        vec![
            r#"changed 001: "Old" -> "New""#,
            &format!("live hash {}", rendered(&live).hash),
            "SIMULATED_OK",
        ]
    );
    assert!(exit.stderr.is_empty(), "{}", exit.stderr);
}

#[test]
fn a_simulate_without_changes_says_so_and_sends_no_select() {
    let mut rig = make_rig("{}");
    let live = reply_xml("ZMSG", "DE", "DE", &flagged("001", "Same", "false"));
    let file = parsed("D", "Text", &[("001", "Same")]);
    let exit = simulate_http(&mut rig, &live, &file, Vec::new(), None);
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stdout, "no changes");
    assert!(exit.stderr.is_empty(), "{}", exit.stderr);
    let calls = rig.fake.log.calls.borrow();
    assert_eq!(calls.len(), 2);
    assert!(
        calls
            .iter()
            .all(|call| !String::from_utf8_lossy(&call.body).contains("SELECT"))
    );
}

#[test]
fn a_refused_number_is_listed_after_the_report_without_simulated_ok() {
    let mut rig = make_rig("{}");
    let live = reply_xml("ZMSG", "DE", "DE", &flagged("001", "Old", "false"));
    let file = parsed("D", "Text", &[]);
    let exit = simulate_http(&mut rig, &live, &file, deleted_other_id_lookup(), None);
    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(
        exit.stdout.lines().collect::<Vec<_>>(),
        vec![
            r#"deleted 001: "Old""#,
            "REJECTED: 001: case (f): the delete would remove another object's documentation",
        ]
    );
    assert!(!exit.stdout.contains("SIMULATED_OK"));
    assert!(!exit.stdout.contains(&rendered(&live).hash));
    assert!(exit.stderr.is_empty(), "{}", exit.stderr);
    assert!(!has(&logged(&rig), "_action=LOCK"));
}

#[test]
fn simulate_msag_refuses_a_runner_text_the_payload_refuses() {
    for text in ["Tab\there", "Del\u{007f}here", "Sep\u{2028}here"] {
        let live = reply_xml("ZMSG", "EN", "EN", &flagged("001", "Old", "false"));
        let file = msag_xml("ZMSG", "EN", &[("001", text), ("002", "Add\there")]);
        let mut rig = make_rig("{}");
        rig.adt(ok(&live));
        let mut replies = vec![ok(&live)];
        replies.extend(statement("T100", empty(&["MSGNR", "SPRSL"])));
        replies.extend(statement("T100U", t100u_rows(&[("001", "1")])));
        replies.extend(statement("DOKIL", dokil_rows(&[])));
        rig.adt_replies(replies);
        let source = file.replace('\t', "&#9;");
        let path = write_msag(&rig, "zmsg.msag.xml", &source);
        let exit = rig.cli(&[
            "deploy",
            "MSAG",
            "zmsg",
            &path,
            "--simulate",
            "--conn",
            "DEV_100",
        ]);
        assert_eq!(exit.code, 1, "{text:?}: {exit:?}");
        let lines: Vec<&str> = exit.stdout.lines().collect();
        assert!(
            lines.contains(&"REJECTED: 001: the text holds a control character or line break, which the temporary class cannot write"),
            "{text:?}: {lines:?}"
        );
        assert!(
            !lines.iter().any(|line| line.starts_with("REJECTED: 002")),
            "{text:?}: {lines:?}"
        );
        assert!(
            !exit.stdout.contains("SIMULATED_OK"),
            "{text:?}: {}",
            exit.stdout
        );
        assert!(
            !exit.stdout.contains("live hash"),
            "{text:?}: {}",
            exit.stdout
        );
        assert!(exit.stderr.is_empty(), "{text:?}: {}", exit.stderr);
    }
}

#[test]
fn a_plan_error_is_one_rejected_line_and_sends_no_select() {
    let mut rig = make_rig("{}");
    let live = reply_xml("ZMSG", "DE", "DE", "");
    let file = parsed("E", "Text", &[]);
    let exit = simulate_http(&mut rig, &live, &file, Vec::new(), None);
    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert!(exit.stdout.is_empty(), "{}", exit.stdout);
    assert_eq!(
        exit.stderr,
        r#"REJECTED: MASTERLANG "E" does not match the live master language "DE" (key D)"#
    );
    let calls = rig.fake.log.calls.borrow();
    assert_eq!(calls.len(), 2);
    assert!(
        calls
            .iter()
            .all(|call| !String::from_utf8_lossy(&call.body).contains("SELECT"))
    );
}

#[test]
fn a_base_that_is_not_the_live_hash_is_refused_before_any_select() {
    let mut rig = make_rig("{}");
    let live = reply_xml("ZMSG", "DE", "DE", &flagged("001", "Old", "false"));
    let file = parsed("D", "Text", &[("001", "New")]);
    let base = "0".repeat(64);
    let exit = simulate_http(&mut rig, &live, &file, Vec::new(), Some(&base));
    assert_eq!(exit.code, 2, "{}", exit.stderr);
    assert!(exit.stdout.is_empty(), "{}", exit.stdout);
    assert_eq!(
        exit.stderr,
        format!(
            "STOP: live changed: live hash {} != --base {base} (--base takes the hash that read \
             prints, not the sha256 of a file)",
            rendered(&live).hash
        )
    );
    let calls = rig.fake.log.calls.borrow();
    assert_eq!(calls.len(), 2);
    assert!(
        calls
            .iter()
            .all(|call| !String::from_utf8_lossy(&call.body).contains("SELECT"))
    );
}

#[test]
fn an_unknown_select_shows_no_report() {
    let live = reply_xml("ZMSG", "DE", "DE", &flagged("001", "Old", "false"));
    let file = parsed("D", "Text", &[("001", "New")]);

    let mut rig = make_rig(r#"{"read_table_denied":["T100"]}"#);
    let exit = simulate_http(&mut rig, &live, &file, Vec::new(), None);
    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert!(exit.stdout.is_empty(), "{}", exit.stdout);
    assert_eq!(
        exit.stderr,
        "REJECTED: T100: table T100 is on the read_table_denied list"
    );
    assert_eq!(rig.fake.log.calls.borrow().len(), 2);

    let mut rig = make_rig("{}");
    let replies = statement("T100", Ok(Response::text(500, "<exc/>")));
    let exit = simulate_http(&mut rig, &live, &file, replies, None);
    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert!(exit.stdout.is_empty(), "{}", exit.stdout);
    assert!(
        exit.stderr.starts_with("REJECTED: T100: "),
        "{}",
        exit.stderr
    );
    assert_eq!(exit.stderr.lines().count(), 1, "{}", exit.stderr);
}

#[test]
fn over_rfc_twelve_statements_run_every_select() {
    let mut rig = make_rig("{}");
    let live = many_live(0);
    let file = many_file(600);
    let mut replies = vec![ok(&live)];
    replies.extend(added_replies(600));
    rig.rfc_replies(replies);
    let connection = connect(&rig);
    let exit = simulate(
        &connection,
        &mut rig.fake,
        Some(BackendKind::RfcSadt),
        "ZMSG",
        &file,
        None,
    );
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert!(exit.stdout.ends_with("SIMULATED_OK"), "{}", exit.stdout);
    assert_eq!(select_count(&rig.fake.log.calls.borrow()), 12);
    assert_eq!(rig.fake.log.rfc.borrow().as_slice(), &["EN"]);
    assert_eq!(rig.fake.log.closes.get(), 1);
}

#[test]
fn over_rfc_the_thirteenth_statement_stops_before_any_select_also_after_the_http_fallback() {
    let live = many_live(501);
    let file = many_file(501);
    let expected = "REJECTED: the change needs 13 SELECT statements, one SAP session takes 12: change fewer messages at a time";

    let mut rig = make_rig("{}");
    rig.rfc_replies(vec![ok(&live)]);
    let connection = connect(&rig);
    let exit = simulate(
        &connection,
        &mut rig.fake,
        Some(BackendKind::RfcSadt),
        "ZMSG",
        &file,
        None,
    );
    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert!(exit.stdout.is_empty(), "{}", exit.stdout);
    assert_eq!(exit.stderr, expected);
    assert_eq!(rig.fake.log.calls.borrow().len(), 1);

    let mut rig = make_rig("{}");
    rig.fake
        .adt
        .push_back(Err(TransportError::PreSendConnectivity("down".into())));
    rig.rfc_replies(vec![ok(&live)]);
    let connection = connect(&rig);
    let exit = simulate(&connection, &mut rig.fake, None, "ZMSG", &file, None);
    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert!(exit.stdout.is_empty(), "{}", exit.stdout);
    assert!(exit.stderr.contains(expected), "{}", exit.stderr);
    assert!(
        exit.stderr.contains("falling back to RFC SADT"),
        "{}",
        exit.stderr
    );
    let calls = rig.fake.log.calls.borrow();
    assert_eq!(calls.len(), 1);
    assert!(!String::from_utf8_lossy(&calls[0].body).contains("SELECT"));
    assert_eq!(rig.fake.log.rfc.borrow().as_slice(), &["EN"]);
}

#[test]
fn over_stateful_http_the_limit_is_twelve_statements() {
    let mut rig = make_rig("{}");
    let live = many_live(0);
    let file = many_file(600);
    rig.adt_replies_stateful(vec![ok(&live)], Some(true));
    let mut replies = vec![ok(&live)];
    replies.extend(added_replies(600));
    rig.adt_replies_stateful(replies, Some(true));
    let connection = connect(&rig);
    let exit = simulate(&connection, &mut rig.fake, None, "ZMSG", &file, None);
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert!(exit.stdout.ends_with("SIMULATED_OK"), "{}", exit.stdout);
    assert_eq!(select_count(&rig.fake.log.calls.borrow()), 12);

    let expected = "REJECTED: the change needs 13 SELECT statements, one SAP session takes 12: change fewer messages at a time";
    let mut rig = make_rig("{}");
    let live = many_live(501);
    let file = many_file(501);
    rig.adt_replies_stateful(vec![ok(&live)], Some(true));
    rig.adt_replies_stateful(vec![ok(&live)], Some(true));
    let connection = connect(&rig);
    let exit = simulate(&connection, &mut rig.fake, None, "ZMSG", &file, None);
    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert!(exit.stdout.is_empty(), "{}", exit.stdout);
    assert_eq!(exit.stderr, expected);
    let calls = rig.fake.log.calls.borrow();
    assert_eq!(calls.len(), 2);
    assert_eq!(select_count(&calls), 0);
}

#[test]
fn msag_simulate_over_stateless_http_goes_to_rfc_before_any_select() {
    let live = reply_xml("ZMSG", "EN", "EN", &flagged("001", "Old", "false"));
    let file = parsed("E", "Text", &[("001", "New")]);
    let mut rig = make_rig("{}");
    rig.adt_replies_stateful(vec![ok(&live)], Some(false));
    rig.adt_replies_stateful(vec![ok(&live)], Some(false));
    let mut replies = vec![ok(&live)];
    replies.extend(lookup_ok_for_one());
    rig.rfc_replies(replies);
    let connection = connect(&rig);
    let exit = simulate(&connection, &mut rig.fake, None, "ZMSG", &file, None);
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(
        exit.stdout.lines().collect::<Vec<_>>(),
        vec![
            r#"changed 001: "Old" -> "New""#,
            &format!("live hash {}", rendered(&live).hash),
            "SIMULATED_OK",
        ]
    );
    assert_eq!(exit.stderr, NOTE_RFC_SWITCH);
    assert_eq!(rig.fake.log.rfc.borrow().as_slice(), &["EN"]);
    let calls = rig.fake.log.calls.borrow();
    assert_eq!(calls.len(), 9);
    assert!(calls[..2].iter().all(|call| call.method == "GET"));
    assert_eq!(select_count(&calls[..2]), 0);
    assert_eq!(select_count(&calls), 3);
    drop(calls);

    let live = many_live(501);
    let file = many_file(501);
    let mut rig = make_rig("{}");
    rig.adt_replies_stateful(vec![ok(&live)], Some(false));
    rig.adt_replies_stateful(vec![ok(&live)], Some(false));
    rig.rfc_replies(vec![ok(&live)]);
    let connection = connect(&rig);
    let exit = simulate(&connection, &mut rig.fake, None, "ZMSG", &file, None);
    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert!(exit.stdout.is_empty(), "{}", exit.stdout);
    assert_eq!(
        exit.stderr,
        format!(
            "{NOTE_RFC_SWITCH}\nREJECTED: the change needs 13 SELECT statements, one SAP session takes 12: change fewer messages at a time"
        )
    );
    assert_eq!(rig.fake.log.rfc.borrow().as_slice(), &["EN"]);
    let calls = rig.fake.log.calls.borrow();
    assert_eq!(calls.len(), 3);
    assert!(calls[..2].iter().all(|call| call.method == "GET"));
    assert_eq!(select_count(&calls), 0);
}

#[test]
fn msag_simulate_pinned_or_without_rfc_reports_over_http_with_the_note() {
    let live = reply_xml("ZMSG", "EN", "EN", &flagged("001", "Old", "false"));
    let file = parsed("E", "Text", &[("001", "New")]);
    let base = rendered(&live).hash;
    let cases: [(Option<BackendKind>, Option<&str>, &str); 2] = [
        (Some(BackendKind::AdtHttp), None, NOTE_NEEDS_RFC),
        (None, Some(base.as_str()), NOTE_NEEDS_RFC),
    ];
    for (backend, base_arg, note) in cases {
        let mut rig = make_rig("{}");
        rig.adt_replies_stateful(vec![ok(&live)], Some(false));
        let mut replies = vec![ok(&live)];
        replies.extend(lookup_ok_for_one());
        rig.adt_replies_stateful(replies, Some(false));
        let connection = connect(&rig);
        let exit = simulate(&connection, &mut rig.fake, backend, "ZMSG", &file, base_arg);
        assert_eq!(exit.code, 0, "{}", exit.stderr);
        assert!(exit.stdout.ends_with("SIMULATED_OK"), "{}", exit.stdout);
        assert_eq!(exit.stderr, note);
        assert!(rig.fake.log.rfc.borrow().is_empty());
    }

    let live = many_live(501);
    let file = many_file(501);
    let mut rig = make_rig_rfc("{}", false);
    rig.adt_replies_stateful(vec![ok(&live)], Some(false));
    let mut replies = vec![ok(&live)];
    replies.extend(changed_replies(501));
    rig.adt_replies_stateful(replies, Some(false));
    let connection = connect(&rig);
    let exit = simulate(&connection, &mut rig.fake, None, "ZMSG", &file, None);
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert!(exit.stdout.ends_with("SIMULATED_OK"), "{}", exit.stdout);
    assert_eq!(exit.stderr, NOTE_NO_RFC);
    assert!(rig.fake.log.rfc.borrow().is_empty());
    assert_eq!(select_count(&rig.fake.log.calls.borrow()), 13);
}

#[test]
fn msag_simulate_over_stateless_http_finishes_before_the_rule_without_rfc() {
    let live = reply_xml("ZMSG", "EN", "EN", &flagged("001", "Same", "false"));
    let file = parsed("E", "Text", &[("001", "Same")]);
    let mut rig = make_rig_rfc("{}", false);
    rig.adt_replies_stateful(vec![ok(&live)], Some(false));
    rig.adt_replies_stateful(vec![ok(&live)], Some(false));
    let connection = connect(&rig);
    let exit = simulate(&connection, &mut rig.fake, None, "ZMSG", &file, None);
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stdout, "no changes");
    assert!(exit.stderr.is_empty(), "{}", exit.stderr);
    assert!(rig.fake.log.rfc.borrow().is_empty());
    assert_eq!(rig.fake.log.calls.borrow().len(), 2);
    assert_eq!(select_count(&rig.fake.log.calls.borrow()), 0);

    let live = reply_xml("ZMSG", "EN", "EN", "");
    let file = parsed("D", "Text", &[]);
    let mut rig = make_rig_rfc("{}", false);
    rig.adt_replies_stateful(vec![ok(&live)], Some(false));
    rig.adt_replies_stateful(vec![ok(&live)], Some(false));
    let connection = connect(&rig);
    let exit = simulate(&connection, &mut rig.fake, None, "ZMSG", &file, None);
    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert!(exit.stdout.is_empty(), "{}", exit.stdout);
    assert_eq!(
        exit.stderr,
        r#"REJECTED: MASTERLANG "D" does not match the live master language "EN" (key E)"#
    );
    assert!(rig.fake.log.rfc.borrow().is_empty());
    assert_eq!(rig.fake.log.calls.borrow().len(), 2);
    assert_eq!(select_count(&rig.fake.log.calls.borrow()), 0);
}

#[test]
fn abap_simulate_msag_guards_secrets_on_the_rfc_pass_too() {
    let live_http = reply_xml("ZMSG", "EN", "EN", &flagged("001", "Old", "false"));
    let live_rfc = reply_xml("ZMSG", "EN", "EN", &flagged("001", "secret-pw", "false"));
    let source = msag_xml("ZMSG", "EN", &[("001", "New")]);
    let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
    rig.adt_replies_stateful(vec![ok(&live_http)], Some(false));
    rig.adt_replies_stateful(vec![ok(&live_http)], Some(false));
    rig.rfc_replies(vec![ok(&live_rfc)]);
    let result = rig.write(
        "abap_simulate",
        json!({"conn": "DEV_100", "type": "MSAG", "name": "ZMSG", "source": source}),
    );
    assert!(result.is_error, "{}", result.text);
    assert_eq!(result.text, SECRET_REJECTED);
    assert_eq!(result.structured, json!({"message": SECRET_REJECTED}));
    assert_eq!(rig.fake.log.rfc.borrow().as_slice(), &["EN"]);
    let calls = rig.fake.log.calls.borrow();
    assert_eq!(calls.len(), 3);
    assert_eq!(select_count(&calls), 0);
}

#[test]
fn over_stateless_http_thirteen_statements_pass() {
    let mut rig = make_rig("{}");
    let live = many_live(501);
    let file = many_file(501);
    rig.adt_replies_stateful(vec![ok(&live)], Some(false));
    let mut replies = vec![ok(&live)];
    replies.extend(changed_replies(501));
    rig.adt_replies_stateful(replies, Some(false));
    let connection = connect(&rig);
    let exit = simulate(
        &connection,
        &mut rig.fake,
        Some(BackendKind::AdtHttp),
        "ZMSG",
        &file,
        None,
    );
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert!(exit.stdout.ends_with("SIMULATED_OK"), "{}", exit.stdout);
    assert_eq!(exit.stderr, NOTE_NEEDS_RFC);
    assert!(rig.fake.log.rfc.borrow().is_empty());
    assert_eq!(select_count(&rig.fake.log.calls.borrow()), 13);
}

#[test]
fn abap_simulate_msag_gives_the_cli_report_and_a_plan_token() {
    let live = reply_xml("ZMSG", "DE", "DE", &flagged("001", "Old", "false"));
    let file = msag_xml("ZMSG", "DE", &[("001", "New")]);
    let mut cli_rig = make_rig(r#"{"mcp_write":"token"}"#);
    let path = write_msag(&cli_rig, "zmsg.msag.xml", &file);
    cli_rig.adt(ok(&live));
    let mut replies = vec![ok(&live)];
    replies.extend(lookup_ok_for_one());
    cli_rig.adt_replies(replies);
    let cli = cli_rig.cli(&[
        "deploy",
        "MSAG",
        "zmsg",
        &path,
        "--simulate",
        "--conn",
        "DEV_100",
    ]);
    assert_eq!(cli.code, 0, "{}", cli.stderr);
    assert!(cli.stdout.ends_with("SIMULATED_OK"), "{}", cli.stdout);

    let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
    rig.adt(ok(&live));
    let mut replies = vec![ok(&live)];
    replies.extend(lookup_ok_for_one());
    rig.adt_replies(replies);
    let result = rig.write(
        "abap_simulate",
        json!({
            "conn": "DEV_100", "type": "MSAG", "name": "zmsg", "source": file, "tr": TR,
        }),
    );
    assert!(!result.is_error, "{}", result.text);
    assert_eq!(result.structured["output"], cli.stdout);
    assert_eq!(result.structured["status"], "SIMULATED_OK");
    let token = result.structured["plan_token"]
        .as_str()
        .expect("a plan_token");
    assert!(!token.is_empty());
    assert!(
        result.text.ends_with(&format!("plan_token {token}")),
        "{}",
        result.text
    );
    assert!(
        result.structured["output"]
            .as_str()
            .unwrap()
            .ends_with("SIMULATED_OK")
    );
}

#[test]
fn abap_simulate_msag_gives_no_plan_token_when_a_deploy_cannot_follow() {
    // A refused number.
    let live = reply_xml("ZMSG", "DE", "DE", &flagged("001", "Old", "false"));
    let file = msag_xml("ZMSG", "DE", &[]);
    let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
    rig.adt(ok(&live));
    let mut replies = vec![ok(&live)];
    replies.extend(deleted_other_id_lookup());
    rig.adt_replies(replies);
    let result = rig.write(
        "abap_simulate",
        json!({"conn": "DEV_100", "type": "MSAG", "name": "ZMSG", "source": file}),
    );
    assert!(result.is_error, "{}", result.text);
    assert!(
        result.text.contains(
            "REJECTED: 001: case (f): the delete would remove another object's documentation"
        ),
        "{}",
        result.text
    );
    assert_eq!(result.structured["status"], "REJECTED");
    assert!(result.structured.get("plan_token").is_none());
    assert!(!has(&logged(&rig), "_action=LOCK"));

    // No changes.
    let live = reply_xml("ZMSG", "DE", "DE", &flagged("001", "Same", "false"));
    let file = msag_xml("ZMSG", "DE", &[("001", "Same")]);
    let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
    rig.adt(ok(&live));
    rig.adt_replies(vec![ok(&live)]);
    let result = rig.write(
        "abap_simulate",
        json!({"conn": "DEV_100", "type": "MSAG", "name": "ZMSG", "source": file}),
    );
    assert!(!result.is_error, "{}", result.text);
    assert!(result.structured["status"].is_null());
    assert_eq!(result.structured["output"], "no changes");
    assert!(result.structured.get("plan_token").is_none());

    // Stateless ADT HTTP without an RFC connection: the pass carries a note.
    let live = reply_xml("ZMSG", "DE", "DE", &flagged("001", "Old", "false"));
    let file = msag_xml("ZMSG", "DE", &[("001", "New")]);
    let mut rig = make_rig_rfc(r#"{"mcp_write":"token"}"#, false);
    rig.adt_replies_stateful(vec![ok(&live)], Some(false));
    let mut replies = vec![ok(&live)];
    replies.extend(lookup_ok_for_one());
    rig.adt_replies_stateful(replies, Some(false));
    let result = rig.write(
        "abap_simulate",
        json!({"conn": "DEV_100", "type": "MSAG", "name": "ZMSG", "source": file}),
    );
    assert!(!result.is_error, "{}", result.text);
    assert_eq!(result.structured["status"], "SIMULATED_OK");
    assert!(result.text.contains(NOTE_NO_RFC), "{}", result.text);
    assert!(result.structured.get("plan_token").is_none());

    // A runner text the payload refuses.
    let live = reply_xml("ZMSG", "DE", "DE", &flagged("001", "Old", "false"));
    let source = msag_xml("ZMSG", "DE", &[("001", "Del\u{007f}here")]);
    let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
    rig.adt(ok(&live));
    let mut replies = vec![ok(&live)];
    replies.extend(statement("T100", empty(&["MSGNR", "SPRSL"])));
    replies.extend(statement("T100U", t100u_rows(&[("001", "1")])));
    replies.extend(statement("DOKIL", dokil_rows(&[])));
    rig.adt_replies(replies);
    let result = rig.write(
        "abap_simulate",
        json!({"conn": "DEV_100", "type": "MSAG", "name": "ZMSG", "source": source}),
    );
    assert!(result.is_error, "{}", result.text);
    assert!(result.text.contains("REJECTED: 001:"), "{}", result.text);
    assert_eq!(result.structured["status"], "REJECTED");
    assert!(result.structured.get("plan_token").is_none());
    assert!(!has(&logged(&rig), "_action=LOCK"));
}

#[test]
fn abap_simulate_msag_refuses_an_invalid_tr_before_connect() {
    let source = msag_xml("ZMSG", "DE", &[]);
    let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
    let result = rig.write(
        "abap_simulate",
        json!({
            "conn": "DEV_100", "type": "MSAG", "name": "ZMSG", "source": source,
            "tr": "DEVK 900001",
        }),
    );
    assert!(result.is_error, "{}", result.text);
    assert_eq!(result.text, "STOP: invalid --tr: DEVK 900001");
    assert!(rig.none_opened());
}

#[test]
fn a_msag_ticket_binds_the_call_and_its_confirmation_lists_the_change() {
    let messages = format!(
        "{}{}",
        flagged("001", "Old", "false"),
        flagged("002", "Gone", "false")
    );
    let live = reply_xml("ZMSG", "DE", "DE", &messages);
    let source = msag_xml("ZMSG", "DE", &[("001", "New"), ("003", "New3")]);
    let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
    rig.adt(ok(&live));
    let mut replies = vec![ok(&live)];
    replies.extend(statement("T100", empty(&["MSGNR", "SPRSL"])));
    replies.extend(statement("T100U", empty(&["MSGNR", "SELFDEF"])));
    replies.extend(statement(
        "DOKIL",
        empty(&["OBJECT", "LANGU", "DOKSTATE", "SELFDEF"]),
    ));
    replies.extend(statement(
        "DOKIL",
        empty(&["OBJECT", "ID", "LANGU", "DOKSTATE", "SELFDEF"]),
    ));
    rig.adt_replies(replies);
    let gate = RecordingGate::default();
    let result = rig.write_with_gate(
        gate.clone(),
        "abap_simulate",
        json!({
            "conn": "DEV_100", "type": "MSAG", "name": "zmsg", "source": source.clone(),
            "tr": "devk900001",
        }),
    );
    assert!(!result.is_error, "{}", result.text);
    assert_eq!(result.structured["plan_token"], "tok-1");

    let issued = gate.0.borrow();
    assert_eq!(issued.len(), 1);
    let ticket = &issued[0];
    assert_eq!(ticket.operation, Operation::Deploy);
    assert_eq!(ticket.conn, "DEV_100");
    assert_eq!(
        ticket.fields,
        BTreeMap::from([
            ("type".to_owned(), "MSAG".to_owned()),
            ("name".to_owned(), "ZMSG".to_owned()),
            ("source_sha256".to_owned(), sha256(&source)),
            ("tr".to_owned(), TR.to_owned()),
        ])
    );
    assert_eq!(ticket.backend, Some(BackendKind::AdtHttp));
    assert_eq!(ticket.base.as_deref(), Some(rendered(&live).hash.as_str()));

    let summary = confirmation_summary(&connect(&rig), ticket);
    assert!(
        summary.contains("messages: added 1, changed 1, deleted 1"),
        "{summary}"
    );
    assert!(summary.contains(r#"deleted 002: "Gone""#), "{summary}");
    assert!(!summary.contains("footprint:"), "{summary}");
}

#[test]
fn a_msag_confirmation_of_a_runner_deploy_names_the_temporary_class_footprint() {
    let numbers: Vec<String> = (1..=61).map(|index| format!("{index:03}")).collect();
    let old_texts: Vec<String> = numbers
        .iter()
        .map(|number| format!("old message text {number} {}", "a".repeat(40)))
        .collect();
    let new_texts: Vec<String> = numbers
        .iter()
        .map(|number| format!("new message text {number} {}", "b".repeat(40)))
        .collect();
    let live_messages: String = numbers
        .iter()
        .zip(&old_texts)
        .map(|(number, text)| flagged(number, text, "false"))
        .collect();
    let live = reply_xml("ZMSG", "DE", "DE", &live_messages);
    let rows: Vec<(&str, &str)> = numbers
        .iter()
        .map(String::as_str)
        .zip(new_texts.iter().map(String::as_str))
        .collect();
    let source = msag_xml("ZMSG", "DE", &rows);
    let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
    rig.adt(ok(&live));
    rig.adt_replies(flagged_lookup(&live));
    let gate = RecordingGate::default();
    let result = rig.write_with_gate(
        gate.clone(),
        "abap_simulate",
        json!({
            "conn": "DEV_100", "type": "MSAG", "name": "ZMSG", "source": source,
            "tr": TR,
        }),
    );
    assert!(!result.is_error, "{}", result.text);
    assert_eq!(result.structured["plan_token"], "tok-1");

    let issued = gate.0.borrow();
    assert_eq!(issued.len(), 1);
    let summary = confirmation_summary(&connect(&rig), &issued[0]);
    let footprint = "footprint: a temporary class is created in $TMP and removed after the run";
    assert!(summary.contains("... summary truncated"), "{summary}");
    assert_eq!(summary.matches(footprint).count(), 1, "{summary}");
}

#[test]
fn abap_simulate_msag_status_is_rejected_from_either_stream_and_null_without_changes() {
    // Refused number on stdout.
    let live = reply_xml("ZMSG", "DE", "DE", &flagged("001", "Old", "false"));
    let file = msag_xml("ZMSG", "DE", &[]);
    let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
    rig.adt(ok(&live));
    let mut replies = vec![ok(&live)];
    replies.extend(deleted_other_id_lookup());
    rig.adt_replies(replies);
    let result = rig.write(
        "abap_simulate",
        json!({"conn": "DEV_100", "type": "MSAG", "name": "ZMSG", "source": file}),
    );
    assert!(result.is_error, "{}", result.text);
    assert_eq!(result.structured["status"], "REJECTED");
    assert!(
        result.text.contains(
            "REJECTED: 001: case (f): the delete would remove another object's documentation"
        ),
        "{}",
        result.text
    );
    assert!(!has(&logged(&rig), "_action=LOCK"));

    // Plan error on stderr.
    let live = reply_xml("ZMSG", "DE", "DE", "");
    let file = msag_xml("ZMSG", "EN", &[]);
    let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
    rig.adt(ok(&live));
    rig.adt_replies(vec![ok(&live)]);
    let result = rig.write(
        "abap_simulate",
        json!({"conn": "DEV_100", "type": "MSAG", "name": "ZMSG", "source": file}),
    );
    assert!(result.is_error, "{}", result.text);
    assert_eq!(result.structured["status"], "REJECTED");
    assert!(
        result.text.contains("REJECTED: MASTERLANG"),
        "{}",
        result.text
    );

    // No changes has no status.
    let live = reply_xml("ZMSG", "DE", "DE", &flagged("001", "Same", "false"));
    let file = msag_xml("ZMSG", "DE", &[("001", "Same")]);
    let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
    rig.adt(ok(&live));
    rig.adt_replies(vec![ok(&live)]);
    let result = rig.write(
        "abap_simulate",
        json!({"conn": "DEV_100", "type": "MSAG", "name": "ZMSG", "source": file}),
    );
    assert!(!result.is_error, "{}", result.text);
    assert!(
        result.structured["status"].is_null(),
        "{:?}",
        result.structured
    );
    assert_eq!(result.structured["output"], "no changes");
}

#[test]
fn abap_simulate_msag_refuses_the_thirteenth_statement() {
    let live_messages: String = (0..501)
        .map(|number| flagged(&format!("{number:03}"), &format!("Old {number}"), "false"))
        .collect();
    let live = reply_xml("ZMSG", "DE", "DE", &live_messages);
    let rows: Vec<(String, String)> = (0..501)
        .map(|number| (format!("{number:03}"), format!("New {number}")))
        .collect();
    let row_refs: Vec<(&str, &str)> = rows
        .iter()
        .map(|(number, text)| (number.as_str(), text.as_str()))
        .collect();
    let source = msag_xml("ZMSG", "DE", &row_refs);
    let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
    rig.adt(ok(&live));
    rig.adt_replies(vec![ok(&live)]);
    let result = rig.write(
        "abap_simulate",
        json!({"conn": "DEV_100", "type": "MSAG", "name": "ZMSG", "source": source}),
    );
    assert!(result.is_error, "{}", result.text);
    assert_eq!(result.structured["status"], "REJECTED");
    let expected = "REJECTED: the change needs 13 SELECT statements, one SAP session takes 12: change fewer messages at a time";
    assert!(result.text.contains(expected), "{}", result.text);
    assert!(!result.text.contains("use ADT HTTP"), "{}", result.text);
    let calls = rig.fake.log.calls.borrow();
    assert_eq!(calls.len(), 2);
    assert_eq!(select_count(&calls), 0);
}

#[test]
fn abap_simulate_msag_refuses_each_foreign_argument_before_connect() {
    let source = msag_xml("ZMSG", "DE", &[]);
    let cases: Vec<(&str, Option<Value>)> = vec![
        ("edits", Some(json!([{"old": "a", "new": "b"}]))),
        ("base", Some(json!("abc"))),
        ("include", Some(json!("CCIMP"))),
        ("fugr", Some(json!("ZFG"))),
        ("main", Some(json!("ZPROG"))),
        ("create_include", Some(json!(true))),
        ("lines", Some(json!("1-2"))),
        ("owner", Some(json!("PROG"))),
        ("source", None),
    ];
    for (key, value) in cases {
        let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
        let mut arguments = json!({
            "conn": "DEV_100", "type": "MSAG", "name": "ZMSG", "source": source,
        });
        match value {
            Some(value) => arguments[key] = value,
            None => {
                arguments.as_object_mut().unwrap().remove(key);
            }
        }
        let result = rig.write("abap_simulate", arguments);
        assert!(result.is_error, "{key}: {}", result.text);
        assert!(result.text.starts_with("STOP: "), "{key}: {}", result.text);
        assert!(result.text.contains(key), "{key}: {}", result.text);
        if key == "lines" {
            assert!(result.text.contains("lines"), "{}", result.text);
        }
        assert!(rig.none_opened(), "{key}");
    }
}

#[test]
fn abap_simulate_msag_refuses_a_bad_name_or_file_before_connect() {
    let cases = [
        (
            "/NS/ZMSG",
            msag_xml("ZMSG", "DE", &[]),
            "a namespaced MSAG name is not supported yet: /NS/ZMSG",
        ),
        (
            "ZMSG",
            msag_xml("ZOTHER", "DE", &[]),
            r#"T100A ARBGB "ZOTHER" is not ZMSG"#,
        ),
    ];
    for (name, source, fragment) in cases {
        let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
        let result = rig.write(
            "abap_simulate",
            json!({"conn": "DEV_100", "type": "MSAG", "name": name, "source": source}),
        );
        assert!(result.is_error, "{name}: {}", result.text);
        assert!(result.text.starts_with("STOP: "), "{name}: {}", result.text);
        assert!(result.text.contains(fragment), "{name}: {}", result.text);
        assert!(rig.none_opened(), "{name}");
    }
}

#[test]
fn abap_deploy_msag_writes_the_class_with_the_token_of_the_simulate() {
    let live = class_with_package("Old");
    let updated = class_with_package("New");
    let file = msag_xml("ZMSG", "EN", &[("001", "New")]);
    let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
    simulate_replies(&mut rig, &live);
    deploy_replies(
        &mut rig,
        &live,
        lock_reply("h1", false, TR),
        Some(open_request(TR, "D", "user")),
        ok(""),
        ok(&updated),
        proof_steps(
            e070_rows(&[(TR, "")]),
            e071_rows(&[("R3TR", "MSAG", "ZMSG")]),
        ),
    );
    let arguments = json!({
        "conn": "DEV_100", "type": "MSAG", "name": "ZMSG", "source": file, "tr": TR,
    });
    let (simulated, deployed) = rig.simulate_then_deploy(arguments, |_| {});
    assert!(!simulated.is_error, "{}", simulated.text);
    assert!(simulated.structured["plan_token"].is_string());
    assert!(!deployed.is_error, "{}", deployed.text);
    assert_eq!(deployed.structured["status"], "ACTIVE");
    assert!(deployed.text.contains("ACTIVE"), "{}", deployed.text);
    assert!(
        deployed
            .text
            .contains(&format!("hash {}", rendered(&updated).hash)),
        "{}",
        deployed.text
    );
    let calls = logged(&rig);
    let puts: Vec<&Request> = calls.iter().filter(|call| call.method == "PUT").collect();
    assert_eq!(puts.len(), 1, "{calls:?}");
    assert!(
        puts[0].uri.ends_with(&format!("&corrNr={TR}")),
        "{}",
        puts[0].uri
    );
}

#[test]
fn abap_deploy_msag_refuses_a_token_for_other_arguments_before_connect() {
    let live = class_with_package("Old");
    let file = msag_xml("ZMSG", "EN", &[("001", "New")]);
    let arguments = json!({
        "conn": "DEV_100", "type": "MSAG", "name": "ZMSG", "source": file, "tr": TR,
    });
    for (key, value) in [
        ("source", json!(msag_xml("ZMSG", "EN", &[("001", "Other")]))),
        ("tr", json!("DEVK900002")),
    ] {
        let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
        simulate_replies(&mut rig, &live);
        let (simulated, deployed) = rig.simulate_then_deploy(arguments.clone(), |a| {
            a[key] = value.clone();
        });
        assert!(!simulated.is_error, "{key}: {}", simulated.text);
        assert!(deployed.is_error, "{key}: {}", deployed.text);
        assert!(
            deployed.text.contains("does not match this call"),
            "{key}: {}",
            deployed.text
        );
        assert_eq!(rig.fake.log.adt.borrow().len(), 2, "{key}");
        assert!(rig.fake.log.rfc.borrow().is_empty(), "{key}");
    }
}

#[test]
fn abap_deploy_msag_answers_a_stale_base_without_a_hash() {
    let live = class_with_package("Old");
    let changed = class_with_package("New");
    let file = msag_xml("ZMSG", "EN", &[("001", "New")]);
    let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
    simulate_replies(&mut rig, &live);
    rig.adt(ok(&changed));
    rig.adt(ok(&changed));
    let arguments = json!({
        "conn": "DEV_100", "type": "MSAG", "name": "ZMSG", "source": file,
    });
    let (simulated, deployed) = rig.simulate_then_deploy(arguments, |_| {});
    assert!(!simulated.is_error, "{}", simulated.text);
    assert!(deployed.is_error, "{}", deployed.text);
    assert_eq!(
        deployed.text,
        "STOP: live changed since your read: base does not match"
    );
    assert!(!deployed.text.contains(&rendered(&live).hash));
    assert!(!deployed.text.contains(&rendered(&changed).hash));
    assert!(!has(&logged(&rig), "_action=LOCK"));
    assert!(!logged(&rig).iter().any(|call| call.method == "PUT"));
}

#[test]
fn abap_deploy_msag_answers_a_secret_with_secret_rejected_and_no_lock() {
    let live = class_with_package("Old");
    let secret = class_with_package("secret-pw");
    let file = msag_xml("ZMSG", "EN", &[("001", "New")]);
    let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
    simulate_replies(&mut rig, &live);
    rig.adt(ok(&secret));
    rig.adt(ok(&secret));
    let arguments = json!({
        "conn": "DEV_100", "type": "MSAG", "name": "ZMSG", "source": file,
    });
    let (simulated, deployed) = rig.simulate_then_deploy(arguments, |_| {});
    assert!(!simulated.is_error, "{}", simulated.text);
    assert!(deployed.is_error, "{}", deployed.text);
    assert_eq!(deployed.text, SECRET_REJECTED);
    assert_eq!(deployed.structured, json!({"message": SECRET_REJECTED}));
    assert!(!has(&logged(&rig), "_action=LOCK"));
    assert!(!logged(&rig).iter().any(|call| call.method == "PUT"));
}

#[test]
fn abap_deploy_msag_status_is_rejected_or_partial_from_the_report() {
    let live = class_with_package("Old");
    let file = msag_xml("ZMSG", "EN", &[("001", "New")]);
    let arguments = json!({
        "conn": "DEV_100", "type": "MSAG", "name": "ZMSG", "source": file,
    });
    let failed = Ok(Response::text(
        403,
        "<err><localizedMessage>Locked by user</localizedMessage></err>",
    ));
    let other = class_with_package("Other");
    let cases = [
        ("REJECTED", failed, ok(&live)),
        ("PARTIAL", ok(""), ok(&other)),
    ];
    for (status, put, back) in cases {
        let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
        simulate_replies(&mut rig, &live);
        deploy_replies(
            &mut rig,
            &live,
            lock_reply("h1", true, ""),
            None,
            put,
            back,
            long_texts(&[]),
        );
        let (simulated, deployed) = rig.simulate_then_deploy(arguments.clone(), |_| {});
        assert!(!simulated.is_error, "{status}: {}", simulated.text);
        assert!(deployed.is_error, "{status}: {}", deployed.text);
        assert_eq!(deployed.structured["status"], status, "{}", deployed.text);
        assert!(deployed.text.contains(status), "{}", deployed.text);
    }
}

#[test]
fn abap_deploy_msag_under_confirm_refuses_a_client_that_cannot_ask() {
    let live = class_with_package("Old");
    let file = msag_xml("ZMSG", "EN", &[("001", "New")]);
    let mut rig = make_rig(r#"{"mcp_write":"confirm"}"#);
    simulate_replies(&mut rig, &live);
    let arguments = json!({
        "conn": "DEV_100", "type": "MSAG", "name": "ZMSG", "source": file,
    });
    let (simulated, deployed) = rig.simulate_then_deploy(arguments, |_| {});
    assert!(!simulated.is_error, "{}", simulated.text);
    assert!(deployed.is_error, "{}", deployed.text);
    assert!(
        deployed
            .text
            .contains("mcp_write is confirm for DEV_100 and this client cannot answer"),
        "{}",
        deployed.text
    );
    assert_eq!(rig.fake.log.adt.borrow().len(), 2);
    assert!(rig.fake.log.rfc.borrow().is_empty());
}

#[test]
fn abap_simulate_msag_answers_a_secret_in_a_raw_text_with_secret_rejected_only() {
    // A live message with `&`: the rendered file escapes it.
    let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
    rig.env
        .insert("DEV_100_PASS".to_owned(), "s&cret".to_owned());
    let live = reply_xml("ZMSG", "DE", "DE", &flagged("001", "s&amp;cret", "false"));
    let source = msag_xml("ZMSG", "DE", &[("001", "New")]);
    rig.adt(ok(&live));
    rig.adt_replies(vec![ok(&live)]);
    let result = rig.write(
        "abap_simulate",
        json!({"conn": "DEV_100", "type": "MSAG", "name": "ZMSG", "source": source}),
    );
    assert!(result.is_error, "{}", result.text);
    assert_eq!(result.text, SECRET_REJECTED);
    assert_eq!(result.structured, json!({"message": SECRET_REJECTED}));

    // A file text with `"`: the report escapes the quote, and the plan would fail.
    let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
    rig.env
        .insert("DEV_100_PASS".to_owned(), "q\"uote".to_owned());
    let live = reply_xml("ZMSG", "DE", "DE", "");
    let source = msag_xml("ZMSG", "EN", &[("001", "q\"uote")]);
    rig.adt(ok(&live));
    rig.adt_replies(vec![ok(&live)]);
    let result = rig.write(
        "abap_simulate",
        json!({"conn": "DEV_100", "type": "MSAG", "name": "ZMSG", "source": source}),
    );
    assert!(result.is_error, "{}", result.text);
    assert_eq!(result.text, SECRET_REJECTED);
    assert_eq!(result.structured, json!({"message": SECRET_REJECTED}));
}

#[test]
fn abap_read_source_msag_rejects_a_secret_that_xml_escaping_hides() {
    let mut rig = make_rig("{}");
    rig.env
        .insert("DEV_100_PASS".to_owned(), "s&cret".to_owned());
    let first = reply_xml("ZMSG", "EN", "DE", "");
    let live = reply_xml("ZMSG", "DE", "DE", &flagged("001", "s&amp;cret", "false"));
    rig.adt(ok(&first));
    let mut replies = vec![ok(&live)];
    replies.extend(lookup_ok_for_one());
    rig.adt_replies(replies);
    let result = rig.read(json!({"conn": "DEV_100", "type": "MSAG", "name": "ZMSG"}));
    assert!(result.is_error, "{}", result.text);
    assert_eq!(result.text, SECRET_REJECTED);
    assert_eq!(result.structured, json!({"message": SECRET_REJECTED}));
}

#[test]
fn abap_simulate_msag_obeys_mcp_write_off_and_the_call_deadline() {
    let source = msag_xml("ZMSG", "DE", &[]);
    let arguments = json!({
        "conn": "DEV_100", "type": "MSAG", "name": "ZMSG", "source": source,
    });

    let mut rig = make_rig(r#"{"mcp_write":"off"}"#);
    let result = rig.write("abap_simulate", arguments.clone());
    assert!(result.is_error, "{}", result.text);
    assert!(
        result.text.contains("MCP writes are off"),
        "{}",
        result.text
    );
    assert!(rig.none_opened());

    let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
    let result = rig.write_with_limits(
        "abap_simulate",
        arguments,
        Limits {
            call: Duration::ZERO,
            ..Limits::default()
        },
    );
    assert!(result.is_error, "{}", result.text);
    assert!(result.text.starts_with("STOP: "), "{}", result.text);
    assert!(result.text.contains("time limit of 0 s"), "{}", result.text);
    assert!(rig.none_opened());
}

#[test]
fn msag_deploy_writes_one_put_under_the_lock_and_reads_it_back() {
    let live = class_with_package("Old");
    let updated = class_with_package("New");
    let file = parsed("E", "Text", &[("001", "New")]);
    let old_hash = rendered(&live).hash;
    let new_hash = rendered(&updated).hash;
    for (local, corrnr, c, transport, sessions) in [
        (true, "", None, None, 3),
        (
            false,
            TR,
            Some(open_request(TR, "D", "user")),
            Some(format!("transport request {TR}")),
            4,
        ),
    ] {
        let mut rig = make_rig("{}");
        rig.rfc_replies(a_replies(&live));
        rig.rfc_replies(b_write_replies(
            lock_reply("h+1/=", local, corrnr),
            &live,
            ok(""),
            ok(&updated),
        ));
        if let Some(c) = c {
            rig.rfc_replies(vec![c]);
        }
        if local {
            rig.rfc_replies(long_texts(&[]));
        } else {
            rig.rfc_replies(proof_steps(
                e070_rows(&[(TR, "")]),
                e071_rows(&[("R3TR", "MSAG", "ZMSG")]),
            ));
        }
        let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
        let mut want = vec![CHANGED_LINE.to_owned(), format!("live hash {old_hash}")];
        if let Some(line) = transport {
            want.push(line);
        }
        want.push("ACTIVE".to_owned());
        want.push(format!("hash {new_hash}"));
        assert_exit(&exit, 0, "");
        assert_eq!(
            exit.stdout.lines().collect::<Vec<_>>(),
            want.iter().map(String::as_str).collect::<Vec<_>>()
        );
        assert_eq!(rig.fake.log.rfc.borrow().len(), sessions);
        assert_eq!(rig.fake.log.closes.get(), sessions);
        let calls = logged(&rig);
        let pos = |p: &str| calls.iter().position(|c| c.uri.contains(p)).unwrap();
        let lock = pos("_action=LOCK");
        let put = pos("/sap/bc/adt/messageclass/zmsg?lockHandle=h%2B1%2F%3D");
        let unlock = pos("_action=UNLOCK");
        assert_eq!(unlock, calls.len() - 1);
        assert_eq!(calls[put].method, "PUT");
        assert_eq!(
            calls[put].headers["Content-Type"],
            "application/vnd.sap.adt.mc.messageclass+xml"
        );
        assert_eq!(calls[put].headers["Accept"], "*/*");
        assert_eq!(
            calls[put].uri,
            if local {
                "/sap/bc/adt/messageclass/zmsg?lockHandle=h%2B1%2F%3D".to_owned()
            } else {
                format!("/sap/bc/adt/messageclass/zmsg?lockHandle=h%2B1%2F%3D&corrNr={TR}")
            }
        );
        let gets: Vec<usize> = calls
            .iter()
            .enumerate()
            .filter(|(index, call)| {
                *index > lock && call.method == "GET" && call.uri == "/sap/bc/adt/messageclass/zmsg"
            })
            .map(|(index, _)| index)
            .collect();
        assert_eq!(gets.len(), 2, "{calls:?}");
        assert!(gets[0] < put && put < gets[1] && gets[1] < unlock);
        assert!(select_count(&calls[lock..put]) > 0);
        assert_eq!(select_count(&calls[put..unlock]), if local { 1 } else { 3 });
        assert_eq!(calls.iter().filter(|call| call.method == "PUT").count(), 1);
        assert!(calls[unlock].uri.ends_with("lockHandle=h%2B1%2F%3D"));
    }
}

#[test]
fn msag_deploy_sends_no_put_when_the_lock_session_is_stateless_or_the_reply_names_no_package() {
    let live = class_with_package("Old");
    let file = parsed("E", "Text", &[("001", "New")]);
    let mut rig = make_rig("{}");
    rig.rfc_replies(a_replies(&live));
    rig.rfc_replies_stateful(b_replies(lock_reply("h2", true, ""), &live), Some(false));
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    assert_exit(
        &exit,
        2,
        "STOP: ADT HTTP keeps no stateful session; deploy needs --backend rfc",
    );
    assert!(!logged(&rig).iter().any(|call| call.method == "PUT"));
    assert!(logged(&rig).last().unwrap().uri.contains("_action=UNLOCK"));
    assert_eq!(rig.fake.log.closes.get(), 2);

    let no_package = reply_xml("ZMSG", "EN", "EN", &flagged("001", "Old", "false"));
    let mut rig = make_rig("{}");
    rig.rfc_replies(a_replies(&no_package));
    rig.rfc_replies(b_replies(lock_reply("h2", true, ""), &no_package));
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    assert_exit(
        &exit,
        2,
        "STOP: message class ZMSG: the read reply names no package",
    );
    assert!(!logged(&rig).iter().any(|call| call.method == "PUT"));
    assert!(logged(&rig).last().unwrap().uri.contains("_action=UNLOCK"));
    assert_eq!(rig.fake.log.closes.get(), 2);
}

#[test]
fn msag_deploy_reports_rejected_when_the_read_back_equals_the_first_read() {
    let live = class_with_package("Old");
    let file = parsed("E", "Text", &[("001", "New")]);
    let cases = [
        (
            ok(""),
            "REJECTED: the message class is unchanged after the PUT; check with read before retrying",
        ),
        (
            Ok(Response::text(
                403,
                "<err><localizedMessage>Locked by user</localizedMessage></err>",
            )),
            "REJECTED: PUT failed: HTTP 403: Locked by user",
        ),
        (
            Ok(Response::text(403, "<exc/>")),
            "REJECTED: PUT failed: HTTP 403",
        ),
    ];
    for (put, line) in cases {
        let mut rig = make_rig("{}");
        rig.rfc_replies(a_replies(&live));
        rig.rfc_replies(b_write_replies(
            lock_reply("h3", true, ""),
            &live,
            put,
            ok(&live),
        ));
        rig.rfc_replies(long_texts(&[]));
        let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
        let want = format!("{CHANGED_LINE}\nlive hash {}\n{line}", rendered(&live).hash);
        assert_exit(&exit, 1, "");
        assert_eq!(exit.stdout, want);
        let calls = logged(&rig);
        assert_eq!(calls.iter().filter(|call| call.method == "PUT").count(), 1);
        assert!(calls.last().unwrap().uri.contains("_action=UNLOCK"));
    }
}

#[test]
fn msag_deploy_reconciles_a_refused_or_lost_put_that_applied() {
    let live = class_with_package("Old");
    let updated = class_with_package("New");
    let file = parsed("E", "Text", &[("001", "New")]);
    let want = format!(
        "{CHANGED_LINE}\nlive hash {}\nACTIVE (reconciled): the message class equals the file; check with read before retrying\nhash {}",
        rendered(&live).hash,
        rendered(&updated).hash
    );
    let mut rig = make_rig("{}");
    rig.rfc_replies(a_replies(&live));
    rig.rfc_replies(b_write_replies(
        lock_reply("h4", true, ""),
        &live,
        Ok(Response::text(403, "<exc/>")),
        ok(&updated),
    ));
    rig.rfc_replies(long_texts(&[]));
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    assert_exit(&exit, 1, "");
    assert_eq!(exit.stdout, want);
    assert_eq!(rig.fake.log.rfc.borrow().len(), 3);
    assert_eq!(rig.fake.log.closes.get(), 3);

    let mut rig = make_rig("{}");
    rig.rfc_replies(a_replies(&live));
    let mut b = vec![lock_reply("h4", true, ""), ok(&live)];
    b.extend(lookup_ok_for_one());
    b.push(Err(TransportError::PostSendUncertain("lost".into())));
    b.push(ok(""));
    rig.rfc_replies(b);
    rig.rfc_replies(vec![ok(&updated)]);
    rig.rfc_replies(long_texts(&[]));
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    assert_exit(&exit, 1, "");
    assert_eq!(exit.stdout, want);
    assert_eq!(
        rig.fake.log.rfc.borrow().as_slice(),
        &["EN", "EN", "EN", "EN"]
    );
    assert_eq!(rig.fake.log.closes.get(), 4);
    let calls = logged(&rig);
    let put = calls.iter().position(|call| call.method == "PUT").unwrap();
    let unlock = calls
        .iter()
        .position(|call| call.uri.contains("_action=UNLOCK"))
        .unwrap();
    assert_eq!(unlock, calls.len() - 1);
    assert!(
        calls[put + 1..unlock]
            .iter()
            .any(|call| { call.method == "GET" && call.uri == "/sap/bc/adt/messageclass/zmsg" })
    );
    assert_eq!(calls.iter().filter(|call| call.method == "PUT").count(), 1);
}

#[test]
fn msag_deploy_reports_partial_when_the_read_back_differs_or_fails() {
    let live = class_with_package("Old");
    let other = class_with_package("Other");
    let file = parsed("E", "Text", &[("001", "New")]);
    let mut rig = make_rig("{}");
    rig.rfc_replies(a_replies(&live));
    rig.rfc_replies(b_write_replies(
        lock_reply("h5", true, ""),
        &live,
        ok(""),
        ok(&other),
    ));
    rig.rfc_replies(long_texts(&[]));
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    let want = format!(
        "{CHANGED_LINE}\nlive hash {}\nPARTIAL: the message class still differs from the file after the PUT as listed below (flag and long text lines: before -> after); check with read before retrying\nchanged 001: \"Other\" -> \"New\"",
        rendered(&live).hash
    );
    assert_exit(&exit, 1, "");
    assert_eq!(exit.stdout, want);
    assert!(logged(&rig).last().unwrap().uri.contains("_action=UNLOCK"));

    let mut rig = make_rig("{}");
    rig.rfc_replies(a_replies(&live));
    rig.rfc_replies(b_write_replies(
        lock_reply("h5", true, ""),
        &live,
        ok(""),
        Ok(Response::text(500, "<exc/>")),
    ));
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    assert_eq!(exit.code, 1);
    assert_eq!(exit.stderr, "");
    assert!(
        exit.stdout.ends_with(
            "PARTIAL: outcome unknown, the message class cannot be read back (the message class read answered HTTP 500); check with read before retrying"
        ),
        "{}",
        exit.stdout
    );
    assert!(has(&logged(&rig), "_action=UNLOCK"));

    let mut rig = make_rig("{}");
    rig.rfc_replies(a_replies(&live));
    let mut b = vec![lock_reply("h5", true, ""), ok(&live)];
    b.extend(lookup_ok_for_one());
    b.push(Err(TransportError::PostSendUncertain("lost".into())));
    b.push(ok(""));
    rig.rfc_replies(b);
    rig.fake
        .rfc
        .push_back(Err(TransportError::PreSendConnectivity("no route".into())));
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    assert_eq!(exit.code, 1);
    assert_eq!(exit.stderr, "");
    assert!(
        exit.stdout.ends_with(
            "PARTIAL: outcome unknown, the message class cannot be read back (pre-send connectivity failure: no route); check with read before retrying"
        ),
        "{}",
        exit.stdout
    );
    assert_eq!(rig.fake.log.closes.get(), 2);
    assert!(has(&logged(&rig), "_action=UNLOCK"));
}

#[test]
fn msag_deploy_reports_a_put_that_was_not_sent() {
    let live = class_with_package("Old");
    let file = parsed("E", "Text", &[("001", "New")]);
    let mut rig = make_rig("{}");
    rig.rfc_replies(a_replies(&live));
    let mut b = vec![lock_reply("h6", false, ""), ok(&live)];
    b.extend(lookup_ok_for_one());
    b.push(Err(TransportError::PreSendConnectivity("down".into())));
    b.push(ok(""));
    rig.rfc_replies(b);
    rig.rfc_replies(vec![open_request(TR, "D", "user")]);
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), Some(TR));
    assert_exit(&exit, 1, "ERROR: pre-send connectivity failure: down");
    assert!(
        !exit.stdout.contains("transport request"),
        "{}",
        exit.stdout
    );
    let calls = logged(&rig);
    let put = calls.iter().position(|call| call.method == "PUT").unwrap();
    assert_eq!(calls.iter().filter(|call| call.method == "PUT").count(), 1);
    assert!(!calls[put + 1..].iter().any(|call| call.method == "GET"));
    assert!(calls.last().unwrap().uri.contains("_action=UNLOCK"));
    assert_eq!(rig.fake.log.closes.get(), 3);
}

#[test]
fn msag_deploy_finishes_the_read_back_when_cancelled_after_the_put() {
    let live = class_with_package("Old");
    let updated = class_with_package("New");
    let file = parsed("E", "Text", &[("001", "New")]);
    let mut rig = make_rig("{}");
    rig.cancel_on_open(3);
    rig.rfc_replies(a_replies(&live));
    let mut b = vec![lock_reply("h7", true, ""), ok(&live)];
    b.extend(lookup_ok_for_one());
    b.push(Err(TransportError::PostSendUncertain("lost".into())));
    b.push(ok(""));
    rig.rfc_replies(b);
    rig.rfc_replies(vec![ok(&updated)]);
    rig.rfc_replies(long_texts(&[]));
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    let want = format!(
        "{CHANGED_LINE}\nlive hash {}\nACTIVE (reconciled): the message class equals the file; check with read before retrying\nhash {}",
        rendered(&live).hash,
        rendered(&updated).hash
    );
    assert_exit(&exit, 1, "");
    assert_eq!(exit.stdout, want);
    assert_eq!(rig.fake.log.rfc.borrow().len(), 4);
    assert_eq!(rig.fake.log.closes.get(), 4);
    assert!(logged(&rig).last().unwrap().uri.contains("_action=UNLOCK"));
}

#[test]
fn msag_deploy_over_stateless_http_goes_to_rfc_and_locks_there() {
    let live = class_with_package("Old");
    let updated = class_with_package("New");
    let mut rig = make_rig("{}");
    rig.adt_replies_stateful(vec![ok(&live)], Some(false));
    rig.adt_replies_stateful(vec![ok(&live)], Some(false));
    rig.rfc_replies(a_replies(&live));
    rig.rfc_replies(b_write_replies(
        lock_reply("h1", true, ""),
        &live,
        ok(""),
        ok(&updated),
    ));
    rig.rfc_replies(long_texts(&[]));
    let file = parsed("E", "Text", &[("001", "New")]);
    let exit = deploy_call(&mut rig, &file, None, None);
    assert_exit(&exit, 0, NOTE_RFC_SWITCH);
    assert!(
        exit.stdout
            .ends_with(&format!("ACTIVE\nhash {}", rendered(&updated).hash)),
        "{}",
        exit.stdout
    );
    assert_eq!(rig.fake.log.rfc.borrow().as_slice(), &["EN", "EN", "EN"]);
    let calls = logged(&rig);
    assert!(calls[..2].iter().all(|c| c.method == "GET") && has(&calls[2..], "_action=LOCK"));
    assert_eq!(calls.iter().filter(|call| call.method == "PUT").count(), 1);
}

#[test]
fn msag_deploy_sends_no_lock_after_a_finished_first_session() {
    let old = reply_xml("ZMSG", "EN", "EN", &flagged("001", "Old", "false"));
    let same = reply_xml("ZMSG", "EN", "EN", &flagged("001", "Same", "false"));
    let refused_live = reply_xml("ZMSG", "EN", "EN", &flagged("001", "Old", "false"));
    let mut refused = vec![ok(&refused_live)];
    refused.extend(deleted_other_id_lookup());
    let new = parsed("E", "Text", &[("001", "New")]);
    let deleted = parsed("E", "Text", &[]);
    let same_file = parsed("E", "Text", &[("001", "Same")]);
    let cases = [
        (
            new.clone(),
            "0".repeat(64),
            vec![ok(&old)],
            2,
            "STOP: live changed",
        ),
        (
            deleted,
            String::new(),
            refused,
            1,
            "REJECTED: 001: case (f): the delete would remove another object's documentation",
        ),
        (same_file, String::new(), vec![ok(&same)], 0, "no changes"),
    ];
    for (file, base, replies, code, fragment) in cases {
        let mut rig = make_rig("{}");
        rig.rfc_replies(replies);
        let base = (!base.is_empty()).then_some(base.as_str());
        let c = connect(&rig);
        let exit = deploy(
            &c,
            &mut rig.fake,
            Some(BackendKind::RfcSadt),
            "ZMSG",
            &file,
            base,
            None,
        );
        assert_eq!(exit.code, code, "{exit:?}");
        let text = format!("{}\n{}", exit.stdout, exit.stderr);
        assert!(text.contains(fragment), "{exit:?}");
        assert!(!has(&logged(&rig), "_action=LOCK"));
    }
}

#[test]
fn msag_deploy_over_stateless_http_stops_before_the_lock_when_pinned_or_without_rfc() {
    let live = reply_xml("ZMSG", "EN", "EN", &flagged("001", "Old", "false"));
    let file = parsed("E", "Text", &[("001", "New")]);
    let stop_rfc = "STOP: ADT HTTP keeps no stateful session; deploy needs --backend rfc";
    let stop_no = "STOP: ADT HTTP keeps no stateful session; deploy needs an RFC connection, none is configured";
    for (with_rfc, pinned, stop) in [(true, true, stop_rfc), (false, false, stop_no)] {
        let mut rig = make_rig_rfc("{}", with_rfc);
        rig.adt_replies_stateful(vec![ok(&live)], Some(false));
        rig.adt_replies_stateful(a_replies(&live), Some(false));
        let exit = deploy_call(
            &mut rig,
            &file,
            pinned.then_some(BackendKind::AdtHttp),
            None,
        );
        assert_exit(&exit, 2, stop);
        assert_eq!(exit.stdout, CHANGED_LINE);
        assert_eq!(rig.fake.log.adt.borrow().len(), 2);
        assert!(rig.fake.log.rfc.borrow().is_empty());
        assert!(!has(&logged(&rig), "_action=LOCK"));
    }
}

#[test]
fn abap_deploy_msag_over_a_session_turned_stateless_says_to_simulate_again() {
    let stop = "STOP: ADT HTTP keeps no stateful session; simulate again";
    let note = "NOTE: ADT HTTP keeps no stateful session; simulate again";

    let live = class_with_package("Old");
    let file = msag_xml("ZMSG", "EN", &[("001", "New")]);
    let arguments = json!({
        "conn": "DEV_100", "type": "MSAG", "name": "ZMSG", "source": file,
    });
    let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
    simulate_replies(&mut rig, &live);
    rig.adt(ok(&live));
    let mut replies = vec![ok(&live)];
    replies.extend(lookup_ok_for_one());
    rig.adt_replies_stateful(replies, Some(false));
    let (simulated, deployed) = rig.simulate_then_deploy(arguments, |_| {});
    assert!(!simulated.is_error, "{}", simulated.text);
    assert!(deployed.is_error, "{}", deployed.text);
    assert!(deployed.text.contains(stop), "{}", deployed.text);
    assert_eq!(deployed.structured["exit"], 2, "{}", deployed.text);
    assert!(!deployed.text.contains("--backend"), "{}", deployed.text);
    assert!(!has(&logged(&rig), "_action=LOCK"));
    assert!(!logged(&rig).iter().any(|call| call.method == "PUT"));

    let live = class_with_package("Old");
    let file = msag_xml("ZMSG", "EN", &[]);
    let arguments = json!({
        "conn": "DEV_100", "type": "MSAG", "name": "ZMSG", "source": file,
    });
    let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
    rig.adt(ok(&live));
    let mut simulated_replies = vec![ok(&live)];
    simulated_replies.extend(deleted_lookup(&[]));
    rig.adt_replies(simulated_replies);
    rig.adt(ok(&live));
    let mut replies = vec![ok(&live)];
    replies.extend(deleted_other_id_lookup());
    rig.adt_replies_stateful(replies, Some(false));
    let (simulated, deployed) = rig.simulate_then_deploy(arguments, |_| {});
    assert!(!simulated.is_error, "{}", simulated.text);
    assert!(deployed.is_error, "{}", deployed.text);
    assert!(deployed.text.contains(note), "{}", deployed.text);
    assert_eq!(deployed.structured["exit"], 1, "{}", deployed.text);
    assert!(!deployed.text.contains("--backend"), "{}", deployed.text);
    assert!(!has(&logged(&rig), "_action=LOCK"));
    assert!(!logged(&rig).iter().any(|call| call.method == "PUT"));
}

#[test]
fn msag_deploy_unlocks_when_the_class_changed_under_the_lock() {
    let live = reply_xml("ZMSG", "DE", "DE", &flagged("001", "Old", "false"));
    let file = parsed("D", "Text", &[("001", "New")]);
    let other = reply_xml("ZMSG", "DE", "DE", &flagged("001", "Other", "false"));
    let mut rig = make_rig("{}");
    rig.adt(ok(&live));
    rig.adt_replies(a_replies(&live));
    rig.adt_replies(vec![lock_reply("h2", true, ""), ok(&other), ok("")]);
    let exit = deploy_call(&mut rig, &file, None, None);
    assert_exit(&exit, 2, STOP_CHANGED);
    let calls = logged(&rig);
    let lock = calls
        .iter()
        .position(|c| c.uri.contains("_action=LOCK"))
        .unwrap();
    assert_eq!(select_count(&calls[lock..]), 0);
    assert!(calls.last().unwrap().uri.contains("_action=UNLOCK"));
    let mut rig = make_rig("{}");
    rig.adt(ok(&live));
    rig.adt_replies(a_replies(&live));
    let mut b = vec![lock_reply("h3", false, "ZREQ"), ok(&live)];
    let t100 = common::preview(&[("MSGNR", &[Some("001")]), ("SPRSL", &[Some("D")])]);
    b.extend(statement("T100", ok(t100)));
    b.extend(statement("T100U", empty(&["MSGNR", "SELFDEF"])));
    b.extend(statement(
        "DOKIL",
        empty(&["OBJECT", "LANGU", "DOKSTATE", "SELFDEF"]),
    ));
    b.push(ok(""));
    rig.adt_replies(b);
    let exit = deploy_call(&mut rig, &file, None, None);
    assert_exit(&exit, 2, STOP_CHANGED);
    assert!(has(&logged(&rig), "_action=UNLOCK"));
}

#[test]
fn msag_deploy_reports_a_lock_not_taken_or_not_released() {
    let live = class_with_package("Old");
    let updated = class_with_package("New");
    let file = parsed("E", "Text", &[("001", "New")]);
    let run = |b: Vec<Reply>| rfc_deploy(&live, &file, b);
    let body = "<err><localizedMessage>Locked by user</localizedMessage></err>";
    let (_rig, exit) = run(vec![Ok(Response::text(403, body))]);
    assert_exit(&exit, 1, "REJECTED: lock failed: HTTP 403: Locked by user");
    let (_rig, exit) = run(vec![Err(TransportError::PostSendUncertain("lost".into()))]);
    assert_eq!(exit.code, 1, "{exit:?}");
    assert!(exit.stderr.contains("check SM12"));

    let mut rig = make_rig("{}");
    rig.rfc_replies(a_replies(&live));
    let mut b = vec![lock_reply("h4", false, TR), ok(&live)];
    b.extend(lookup_ok_for_one());
    b.push(ok(""));
    b.push(ok(&updated));
    b.push(Ok(Response::text(500, "<exc/>")));
    rig.rfc_replies(b);
    rig.rfc_replies(vec![open_request(TR, "D", "user")]);
    rig.rfc_replies(proof_steps(
        e070_rows(&[(TR, "")]),
        e071_rows(&[("R3TR", "MSAG", "ZMSG")]),
    ));
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    let want = format!(
        "{CHANGED_LINE}\nlive hash {}\ntransport request {TR}\nACTIVE\nhash {}",
        rendered(&live).hash,
        rendered(&updated).hash
    );
    assert_exit(
        &exit,
        1,
        "UNLOCK FAILED (HTTP 500); the lock on ZMSG may remain",
    );
    assert_eq!(exit.stdout, want);
    let calls = logged(&rig);
    assert_eq!(calls.iter().filter(|call| call.method == "PUT").count(), 1);
    assert!(calls.last().unwrap().uri.contains("_action=UNLOCK"));
}

#[test]
fn msag_deploy_cancelled_before_the_lock_sends_no_lock() {
    let live = reply_xml("ZMSG", "EN", "EN", &flagged("001", "Old", "false"));
    let file = parsed("E", "Text", &[("001", "New")]);
    let mut rig = make_rig("{}");
    rig.rfc_replies(a_replies(&live));
    rig.fake.cancel.set();
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    let want = "CANCELED: interrupted before the lock was taken";
    assert_exit(&exit, 130, want);
    assert_eq!(exit.stdout, CHANGED_LINE);
    assert_eq!(rig.fake.log.rfc.borrow().len(), 1);
    assert!(!has(&logged(&rig), "_action=LOCK"));
}

#[test]
fn msag_deploy_checks_the_request_of_the_lock_or_tr_in_a_third_session() {
    let live = class_with_package("Old");
    let updated = class_with_package("New");
    let file = parsed("E", "Text", &[("001", "New")]);
    for (corrnr, tr, line) in [
        (TR, None, format!("transport request {TR}")),
        (
            "",
            Some("devk900001"),
            format!("transport request {TR} (object added)"),
        ),
    ] {
        let mut rig = make_rig("{}");
        rig.rfc_replies(a_replies(&live));
        rig.rfc_replies(b_write_replies(
            lock_reply("h5", false, corrnr),
            &live,
            ok(""),
            ok(&updated),
        ));
        rig.rfc_replies(vec![open_request(TR, "D", "user")]);
        rig.rfc_replies(proof_steps(
            e070_rows(&[(TR, "")]),
            e071_rows(&[("R3TR", "MSAG", "ZMSG")]),
        ));
        let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), tr);
        let want = format!(
            "{CHANGED_LINE}\nlive hash {}\n{line}\nACTIVE\nhash {}",
            rendered(&live).hash,
            rendered(&updated).hash
        );
        assert_exit(&exit, 0, "");
        assert_eq!(exit.stdout, want);
        assert_eq!(rig.fake.log.rfc.borrow().len(), 4);
        assert_eq!(rig.fake.log.closes.get(), 4);
        let calls = logged(&rig);
        let body = format!("FROM E070 WHERE TRKORR IN ( '{TR}' )");
        let reads: Vec<String> = calls
            .iter()
            .map(|call| String::from_utf8_lossy(&call.body).into_owned())
            .filter(|text| text.contains(&body))
            .collect();
        assert_eq!(reads.len(), 1);
        let put = calls.iter().find(|call| call.method == "PUT").unwrap();
        assert!(put.uri.contains(&format!("&corrNr={TR}")), "{}", put.uri);
        assert_eq!(calls.iter().filter(|call| call.method == "PUT").count(), 1);
        assert!(calls.last().unwrap().uri.contains("_action=UNLOCK"));
    }
}

#[test]
fn msag_deploy_refuses_a_bad_request_choice_and_unlocks() {
    let live = reply_xml("ZMSG", "EN", "EN", &flagged("001", "Old", "false"));
    let file = parsed("E", "Text", &[("001", "New")]);
    let cases = [
        (
            true,
            "",
            Some(TR),
            "STOP: --tr is not allowed for a local ($TMP) object".to_owned(),
        ),
        (
            false,
            TR,
            Some("DEVK900002"),
            format!("STOP: --tr DEVK900002 does not match the transport request {TR} of the lock"),
        ),
        (false, "", None, STOP_NO_REQUEST.to_owned()),
    ];
    for (local, corrnr, tr, want) in cases {
        let mut rig = make_rig("{}");
        rig.rfc_replies(a_replies(&live));
        rig.rfc_replies(b_replies(lock_reply("h6", local, corrnr), &live));
        let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), tr);
        assert_exit(&exit, 2, &want);
        assert_eq!(rig.fake.log.rfc.borrow().len(), 2);
        assert_eq!(rig.fake.log.closes.get(), 2);
        let calls = logged(&rig);
        assert!(calls.last().unwrap().uri.contains("_action=UNLOCK"));
        assert!(!calls.iter().any(|call| call.method == "PUT"));
        assert!(!exit.stdout.contains("transport request"));
    }
}

#[test]
fn msag_deploy_refuses_an_invalid_tr_before_connect_and_an_invalid_lock_request() {
    let live = reply_xml("ZMSG", "EN", "EN", &flagged("001", "Old", "false"));
    let file = parsed("E", "Text", &[("001", "New")]);
    let mut rig = make_rig("{}");
    let exit = deploy_call(
        &mut rig,
        &file,
        Some(BackendKind::RfcSadt),
        Some("DEVK 900001"),
    );
    assert_exit(&exit, 2, "STOP: invalid --tr: DEVK 900001");
    assert!(rig.none_opened());

    let mut rig = make_rig("{}");
    rig.rfc_replies(a_replies(&live));
    rig.rfc_replies(b_replies(lock_reply("h7", false, "DEVK 900001"), &live));
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    assert_exit(
        &exit,
        2,
        "STOP: the lock returned an invalid transport request DEVK 900001",
    );
    assert_eq!(rig.fake.log.rfc.borrow().len(), 2);
    let calls = logged(&rig);
    assert!(calls.last().unwrap().uri.contains("_action=UNLOCK"));
}

#[test]
fn msag_deploy_unlocks_when_the_request_fails_its_check_or_its_session_does_not_open() {
    let live = reply_xml("ZMSG", "EN", "EN", &flagged("001", "Old", "false"));
    let file = parsed("E", "Text", &[("001", "New")]);

    let mut rig = make_rig("{}");
    rig.rfc_replies(a_replies(&live));
    rig.rfc_replies(b_replies(lock_reply("h8", false, TR), &live));
    rig.rfc_replies(vec![open_request(TR, "R", "user")]);
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    assert_exit(
        &exit,
        2,
        &format!("STOP: request {TR} is not modifiable (TRSTATUS=R)"),
    );
    assert_eq!(rig.fake.log.rfc.borrow().len(), 3);
    assert_eq!(rig.fake.log.closes.get(), 3);
    let calls = logged(&rig);
    assert!(calls.last().unwrap().uri.contains("_action=UNLOCK"));
    assert!(!exit.stdout.contains("transport request"));

    let mut rig = make_rig("{}");
    rig.rfc_replies(a_replies(&live));
    rig.rfc_replies(b_replies(lock_reply("h9", false, TR), &live));
    rig.fake
        .rfc
        .push_back(Err(TransportError::PreSendConnectivity(
            "lock check session failed".into(),
        )));
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    assert_eq!(exit.code, 1, "{exit:?}");
    assert_eq!(
        exit.stderr,
        "ERROR: pre-send connectivity failure: lock check session failed"
    );
    assert_eq!(rig.fake.log.rfc.borrow().len(), 3);
    assert_eq!(rig.fake.log.closes.get(), 2);
    let calls = logged(&rig);
    assert!(calls.last().unwrap().uri.contains("_action=UNLOCK"));
    assert!(!exit.stdout.contains("transport request"));
}

#[test]
fn msag_deploy_cancelled_under_the_lock_unlocks() {
    let live = reply_xml("ZMSG", "EN", "EN", &flagged("001", "Old", "false"));
    let file = parsed("E", "Text", &[("001", "New")]);
    let mut rig = make_rig("{}");
    rig.cancel_on_open(3);
    rig.rfc_replies(a_replies(&live));
    rig.rfc_replies(b_replies(lock_reply("h10", false, TR), &live));
    rig.rfc_replies(vec![open_request(TR, "D", "user")]);
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    assert_exit(&exit, 130, "CANCELED: interrupted while the lock was held");
    assert_eq!(rig.fake.log.rfc.borrow().len(), 3);
    assert_eq!(rig.fake.log.closes.get(), 3);
    let calls = logged(&rig);
    assert!(calls.last().unwrap().uri.contains("_action=UNLOCK"));
    assert!(!exit.stdout.contains("transport request"));
}

#[test]
fn msag_deploy_cancelled_while_the_lock_session_opens_sends_no_lock() {
    let live = reply_xml("ZMSG", "EN", "EN", &flagged("001", "Old", "false"));
    let file = parsed("E", "Text", &[("001", "New")]);
    let mut rig = make_rig("{}");
    rig.cancel_on_open(2);
    rig.rfc_replies(a_replies(&live));
    rig.rfc_replies(Vec::new());
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    assert_exit(
        &exit,
        130,
        "CANCELED: interrupted before the lock was taken",
    );
    assert_eq!(exit.stdout, CHANGED_LINE);
    assert_eq!(rig.fake.log.rfc.borrow().len(), 2);
    assert_eq!(rig.fake.log.closes.get(), 2);
    assert!(!has(&logged(&rig), "_action=LOCK"));
}

#[test]
fn msag_deploy_sends_no_lock_when_the_lock_session_does_not_open() {
    let live = reply_xml("ZMSG", "EN", "EN", &flagged("001", "Old", "false"));
    let file = parsed("E", "Text", &[("001", "New")]);
    let mut rig = make_rig("{}");
    rig.rfc_replies(a_replies(&live));
    rig.fake
        .rfc
        .push_back(Err(TransportError::PreSendConnectivity(
            "lock logon failed".into(),
        )));
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    assert_eq!(exit.code, 1, "{exit:?}");
    assert_eq!(
        exit.stderr,
        "ERROR: pre-send connectivity failure: lock logon failed"
    );
    assert_eq!(rig.fake.log.rfc.borrow().len(), 2);
    assert_eq!(rig.fake.log.closes.get(), 1);
    assert!(!has(&logged(&rig), "_action=LOCK"));
}

#[test]
fn msag_deploy_stops_on_an_unreadable_lock_reply() {
    let live = reply_xml("ZMSG", "EN", "EN", &flagged("001", "Old", "false"));
    let file = parsed("E", "Text", &[("001", "New")]);
    let mut rig = make_rig("{}");
    rig.rfc_replies(a_replies(&live));
    rig.rfc_replies(vec![ok("<DATA/>")]);
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    assert_eq!(exit.code, 2, "{exit:?}");
    assert!(
        exit.stderr.starts_with("STOP: unreadable lock response"),
        "{}",
        exit.stderr
    );
    assert!(
        exit.stderr.contains("W: the lock on ZMSG may remain"),
        "{}",
        exit.stderr
    );
    assert!(!has(&logged(&rig), "_action=UNLOCK"));
    assert_eq!(rig.fake.log.closes.get(), 2);
}

const PARTIAL: &str = "PARTIAL: the message class still differs from the file after the PUT as listed below (flag and long text lines: before -> after); check with read before retrying";

#[test]
fn msag_deploy_reports_partial_when_a_flag_differs_after_the_put() {
    let live = class_of(&[("001", "Old", "true")]);
    let back = class_of(&[("001", "New", "false")]);
    let file = parsed("E", "Text", &[("001", "New")]);
    let mut rig = make_rig("{}");
    rig.rfc_replies(a_replies(&live));
    rig.rfc_replies(b_write_replies(
        lock_reply("h1", true, ""),
        &live,
        ok(""),
        ok(&back),
    ));
    rig.rfc_replies(long_texts(&[]));
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    let want = format!(
        "{CHANGED_LINE}\nlive hash {}\n{PARTIAL}\nflag 001: selfexplainatory \"true\" -> \"false\"",
        rendered(&live).hash
    );
    assert_exit(&exit, 1, "");
    assert_eq!(exit.stdout, want);

    let live = class_of(&[]);
    let back = class_of(&[("001", "New", "true")]);
    let mut rig = make_rig("{}");
    let mut a = vec![ok(&live)];
    a.extend(lookup_with(false, &[]));
    rig.rfc_replies(a);
    let mut b = vec![lock_reply("h2", true, ""), ok(&live)];
    b.extend(lookup_with(false, &[]));
    b.extend([ok(""), ok(&back), ok("")]);
    rig.rfc_replies(b);
    rig.rfc_replies(long_texts(&[]));
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    let want = format!(
        "added 001: \"New\"\nlive hash {}\n{PARTIAL}\nflag 001: selfexplainatory none -> \"true\"",
        rendered(&live).hash
    );
    assert_exit(&exit, 1, "");
    assert_eq!(exit.stdout, want);
}

#[test]
fn msag_deploy_reports_partial_when_a_long_text_differs_after_the_put() {
    let live = class_with_package("Old");
    let updated = class_with_package("New");
    let file = parsed("E", "Text", &[("001", "New")]);
    let before = [("ZMSG001", "E", "A", ""), ("ZMSG001", "D", "A", "")];
    let mut rig = make_rig("{}");
    let mut a = vec![ok(&live)];
    a.extend(lookup_with(true, &before));
    rig.rfc_replies(a);
    let mut b = vec![lock_reply("h1", true, ""), ok(&live)];
    b.extend(lookup_with(true, &before));
    b.extend([ok(""), ok(&updated), ok("")]);
    rig.rfc_replies(b);
    rig.rfc_replies(long_texts(&[]));
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    let want = format!(
        "{CHANGED_LINE}\nlive hash {}\n{PARTIAL}\nlong text 001: D A, E A -> none",
        rendered(&live).hash
    );
    assert_exit(&exit, 1, "");
    assert_eq!(exit.stdout, want);

    let file = parsed("E", "Text", &[]);
    let before = [("ZMSG001", "E", "A", "")];
    let mut rig = make_rig("{}");
    let mut a = vec![ok(&live)];
    a.extend(deleted_lookup(&before));
    rig.rfc_replies(a);
    let mut b = vec![lock_reply("h2", true, ""), ok(&live)];
    b.extend(deleted_lookup(&before));
    b.extend([Ok(Response::text(403, "<exc/>")), ok(&live), ok("")]);
    rig.rfc_replies(b);
    rig.rfc_replies(long_texts(&[]));
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    let want = format!(
        "deleted 001: \"Old\"\nW: 001: deleted, it has a long text: release 758 removes it, 740 keeps the rows\nlive hash {}\n{PARTIAL}\nPUT failed: HTTP 403\ndeleted 001: \"Old\"\nlong text 001: E A -> none",
        rendered(&live).hash
    );
    assert_exit(&exit, 1, "");
    assert_eq!(exit.stdout, want);
}

#[test]
fn msag_deploy_names_the_refused_put_in_every_partial() {
    let live = class_with_package("Old");
    let other = class_with_package("Other");
    let file = parsed("E", "Text", &[("001", "New")]);
    let refused = "<err><localizedMessage>Class locked by user</localizedMessage></err>";
    let mut rig = make_rig("{}");
    rig.rfc_replies(a_replies(&live));
    rig.rfc_replies(b_write_replies(
        lock_reply("h1", true, ""),
        &live,
        Ok(Response::text(403, refused)),
        ok(&other),
    ));
    rig.rfc_replies(long_texts(&[]));
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    let want = format!(
        "{CHANGED_LINE}\nlive hash {}\n{PARTIAL}\nPUT failed: HTTP 403: Class locked by user\nchanged 001: \"Other\" -> \"New\"",
        rendered(&live).hash
    );
    assert_exit(&exit, 1, "");
    assert_eq!(exit.stdout, want);

    let mut rig = make_rig("{}");
    rig.rfc_replies(a_replies(&live));
    rig.rfc_replies(b_write_replies(
        lock_reply("h2", true, ""),
        &live,
        Ok(Response::text(403, "<exc/>")),
        Ok(Response::text(500, "<exc/>")),
    ));
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    let want = format!(
        "{CHANGED_LINE}\nlive hash {}\nPARTIAL: outcome unknown, the message class cannot be read back (the message class read answered HTTP 500); check with read before retrying\nPUT failed: HTTP 403",
        rendered(&live).hash
    );
    assert_exit(&exit, 1, "");
    assert_eq!(exit.stdout, want);

    let live = class_of(&[("001", "Old", "true")]);
    let back = class_of(&[("001", "New", "false")]);
    let mut rig = make_rig("{}");
    rig.rfc_replies(a_replies(&live));
    rig.rfc_replies(b_write_replies(
        lock_reply("h3", true, ""),
        &live,
        Ok(Response::text(403, refused)),
        ok(&back),
    ));
    rig.rfc_replies(long_texts(&[]));
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    let want = format!(
        "{CHANGED_LINE}\nlive hash {}\n{PARTIAL}\nPUT failed: HTTP 403: Class locked by user\nflag 001: selfexplainatory \"true\" -> \"false\"",
        rendered(&live).hash
    );
    assert_exit(&exit, 1, "");
    assert_eq!(exit.stdout, want);
}

#[test]
fn msag_deploy_passes_long_text_changes_of_a_gone_or_added_number() {
    let live = class_of(&[("001", "Old", "false"), ("003", "Gone", "false")]);
    let updated = class_of(&[("001", "New", "false"), ("004", "New4", "false")]);
    let file = parsed("E", "Text", &[("001", "New"), ("004", "New4")]);
    let before = [("ZMSG001", "D", "N", ""), ("ZMSG003", "E", "A", "")];
    let after = [("ZMSG001", "D", "N", ""), ("ZMSG004", "E", "A", "")];
    let deletion = statement(
        "DOKIL",
        empty(&["OBJECT", "ID", "LANGU", "DOKSTATE", "SELFDEF"]),
    );
    let mut rig = make_rig("{}");
    let mut a = vec![ok(&live)];
    a.extend(lookup_with(true, &before));
    a.extend(deletion.clone());
    rig.rfc_replies(a);
    let mut b = vec![lock_reply("h1", true, ""), ok(&live)];
    b.extend(lookup_with(true, &before));
    b.extend(deletion);
    b.extend([ok(""), ok(&updated), ok("")]);
    rig.rfc_replies(b);
    rig.rfc_replies(long_texts(&after));
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    assert_exit(&exit, 0, "");
    assert!(
        exit.stdout
            .ends_with(&format!("ACTIVE\nhash {}", rendered(&updated).hash)),
        "{}",
        exit.stdout
    );
    assert_eq!(rig.fake.log.rfc.borrow().len(), 3);
    assert_eq!(rig.fake.log.closes.get(), 3);
}

#[test]
fn msag_deploy_reports_long_texts_not_checked() {
    let live = class_with_package("Old");
    let updated = class_with_package("New");
    let file = parsed("E", "Text", &[("001", "New")]);
    let base = format!(
        "{CHANGED_LINE}\nlive hash {}\nACTIVE\nhash {}",
        rendered(&live).hash,
        rendered(&updated).hash
    );
    let mut rig = make_rig("{}");
    rig.rfc_replies(a_replies(&live));
    rig.rfc_replies(b_write_replies(
        lock_reply("h1", true, ""),
        &live,
        ok(""),
        ok(&updated),
    ));
    rig.fake
        .rfc
        .push_back(Err(TransportError::PreSendConnectivity(
            "long text logon failed".into(),
        )));
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    assert_exit(&exit, 1, "");
    assert_eq!(
        exit.stdout,
        format!(
            "{base}\nW: long texts not checked (pre-send connectivity failure: long text logon failed)"
        )
    );
    assert_eq!(rig.fake.log.rfc.borrow().len(), 3);
    assert_eq!(rig.fake.log.closes.get(), 2);

    let mut rig = make_rig("{}");
    rig.rfc_replies(a_replies(&live));
    rig.rfc_replies(b_write_replies(
        lock_reply("h2", true, ""),
        &live,
        ok(""),
        ok(&updated),
    ));
    rig.rfc_replies(statement("DOKIL", Ok(Response::text(500, "<exc/>"))));
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    assert_exit(&exit, 1, "");
    assert_eq!(
        exit.stdout,
        format!("{base}\nW: long texts not checked (DOKIL: HTTP 500)")
    );
    assert_eq!(rig.fake.log.closes.get(), 3);
}

#[test]
fn msag_deploy_sends_no_statement_after_a_put_without_message_changes() {
    let live = class_named("Old", &[("001", "Old", "false")]);
    let updated = class_named("New", &[("001", "Old", "false")]);
    let file = parsed("E", "New", &[("001", "Old")]);
    let mut rig = make_rig("{}");
    rig.rfc_replies(vec![ok(&live)]);
    rig.rfc_replies(vec![
        lock_reply("h1", true, ""),
        ok(&live),
        ok(""),
        ok(&updated),
        ok(""),
    ]);
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    let want = format!(
        "description: \"Old\" -> \"New\"\nlive hash {}\nACTIVE\nhash {}",
        rendered(&live).hash,
        rendered(&updated).hash
    );
    assert_exit(&exit, 0, "");
    assert_eq!(exit.stdout, want);
    assert_eq!(rig.fake.log.rfc.borrow().len(), 2);
    assert_eq!(rig.fake.log.closes.get(), 2);
    assert_eq!(select_count(&logged(&rig)), 0);
}

#[test]
fn msag_deploy_stops_when_a_long_text_row_changes_under_the_lock() {
    let live = class_with_package("Old");
    let file = parsed("E", "Text", &[("001", "New")]);
    let before = [("ZMSG001", "E", "A", "")];
    let after = [("ZMSG001", "E", "N", "")];
    let mut rig = make_rig("{}");
    let mut a = vec![ok(&live)];
    a.extend(lookup_with(true, &before));
    rig.rfc_replies(a);
    let mut b = vec![lock_reply("h1", true, ""), ok(&live)];
    b.extend(lookup_with(true, &after));
    b.push(ok(""));
    rig.rfc_replies(b);
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    assert_exit(&exit, 2, STOP_CHANGED);
    assert_eq!(exit.stdout, CHANGED_LINE);
    let calls = logged(&rig);
    assert!(!calls.iter().any(|call| call.method == "PUT"));
    assert!(calls.last().unwrap().uri.contains("_action=UNLOCK"));
    assert_eq!(rig.fake.log.rfc.borrow().len(), 2);
}

#[test]
fn msag_deploy_accepts_a_request_that_records_the_class() {
    let live = class_with_package("Old");
    let updated = class_with_package("New");
    let file = parsed("E", "Text", &[("001", "New")]);
    let task = "DEVK900002";
    let mut rig = make_rig("{}");
    rig.rfc_replies(a_replies(&live));
    rig.rfc_replies(b_write_replies(
        lock_reply("h1", false, TR),
        &live,
        ok(""),
        ok(&updated),
    ));
    rig.rfc_replies(vec![open_request(TR, "D", "user")]);
    rig.rfc_replies(proof_steps(
        e070_rows(&[(TR, ""), (task, TR)]),
        e071_rows(&[("R3TR", "MSAG", "ZMSG")]),
    ));
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    let want = format!(
        "{CHANGED_LINE}\nlive hash {}\ntransport request {TR}\nACTIVE\nhash {}",
        rendered(&live).hash,
        rendered(&updated).hash
    );
    assert_exit(&exit, 0, "");
    assert_eq!(exit.stdout, want);
    let bodies: Vec<String> = logged(&rig)
        .iter()
        .map(|call| String::from_utf8_lossy(&call.body).into_owned())
        .collect();
    let query = format!(
        "SELECT PGMID, OBJECT, OBJ_NAME FROM E071 WHERE TRKORR IN ( '{TR}', '{task}' ) AND OBJ_NAME LIKE 'ZMSG%'"
    );
    assert!(bodies.contains(&query), "{bodies:?}");
}

#[test]
fn msag_deploy_accepts_limu_mess_for_every_added_changed_and_deleted_number() {
    let live = class_of(&[("001", "Old", "false"), ("002", "Gone", "false")]);
    let updated = class_of(&[("001", "New", "false"), ("003", "New3", "false")]);
    let file = parsed("E", "Text", &[("001", "New"), ("003", "New3")]);
    let deletion = statement(
        "DOKIL",
        empty(&["OBJECT", "ID", "LANGU", "DOKSTATE", "SELFDEF"]),
    );
    let mut rig = make_rig("{}");
    let mut a = vec![ok(&live)];
    a.extend(lookup_with(true, &[]));
    a.extend(deletion.clone());
    rig.rfc_replies(a);
    let mut b = vec![lock_reply("h1", false, TR), ok(&live)];
    b.extend(lookup_with(true, &[]));
    b.extend(deletion);
    b.extend([ok(""), ok(&updated), ok("")]);
    rig.rfc_replies(b);
    rig.rfc_replies(vec![open_request(TR, "D", "user")]);
    rig.rfc_replies(proof_steps(
        e070_rows(&[(TR, "")]),
        e071_rows(&[
            ("LIMU", "MESS", "ZMSG                001"),
            ("LIMU", "MESS", "ZMSG002"),
            ("LIMU", "MESS", "ZMSG003"),
        ]),
    ));
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    let want = format!(
        "transport request {TR}\nACTIVE\nhash {}",
        rendered(&updated).hash
    );
    assert_exit(&exit, 0, "");
    assert!(exit.stdout.ends_with(&want), "{}", exit.stdout);
}

#[test]
fn msag_deploy_reports_partial_when_a_number_is_not_recorded() {
    let live = class_of(&[]);
    let updated = class_of(&[
        ("001", "One", "false"),
        ("003", "Three", "false"),
        ("005", "Five", "false"),
    ]);
    let file = parsed(
        "E",
        "Text",
        &[("001", "One"), ("003", "Three"), ("005", "Five")],
    );
    let mut rig = make_rig("{}");
    let mut a = vec![ok(&live)];
    a.extend(lookup_with(false, &[]));
    rig.rfc_replies(a);
    let mut b = vec![lock_reply("h1", false, TR), ok(&live)];
    b.extend(lookup_with(false, &[]));
    b.extend([ok(""), ok(&updated), ok("")]);
    rig.rfc_replies(b);
    rig.rfc_replies(vec![open_request(TR, "D", "user")]);
    rig.rfc_replies(proof_steps(e070_rows(&[(TR, "")]), e071_rows(&[])));
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    let missing = format!(
        "PARTIAL: not recorded in the request {TR} (neither R3TR MSAG ZMSG nor LIMU MESS for 001, 003, 005); check the request before releasing it"
    );
    assert_exit(&exit, 1, "");
    assert!(
        exit.stdout
            .ends_with(&format!("transport request {TR}\n{missing}")),
        "{}",
        exit.stdout
    );
    assert!(
        !exit.stdout.lines().any(|line| line.starts_with("hash ")),
        "{}",
        exit.stdout
    );
    let live = class_of(&[]);
    let updated = class_of(&[("001", "One", "false"), ("003", "Three", "false")]);
    let file = parsed("E", "Text", &[("001", "One"), ("003", "Three")]);
    let mut rig = make_rig("{}");
    let mut a = vec![ok(&live)];
    a.extend(lookup_with(false, &[]));
    rig.rfc_replies(a);
    let mut b = vec![lock_reply("h2", false, TR), ok(&live)];
    b.extend(lookup_with(false, &[]));
    b.extend([
        Ok(Response::text(
            403,
            "<err><localizedMessage>Locked by user</localizedMessage></err>",
        )),
        ok(&updated),
        ok(""),
    ]);
    rig.rfc_replies(b);
    rig.rfc_replies(vec![open_request(TR, "D", "user")]);
    rig.rfc_replies(proof_steps(
        e070_rows(&[(TR, "")]),
        e071_rows(&[("LIMU", "MESS", "ZMSG001"), ("LIMU", "MESS", "ZOTH003")]),
    ));
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    let want = format!(
        "transport request {TR}\nPARTIAL: not recorded in the request {TR} (neither R3TR MSAG ZMSG nor LIMU MESS for 003); check the request before releasing it\nPUT failed: HTTP 403: Locked by user"
    );
    assert_exit(&exit, 1, "");
    assert!(exit.stdout.ends_with(&want), "{}", exit.stdout);
    assert_eq!(exit.stdout.matches("PUT failed:").count(), 1);
    let live = class_of(&[]);
    let back = class_of(&[("001", "New", "true")]);
    let file = parsed("E", "Text", &[("001", "New")]);
    let mut rig = make_rig("{}");
    let mut a = vec![ok(&live)];
    a.extend(lookup_with(false, &[]));
    rig.rfc_replies(a);
    let mut b = vec![lock_reply("h3", false, TR), ok(&live)];
    b.extend(lookup_with(false, &[]));
    b.extend([ok(""), ok(&back), ok("")]);
    rig.rfc_replies(b);
    rig.rfc_replies(vec![open_request(TR, "D", "user")]);
    rig.rfc_replies(proof_steps(e070_rows(&[(TR, "")]), e071_rows(&[])));
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    let want = format!(
        "added 001: \"New\"\nlive hash {}\ntransport request {TR}\n{PARTIAL}\nflag 001: selfexplainatory none -> \"true\"\nPARTIAL: not recorded in the request {TR} (neither R3TR MSAG ZMSG nor LIMU MESS for 001); check the request before releasing it",
        rendered(&live).hash
    );
    assert_exit(&exit, 1, "");
    assert_eq!(exit.stdout, want);
}

#[test]
fn msag_deploy_reports_the_request_not_checked() {
    let live = class_with_package("Old");
    let updated = class_with_package("New");
    let file = parsed("E", "Text", &[("001", "New")]);
    let run = |policies: &str, proof: Vec<Reply>| {
        let mut rig = make_rig(policies);
        rig.rfc_replies(a_replies(&live));
        rig.rfc_replies(b_write_replies(
            lock_reply("h1", false, TR),
            &live,
            ok(""),
            ok(&updated),
        ));
        rig.rfc_replies(vec![open_request(TR, "D", "user")]);
        rig.rfc_replies(proof);
        let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
        (rig, exit)
    };
    let base = format!(
        "{CHANGED_LINE}\nlive hash {}\ntransport request {TR}\nACTIVE\nhash {}",
        rendered(&live).hash,
        rendered(&updated).hash
    );
    let e071_bodies = |rig: &Rig| -> Vec<String> {
        logged(rig)
            .iter()
            .map(|call| String::from_utf8_lossy(&call.body).into_owned())
            .filter(|body| body.contains("FROM E071"))
            .collect()
    };
    let mut proof = long_texts(&[]);
    proof.extend(statement("E070", e070_rows(&[])));
    let (rig, exit) = run("{}", proof);
    let want =
        format!("{base}\nW: request {TR} not checked (E070: the reply lacks the request {TR})");
    assert_exit(&exit, 1, "");
    assert_eq!(exit.stdout, want);
    assert!(e071_bodies(&rig).is_empty());
    let rows: Vec<(&str, &str)> = vec![(TR, ""); 51];
    let mut proof = long_texts(&[]);
    proof.extend(statement("E070", e070_rows(&rows)));
    let (rig, exit) = run("{}", proof);
    let want =
        format!("{base}\nW: request {TR} not checked (E070: the reply has more than 50 rows)");
    assert_exit(&exit, 1, "");
    assert_eq!(exit.stdout, want);
    assert!(e071_bodies(&rig).is_empty());
    let rows: Vec<(&str, &str, &str)> = vec![("R3TR", "MSAG", "ZMSG"); 5000];
    let (rig, exit) = run("{}", proof_steps(e070_rows(&[(TR, "")]), e071_rows(&rows)));
    let want =
        format!("{base}\nW: request {TR} not checked (E071: the reply reached the 5000 row limit)");
    assert_exit(&exit, 1, "");
    assert_eq!(exit.stdout, want);
    assert_eq!(e071_bodies(&rig).len(), 1);
    let mut proof = long_texts(&[]);
    proof.extend(statement("E070", e070_rows(&[(TR, "")])));
    proof.extend(statement("E071", Ok(Response::text(500, "<exc/>"))));
    let (_rig, exit) = run("{}", proof);
    let want = format!("{base}\nW: request {TR} not checked (E071: HTTP 500)");
    assert_exit(&exit, 1, "");
    assert_eq!(exit.stdout, want);
    let mut proof = long_texts(&[]);
    proof.extend(statement("E070", e070_rows(&[(TR, "")])));
    let (rig, exit) = run(r#"{"read_table_denied":["E071"]}"#, proof);
    let want = format!(
        "{base}\nW: request {TR} not checked (E071: table E071 is on the read_table_denied list)"
    );
    assert_exit(&exit, 1, "");
    assert_eq!(exit.stdout, want);
    assert!(e071_bodies(&rig).is_empty());
}

#[test]
fn msag_deploy_checks_neither_long_texts_nor_request_after_a_failed_session() {
    let live = class_with_package("Old");
    let updated = class_with_package("New");
    let file = parsed("E", "Text", &[("001", "New")]);
    let base = format!(
        "{CHANGED_LINE}\nlive hash {}\ntransport request {TR}\nACTIVE\nhash {}",
        rendered(&live).hash,
        rendered(&updated).hash
    );
    let mut rig = make_rig("{}");
    rig.rfc_replies(a_replies(&live));
    rig.rfc_replies(b_write_replies(
        lock_reply("h1", false, TR),
        &live,
        ok(""),
        ok(&updated),
    ));
    rig.rfc_replies(vec![open_request(TR, "D", "user")]);
    rig.fake
        .rfc
        .push_back(Err(TransportError::PreSendConnectivity(
            "proof logon failed".into(),
        )));
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    let want = format!(
        "{base}\nW: long texts not checked (pre-send connectivity failure: proof logon failed)\nW: request {TR} not checked (pre-send connectivity failure: proof logon failed)"
    );
    assert_exit(&exit, 1, "");
    assert_eq!(exit.stdout, want);
    let bodies: Vec<String> = logged(&rig)
        .iter()
        .map(|call| String::from_utf8_lossy(&call.body).into_owned())
        .collect();
    assert!(
        !bodies
            .iter()
            .any(|body| body.contains("STRKORR =") || body.contains("FROM E071"))
    );
    let mut rig = make_rig("{}");
    rig.rfc_replies(a_replies(&live));
    rig.rfc_replies(b_write_replies(
        lock_reply("h2", false, TR),
        &live,
        ok(""),
        ok(&updated),
    ));
    rig.rfc_replies(vec![open_request(TR, "D", "user")]);
    rig.rfc_replies(statement("DOKIL", Ok(Response::text(500, "<exc/>"))));
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    let want = format!(
        "{base}\nW: long texts not checked (DOKIL: HTTP 500)\nW: request {TR} not checked (DOKIL: HTTP 500)"
    );
    assert_exit(&exit, 1, "");
    assert_eq!(exit.stdout, want);
    let bodies: Vec<String> = logged(&rig)
        .iter()
        .map(|call| String::from_utf8_lossy(&call.body).into_owned())
        .collect();
    assert!(
        !bodies
            .iter()
            .any(|body| body.contains("STRKORR =") || body.contains("FROM E071"))
    );
}

#[test]
fn msag_deploy_reads_no_request_when_the_read_back_differs() {
    let live = class_with_package("Old");
    let other = class_with_package("Other");
    let file = parsed("E", "Text", &[("001", "New")]);
    let mut rig = make_rig("{}");
    rig.rfc_replies(a_replies(&live));
    rig.rfc_replies(b_write_replies(
        lock_reply("h1", false, TR),
        &live,
        ok(""),
        ok(&other),
    ));
    rig.rfc_replies(vec![open_request(TR, "D", "user")]);
    rig.rfc_replies(long_texts(&[]));
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    let want = format!(
        "{CHANGED_LINE}\nlive hash {}\ntransport request {TR}\n{PARTIAL}\nchanged 001: \"Other\" -> \"New\"",
        rendered(&live).hash
    );
    assert_exit(&exit, 1, "");
    assert_eq!(exit.stdout, want);
    let bodies: Vec<String> = logged(&rig)
        .iter()
        .map(|call| String::from_utf8_lossy(&call.body).into_owned())
        .collect();
    assert!(
        !bodies
            .iter()
            .any(|body| body.contains("STRKORR =") || body.contains("FROM E071"))
    );
}

#[test]
fn msag_deploy_proves_a_changed_description_in_the_request() {
    let live = class_named("Old", &[]);
    let updated = class_named("New", &[]);
    let file = parsed("E", "New", &[]);
    let rows = [
        vec![("R3TR", "MSAG", "ZMSG")],
        vec![("LIMU", "MESS", "ZMSG")],
        vec![("LIMU", "MSAD", "ZMSG     ")],
    ];
    for rows in rows {
        let mut rig = make_rig("{}");
        rig.rfc_replies(vec![ok(&live)]);
        rig.rfc_replies(vec![
            lock_reply("h1", false, TR),
            ok(&live),
            ok(""),
            ok(&updated),
            ok(""),
        ]);
        rig.rfc_replies(vec![open_request(TR, "D", "user")]);
        let mut proof = statement("E070", e070_rows(&[(TR, "")]));
        proof.extend(statement("E071", e071_rows(&rows)));
        rig.rfc_replies(proof);
        let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
        let want = format!(
            "description: \"Old\" -> \"New\"\nlive hash {}\ntransport request {TR}\nACTIVE\nhash {}",
            rendered(&live).hash,
            rendered(&updated).hash
        );
        assert_exit(&exit, 0, "");
        assert_eq!(exit.stdout, want);
        assert_eq!(rig.fake.log.rfc.borrow().len(), 4);
    }
}

#[test]
fn msag_deploy_reports_partial_when_the_description_is_not_recorded() {
    let live = class_named("Old", &[]);
    let updated = class_named("New", &[]);
    let file = parsed("E", "New", &[]);
    let mut rig = make_rig("{}");
    rig.rfc_replies(vec![ok(&live)]);
    rig.rfc_replies(vec![
        lock_reply("h1", false, TR),
        ok(&live),
        ok(""),
        ok(&updated),
        ok(""),
    ]);
    rig.rfc_replies(vec![open_request(TR, "D", "user")]);
    let mut proof = statement("E070", e070_rows(&[(TR, "")]));
    proof.extend(statement("E071", e071_rows(&[("LIMU", "MESS", "ZMSG001")])));
    rig.rfc_replies(proof);
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    let missing = format!(
        "PARTIAL: not recorded in the request {TR} (neither R3TR MSAG ZMSG nor LIMU MESS for the description); check the request before releasing it"
    );
    assert_exit(&exit, 1, "");
    assert!(
        exit.stdout
            .ends_with(&format!("transport request {TR}\n{missing}")),
        "{}",
        exit.stdout
    );
    assert!(
        !exit.stdout.lines().any(|line| line.starts_with("hash ")),
        "{}",
        exit.stdout
    );

    let live = class_named("Old", &[("001", "Old", "false")]);
    let updated = class_named("New", &[("001", "New", "false")]);
    let file = parsed("E", "New", &[("001", "New")]);
    let mut rig = make_rig("{}");
    rig.rfc_replies(a_replies(&live));
    let mut b = vec![lock_reply("h2", false, TR), ok(&live)];
    b.extend(lookup_ok_for_one());
    b.push(Ok(Response::text(
        403,
        "<err><localizedMessage>Locked by user</localizedMessage></err>",
    )));
    b.push(ok(&updated));
    b.push(ok(""));
    rig.rfc_replies(b);
    rig.rfc_replies(vec![open_request(TR, "D", "user")]);
    rig.rfc_replies(proof_steps(e070_rows(&[(TR, "")]), e071_rows(&[])));
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    let missing = format!(
        "PARTIAL: not recorded in the request {TR} (neither R3TR MSAG ZMSG nor LIMU MESS for 001, the description); check the request before releasing it"
    );
    assert_exit(&exit, 1, "");
    assert!(
        exit.stdout.ends_with(&format!(
            "transport request {TR}\n{missing}\nPUT failed: HTTP 403: Locked by user"
        )),
        "{}",
        exit.stdout
    );
    assert!(
        !exit.stdout.lines().any(|line| line.starts_with("hash ")),
        "{}",
        exit.stdout
    );
}

#[test]
fn msag_deploy_reads_the_request_for_a_description_only_plan() {
    let live = class_named("Old", &[]);
    let updated = class_named("New", &[]);
    let file = parsed("E", "New", &[]);
    let mut rig = make_rig("{}");
    rig.rfc_replies(vec![ok(&live)]);
    rig.rfc_replies(vec![
        lock_reply("h1", false, TR),
        ok(&live),
        ok(""),
        ok(&updated),
        ok(""),
    ]);
    rig.rfc_replies(vec![open_request(TR, "D", "user")]);
    let mut proof = statement("E070", e070_rows(&[(TR, "")]));
    proof.extend(statement("E071", e071_rows(&[("LIMU", "MESS", "ZMSG")])));
    rig.rfc_replies(proof);
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    let want = format!(
        "description: \"Old\" -> \"New\"\nlive hash {}\ntransport request {TR}\nACTIVE\nhash {}",
        rendered(&live).hash,
        rendered(&updated).hash
    );
    assert_exit(&exit, 0, "");
    assert_eq!(exit.stdout, want);
    assert_eq!(rig.fake.log.rfc.borrow().len(), 4);
    assert_eq!(rig.fake.log.closes.get(), 4);
    let bodies: Vec<String> = logged(&rig)
        .iter()
        .map(|call| String::from_utf8_lossy(&call.body).into_owned())
        .collect();
    assert!(bodies.iter().any(|body| body.contains("FROM E070")));
    assert!(bodies.iter().any(|body| body.contains("FROM E071")));
    assert!(!bodies.iter().any(|body| body.contains("DOKIL")));
    assert!(!exit.stdout.contains("long texts not checked"));

    let mut rig = make_rig("{}");
    rig.rfc_replies(vec![ok(&live)]);
    rig.rfc_replies(vec![
        lock_reply("h2", false, TR),
        ok(&live),
        ok(""),
        ok(&updated),
        ok(""),
    ]);
    rig.rfc_replies(vec![open_request(TR, "D", "user")]);
    rig.fake
        .rfc
        .push_back(Err(TransportError::PreSendConnectivity(
            "proof logon failed".into(),
        )));
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::RfcSadt), None);
    let want = format!(
        "description: \"Old\" -> \"New\"\nlive hash {}\ntransport request {TR}\nACTIVE\nhash {}\nW: request {TR} not checked (pre-send connectivity failure: proof logon failed)",
        rendered(&live).hash,
        rendered(&updated).hash
    );
    assert_exit(&exit, 1, "");
    assert_eq!(exit.stdout, want);
    assert_eq!(exit.stdout.matches("W: ").count(), 1);
    assert_eq!(rig.fake.log.rfc.borrow().len(), 4);
}

struct NoWait;

impl Clock for NoWait {
    fn wait(&mut self, _: Duration, _: &dyn Fn() -> bool) -> bool {
        panic!("a successful run does not wait");
    }

    fn elapsed(&self) -> Duration {
        Duration::ZERO
    }
}

struct ReadyClock;

impl Clock for ReadyClock {
    fn wait(&mut self, _: Duration, _: &dyn Fn() -> bool) -> bool {
        true
    }

    fn elapsed(&self) -> Duration {
        Duration::ZERO
    }
}

#[test]
fn msag_runner_runs_from_the_message_class_test_rig() {
    let mut rig = make_rig("{}");
    let now = Rc::new(Cell::new(Duration::ZERO));
    let sap = new_sap(true, &now, Box::new(|_| World::default()));
    sap.borrow_mut().reply_with = Some(msag_reply_with(&["001 done"], "ACTIVE"));
    rig.adt(ok(""));
    rig.runner_sessions(&sap, 5);
    rig.adt(ok(""));
    let connection = connect(&rig);
    let mut before = rig.fake.adt(&connection).expect("the before session");
    before.request(Request::get("/before")).unwrap();
    let cancel = CancelFlag::new();
    let mut clock = NoWait;
    let messages = [("001", "First")];
    let written = msag_runner::write(MsagWrite {
        connection: &connection,
        backend: BackendKind::AdtHttp,
        master: "EN",
        factories: &mut rig.fake,
        name: "ZMSG",
        package: "ZPKG",
        tr: Some(TR),
        messages: &messages,
        now: 1_800_000_000,
        cancel: &cancel,
        announce: None,
        clock: &mut clock,
    })
    .expect("the write ran");

    assert_eq!(
        written.outcome,
        Outcome::Done {
            done: vec!["001".to_owned()],
        }
    );
    assert!(!written.retired);
    let closed = written.close();
    assert!(closed.leftovers.is_empty(), "{:?}", closed.leftovers);
    assert!(!closed.left_a_class);
    assert!(sap.borrow().classes.is_empty());
    let mut after = rig.fake.adt(&connection).expect("the after session");
    after.request(Request::get("/after")).unwrap();

    assert!(rig.fake.adt.is_empty());
    let calls = rig.fake.log.calls.borrow();
    assert_eq!(calls.first().map(|call| call.uri.as_str()), Some("/before"));
    assert_eq!(calls.last().map(|call| call.uri.as_str()), Some("/after"));
    let posts: Vec<usize> = calls
        .iter()
        .enumerate()
        .filter(|(_, call)| {
            call.method == "POST" && call.uri.starts_with("/sap/bc/adt/oo/classrun/")
        })
        .map(|(index, _)| index)
        .collect();
    assert_eq!(posts.len(), 1, "{calls:?}");
    assert!(
        posts[0] > 0 && posts[0] + 1 < calls.len(),
        "{posts:?} in {} calls",
        calls.len()
    );
}

fn flagged_lookup(live: &str) -> Vec<Reply> {
    let mut replies = vec![ok(live)];
    replies.extend(statement("T100", empty(&["MSGNR", "SPRSL"])));
    replies.extend(statement("T100U", t100u_rows(&[("001", "1")])));
    replies.extend(statement("DOKIL", dokil_rows(&[])));

    replies
}

fn flagged_lock_replies(live: &str) -> Vec<Reply> {
    let mut replies = vec![lock_reply("h1", false, TR)];
    replies.extend(flagged_lookup(live));

    replies
}

fn runner_deploy_rig(live: &str, lock_replies: Vec<Reply>) -> (Rig, Shared) {
    let now = Rc::new(Cell::new(Duration::ZERO));
    let sap = new_sap(true, &now, Box::new(|_| World::default()));
    sap.borrow_mut().reply_with = Some(msag_reply_with(&["001 done"], "ACTIVE"));
    let mut rig = make_rig("{}");
    rig.adt_replies(vec![ok(live)]);
    rig.adt_replies(flagged_lookup(live));
    rig.adt_replies(lock_replies);
    rig.adt_replies(vec![open_request(TR, "D", "user")]);

    (rig, sap)
}

fn runner_deploy(rig: &mut Rig, file: &ParsedFile) -> Exit {
    let mut clock = NoWait;

    runner_deploy_with_clock(rig, file, &mut clock)
}

fn runner_deploy_with_clock(rig: &mut Rig, file: &ParsedFile, clock: &mut dyn Clock) -> Exit {
    let connection = connect(rig);

    deploy_with_runner(
        &connection,
        &mut rig.fake,
        Some(BackendKind::AdtHttp),
        "ZMSG",
        file,
        None,
        None,
        |_| {},
        clock,
    )
}

fn message_class_put_and_unlock_calls(rig: &Rig) -> (usize, usize) {
    let calls = logged(rig);
    let puts = calls
        .iter()
        .filter(|call| call.method == "PUT" && call.uri.starts_with("/sap/bc/adt/messageclass/"))
        .count();
    let unlocks = calls
        .iter()
        .filter(|call| {
            call.uri
                .contains("/sap/bc/adt/messageclass/zmsg?_action=UNLOCK")
        })
        .count();

    (puts, unlocks)
}

fn classrun_posts(rig: &Rig) -> usize {
    logged(rig)
        .iter()
        .filter(|call| call.method == "POST" && call.uri.starts_with("/sap/bc/adt/oo/classrun/"))
        .count()
}

fn runner_leftover_rig(live: &str, updated: &str) -> (Rig, Shared) {
    let mut lock_replies = flagged_lock_replies(live);
    lock_replies.push(ok(updated));
    lock_replies.push(ok(""));
    let (mut rig, sap) = runner_deploy_rig(live, lock_replies);
    sap.borrow_mut().failing_deletes = 10;
    rig.adt_replies(evidence_for_one());
    rig.runner_sessions(&sap, 2);
    rig.adt_replies(proof_steps(
        e070_rows(&[(TR, "")]),
        e071_rows(&[("R3TR", "MSAG", "ZMSG")]),
    ));
    rig.adt_replies(evidence_for_one());
    rig.runner_sessions(&sap, 4);

    (rig, sap)
}

fn mcp_runner_rig(live: &str, updated: &str, failing_deletes: bool) -> (Rig, Shared) {
    let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
    rig.adt(ok(live));
    rig.adt_replies(flagged_lookup(live));
    rig.adt(ok(live));
    rig.adt_replies(flagged_lookup(live));
    let mut lock_replies = flagged_lock_replies(live);
    lock_replies.push(ok(updated));
    lock_replies.push(ok(""));
    rig.adt_replies(lock_replies);
    rig.adt_replies(vec![open_request(TR, "D", "user")]);
    let now = Rc::new(Cell::new(Duration::ZERO));
    let sap = new_sap(true, &now, Box::new(|_| World::default()));
    sap.borrow_mut().reply_with = Some(msag_reply_with(&["001 done"], "ACTIVE"));
    sap.borrow_mut().failing_deletes = usize::from(failing_deletes) * 10;
    rig.adt_replies(evidence_for_one());
    rig.runner_sessions(&sap, 2);
    rig.adt_replies(proof_steps(
        e070_rows(&[(TR, "")]),
        e071_rows(&[("R3TR", "MSAG", "ZMSG")]),
    ));
    rig.adt_replies(evidence_for_one());
    rig.runner_sessions(&sap, if failing_deletes { 4 } else { 3 });

    (rig, sap)
}

thread_local! {
    static WATCHED: RefCell<Option<Shared>> = const { RefCell::new(None) };
    static ANNOUNCED: RefCell<Vec<(usize, String)>> = const { RefCell::new(Vec::new()) };
}

fn note_announcement(line: &str) {
    let held = WATCHED.with(|sap| {
        sap.borrow()
            .as_ref()
            .map_or(0, |sap| sap.borrow().classes.len())
    });

    ANNOUNCED.with(|seen| seen.borrow_mut().push((held, line.to_owned())));
}

#[test]
fn deploy_msag_writes_case_d_through_the_runner() {
    let live = class_with_package("Old");
    let updated = class_with_package("New");
    let xml = msag_xml("ZMSG", "EN", &[("001", "New")]);
    let mut lock_replies = flagged_lock_replies(&live);
    lock_replies.push(ok(&updated));
    lock_replies.push(ok(""));
    let (mut rig, sap) = runner_deploy_rig(&live, lock_replies);
    let path = write_msag(&rig, "zmsg.msag.xml", &xml);
    rig.adt_replies(evidence_for_one());
    rig.runner_sessions(&sap, 2);
    rig.adt_replies(proof_steps(
        e070_rows(&[(TR, "")]),
        e071_rows(&[("R3TR", "MSAG", "ZMSG")]),
    ));
    rig.adt_replies(evidence_for_one());
    rig.runner_sessions(&sap, 3);
    let exit = rig.cli(&[
        "deploy",
        "MSAG",
        "ZMSG",
        &path,
        "--conn",
        "DEV_100",
        "--backend",
        "adt",
    ]);
    assert_eq!(exit.code, 0, "{exit:?}");
    let lines: Vec<&str> = exit.stdout.lines().collect();
    assert_eq!(
        lines
            .iter()
            .filter(|line| line.starts_with("RUNNER: "))
            .count(),
        1,
        "{lines:?}"
    );
    let hash_line = format!("hash {}", rendered(&updated).hash);
    assert_eq!(&lines[lines.len() - 2..], &["ACTIVE", hash_line.as_str()]);
    assert_eq!(sap.borrow().posts, 1);
    let payload = payload_of(&sap.borrow().posted[0]);
    assert!(
        payload.lines().any(|line| line == "MSG=001=New"),
        "{payload}"
    );
    assert_eq!(classrun_posts(&rig), 1);
    assert_eq!(message_class_put_and_unlock_calls(&rig).0, 0);
    assert!(sap.borrow().classes.is_empty());
}

#[test]
fn msag_deploy_publishes_the_runner_leftover_through_the_announcer() {
    let live = class_with_package("Old");
    let updated = class_with_package("New");
    let file = parsed("E", "Text", &[("001", "New")]);

    let (mut rig, sap) = runner_leftover_rig(&live, &updated);
    let connection = connect(&rig);
    let mut clock = NoWait;
    WATCHED.with(|watched| *watched.borrow_mut() = Some(sap.clone()));
    ANNOUNCED.with(|seen| seen.borrow_mut().clear());
    let exit = deploy_with_runner(
        &connection,
        &mut rig.fake,
        Some(BackendKind::AdtHttp),
        "ZMSG",
        &file,
        None,
        None,
        note_announcement,
        &mut clock,
    );
    assert_eq!(exit.code, 1, "{exit:?}");
    assert_eq!(sap.borrow().classes.len(), 1);
    let name = sap.borrow().classes.keys().next().unwrap().clone();
    let announced = ANNOUNCED.with(|seen| seen.borrow().clone());
    assert!(
        announced.iter().any(|(held, line)| {
            *held == 0
                && line.starts_with(&format!("I: creating the temporary runner class {name} "))
        }),
        "{announced:?}"
    );
    assert!(
        announced
            .iter()
            .any(|(_, line)| line.starts_with(&format!("RUNNER_LEFTOVER: {name}"))),
        "{announced:?}"
    );
    assert!(
        !exit.stderr.contains("RUNNER_LEFTOVER: "),
        "{}",
        exit.stderr
    );

    let (mut rig, sap) = runner_leftover_rig(&live, &updated);
    let xml = msag_xml("ZMSG", "EN", &[("001", "New")]);
    let path = write_msag(&rig, "zmsg.msag.xml", &xml);
    let exit = rig.cli(&[
        "deploy",
        "MSAG",
        "ZMSG",
        &path,
        "--conn",
        "DEV_100",
        "--backend",
        "adt",
    ]);
    assert_eq!(exit.code, 1, "{exit:?}");
    assert_eq!(sap.borrow().classes.len(), 1);
    assert!(
        !exit.stderr.contains("RUNNER_LEFTOVER: "),
        "{}",
        exit.stderr
    );

    let (mut rig, sap) = runner_leftover_rig(&live, &updated);
    let exit = deploy_call(&mut rig, &file, Some(BackendKind::AdtHttp), None);
    assert_eq!(exit.code, 1, "{exit:?}");
    assert_eq!(sap.borrow().classes.len(), 1);
    let name = sap.borrow().classes.keys().next().unwrap().clone();
    assert!(
        exit.stderr
            .lines()
            .any(|line| line.starts_with(&format!("RUNNER_LEFTOVER: {name}"))),
        "{}",
        exit.stderr
    );
}

#[test]
fn abap_deploy_msag_writes_case_d_through_the_runner() {
    let live = class_with_package("Old");
    let updated = class_with_package("New");
    let source = msag_xml("ZMSG", "EN", &[("001", "New")]);
    let arguments = json!({
        "conn": "DEV_100", "type": "MSAG", "name": "ZMSG", "source": source, "tr": TR,
    });
    let report_line =
        "001: self-explanatory flag 1 or 2: written through a temporary class, the flag stays";

    let (mut rig, sap) = mcp_runner_rig(&live, &updated, false);
    let (simulated, deployed) = rig.simulate_then_deploy(arguments.clone(), |_| {});
    assert!(!simulated.is_error, "{}", simulated.text);
    assert!(simulated.text.contains(report_line), "{}", simulated.text);
    assert!(!deployed.is_error, "{}", deployed.text);
    assert_eq!(deployed.structured["status"], "ACTIVE");
    assert!(deployed.text.contains(report_line), "{}", deployed.text);
    assert_eq!(sap.borrow().posts, 1);
    let payload = payload_of(&sap.borrow().posted[0]);
    assert!(
        payload.lines().any(|line| line == "MSG=001=New"),
        "{payload}"
    );
    assert_eq!(classrun_posts(&rig), 1);
    assert_eq!(message_class_put_and_unlock_calls(&rig).0, 0);
    assert!(sap.borrow().classes.is_empty());

    let (mut rig, sap) = mcp_runner_rig(&live, &updated, true);
    let (simulated, deployed) = rig.simulate_then_deploy(arguments, |_| {});
    assert!(!simulated.is_error, "{}", simulated.text);
    assert!(deployed.is_error, "{}", deployed.text);
    assert_eq!(sap.borrow().classes.len(), 1);
    let name = sap.borrow().classes.keys().next().unwrap().clone();
    assert_eq!(
        deployed.structured["runner_leftover"].as_str(),
        Some(name.as_str())
    );
}

#[test]
fn msag_deploy_refuses_a_case_d_text_the_runner_payload_refuses() {
    let live = class_with_package("Old");
    for text in ["Tab\there", "Del\u{007f}here", "Sep\u{2028}here"] {
        let file = parsed("E", "Text", &[("001", text), ("002", "Added")]);
        let mut lock_replies = flagged_lock_replies(&live);
        lock_replies.push(ok(""));
        let (mut rig, sap) = runner_deploy_rig(&live, lock_replies);
        rig.adt_replies(evidence_for_one());
        let exit = deploy_call(&mut rig, &file, Some(BackendKind::AdtHttp), None);
        assert_eq!(exit.code, 2, "{text:?}: {exit:?}");
        assert!(
            exit.stderr.lines().any(
                |line| line == "STOP: message 001 text holds a control character or line break"
            ),
            "{text:?}: {}",
            exit.stderr
        );
        assert_eq!(message_class_put_and_unlock_calls(&rig), (0, 1), "{text:?}");
        assert_eq!(classrun_posts(&rig), 0, "{text:?}");
        assert!(sap.borrow().classes.is_empty(), "{text:?}");
    }
}

#[test]
fn msag_deploy_writes_case_d_through_the_runner_and_sends_no_put_when_nothing_is_left() {
    let live = class_with_package("Old");
    let updated = class_with_package("New");
    let file = parsed("E", "Text", &[("001", "New")]);
    let mut lock_replies = flagged_lock_replies(&live);
    lock_replies.push(ok(&updated));
    lock_replies.push(ok(""));
    let (mut rig, sap) = runner_deploy_rig(&live, lock_replies);
    rig.adt_replies(evidence_for_one());
    rig.runner_sessions(&sap, 2);
    rig.adt_replies(proof_steps(
        e070_rows(&[(TR, "")]),
        e071_rows(&[("R3TR", "MSAG", "ZMSG")]),
    ));
    rig.adt_replies(evidence_for_one());
    rig.runner_sessions(&sap, 3);
    let exit = runner_deploy(&mut rig, &file);
    assert_exit(&exit, 0, "");
    let lines: Vec<&str> = exit.stdout.lines().collect();
    let runner_lines: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.starts_with("RUNNER: "))
        .map(|(index, _)| index)
        .collect();
    assert_eq!(runner_lines.len(), 1, "{lines:?}");
    let runner_at = runner_lines[0];
    assert_eq!(lines[runner_at + 1], format!("transport request {TR}"));
    let hash_line = format!("hash {}", rendered(&updated).hash);
    assert_eq!(&lines[lines.len() - 2..], &["ACTIVE", hash_line.as_str()]);
    assert!(!exit.stdout.contains("reconciled"));
    let calls = logged(&rig);
    let puts = calls
        .iter()
        .filter(|call| call.method == "PUT" && call.uri.starts_with("/sap/bc/adt/messageclass/"))
        .count();
    assert_eq!(puts, 0, "{calls:?}");
    let posts: Vec<usize> = calls
        .iter()
        .enumerate()
        .filter(|(_, call)| {
            call.method == "POST" && call.uri.starts_with("/sap/bc/adt/oo/classrun/")
        })
        .map(|(index, _)| index)
        .collect();
    assert_eq!(posts.len(), 1, "{calls:?}");
    let lock_at = calls
        .iter()
        .position(|call| {
            call.uri
                .contains("/sap/bc/adt/messageclass/zmsg?_action=LOCK")
        })
        .unwrap();
    let unlock_at = calls
        .iter()
        .position(|call| {
            call.uri
                .contains("/sap/bc/adt/messageclass/zmsg?_action=UNLOCK")
        })
        .unwrap();
    let delete_at = calls
        .iter()
        .position(|call| call.method == "DELETE" && call.uri.starts_with("/sap/bc/adt/oo/classes/"))
        .unwrap();
    assert!(lock_at < posts[0], "{lock_at} {posts:?}");
    assert!(unlock_at < delete_at, "{unlock_at} {delete_at}");
    let body_at = |at: usize| String::from_utf8_lossy(&calls[at].body).to_ascii_uppercase();
    let selects = |needle: &str| -> Vec<usize> {
        calls
            .iter()
            .enumerate()
            .filter(|(_, call)| {
                let body = String::from_utf8_lossy(&call.body).to_ascii_uppercase();
                body.contains("SELECT") && body.contains(needle)
            })
            .map(|(index, _)| index)
            .collect()
    };
    let dokhl = selects("FROM DOKHL");
    let doktl = selects("FROM DOKTL");
    let t100 = selects("TEXT FROM T100");
    let t100u: Vec<usize> = selects("FROM T100U")
        .into_iter()
        .filter(|at| {
            (dokhl.first().is_some_and(|start| *start < *at) && *at < posts[0])
                || (dokhl.get(1).is_some_and(|start| *start < *at) && *at < unlock_at)
        })
        .collect();
    let tables = [&dokhl, &doktl, &t100, &t100u];
    for positions in tables {
        assert_eq!(positions.len(), 2, "{positions:?} in {calls:?}");
        assert!(positions[0] < posts[0], "{positions:?} {posts:?}");
        assert!(
            posts[0] < positions[1] && positions[1] < unlock_at,
            "{positions:?} {} {unlock_at}",
            posts[0]
        );
    }
    assert_eq!(dokhl.len() + doktl.len() + t100.len() + t100u.len(), 8);
    for at in [dokhl[0], dokhl[1], doktl[0], doktl[1]] {
        let body = body_at(at);
        assert_eq!(body.matches("'ZMSG").count(), 1, "{body}");
        assert!(body.contains("'ZMSG001'"), "{body}");
    }
    for at in [t100[0], t100[1]] {
        let body = body_at(at);
        assert_eq!(body.matches("MSGNR IN").count(), 1, "{body}");
        assert!(body.contains("MSGNR IN ( '001' )"), "{body}");
    }
    assert!(sap.borrow().classes.is_empty());
    assert!(rig.fake.adt.is_empty());
    assert_eq!(rig.fake.log.closes.get(), 13);
}

#[test]
fn msag_deploy_writes_cases_a_and_b_through_the_runner() {
    type DokilRow = (&'static str, &'static str, &'static str, &'static str);
    let cases: [(&str, &str, &[DokilRow], &str); 2] = [
        (
            "a",
            "true",
            &[("ZMSG001", "E", "A", "")],
            "001: case (a): written through a temporary class, long texts and the flag stay",
        ),
        (
            "b",
            "false",
            &[("ZMSG001", "D", "A", "")],
            "001: case (b): written through a temporary class, long texts and the flag stay",
        ),
    ];
    for (case, flag, rows, report_line) in cases {
        let live = class_of(&[("001", "Old", flag)]);
        let updated = class_of(&[("001", "New", flag)]);
        let file = parsed("E", "Text", &[("001", "New")]);
        let mut lock_replies = vec![lock_reply("h1", false, TR), ok(&live)];
        lock_replies.extend(statement("T100", empty(&["MSGNR", "SPRSL"])));
        lock_replies.extend(statement("T100U", t100u_rows(&[("001", "")])));
        lock_replies.extend(statement("DOKIL", dokil_rows(rows)));
        lock_replies.push(ok(&updated));
        lock_replies.push(ok(""));
        let now = Rc::new(Cell::new(Duration::ZERO));
        let sap = new_sap(true, &now, Box::new(|_| World::default()));
        sap.borrow_mut().reply_with = Some(msag_reply_with(&["001 done"], "ACTIVE"));
        let mut rig = make_rig("{}");
        rig.adt_replies(vec![ok(&live)]);
        let mut lookup = vec![ok(&live)];
        lookup.extend(statement("T100", empty(&["MSGNR", "SPRSL"])));
        lookup.extend(statement("T100U", t100u_rows(&[("001", "")])));
        lookup.extend(statement("DOKIL", dokil_rows(rows)));
        rig.adt_replies(lookup);
        rig.adt_replies(lock_replies);
        rig.adt_replies(vec![open_request(TR, "D", "user")]);
        rig.adt_replies(evidence_for_one());
        rig.runner_sessions(&sap, 2);
        let mut proof = long_texts(rows);
        proof.extend(statement("E070", e070_rows(&[(TR, "")])));
        proof.extend(statement("E071", e071_rows(&[("R3TR", "MSAG", "ZMSG")])));
        rig.adt_replies(proof);
        rig.adt_replies(evidence_for_one());
        rig.runner_sessions(&sap, 3);
        let exit = runner_deploy(&mut rig, &file);
        assert_eq!(exit.code, 0, "{case}: {exit:?}");
        let lines: Vec<&str> = exit.stdout.lines().collect();
        assert!(lines.contains(&report_line), "{case}: {lines:?}");
        assert_eq!(classrun_posts(&rig), 1, "{case}");
        assert_eq!(message_class_put_and_unlock_calls(&rig).0, 0, "{case}");
        let hash_line = format!("hash {}", rendered(&updated).hash);
        assert_eq!(
            &lines[lines.len() - 2..],
            &["ACTIVE", hash_line.as_str()],
            "{case}"
        );
        assert!(sap.borrow().classes.is_empty(), "{case}");
    }
}

#[test]
fn msag_deploy_puts_the_other_messages_without_the_runner_texts() {
    let live = class_with_package("Old");
    let updated = class_of(&[("001", "New", "false"), ("002", "Added", "false")]);
    let file = parsed("E", "Text", &[("001", "New"), ("002", "Added")]);

    let mut lock_replies = flagged_lock_replies(&live);
    lock_replies.push(ok(""));
    lock_replies.push(ok(&updated));
    lock_replies.push(ok(""));
    let (mut rig, sap) = runner_deploy_rig(&live, lock_replies);
    rig.adt_replies(evidence_for_one());
    rig.runner_sessions(&sap, 2);
    rig.adt_replies(proof_steps(
        e070_rows(&[(TR, "")]),
        e071_rows(&[("R3TR", "MSAG", "ZMSG")]),
    ));
    rig.adt_replies(evidence_for_one());
    rig.runner_sessions(&sap, 3);
    let exit = runner_deploy(&mut rig, &file);
    assert_eq!(exit.code, 0, "{exit:?}");
    let calls = logged(&rig);
    let puts: Vec<&Request> = calls
        .iter()
        .filter(|call| call.method == "PUT" && call.uri.starts_with("/sap/bc/adt/messageclass/"))
        .collect();
    assert_eq!(puts.len(), 1, "{calls:?}");
    let body = String::from_utf8_lossy(&puts[0].body);
    assert!(body.contains("002"), "{body}");
    assert!(!body.contains("001"), "{body}");
    let posts: Vec<usize> = calls
        .iter()
        .enumerate()
        .filter(|(_, call)| {
            call.method == "POST" && call.uri.starts_with("/sap/bc/adt/oo/classrun/")
        })
        .map(|(index, _)| index)
        .collect();
    assert_eq!(posts.len(), 1, "{calls:?}");
    let put_at = calls
        .iter()
        .position(|call| call.method == "PUT" && call.uri.starts_with("/sap/bc/adt/messageclass/"))
        .unwrap();
    assert!(posts[0] < put_at, "{} {put_at}", posts[0]);
    let unlock_at = calls
        .iter()
        .position(|call| {
            call.uri
                .contains("/sap/bc/adt/messageclass/zmsg?_action=UNLOCK")
        })
        .unwrap();
    let delete_at = calls
        .iter()
        .position(|call| call.method == "DELETE" && call.uri.starts_with("/sap/bc/adt/oo/classes/"))
        .unwrap();
    assert!(unlock_at < delete_at, "{unlock_at} {delete_at}");
    assert!(sap.borrow().classes.is_empty());

    let mut lock_replies = flagged_lock_replies(&live);
    lock_replies.push(ok(""));
    lock_replies.push(ok(&updated));
    lock_replies.push(ok(""));
    let (mut rig, sap) = runner_deploy_rig(&live, lock_replies);
    let cancel = rig.fake.cancel.clone();
    sap.borrow_mut().on_post = Some(Box::new(move || cancel.set()));
    rig.adt_replies(evidence_for_one());
    rig.runner_sessions(&sap, 2);
    rig.adt_replies(proof_steps(
        e070_rows(&[(TR, "")]),
        e071_rows(&[("R3TR", "MSAG", "ZMSG")]),
    ));
    rig.adt_replies(evidence_for_one());
    rig.runner_sessions(&sap, 3);
    let exit = runner_deploy(&mut rig, &file);
    assert_eq!(exit.code, 0, "{exit:?}");
    let calls = logged(&rig);
    let puts = calls
        .iter()
        .filter(|call| call.method == "PUT" && call.uri.starts_with("/sap/bc/adt/messageclass/"))
        .count();
    assert_eq!(puts, 1, "{calls:?}");
}

#[test]
fn msag_deploy_exits_1_when_the_put_after_the_runner_is_not_sent() {
    let live = class_with_package("Old");
    let updated = class_of(&[("001", "New", "false"), ("002", "Added", "false")]);
    let back_without_added = class_of(&[("001", "New", "false")]);
    let file = parsed("E", "Text", &[("001", "New"), ("002", "Added")]);
    let cases = [
        (
            back_without_added.as_str(),
            long_texts(&[]),
            "PARTIAL: the message class still differs from the file after the runner as listed below (flag and long text lines: before -> after); check with read before retrying\nadded 002: \"Added\"".to_owned(),
        ),
        (
            updated.as_str(),
            proof_steps(
                e070_rows(&[(TR, "")]),
                e071_rows(&[("R3TR", "MSAG", "ZMSG")]),
            ),
            format!(
                "ACTIVE (reconciled): the message class equals the file; check with read before retrying\nhash {}",
                rendered(&updated).hash
            ),
        ),
    ];
    for (back, proof, want) in cases {
        let mut lock_replies = flagged_lock_replies(&live);
        lock_replies.push(Err(TransportError::PreSendConnectivity("down".into())));
        lock_replies.push(ok(""));
        let (mut rig, sap) = runner_deploy_rig(&live, lock_replies);
        rig.adt_replies(evidence_for_one());
        rig.runner_sessions(&sap, 2);
        rig.adt_replies(vec![ok(back)]);
        rig.adt_replies(proof);
        rig.adt_replies(evidence_for_one());
        rig.runner_sessions(&sap, 3);
        let exit = runner_deploy(&mut rig, &file);
        assert_eq!(exit.code, 1, "{exit:?}");
        assert!(
            exit.stderr
                .contains("ERROR: pre-send connectivity failure: down"),
            "{}",
            exit.stderr
        );
        assert!(
            exit.stdout.ends_with(&want),
            "{}\nwant tail {want}",
            exit.stdout
        );
        let calls = logged(&rig);
        let unlocks = calls
            .iter()
            .filter(|call| {
                call.uri
                    .contains("/sap/bc/adt/messageclass/zmsg?_action=UNLOCK")
            })
            .count();
        assert_eq!(unlocks, 1, "{calls:?}");
        assert!(sap.borrow().classes.is_empty());
    }
}

#[test]
fn msag_deploy_reports_a_refused_put_after_the_runner() {
    let live = class_with_package("Old");
    let back_class = class_of(&[("001", "New", "false")]);
    let file = parsed("E", "Text", &[("001", "New"), ("002", "Added")]);
    let mut lock_replies = flagged_lock_replies(&live);
    lock_replies.push(Ok(Response::text(
        403,
        "<err><localizedMessage>Locked by user</localizedMessage></err>",
    )));
    lock_replies.push(ok(&back_class));
    lock_replies.push(ok(""));
    let (mut rig, sap) = runner_deploy_rig(&live, lock_replies);
    rig.adt_replies(evidence_for_one());
    rig.runner_sessions(&sap, 2);
    rig.adt_replies(long_texts(&[]));
    rig.adt_replies(evidence_for_one());
    rig.runner_sessions(&sap, 3);
    let exit = runner_deploy(&mut rig, &file);
    assert_eq!(exit.code, 1, "{exit:?}");
    let lines: Vec<&str> = exit.stdout.lines().collect();
    let header = "PARTIAL: the message class still differs from the file after the PUT as listed below (flag and long text lines: before -> after); check with read before retrying";
    let at = lines
        .iter()
        .position(|line| *line == header)
        .expect("after the PUT header");
    assert_eq!(
        lines[at + 1],
        "PUT failed: HTTP 403: Locked by user",
        "{lines:?}"
    );
    let calls = logged(&rig);
    let unlocks = calls
        .iter()
        .filter(|call| {
            call.uri
                .contains("/sap/bc/adt/messageclass/zmsg?_action=UNLOCK")
        })
        .count();
    assert_eq!(unlocks, 1, "{calls:?}");
    assert!(sap.borrow().classes.is_empty());
}

#[test]
fn msag_deploy_names_the_runner_when_it_sent_no_put() {
    let live = class_with_package("Old");
    let file = parsed("E", "Text", &[("001", "New")]);
    let cases = [
        (
            class_with_package("Old"),
            "REJECTED: the message class is unchanged after the runner; check with read before retrying".to_owned(),
        ),
        (
            class_with_package("Other"),
            "PARTIAL: the message class still differs from the file after the runner as listed below (flag and long text lines: before -> after); check with read before retrying\nchanged 001: \"Other\" -> \"New\"".to_owned(),
        ),
    ];
    for (back, want) in cases {
        let mut lock_replies = flagged_lock_replies(&live);
        lock_replies.push(ok(back));
        lock_replies.push(ok(""));
        let (mut rig, sap) = runner_deploy_rig(&live, lock_replies);
        rig.adt_replies(evidence_for_one());
        rig.runner_sessions(&sap, 2);
        rig.adt_replies(long_texts(&[]));
        rig.adt_replies(evidence_for_one());
        rig.runner_sessions(&sap, 3);
        let exit = runner_deploy(&mut rig, &file);
        assert_exit(&exit, 1, "");
        assert!(
            exit.stdout.ends_with(&want),
            "{}\nwant tail {want}",
            exit.stdout
        );
        let calls = logged(&rig);
        let puts = calls
            .iter()
            .filter(|call| {
                call.method == "PUT" && call.uri.starts_with("/sap/bc/adt/messageclass/")
            })
            .count();
        assert_eq!(puts, 0, "{calls:?}");
    }
}

#[test]
fn msag_deploy_exits_1_when_the_runner_class_is_not_removed() {
    let live = class_with_package("Old");
    let updated = class_with_package("New");
    let file = parsed("E", "Text", &[("001", "New")]);
    let mut lock_replies = flagged_lock_replies(&live);
    lock_replies.push(ok(&updated));
    lock_replies.push(ok(""));
    let (mut rig, sap) = runner_deploy_rig(&live, lock_replies);
    sap.borrow_mut().failing_deletes = 10;
    rig.adt_replies(evidence_for_one());
    rig.runner_sessions(&sap, 2);
    rig.adt_replies(proof_steps(
        e070_rows(&[(TR, "")]),
        e071_rows(&[("R3TR", "MSAG", "ZMSG")]),
    ));
    rig.adt_replies(evidence_for_one());
    rig.runner_sessions(&sap, 4);
    let exit = runner_deploy(&mut rig, &file);
    assert_eq!(exit.code, 1, "{exit:?}");
    let lines: Vec<&str> = exit.stdout.lines().collect();
    let hash_line = format!("hash {}", rendered(&updated).hash);
    assert_eq!(&lines[lines.len() - 2..], &["ACTIVE", hash_line.as_str()]);
    assert_eq!(sap.borrow().classes.len(), 1);
}

#[test]
fn msag_deploy_without_a_package_opens_no_runner_session() {
    let live = reply_xml("ZMSG", "EN", "EN", &flagged("001", "Old", "false"));
    let file = parsed("E", "Text", &[("001", "New")]);
    let mut lock_replies = flagged_lock_replies(&live);
    lock_replies.push(ok(""));
    let (mut rig, sap) = runner_deploy_rig(&live, lock_replies);
    let exit = runner_deploy(&mut rig, &file);
    assert_eq!(exit.code, 2, "{exit:?}");
    assert!(
        exit.stderr
            .ends_with("STOP: message class ZMSG: the read reply names no package"),
        "{}",
        exit.stderr
    );
    assert_eq!(rig.fake.log.adt.borrow().len(), 4);
    let posts = logged(&rig)
        .iter()
        .filter(|call| call.method == "POST" && call.uri.starts_with("/sap/bc/adt/oo/classrun/"))
        .count();
    assert_eq!(posts, 0);
    let unlocks = logged(&rig)
        .iter()
        .filter(|call| {
            call.uri
                .contains("/sap/bc/adt/messageclass/zmsg?_action=UNLOCK")
        })
        .count();
    assert_eq!(unlocks, 1);
    assert!(sap.borrow().classes.is_empty());
}

#[test]
fn msag_deploy_unlocks_and_writes_nothing_when_the_runner_does_not_start() {
    for case in ["http 405", "stateless", "cancel on open"] {
        let live = class_with_package("Old");
        let rows: Vec<(&str, &str)> = if case == "http 405" {
            vec![("001", "New")]
        } else {
            vec![("001", "New"), ("002", "Added")]
        };
        let file = parsed("E", "Text", &rows);
        let mut lock_replies = flagged_lock_replies(&live);
        lock_replies.push(ok(""));
        let (mut rig, sap) = runner_deploy_rig(&live, lock_replies);
        rig.adt_replies(evidence_for_one());
        let (line, code) = match case {
            "http 405" => {
                sap.borrow_mut()
                    .post_replies
                    .push_back(PostReply::Status(405, "method not allowed".to_owned()));
                rig.runner_sessions(&sap, 5);
                ("ERROR: the classrun reply was HTTP 405".to_owned(), 1)
            }
            "stateless" => {
                sap.borrow_mut().stateful = false;
                rig.runner_sessions(&sap, 1);
                (format!("STOP: {STATELESS}"), 2)
            }
            _ => {
                rig.cancel_on_open(5);
                rig.runner_sessions(&sap, 1);
                (
                    "CANCELED: interrupted before the classrun POST; nothing ran".to_owned(),
                    130,
                )
            }
        };
        let exit = runner_deploy(&mut rig, &file);
        assert_eq!(exit.code, code, "{case}: {exit:?}");
        assert!(exit.stderr.contains(&line), "{case}: {}", exit.stderr);
        assert!(
            !exit.stdout.contains("transport request"),
            "{case}: {}",
            exit.stdout
        );
        let calls = logged(&rig);
        let puts = calls
            .iter()
            .filter(|call| {
                call.method == "PUT" && call.uri.starts_with("/sap/bc/adt/messageclass/")
            })
            .count();
        assert_eq!(puts, 0, "{case}: {calls:?}");
        let unlocks = calls
            .iter()
            .filter(|call| {
                call.uri
                    .contains("/sap/bc/adt/messageclass/zmsg?_action=UNLOCK")
            })
            .count();
        assert_eq!(unlocks, 1, "{case}: {calls:?}");
        assert!(
            sap.borrow().classes.is_empty(),
            "{case}: {:?}",
            sap.borrow().classes
        );
    }
}

#[test]
fn msag_deploy_keeps_130_when_a_cancelled_runner_leaves_its_class() {
    let live = class_with_package("Old");
    let file = parsed("E", "Text", &[("001", "New")]);
    let mut lock_replies = flagged_lock_replies(&live);
    lock_replies.push(ok(""));
    let (mut rig, sap) = runner_deploy_rig(&live, lock_replies);
    sap.borrow_mut().failing_deletes = 10;
    rig.adt_replies(evidence_for_one());
    rig.runner_sessions_cancelling_on_inactive_get(&sap, 4);
    let exit = runner_deploy(&mut rig, &file);
    assert_eq!(exit.code, 130, "{exit:?}");
    assert!(
        exit.stderr
            .contains("CANCELED: interrupted before the classrun POST; nothing ran"),
        "{}",
        exit.stderr
    );
    assert!(
        !exit.stdout.contains("transport request"),
        "{}",
        exit.stdout
    );
    let calls = logged(&rig);
    let puts = calls
        .iter()
        .filter(|call| call.method == "PUT" && call.uri.starts_with("/sap/bc/adt/messageclass/"))
        .count();
    assert_eq!(puts, 0, "{calls:?}");
    let unlocks = calls
        .iter()
        .filter(|call| {
            call.uri
                .contains("/sap/bc/adt/messageclass/zmsg?_action=UNLOCK")
        })
        .count();
    assert_eq!(unlocks, 1, "{calls:?}");
    assert_eq!(sap.borrow().classes.len(), 1);
}

#[test]
fn msag_deploy_sends_no_put_after_an_unfinished_runner() {
    let live = class_with_package("Old");
    let file_with_added = parsed("E", "Text", &[("001", "New"), ("002", "Added")]);
    let file_one = parsed("E", "Text", &[("001", "New")]);

    let mut lock_replies = flagged_lock_replies(&live);
    lock_replies.push(ok(&live));
    lock_replies.push(ok(""));
    let (mut rig, sap) = runner_deploy_rig(&live, lock_replies);
    sap.borrow_mut().post_replies.push_back(PostReply::Lost);
    rig.adt_replies(evidence_for_one());
    rig.runner_sessions(&sap, 4);
    rig.adt_replies(long_texts(&[]));
    rig.adt_replies(evidence_for_one());
    let mut clock = ReadyClock;
    let exit = runner_deploy_with_clock(&mut rig, &file_with_added, &mut clock);
    assert_eq!(exit.code, 1, "{exit:?}");
    let want = "REJECTED: the message class is unchanged after the runner stopped (the runner reply was lost or cut); check with read before retrying\nW: the runner may still be running";
    assert!(
        exit.stdout.ends_with(want),
        "{}\nwant tail {want}",
        exit.stdout
    );
    assert!(
        !exit.stdout.contains("nothing was written"),
        "{}",
        exit.stdout
    );
    assert_eq!(message_class_put_and_unlock_calls(&rig), (0, 1));
    assert_eq!(sap.borrow().classes.len(), 1);

    let updated = class_with_package("New");
    let mut lock_replies = flagged_lock_replies(&live);
    lock_replies.push(ok(&updated));
    lock_replies.push(ok(""));
    let (mut rig, sap) = runner_deploy_rig(&live, lock_replies);
    sap.borrow_mut().reply_with = Some(msag_reply_with(&["001 failed"], "REJECTED"));
    rig.adt_replies(evidence_for_one());
    rig.runner_sessions(&sap, 2);
    rig.adt_replies(proof_steps(
        e070_rows(&[(TR, "")]),
        e071_rows(&[("R3TR", "MSAG", "ZMSG")]),
    ));
    rig.adt_replies(evidence_for_one());
    rig.runner_sessions(&sap, 3);
    let exit = runner_deploy(&mut rig, &file_one);
    assert_eq!(exit.code, 1, "{exit:?}");
    let want = format!(
        "ACTIVE (reconciled): the message class equals the file; check with read before retrying\nhash {}",
        rendered(&updated).hash
    );
    assert!(
        exit.stdout.ends_with(&want),
        "{}\nwant tail {want}",
        exit.stdout
    );
    assert_eq!(message_class_put_and_unlock_calls(&rig), (0, 1));
    assert!(sap.borrow().classes.is_empty());

    let back = class_with_package("Other");
    let mut lock_replies = flagged_lock_replies(&live);
    lock_replies.push(ok(&back));
    lock_replies.push(ok(""));
    let (mut rig, sap) = runner_deploy_rig(&live, lock_replies);
    sap.borrow_mut().reply_with = Some(msag_reply_with(&["001 failed"], "REJECTED"));
    rig.adt_replies(evidence_for_one());
    rig.runner_sessions(&sap, 2);
    rig.adt_replies(long_texts(&[]));
    rig.adt_replies(evidence_for_one());
    rig.runner_sessions(&sap, 3);
    let exit = runner_deploy(&mut rig, &file_with_added);
    assert_eq!(exit.code, 1, "{exit:?}");
    let want = "PARTIAL: the message class still differs from the file after the runner stopped (001 failed); check with read before retrying\nrunner done: none; not done: 001\nadded 002: \"Added\"\nchanged 001: \"Other\" -> \"New\"";
    assert!(
        exit.stdout.ends_with(want),
        "{}\nwant tail {want}",
        exit.stdout
    );
    assert_eq!(message_class_put_and_unlock_calls(&rig), (0, 1));
    assert!(sap.borrow().classes.is_empty());
}

#[test]
fn msag_deploy_keeps_the_runner_lines_when_the_read_back_fails() {
    let live = class_with_package("Old");
    let file = parsed("E", "Text", &[("001", "New")]);
    let mut lock_replies = flagged_lock_replies(&live);
    lock_replies.push(Ok(Response::text(500, "<exc/>")));
    lock_replies.push(ok(""));
    let (mut rig, sap) = runner_deploy_rig(&live, lock_replies);
    sap.borrow_mut().post_replies.push_back(PostReply::Lost);
    rig.adt_replies(evidence_for_one());
    rig.runner_sessions(&sap, 4);
    let mut clock = ReadyClock;
    let exit = runner_deploy_with_clock(&mut rig, &file, &mut clock);
    assert_eq!(exit.code, 1, "{exit:?}");
    let want = "PARTIAL: outcome unknown, the message class cannot be read back (the message class read answered HTTP 500); check with read before retrying\nrunner done: none; not done: 001\nW: the runner may still be running";
    assert!(
        exit.stdout.ends_with(want),
        "{}\nwant tail {want}",
        exit.stdout
    );
    assert_eq!(message_class_put_and_unlock_calls(&rig), (0, 1));
    assert_eq!(sap.borrow().classes.len(), 1);
}

#[test]
fn msag_deploy_reports_a_missing_request_entry_after_an_unfinished_runner() {
    let live = class_with_package("Old");
    let updated = class_with_package("New");
    let file = parsed("E", "Text", &[("001", "New")]);
    let mut lock_replies = flagged_lock_replies(&live);
    lock_replies.push(ok(&updated));
    lock_replies.push(ok(""));
    let (mut rig, sap) = runner_deploy_rig(&live, lock_replies);
    sap.borrow_mut().reply_with = Some(msag_reply_with(&["001 failed"], "REJECTED"));
    rig.adt_replies(evidence_for_one());
    rig.runner_sessions(&sap, 2);
    rig.adt_replies(proof_steps(e070_rows(&[(TR, "")]), e071_rows(&[])));
    rig.adt_replies(evidence_for_one());
    rig.runner_sessions(&sap, 3);
    let exit = runner_deploy(&mut rig, &file);
    assert_eq!(exit.code, 1, "{exit:?}");
    let lines: Vec<&str> = exit.stdout.lines().collect();
    let want = format!(
        "PARTIAL: not recorded in the request {TR} (neither R3TR MSAG ZMSG nor LIMU MESS for 001); check the request before releasing it"
    );
    assert_eq!(lines.last().copied(), Some(want.as_str()), "{lines:?}");
    assert!(
        lines
            .iter()
            .all(|line| !line.starts_with("ACTIVE") && !line.starts_with("hash ")),
        "{lines:?}"
    );
    assert_eq!(message_class_put_and_unlock_calls(&rig), (0, 1));
    assert!(sap.borrow().classes.is_empty());
}

#[test]
fn msag_deploy_writes_nothing_when_the_rows_cannot_be_read() {
    let live = class_with_package("Old");
    let file = parsed("E", "Text", &[("001", "New")]);
    let mut lock_replies = flagged_lock_replies(&live);
    lock_replies.push(ok(""));
    let (mut rig, sap) = runner_deploy_rig(&live, lock_replies);
    rig.adt_replies(vec![dd02l("DOKHL"), Ok(Response::text(500, "<exc/>"))]);
    let exit = runner_deploy(&mut rig, &file);
    assert_eq!(exit.code, 2, "{exit:?}");
    assert!(
        exit.stderr
            .contains("STOP: documentation, flags and translations cannot be read (DOKHL: "),
        "{}",
        exit.stderr
    );
    assert!(
        exit.stderr.ends_with("): nothing was written"),
        "{}",
        exit.stderr
    );
    assert_eq!(classrun_posts(&rig), 0);
    assert_eq!(message_class_put_and_unlock_calls(&rig), (0, 1));
    assert!(sap.borrow().classes.is_empty());
}

#[test]
fn msag_deploy_reports_partial_when_the_rows_differ_after_the_write() {
    let live = class_with_package("Old");
    let updated = class_with_package("New");

    let file = parsed("E", "Text", &[("001", "New")]);
    let mut lock_replies = flagged_lock_replies(&live);
    lock_replies.push(ok(&updated));
    lock_replies.push(ok(""));
    let (mut rig, sap) = runner_deploy_rig(&live, lock_replies);
    rig.adt_replies(evidence_replies(
        &[],
        &[],
        &[("001", "F", "Alt")],
        &[("001", "1")],
    ));
    rig.runner_sessions(&sap, 2);
    rig.adt_replies(proof_steps(
        e070_rows(&[(TR, "")]),
        e071_rows(&[("R3TR", "MSAG", "ZMSG")]),
    ));
    rig.adt_replies(evidence_replies(
        &[],
        &[],
        &[("001", "F", "Neu")],
        &[("001", "1")],
    ));
    rig.runner_sessions(&sap, 3);
    let exit = runner_deploy(&mut rig, &file);
    assert_eq!(exit.code, 1, "{exit:?}");
    let lines: Vec<&str> = exit.stdout.lines().collect();
    let header = "PARTIAL: the message class still differs from the file after the runner as listed below (flag and long text lines: before -> after); check with read before retrying";
    let at = lines
        .iter()
        .position(|line| *line == header)
        .expect("after the runner header");
    assert_eq!(
        lines[at + 1],
        "translation 001: F \"Alt\" -> F \"Neu\"",
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .all(|line| !line.starts_with("ACTIVE") && !line.starts_with("hash ")),
        "{lines:?}"
    );
    assert_eq!(message_class_put_and_unlock_calls(&rig), (0, 1));
    assert!(sap.borrow().classes.is_empty());

    let live = class_with_package("Old");
    let file = parsed("E", "Text", &[("001", "New")]);
    let mut lock_replies = flagged_lock_replies(&live);
    lock_replies.push(ok(&live));
    lock_replies.push(ok(""));
    let (mut rig, sap) = runner_deploy_rig(&live, lock_replies);
    sap.borrow_mut().reply_with = Some(msag_reply_with(&["001 failed"], "REJECTED"));
    rig.adt_replies(evidence_replies(
        &[],
        &[("ZMSG001", "D", "2")],
        &[],
        &[("001", "1")],
    ));
    rig.runner_sessions(&sap, 2);
    rig.adt_replies(long_texts(&[]));
    rig.adt_replies(evidence_replies(
        &[],
        &[("ZMSG001", "D", "1")],
        &[],
        &[("001", "1")],
    ));
    rig.runner_sessions(&sap, 3);
    let exit = runner_deploy(&mut rig, &file);
    assert_eq!(exit.code, 1, "{exit:?}");
    let lines: Vec<&str> = exit.stdout.lines().collect();
    assert!(
        lines.contains(&"PARTIAL: the message class still differs from the file after the runner stopped (001 failed); check with read before retrying"),
        "{lines:?}"
    );
    assert!(
        lines.contains(&"runner done: none; not done: 001"),
        "{lines:?}"
    );
    assert!(
        lines.contains(&"changed 001: \"Old\" -> \"New\""),
        "{lines:?}"
    );
    assert!(lines.contains(&"doc lines 001: D=2 -> D=1"), "{lines:?}");
    assert!(
        lines
            .iter()
            .all(|line| !line.contains("W: the runner may still be running")),
        "{lines:?}"
    );
    assert!(sap.borrow().classes.is_empty());

    let live = class_with_package("Old");
    let updated = class_of(&[("001", "New", "false"), ("002", "Added", "false")]);
    let file = parsed("E", "Text", &[("001", "New"), ("002", "Added")]);
    let mut lock_replies = flagged_lock_replies(&live);
    lock_replies.push(ok(""));
    lock_replies.push(ok(&updated));
    lock_replies.push(ok(""));
    let (mut rig, sap) = runner_deploy_rig(&live, lock_replies);
    rig.adt_replies(evidence_replies(
        &[("ZMSG001", "E", "A")],
        &[],
        &[],
        &[("001", "1")],
    ));
    rig.runner_sessions(&sap, 2);
    rig.adt_replies(proof_steps(
        e070_rows(&[(TR, "")]),
        e071_rows(&[("R3TR", "MSAG", "ZMSG")]),
    ));
    rig.adt_replies(evidence_replies(&[], &[], &[], &[("001", "1")]));
    rig.runner_sessions(&sap, 3);
    let exit = runner_deploy(&mut rig, &file);
    assert_eq!(exit.code, 1, "{exit:?}");
    let lines: Vec<&str> = exit.stdout.lines().collect();
    let header = "PARTIAL: the message class still differs from the file after the PUT as listed below (flag and long text lines: before -> after); check with read before retrying";
    let at = lines
        .iter()
        .position(|line| *line == header)
        .expect("after the PUT header");
    let doc = lines[at + 1];
    assert!(doc.starts_with("doc header 001: "), "{doc}");
    assert!(doc.ends_with(" -> none"), "{doc}");
    assert_eq!(message_class_put_and_unlock_calls(&rig), (1, 1));
    assert!(sap.borrow().classes.is_empty());
}

#[test]
fn msag_deploy_warns_when_the_rows_after_the_write_cannot_be_read() {
    let live = class_with_package("Old");
    let updated = class_with_package("New");
    let file = parsed("E", "Text", &[("001", "New")]);
    let mut lock_replies = flagged_lock_replies(&live);
    lock_replies.push(ok(&updated));
    lock_replies.push(ok(""));
    let (mut rig, sap) = runner_deploy_rig(&live, lock_replies);
    rig.adt_replies(evidence_for_one());
    rig.runner_sessions(&sap, 2);
    rig.adt_replies(proof_steps(
        e070_rows(&[(TR, "")]),
        e071_rows(&[("R3TR", "MSAG", "ZMSG")]),
    ));
    rig.adt_replies(vec![dd02l("DOKHL"), Ok(Response::text(500, "<exc/>"))]);
    rig.runner_sessions(&sap, 3);
    let exit = runner_deploy(&mut rig, &file);
    assert_eq!(exit.code, 1, "{exit:?}");
    let lines: Vec<&str> = exit.stdout.lines().collect();
    assert!(lines.contains(&"ACTIVE"), "{lines:?}");
    let hash_line = format!("hash {}", rendered(&updated).hash);
    assert!(lines.contains(&hash_line.as_str()), "{lines:?}");
    let last = lines.last().expect("the warning line");
    assert!(
        last.starts_with("W: documentation, flags and translations not checked (DOKHL: "),
        "{last}"
    );
    assert_eq!(message_class_put_and_unlock_calls(&rig), (0, 1));
    assert!(sap.borrow().classes.is_empty());

    let live = class_with_package("Old");
    let file = parsed("E", "Text", &[("001", "New")]);
    let mut lock_replies = flagged_lock_replies(&live);
    lock_replies.push(ok(&live));
    lock_replies.push(ok(""));
    let (mut rig, sap) = runner_deploy_rig(&live, lock_replies);
    sap.borrow_mut().post_replies.push_back(PostReply::Lost);
    rig.adt_replies(evidence_for_one());
    rig.runner_sessions(&sap, 4);
    rig.adt_replies(long_texts(&[]));
    rig.adt_replies(vec![dd02l("DOKHL"), Ok(Response::text(500, "<exc/>"))]);
    let mut clock = ReadyClock;
    let exit = runner_deploy_with_clock(&mut rig, &file, &mut clock);
    assert_eq!(exit.code, 1, "{exit:?}");
    let lines: Vec<&str> = exit.stdout.lines().collect();
    assert!(
        lines.contains(&"REJECTED: the message class is unchanged after the runner stopped (the runner reply was lost or cut); check with read before retrying"),
        "{lines:?}"
    );
    assert!(
        lines.contains(&"W: the runner may still be running"),
        "{lines:?}"
    );
    let last = lines.last().expect("the warning line");
    assert!(
        last.starts_with("W: documentation, flags and translations not checked (DOKHL: "),
        "{last}"
    );
    assert_eq!(message_class_put_and_unlock_calls(&rig), (0, 1));
}

macro_rules! create_call {
    ($rig:expr, $backend:expr, $name:expr, $description:expr, $package:expr, $tr:expr, $simulate:expr) => {{
        let c = connect(&$rig);
        mc(
            &c,
            &mut $rig.fake,
            $backend,
            $name,
            $description,
            $package,
            $tr,
            $simulate,
        )
    }};
}

const CANCELED_AFTER: &str = "CANCELED: interrupted during the create POST; result follows";

const CANCELED_BEFORE: &str = "CANCELED: interrupted before the create POST: nothing was written";

fn message_class_posts(rig: &Rig) -> Vec<Request> {
    logged(rig)
        .into_iter()
        .filter(|call| call.method == "POST" && call.uri.starts_with("/sap/bc/adt/messageclass"))
        .collect()
}

fn created(package: &str) -> Reply {
    ok(reply_with_package(&format!(
        r#"<adtcore:packageRef adtcore:name="{package}"/>"#
    )))
}

fn class_reply(description: &str, master_language: &str, package: &str) -> Reply {
    ok(format!(
        r#"<mc:messageClass xmlns:mc="http://www.sap.com/adt/MessageClass" xmlns:adtcore="http://www.sap.com/adt/core" adtcore:name="ZMSG" adtcore:description="{description}" adtcore:language="EN" adtcore:masterLanguage="{master_language}"><adtcore:packageRef adtcore:name="{package}"/></mc:messageClass>"#
    ))
}

fn absent_rig() -> Rig {
    let mut rig = make_rig("{}");
    rig.adt_replies_stateful(
        vec![Ok(Response::text(404, "")), Ok(Response::text(201, ""))],
        Some(true),
    );
    rig
}

#[test]
fn msag_create_posts_once_and_reads_back_in_a_new_session() {
    let mut rig = absent_rig();
    let log = rig.fake.log.clone();
    let opens = Rc::new(Cell::new(0));
    let closed = Rc::new(Cell::new(usize::MAX));
    let seen = closed.clone();
    rig.fake.on_open = Some(Box::new(move |_| {
        opens.set(opens.get() + 1);
        if opens.get() == 2 {
            seen.set(log.closes.get());
        }
    }));
    rig.adt(created("$TMP"));
    let exit = create_call!(rig, None, "ZMSG", "Text", "$TMP", None, false);
    assert_eq!(exit.code, 0);
    assert!(
        exit.stdout
            .starts_with("backend: adt\nreason: default ADT\n")
    );
    assert!(exit.stdout.lines().any(|line| line == "CREATE: ACTIVE"));
    assert_eq!((exit.stderr.as_str(), closed.get()), ("", 1));
    assert_eq!(rig.fake.log.closes.get(), 2);
    assert_eq!(
        rig.fake.log.adt.borrow().as_slice(),
        &[Some("EN".to_owned()), Some("EN".to_owned())]
    );
    assert_eq!(message_class_posts(&rig).len(), 1);
}

#[test]
fn msag_create_refuses_bad_input_before_any_session() {
    let cases = [
        ("ZMSG", "Text", "", "STOP: invalid --package: "),
        (
            "ZMSG",
            "Text",
            "ZPKG",
            "STOP: package ZPKG is transportable: --tr is required",
        ),
        (
            "SMSG",
            "Text",
            "$TMP",
            "STOP: write and delete accept only Z and Y names: SMSG",
        ),
        (
            "ZMSG",
            "A text ",
            "$TMP",
            "STOP: the description ends with a blank",
        ),
    ];
    for (name, description, package, wanted) in cases {
        let mut rig = make_rig("{}");
        let exit = create_call!(rig, None, name, description, package, None, false);
        assert_eq!((exit.code, exit.stderr.as_str()), (2, wanted), "{name}");
        assert!(rig.none_opened(), "{name}");
    }
}

#[test]
fn msag_create_refuses_an_existing_class() {
    let mut rig = make_rig("{}");
    rig.adt(created("$TMP"));
    let exit = create_call!(rig, None, "ZMSG", "Text", "$TMP", None, false);
    assert_eq!(exit.code, 1);
    assert!(
        exit.stdout.contains("CREATE: REJECTED")
            && exit.stdout.contains("MSAG ZMSG already exists")
    );
    assert!(exit.stdout.starts_with("backend: adt\n"));
    assert!(message_class_posts(&rig).is_empty());
}

#[test]
fn msag_create_checks_the_request_and_sends_it() {
    let mut rig = make_rig("{}");
    rig.adt_replies_stateful(
        vec![
            Ok(Response::text(404, "")),
            open_request(TR, "D", "user"),
            Ok(Response::text(201, "")),
        ],
        Some(true),
    );
    let mut back = vec![created("ZPKG")];
    back.extend(statement("E070", e070_rows(&[(TR, "")])));
    back.extend(statement("E071", e071_rows(&[("R3TR", "MSAG", "ZMSG")])));
    rig.adt_replies(back);
    let exit = create_call!(rig, None, "ZMSG", "Text", "ZPKG", Some(TR), false);
    assert_eq!(exit.code, 0);
    assert_eq!(exit.stderr, "");
    assert_eq!(rig.fake.log.closes.get(), 2);
    let posts = message_class_posts(&rig);
    assert_eq!(posts.len(), 1);
    assert_eq!(
        posts[0].uri,
        format!("/sap/bc/adt/messageclass?corrNr={TR}")
    );
    let mut rig = make_rig("{}");
    rig.adt_replies_stateful(
        vec![Ok(Response::text(404, "")), open_request(TR, "R", "user")],
        Some(true),
    );
    let exit = create_call!(rig, None, "ZMSG", "Text", "ZPKG", Some(TR), false);
    assert_eq!(exit.code, 2);
    assert_eq!(
        exit.stderr,
        format!("STOP: request {TR} is not modifiable (TRSTATUS=R)")
    );
    assert!(message_class_posts(&rig).is_empty());
}

fn request_create_rig(back: Vec<Reply>) -> Rig {
    let mut rig = make_rig("{}");
    rig.adt_replies_stateful(
        vec![
            Ok(Response::text(404, "")),
            open_request(TR, "D", "user"),
            Ok(Response::text(201, "")),
        ],
        Some(true),
    );
    rig.adt_replies(back);
    rig
}

fn settled_request_rig(back: Vec<Reply>) -> Rig {
    let mut rig = make_rig("{}");
    rig.adt_replies_stateful(
        vec![
            Ok(Response::text(404, "")),
            open_request(TR, "D", "user"),
            Err(TransportError::PostSendUncertain("reply lost".into())),
        ],
        Some(true),
    );
    rig.adt_replies(back);
    rig
}

#[test]
fn msag_create_records_only_r3tr_msag_in_the_request() {
    let mut proof = vec![created("ZPKG")];
    proof.extend(statement("E070", e070_rows(&[(TR, "")])));
    proof.extend(statement("E071", e071_rows(&[("R3TR", "MSAG", "ZMSG")])));
    let mut rig = request_create_rig(proof);
    let exit = create_call!(rig, None, "ZMSG", "Text", "ZPKG", Some(TR), false);
    assert_eq!(exit.code, 0);
    assert_eq!(exit.stderr, "");
    assert!(exit.stdout.lines().any(|line| line == "CREATE: ACTIVE"));
    assert!(!exit.stdout.contains("CREATE: PARTIAL"));
    assert_eq!(message_class_posts(&rig).len(), 1);
    assert_eq!(rig.fake.log.closes.get(), 2);

    let mut proof = vec![created("ZPKG")];
    proof.extend(statement("E070", e070_rows(&[(TR, "")])));
    proof.extend(statement("E071", e071_rows(&[("LIMU", "MESS", "ZMSG")])));
    let mut rig = request_create_rig(proof);
    let exit = create_call!(rig, None, "ZMSG", "Text", "ZPKG", Some(TR), false);
    assert_eq!(exit.code, 1);
    assert_eq!(exit.stderr, "");
    assert_eq!(
        exit.stdout
            .lines()
            .filter(|line| *line == "CREATE: PARTIAL")
            .count(),
        1
    );
    assert!(exit.stdout.contains(&format!(
        "not recorded in the request {TR} (no R3TR MSAG ZMSG); check the request before releasing it"
    )));
    assert!(!exit.stdout.contains("CREATE: ACTIVE"));
    assert_eq!(message_class_posts(&rig).len(), 1);
    assert_eq!(rig.fake.log.closes.get(), 2);

    let mut proof = vec![created("ZPKG")];
    proof.extend(statement("E070", e070_rows(&[(TR, "")])));
    proof.extend(statement("E071", Ok(Response::text(500, "<exc/>"))));
    let mut rig = request_create_rig(proof);
    let exit = create_call!(rig, None, "ZMSG", "Text", "ZPKG", Some(TR), false);
    assert_eq!(exit.code, 1);
    assert_eq!(
        exit.stderr,
        format!("W: request {TR} not checked (E071: HTTP 500)")
    );
    assert!(exit.stdout.lines().any(|line| line == "CREATE: ACTIVE"));
    assert!(!exit.stdout.contains("CREATE: PARTIAL"));
    assert_eq!(message_class_posts(&rig).len(), 1);
    assert_eq!(rig.fake.log.closes.get(), 2);
}

#[test]
fn msag_create_adds_the_request_check_to_a_settled_create() {
    let mut back = vec![created("ZPKG")];
    back.extend(statement("E070", e070_rows(&[(TR, "")])));
    back.extend(statement("E071", e071_rows(&[])));
    let mut rig = settled_request_rig(back);
    let exit = create_call!(rig, None, "ZMSG", "Text", "ZPKG", Some(TR), false);
    assert_eq!(exit.code, 1);
    assert_eq!(exit.stderr, "");
    assert_eq!(
        exit.stdout
            .lines()
            .filter(|line| *line == "CREATE: PARTIAL")
            .count(),
        1
    );
    assert!(exit.stdout.contains("the create POST got no reply"));
    assert!(
        exit.stdout
            .contains("MSAG ZMSG exists; the create is not repeated")
    );
    assert!(exit.stdout.contains(&format!(
        "not recorded in the request {TR} (no R3TR MSAG ZMSG); check the request before releasing it"
    )));
    assert!(!exit.stdout.contains("CREATE: ACTIVE"));
    assert_eq!(message_class_posts(&rig).len(), 1);
    assert_eq!(rig.fake.log.closes.get(), 2);

    let mut back = vec![created("ZPKG")];
    back.extend(statement("E070", e070_rows(&[(TR, "")])));
    back.extend(statement("E071", e071_rows(&[("R3TR", "MSAG", "ZMSG")])));
    let mut rig = settled_request_rig(back);
    let exit = create_call!(rig, None, "ZMSG", "Text", "ZPKG", Some(TR), false);
    assert_eq!(exit.code, 1);
    assert_eq!(exit.stderr, "");
    assert_eq!(
        exit.stdout
            .lines()
            .filter(|line| *line == "CREATE: PARTIAL")
            .count(),
        1
    );
    assert!(!exit.stdout.contains("not recorded in the request"));
    assert_eq!(message_class_posts(&rig).len(), 1);

    let mut back = vec![created("ZPKG")];
    back.extend(statement("E070", e070_rows(&[(TR, "")])));
    back.extend(statement("E071", Ok(Response::text(500, "<exc/>"))));
    let mut rig = settled_request_rig(back);
    let exit = create_call!(rig, None, "ZMSG", "Text", "ZPKG", Some(TR), false);
    assert_eq!(exit.code, 1);
    assert_eq!(
        exit.stderr,
        format!("W: request {TR} not checked (E071: HTTP 500)")
    );
    assert_eq!(
        exit.stdout
            .lines()
            .filter(|line| *line == "CREATE: PARTIAL")
            .count(),
        1
    );
    assert!(!exit.stdout.contains("not recorded in the request"));
    assert_eq!(message_class_posts(&rig).len(), 1);
}

#[test]
fn msag_create_simulate_sends_no_post() {
    let mut rig = make_rig("{}");
    rig.adt_replies_stateful(vec![Ok(Response::text(404, ""))], Some(true));
    let exit = create_call!(rig, None, "ZMSG", "Text", "$TMP", None, true);
    assert_eq!(exit.code, 0);
    assert!(exit.stdout.starts_with("backend: adt\nreason: default ADT\nWILL CREATE MSAG ZMSG in package $TMP\nCREATE_SIM: SIMULATED_OK\nvalidated; nothing was written"));
    assert!(message_class_posts(&rig).is_empty());
    let mut rig = make_rig("{}");
    rig.adt_replies_stateful(
        vec![Ok(Response::text(404, "")), open_request(TR, "D", "user")],
        Some(true),
    );
    let exit = create_call!(rig, None, "ZMSG", "Text", "ZPKG", Some(TR), true);
    assert_eq!(exit.code, 0);
    assert!(exit.stdout.starts_with(&format!("backend: adt\nreason: default ADT\nWILL CREATE MSAG ZMSG in package ZPKG (request {TR})\nCREATE_SIM: SIMULATED_OK")));
    assert!(message_class_posts(&rig).is_empty());
    let mut rig = make_rig("{}");
    rig.adt_replies_stateful(
        vec![Ok(Response::text(404, "")), open_request(TR, "D", "user")],
        Some(true),
    );
    let exit = create_call!(rig, None, "ZMSG", "Text", "zpkg", Some("devk900001"), true);
    assert_eq!(exit.code, 0);
    assert!(
        exit.stdout
            .contains("WILL CREATE MSAG ZMSG in package ZPKG (request DEVK900001)")
    );
}

#[test]
fn abap_create_msag_creates_the_class_with_the_token_of_the_simulate() {
    let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
    rig.adt_replies_stateful(vec![Ok(Response::text(404, ""))], Some(true));
    rig.adt_replies_stateful(
        vec![Ok(Response::text(404, "")), Ok(Response::text(201, ""))],
        Some(true),
    );
    rig.adt(created("$TMP"));
    let arguments = json!({
        "conn": "DEV_100", "type": "MSAG", "name": "zmsg", "text": "Text", "package": "$TMP",
    });
    let (simulated, executed) = rig.simulate_then_create(arguments, |_| {});
    assert!(!simulated.is_error, "{}", simulated.text);
    assert_eq!(simulated.structured["status"], "SIMULATED_OK");
    assert!(simulated.structured["plan_token"].is_string());
    assert!(!executed.is_error, "{}", executed.text);
    assert_eq!(executed.structured["status"], "ACTIVE");
    assert!(
        executed.text.contains("CREATE: ACTIVE"),
        "{}",
        executed.text
    );
    assert_eq!(message_class_posts(&rig).len(), 1);
}

#[test]
fn abap_create_msag_reports_a_create_that_is_not_active() {
    // A different package read back is PARTIAL.
    let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
    rig.adt_replies_stateful(vec![Ok(Response::text(404, ""))], Some(true));
    rig.adt_replies_stateful(
        vec![Ok(Response::text(404, "")), Ok(Response::text(201, ""))],
        Some(true),
    );
    rig.adt(created("ZPKG"));
    let arguments = json!({
        "conn": "DEV_100", "type": "MSAG", "name": "ZMSG", "text": "Text", "package": "$TMP",
    });
    let (simulated, executed) = rig.simulate_then_create(arguments, |_| {});
    assert!(!simulated.is_error, "{}", simulated.text);
    assert!(executed.is_error, "{}", executed.text);
    assert_eq!(executed.structured["status"], "PARTIAL");
    assert!(
        executed.text.contains("CREATE: PARTIAL"),
        "{}",
        executed.text
    );

    // An existing class at simulate is REJECTED, with no token and no POST.
    let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
    rig.adt(created("$TMP"));
    let result = rig.write(
        "abap_create_simulate",
        json!({
            "conn": "DEV_100", "type": "MSAG", "name": "ZMSG", "text": "Text", "package": "$TMP",
        }),
    );
    assert!(result.is_error, "{}", result.text);
    assert_eq!(result.structured["status"], "REJECTED");
    assert!(result.structured.get("plan_token").is_none());
    assert!(message_class_posts(&rig).is_empty());
}

#[test]
fn abap_create_msag_refuses_a_token_for_other_arguments_before_connect() {
    let arguments = json!({
        "conn": "DEV_100", "type": "MSAG", "name": "ZMSG", "text": "Text",
        "package": "ZPKG", "tr": TR,
    });
    for (key, value) in [
        ("package", json!("ZPKG2")),
        ("tr", json!("DEVK900002")),
        ("text", json!("Other")),
    ] {
        let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
        rig.adt_replies_stateful(
            vec![Ok(Response::text(404, "")), open_request(TR, "D", "user")],
            Some(true),
        );
        let (simulated, executed) = rig.simulate_then_create(arguments.clone(), |create| {
            create[key] = value.clone();
        });
        assert!(!simulated.is_error, "{key}: {}", simulated.text);
        assert!(executed.is_error, "{key}: {}", executed.text);
        assert!(
            executed.text.contains("does not match this call"),
            "{key}: {}",
            executed.text
        );
        assert_eq!(rig.fake.log.adt.borrow().len(), 1, "{key}");
        assert!(message_class_posts(&rig).is_empty(), "{key}");
    }
}

#[test]
fn abap_create_msag_under_confirm_refuses_a_client_that_cannot_ask() {
    let mut rig = make_rig(r#"{"mcp_write":"confirm"}"#);
    rig.adt_replies_stateful(vec![Ok(Response::text(404, ""))], Some(true));
    let arguments = json!({
        "conn": "DEV_100", "type": "MSAG", "name": "ZMSG", "text": "Text", "package": "$TMP",
    });
    let (simulated, executed) = rig.simulate_then_create(arguments, |_| {});
    assert!(!simulated.is_error, "{}", simulated.text);
    assert!(executed.is_error, "{}", executed.text);
    assert!(
        executed.text.contains("cannot answer a confirmation"),
        "{}",
        executed.text
    );
    assert_eq!(rig.fake.log.adt.borrow().len(), 1);
    assert!(message_class_posts(&rig).is_empty());
}

#[test]
fn abap_create_msag_refuses_bad_arguments_before_any_connection() {
    let cases = [
        (
            json!({"conn": "DEV_100", "type": "MSAG", "name": "ZMSG", "text": "Text"}),
            "STOP: package is required for MSAG",
        ),
        (
            json!({
                "conn": "DEV_100", "type": "MSAG", "name": "ZMSG", "text": "Text",
                "package": "$TMP", "source": "<x/>",
            }),
            "STOP: source does not apply to MSAG",
        ),
        (
            json!({
                "conn": "DEV_100", "type": "MSAG", "name": "ZMSG", "text": "Text",
                "package": "$TMP", "fugr": "ZFG",
            }),
            "STOP: fugr does not apply to MSAG",
        ),
    ];
    for (arguments, wanted) in cases {
        let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
        let result = rig.write("abap_create_simulate", arguments.clone());
        assert!(result.is_error, "{arguments}: {}", result.text);
        assert_eq!(result.text, wanted, "{arguments}");
        assert!(rig.none_opened(), "{arguments}");
    }
}

#[test]
fn abap_create_msag_refuses_a_description_that_holds_a_secret() {
    let secret = "q\"uote";
    let arguments = json!({
        "conn": "DEV_100", "type": "MSAG", "name": "ZMSG", "text": secret, "package": "$TMP",
    });

    let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
    rig.env.insert("DEV_100_PASS".to_owned(), secret.to_owned());
    let simulated = rig.write("abap_create_simulate", arguments.clone());
    assert!(simulated.is_error, "{}", simulated.text);
    assert_eq!(simulated.text, SECRET_REJECTED);
    assert!(rig.none_opened());

    let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
    rig.env.insert("DEV_100_PASS".to_owned(), secret.to_owned());
    let mut execute = arguments;
    execute["plan_token"] = json!("unknown-token");
    let executed = rig.write("abap_create", execute);
    assert!(executed.is_error, "{}", executed.text);
    assert_eq!(executed.text, SECRET_REJECTED);
    assert!(rig.none_opened());
}

#[test]
fn abap_create_msag_leaves_a_secret_read_back_out_of_the_difference() {
    let secret = "q\"uote";
    let escaped = secret.replace('"', "\\\"");
    let xml_escaped = "q&quot;uote";
    let cases = [
        ("description", class_reply(xml_escaped, "EN", "$TMP")),
        ("master language", class_reply("Text", xml_escaped, "$TMP")),
        ("package", class_reply("Text", "EN", xml_escaped)),
    ];
    for (label, reply) in cases {
        let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
        rig.env.insert("DEV_100_PASS".to_owned(), secret.to_owned());
        rig.adt_replies_stateful(vec![Ok(Response::text(404, ""))], Some(true));
        rig.adt_replies_stateful(
            vec![Ok(Response::text(404, "")), Ok(Response::text(201, ""))],
            Some(true),
        );
        rig.adt(reply);
        let arguments = json!({
            "conn": "DEV_100", "type": "MSAG", "name": "ZMSG", "text": "Text", "package": "$TMP",
        });
        let (simulated, executed) = rig.simulate_then_create(arguments, |_| {});
        assert!(!simulated.is_error, "{label}: {}", simulated.text);
        assert!(executed.is_error, "{label}: {}", executed.text);
        assert_eq!(executed.structured["status"], "PARTIAL", "{label}");
        let line = format!("{label}: differs from the one sent (value not shown)");
        assert!(executed.text.contains(&line), "{label}: {}", executed.text);
        for value in [secret, escaped.as_str(), xml_escaped] {
            assert!(
                !executed.text.contains(value),
                "{label}: {value}: {}",
                executed.text
            );
        }
    }
}

#[test]
fn msag_create_command_creates_the_class() {
    let mut rig = absent_rig();
    rig.adt(created("$TMP"));
    let exit = rig.cli(&[
        "create",
        "MSAG",
        "zmsg",
        "--package",
        "$TMP",
        "--text",
        "Text",
        "--conn",
        "DEV_100",
    ]);
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert!(
        exit.stdout.lines().any(|line| line == "CREATE: ACTIVE"),
        "{}",
        exit.stdout
    );
    assert_eq!(message_class_posts(&rig).len(), 1);
}

#[test]
fn msag_create_command_passes_request_and_backend_to_the_simulate() {
    let mut rig = make_rig("{}");
    rig.adt_replies_stateful(
        vec![Ok(Response::text(404, "")), open_request(TR, "D", "user")],
        Some(true),
    );
    let exit = rig.cli(&[
        "create",
        "MSAG",
        "zmsg",
        "--package",
        "ZPKG",
        "--text",
        "Text",
        "--tr",
        TR,
        "--simulate",
        "--conn",
        "DEV_100",
    ]);
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert!(
        exit.stdout.contains(&format!(
            "WILL CREATE MSAG ZMSG in package ZPKG (request {TR})"
        )),
        "{}",
        exit.stdout
    );
    assert!(message_class_posts(&rig).is_empty());

    let mut rig = make_rig("{}");
    rig.rfc_replies(vec![Ok(Response::text(404, ""))]);
    let exit = rig.cli(&[
        "create",
        "MSAG",
        "zmsg",
        "--package",
        "$TMP",
        "--text",
        "Text",
        "--backend",
        "rfc",
        "--simulate",
        "--conn",
        "DEV_100",
    ]);
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert!(exit.stdout.starts_with("backend: rfc\n"), "{}", exit.stdout);
    assert!(message_class_posts(&rig).is_empty());
}

#[test]
fn msag_create_command_refuses_before_any_connection() {
    let mut rig = make_rig("{}");
    let exit = rig.cli(&[
        "create", "MSAG", "zmsg", "--text", "Text", "--conn", "DEV_100",
    ]);
    assert_eq!(exit.code, 2, "{exit:?}");
    assert_eq!(exit.stderr, "STOP: --package is required for MSAG");
    assert!(rig.none_opened());

    let mut rig = make_rig("{}");
    let exit = rig.cli(&[
        "create",
        "MSAG",
        "zmsg",
        "--package",
        "$TMP",
        "--conn",
        "DEV_100",
    ]);
    assert_eq!(exit.code, 2, "{exit:?}");
    assert!(exit.stderr.contains("--text"), "{}", exit.stderr);
    assert!(rig.none_opened());

    let mut rig = make_rig("{}");
    let exit = rig.cli(&[
        "create",
        "MSAG",
        "zmsg",
        "--package",
        "$TMP",
        "--text",
        "Text",
        "missing.msag.xml",
        "--conn",
        "DEV_100",
    ]);
    assert_eq!(exit.code, 2, "{exit:?}");
    assert_eq!(exit.stderr, "STOP: FILE does not apply to MSAG");
    assert!(rig.none_opened());
}

#[test]
fn msag_create_read_back_decides_the_result() {
    let mut rig = absent_rig();
    rig.adt(Ok(Response::text(404, "")));
    let exit = create_call!(rig, None, "ZMSG", "Text", "$TMP", None, false);
    assert_eq!(exit.code, 1);
    assert!(
        exit.stdout.contains("CREATE: REJECTED") && exit.stdout.contains("not found at read back")
    );
    assert!(exit.stdout.contains("verify before repeating"));
    assert_eq!(message_class_posts(&rig).len(), 1);
    let mut rig = absent_rig();
    rig.adt(created("ZPKG"));
    let exit = create_call!(rig, None, "ZMSG", "Text", "$TMP", None, false);
    assert_eq!(exit.code, 1);
    assert!(exit.stdout.contains("CREATE: PARTIAL"));
    assert!(exit.stdout.contains("package") && exit.stdout.contains("ZPKG"));
    let mut rig = absent_rig();
    rig.adt(class_reply("Other", "EN", "$TMP"));
    let exit = create_call!(rig, None, "ZMSG", "Text", "$TMP", None, false);
    assert_eq!(exit.code, 1);
    assert!(exit.stdout.contains("CREATE: PARTIAL"));
    assert!(
        exit.stdout.contains("description")
            && exit.stdout.contains(r#"sent "Text", read back "Other""#)
    );
    let mut rig = absent_rig();
    rig.adt(class_reply("Text", "DE", "$TMP"));
    let exit = create_call!(rig, None, "ZMSG", "Text", "$TMP", None, false);
    assert_eq!(exit.code, 1);
    assert!(exit.stdout.contains("CREATE: PARTIAL"));
    assert!(
        exit.stdout.contains("master language")
            && exit.stdout.contains(r#"sent "EN", read back "DE""#)
    );
    let mut rig = absent_rig();
    rig.env
        .insert("DEV_100_PASS".to_owned(), "q\"uote".to_owned());
    rig.adt(class_reply("q&quot;uote", "EN", "$TMP"));
    let exit = create_call!(rig, None, "ZMSG", "Text", "$TMP", None, false);
    assert_eq!(exit.code, 1);
    assert!(
        exit.stdout.contains(r#"sent "Text", read back "q\"uote""#),
        "{}",
        exit.stdout
    );
}

#[test]
fn msag_create_settles_an_uncertain_post_by_one_read() {
    // A lost reply, then the class is found with another package.
    let mut rig = make_rig("{}");
    rig.adt_replies_stateful(
        vec![
            Ok(Response::text(404, "")),
            Err(TransportError::PostSendUncertain("reply lost".into())),
        ],
        Some(true),
    );
    rig.adt(created("ZPKG"));
    let exit = create_call!(rig, None, "ZMSG", "Text", "$TMP", None, false);
    assert_eq!(exit.code, 1);
    assert!(exit.stdout.contains("CREATE: PARTIAL"));
    assert!(exit.stdout.contains("the create POST got no reply"));
    assert!(
        exit.stdout
            .contains("MSAG ZMSG exists; the create is not repeated")
    );
    assert!(exit.stdout.contains("package") && exit.stdout.contains("ZPKG"));
    assert!(exit.stderr.is_empty());
    assert_eq!(message_class_posts(&rig).len(), 1);
    assert_eq!(rig.fake.log.adt.borrow().len(), 2);
    assert_eq!(rig.fake.log.closes.get(), 2);
    assert!(rig.fake.log.rfc.borrow().is_empty());

    // A 500, then the class is absent.
    let mut rig = make_rig("{}");
    rig.adt_replies_stateful(
        vec![Ok(Response::text(404, "")), Ok(Response::text(500, ""))],
        Some(true),
    );
    rig.adt(Ok(Response::text(404, "")));
    let exit = create_call!(rig, None, "ZMSG", "Text", "$TMP", None, false);
    assert_eq!(exit.code, 1);
    assert!(exit.stdout.contains("CREATE: REJECTED"));
    assert!(exit.stdout.contains("the create POST answered HTTP 500"));
    assert!(exit.stdout.contains("not found at read back"));
    assert!(exit.stdout.contains("verify before repeating"));
    assert!(exit.stderr.is_empty());
    assert_eq!(message_class_posts(&rig).len(), 1);
    assert_eq!(rig.fake.log.adt.borrow().len(), 2);
    assert_eq!(rig.fake.log.closes.get(), 2);
    assert!(rig.fake.log.rfc.borrow().is_empty());

    // A 500, then the read back session does not open.
    let mut rig = make_rig("{}");
    rig.adt_replies_stateful(
        vec![Ok(Response::text(404, "")), Ok(Response::text(500, ""))],
        Some(true),
    );
    rig.fake
        .adt
        .push_back(Err(TransportError::PreSendConnectivity("no route".into())));
    let exit = create_call!(rig, None, "ZMSG", "Text", "$TMP", None, false);
    assert_eq!(exit.code, 1);
    assert!(exit.stdout.contains("CREATE: PARTIAL"));
    assert!(exit.stdout.contains("the create POST answered HTTP 500"));
    assert!(exit.stdout.contains("the read back session could not open"));
    assert!(
        exit.stdout
            .contains("check whether message class ZMSG exists before repeating")
    );
    assert!(exit.stderr.is_empty());
    assert_eq!(message_class_posts(&rig).len(), 1);
    assert_eq!(rig.fake.log.closes.get(), 1);
    assert!(rig.fake.log.rfc.borrow().is_empty());
}

#[test]
fn msag_create_reports_a_failed_read_back_as_partial() {
    let mut rig = absent_rig();
    rig.adt(ok("not a message class reply"));
    let exit = create_call!(rig, None, "ZMSG", "Text", "$TMP", None, false);
    assert_eq!(exit.code, 1);
    assert!(exit.stdout.contains("CREATE: PARTIAL"));
    assert!(
        exit.stdout
            .contains("the read back reply could not be read")
    );
    assert!(
        exit.stdout
            .contains("check whether message class ZMSG exists before repeating")
    );
    assert!(exit.stderr.is_empty());
    assert_eq!(message_class_posts(&rig).len(), 1);
    assert_eq!(rig.fake.log.adt.borrow().len(), 2);
    assert_eq!(rig.fake.log.closes.get(), 2);
}

#[test]
fn msag_create_never_repeats_or_confirms_a_failed_post() {
    // A 4xx other than 401 is rejected with the SAP message.
    let mut rig = make_rig("{}");
    rig.adt_replies_stateful(
        vec![
            Ok(Response::text(404, "")),
            Ok(Response::text(
                400,
                "<err><localizedMessage>Class is in repair</localizedMessage></err>",
            )),
        ],
        Some(true),
    );
    let exit = create_call!(rig, None, "ZMSG", "Text", "$TMP", None, false);
    assert_eq!(exit.code, 1);
    assert!(
        exit.stdout.contains("CREATE: REJECTED")
            && exit.stdout.contains("HTTP 400: Class is in repair")
    );
    assert_eq!(message_class_posts(&rig).len(), 1);

    // A 401 on the POST is an error with no fallback and no read back.
    let mut rig = make_rig("{}");
    rig.adt_replies_stateful(
        vec![Ok(Response::text(404, "")), Ok(Response::text(401, ""))],
        Some(true),
    );
    let exit = create_call!(rig, None, "ZMSG", "Text", "$TMP", None, false);
    assert_eq!(exit.code, 1);
    assert_eq!(exit.stderr, "ERROR: authorization failed: HTTP 401");
    assert_eq!(rig.fake.log.adt.borrow().len(), 1);
    assert!(rig.fake.log.rfc.borrow().is_empty());
    assert_eq!(message_class_posts(&rig).len(), 1);

    // A 5xx is settled by one read back: found, so partial and no second POST.
    let mut rig = make_rig("{}");
    rig.adt_replies_stateful(
        vec![Ok(Response::text(404, "")), Ok(Response::text(500, ""))],
        Some(true),
    );
    rig.adt(created("$TMP"));
    let exit = create_call!(rig, None, "ZMSG", "Text", "$TMP", None, false);
    assert_eq!(exit.code, 1);
    assert!(exit.stdout.contains("CREATE: PARTIAL"));
    assert!(
        exit.stdout
            .contains("MSAG ZMSG exists; the create is not repeated")
    );
    assert!(!exit.stdout.contains("CREATE: ACTIVE") && !exit.stdout.contains("CREATE_SIM"));
    assert!(exit.stderr.is_empty());
    assert_eq!(message_class_posts(&rig).len(), 1);
    assert_eq!(rig.fake.log.adt.borrow().len(), 2);
    assert_eq!(rig.fake.log.closes.get(), 2);

    // A POST that was not sent is not uncertain: the RFC fallback may send the one POST.
    let mut rig = make_rig("{}");
    rig.adt_replies_stateful(
        vec![
            Ok(Response::text(404, "")),
            Err(TransportError::PreSendConnectivity("no route".into())),
        ],
        Some(true),
    );
    rig.rfc_replies(vec![
        Ok(Response::text(404, "")),
        Ok(Response::text(201, "")),
    ]);
    rig.rfc(created("$TMP"));
    let exit = create_call!(rig, None, "ZMSG", "Text", "$TMP", None, false);
    assert_eq!(exit.code, 0);
    assert!(exit.stdout.starts_with("backend: rfc\n"));
    assert!(exit.stdout.contains("CREATE: ACTIVE"));
    assert_eq!(rig.fake.log.adt.borrow().len(), 1);
    assert_eq!(rig.fake.log.rfc.borrow().len(), 2);
    // The fake logs a request before it answers, so the log holds the refused ADT attempt.
    assert_eq!(message_class_posts(&rig).len(), 2);
}

#[test]
fn msag_create_holds_ctrl_c_over_the_write() {
    let mut rig = absent_rig();
    rig.adt(created("$TMP"));
    rig.cancel_on_open(2);
    let exit = create_call!(rig, None, "ZMSG", "Text", "$TMP", None, false);
    assert_eq!(exit.code, INTERRUPT_EXIT_CODE);
    assert!(exit.stdout.contains("CREATE: ACTIVE"));
    assert_eq!(exit.stderr, CANCELED_AFTER);
    let mut rig = make_rig("{}");
    rig.adt_replies_stateful(vec![Ok(Response::text(404, ""))], Some(true));
    rig.cancel_on_open(1);
    let exit = create_call!(rig, None, "ZMSG", "Text", "$TMP", None, false);
    assert_eq!(exit.code, INTERRUPT_EXIT_CODE);
    assert_eq!(exit.stderr, CANCELED_BEFORE);
    assert!(message_class_posts(&rig).is_empty());
    assert_eq!(rig.fake.log.closes.get(), 1);
    let mut rig = absent_rig();
    rig.adt(Ok(Response::text(503, "")));
    rig.cancel_on_open(2);
    let exit = create_call!(rig, None, "ZMSG", "Text", "$TMP", None, false);
    assert_eq!(exit.code, INTERRUPT_EXIT_CODE);
    assert!(exit.stdout.contains("CREATE: PARTIAL"));
    assert_eq!(exit.stderr.lines().next(), Some(CANCELED_AFTER));
    assert_eq!(rig.fake.log.closes.get(), 2);
    let mut rig = make_rig("{}");
    rig.adt_replies_stateful(
        vec![
            Ok(Response::text(404, "")),
            Err(TransportError::PostSendUncertain("reply lost".into())),
        ],
        Some(true),
    );
    rig.adt(created("$TMP"));
    rig.cancel_on_open(2);
    let exit = create_call!(rig, None, "ZMSG", "Text", "$TMP", None, false);
    assert_eq!(exit.code, INTERRUPT_EXIT_CODE);
    assert_eq!(exit.stderr.lines().next(), Some(CANCELED_AFTER));
    assert!(exit.stdout.contains("CREATE: PARTIAL"));
    assert_eq!(message_class_posts(&rig).len(), 1);
    assert_eq!(rig.fake.log.closes.get(), 2);
}

fn stateless_http_adt(rig: &mut Rig) {
    let inner = Session {
        replies: [404, 200, 200].map(|s| Ok(Response::empty(s))).into(),
        log: rig.fake.log.clone(),
        stateful: None,
        cancel_on_dokil: None,
        fail_close: false,
        on_request: None,
    };
    rig.fake
        .adt
        .push_back(Ok(Box::new(HttpTransport::wrapping(inner))));
}

#[test]
fn msag_create_settles_stateless_http_before_the_post() {
    let mut rig = make_rig("{}");
    stateless_http_adt(&mut rig);
    rig.rfc_replies(vec![
        Ok(Response::text(404, "")),
        Ok(Response::text(201, "")),
    ]);
    rig.rfc(created("$TMP"));
    let exit = create_call!(rig, None, "ZMSG", "Text", "$TMP", None, false);
    assert_eq!(exit.code, 0);
    assert!(exit.stdout.starts_with("backend: rfc\n"));
    assert!(exit.stdout.contains("CREATE: ACTIVE"));
    assert_eq!(
        rig.fake.log.rfc.borrow().as_slice(),
        &["EN".to_owned(), "EN".to_owned()]
    );
    assert_eq!(message_class_posts(&rig).len(), 1);
    // One POST, sent after the ADT HTTP session had logged off: over RFC, none over ADT HTTP.
    let calls = logged(&rig);
    let logoff = calls.iter().position(|call| call.uri.contains("logoff"));
    let post = calls.iter().position(|call| call.method == "POST");
    assert!(logoff.unwrap() < post.unwrap());
    let mut rig = make_rig("{}");
    stateless_http_adt(&mut rig);
    let adt = Some(BackendKind::AdtHttp);
    let exit = create_call!(rig, adt, "ZMSG", "Text", "$TMP", None, false);
    assert_eq!(exit.code, 2);
    assert!(exit.stdout.starts_with("backend: adt\n"));
    assert!(
        exit.stderr
            .starts_with("STOP: ADT HTTP on this system keeps no stateful session")
    );
    assert!(message_class_posts(&rig).is_empty() && rig.fake.log.rfc.borrow().is_empty());
    let mut rig = make_rig("{}");
    rig.adt_replies_stateful(
        vec![Ok(Response::text(404, "")), Ok(Response::text(401, ""))],
        None,
    );
    let exit = create_call!(rig, None, "ZMSG", "Text", "$TMP", None, false);
    assert_eq!(exit.code, 1);
    assert_eq!(exit.stderr, "ERROR: authorization failed: HTTP 401");
    assert_eq!(rig.fake.log.adt.borrow().len(), 1);
    assert!(rig.fake.log.rfc.borrow().is_empty());
    assert!(message_class_posts(&rig).is_empty());
}

#[test]
fn msag_create_unreachable_adt_read_falls_back_to_rfc() {
    let mut rig = make_rig("{}");
    rig.adt_replies_stateful(
        vec![Err(TransportError::PreSendConnectivity("no route".into()))],
        Some(true),
    );
    rig.rfc_replies(vec![
        Ok(Response::text(404, "")),
        Ok(Response::text(201, "")),
    ]);
    rig.rfc(created("$TMP"));
    let exit = create_call!(rig, None, "ZMSG", "Text", "$TMP", None, false);
    assert_eq!(exit.code, 0);
    assert!(exit.stdout.starts_with("backend: rfc\n"));
    assert!(exit.stdout.contains("CREATE: ACTIVE"));
    assert_eq!(rig.fake.log.rfc.borrow().len(), 2);
    assert_eq!(message_class_posts(&rig).len(), 1);
}

struct NoConfirm;

impl Confirmer for NoConfirm {
    fn interactive(&self) -> bool {
        false
    }

    fn confirm(&self, _prompt: &str) -> bool {
        false
    }
}

fn msag_delete_simulate_on(
    rig: &mut Rig,
    backend: Option<BackendKind>,
    names: &[&str],
    tr: Option<&str>,
) -> abapreach::operation::delete::DeleteReport {
    let connection = connect(rig);
    let policies = Policies::default();
    let context = Context {
        conn: "DEV_100",
        user: "DEVUSER",
        policies: &policies,
        confirmer: &NoConfirm,
    };
    let targets = msag_delete_targets(names);
    let mut delete = MsagDelete::new(&connection, backend, &mut rig.fake);
    delete_simulate(&mut delete, &context, &targets, tr).expect("simulate")
}

fn msag_delete_simulate(
    rig: &mut Rig,
    name: &str,
    tr: Option<&str>,
) -> abapreach::operation::delete::DeleteReport {
    msag_delete_simulate_on(rig, None, &[name], tr)
}

fn delete_class_reply(package: &str, author: &str, master: &str, messages: &str) -> String {
    format!(
        r#"<mc:messageClass xmlns:mc="http://www.sap.com/adt/MessageClass" xmlns:adtcore="http://www.sap.com/adt/core" adtcore:name="ZMSG" adtcore:responsible="{author}" adtcore:description="Text" adtcore:language="{master}" adtcore:masterLanguage="{master}"><adtcore:packageRef adtcore:name="{package}"/>{messages}</mc:messageClass>"#
    )
}

fn delete_dokil_rows(rows: &[(&str, &str, &str, &str, &str)]) -> Reply {
    let objects: Vec<Option<&str>> = rows.iter().map(|(object, ..)| Some(*object)).collect();
    let ids: Vec<Option<&str>> = rows.iter().map(|(_, id, ..)| Some(*id)).collect();
    let languages: Vec<Option<&str>> = rows
        .iter()
        .map(|(_, _, language, ..)| Some(*language))
        .collect();
    let states: Vec<Option<&str>> = rows
        .iter()
        .map(|(_, _, _, state, _)| Some(*state))
        .collect();
    let flags: Vec<Option<&str>> = rows.iter().map(|(_, _, _, _, flag)| Some(*flag)).collect();
    ok(common::preview(&[
        ("OBJECT", &objects),
        ("ID", &ids),
        ("LANGU", &languages),
        ("DOKSTATE", &states),
        ("SELFDEF", &flags),
    ]))
}

fn delete_usage_reply() -> Reply {
    ok(
        r#"<usageReferences:usageReferenceResult xmlns:usageReferences="http://www.sap.com/adt/ris/usageReferences" xmlns:adtcore="http://www.sap.com/adt/core" numberOfResults="1"><usageReferences:referencedObjects><usageReferences:referencedObject uri="/a/za" isResult="true"><usageReferences:adtObject adtcore:name="ZA" adtcore:type="PROG/P"><adtcore:packageRef adtcore:name="ZP"/></usageReferences:adtObject></usageReferences:referencedObject></usageReferences:referencedObjects></usageReferences:usageReferenceResult>"#,
    )
}

fn no_lock_or_delete(rig: &Rig) {
    let calls = rig.fake.log.calls.borrow();
    assert!(
        calls.iter().all(|call| call.method != "DELETE"
            && call.method != "PUT"
            && !call.uri.contains("_action=LOCK")),
        "{:?}",
        calls
            .iter()
            .map(|call| (&call.method, &call.uri))
            .collect::<Vec<_>>()
    );
}

#[test]
fn msag_delete_simulate_lists_the_object_line_messages_long_texts_and_where_used() {
    let mut rig = make_rig("{}");
    let live = delete_class_reply(
        "ZPKG",
        "DEVUSER",
        "DE",
        &[msg("001", "First"), msg("002", "Second")].join(""),
    );
    rig.adt(ok(&live));
    rig.adt(ok(&live));
    let mut master = vec![ok(&live)];
    master.extend(statement(
        "DOKIL",
        delete_dokil_rows(&[
            ("ZMSG001", "NA", "E", "A", ""),
            ("ZMSG002", "NA", "E", "N", ""),
        ]),
    ));
    rig.adt_replies(master);
    rig.adt_replies(vec![ok(&live), delete_usage_reply()]);
    let report = msag_delete_simulate(&mut rig, "ZMSG", Some(TR));
    assert_eq!(report.results[0].status, DeleteStatus::SimulatedOk);
    let plan = report.plan.as_ref().expect("plan");
    assert_eq!(plan.objects.len(), 1);
    assert_eq!(plan.objects[0].0, "MSAG");
    assert_eq!(plan.objects[0].1, "ZMSG");
    assert_eq!(plan.objects[0].2.len(), 64);
    let out = &report.outcome.stdout;
    assert!(
        out.contains("DELETE MSAG ZMSG package ZPKG author DEVUSER TR DEVK900001"),
        "{out}"
    );
    assert!(out.contains("messages 2"), "{out}");
    assert!(
        out.contains(
            "W: 001: deleted, it has a long text: release 758 removes it, 740 keeps the rows"
        ),
        "{out}"
    );
    assert!(!out.contains("W: 002: deleted"), "{out}");
    assert!(
        out.contains("W: translations of every message are deleted with the class"),
        "{out}"
    );
    assert!(
        out.contains("W: a class where-used may not list every message use"),
        "{out}"
    );
    assert!(out.contains("USED-BY PROG ZA package=ZP via=ADT"), "{out}");
    assert!(out.contains("WHERE-USED: 1"), "{out}");
    assert!(out.contains("SIMULATED_OK"), "{out}");
    assert_eq!(
        rig.fake.log.adt.borrow().as_slice(),
        &[None, None, Some("DE".to_owned()), Some("DE".to_owned())]
    );
    assert!(rig.fake.log.rfc.borrow().is_empty());
    no_lock_or_delete(&rig);
}

#[test]
fn msag_delete_simulate_refuses_case_f_without_a_plan_entry() {
    let mut rig = make_rig("{}");
    let live = delete_class_reply("ZPKG", "DEVUSER", "EN", &msg("001", "First"));
    rig.adt(ok(&live));
    rig.adt(ok(&live));
    let mut master = vec![ok(&live)];
    master.extend(statement(
        "DOKIL",
        delete_dokil_rows(&[("ZMSG001", "Z1", "E", "A", "")]),
    ));
    rig.adt_replies(master);
    let report = msag_delete_simulate(&mut rig, "ZMSG", None);
    assert_eq!(report.results[0].status, DeleteStatus::Rejected);
    let reason = report.results[0].reason.as_deref().unwrap_or_default();
    assert!(reason.contains("001"), "{reason}");
    assert!(
        reason.contains("case (f): the delete would remove another object's documentation"),
        "{reason}"
    );
    assert!(
        report
            .plan
            .as_ref()
            .is_some_and(|plan| plan.objects.is_empty())
    );
    let out = &report.outcome.stdout;
    assert!(
        out.contains(
            "ERROR: 001: case (f): the delete would remove another object's documentation"
        ),
        "{out}"
    );
    assert!(!out.contains("SIMULATED_OK"), "{out}");
    no_lock_or_delete(&rig);
}

#[test]
fn msag_delete_simulate_reports_a_missing_class_as_not_found() {
    for reply in [Ok(Response::text(404, "<exc:exception/>")), ok("")] {
        let mut rig = make_rig("{}");
        rig.adt(reply);
        let report = msag_delete_simulate(&mut rig, "ZMSG", None);
        assert_eq!(report.results[0].status, DeleteStatus::NotFound);
        assert!(report.results[0].hash.is_none());
        assert!(
            report
                .plan
                .as_ref()
                .is_some_and(|plan| plan.objects.is_empty())
        );
        assert!(
            report.outcome.stdout.contains("DELETE_SIM: NOT_FOUND"),
            "{}",
            report.outcome.stdout
        );
        assert_eq!(rig.fake.log.calls.borrow().len(), 1);
        assert_eq!(
            rig.fake.log.calls.borrow()[0].uri,
            "/sap/bc/adt/messageclass/zmsg"
        );
    }
}

#[test]
fn msag_delete_simulate_refuses_when_the_long_texts_cannot_be_read() {
    let mut rig = make_rig(r#"{"read_table_denied":["DOKIL"]}"#);
    let live = delete_class_reply("ZPKG", "DEVUSER", "EN", &msg("001", "First"));
    rig.adt(ok(&live));
    rig.adt(ok(&live));
    rig.adt(ok(&live));
    let report = msag_delete_simulate(&mut rig, "ZMSG", None);
    assert_eq!(report.results[0].status, DeleteStatus::Rejected);
    assert!(
        report
            .plan
            .as_ref()
            .is_some_and(|plan| plan.objects.is_empty())
    );
    let out = &report.outcome.stdout;
    let errors: Vec<&str> = out
        .lines()
        .filter(|line| line.starts_with("ERROR:"))
        .collect();
    assert_eq!(
        errors,
        vec!["ERROR: DOKIL: table DOKIL is on the read_table_denied list"]
    );
    assert!(!out.contains("ERROR: ERROR:"), "{out}");
    assert!(!out.contains("ERROR: REJECTED:"), "{out}");
    assert!(!out.contains("SIMULATED_OK"), "{out}");
    no_lock_or_delete(&rig);
}

#[test]
fn msag_delete_simulate_refuses_case_f_when_the_reply_name_is_lower_case() {
    let mut rig = make_rig("{}");
    let live = delete_class_reply("ZPKG", "DEVUSER", "EN", &msg("001", "First"))
        .replace(r#"adtcore:name="ZMSG""#, r#"adtcore:name="zmsg""#);
    rig.adt(ok(&live));
    rig.adt(ok(&live));
    let mut master = vec![ok(&live)];
    master.extend(statement(
        "DOKIL",
        delete_dokil_rows(&[("ZMSG001", "Z1", "E", "A", "")]),
    ));
    rig.adt_replies(master);
    let report = msag_delete_simulate(&mut rig, "ZMSG", None);
    assert_eq!(report.results[0].status, DeleteStatus::Rejected);
    let reason = report.results[0].reason.as_deref().unwrap_or_default();
    assert!(reason.contains("001"), "{reason}");
    assert!(
        reason.contains("case (f): the delete would remove another object's documentation"),
        "{reason}"
    );
    assert!(
        report
            .plan
            .as_ref()
            .is_some_and(|plan| plan.objects.is_empty())
    );
    let out = &report.outcome.stdout;
    assert!(
        out.contains(
            "ERROR: 001: case (f): the delete would remove another object's documentation"
        ),
        "{out}"
    );
    assert!(!out.contains("SIMULATED_OK"), "{out}");
    let dokil: Vec<String> = rig
        .fake
        .log
        .calls
        .borrow()
        .iter()
        .map(|call| String::from_utf8_lossy(&call.body).into_owned())
        .filter(|body| body.contains("FROM DOKIL"))
        .collect();
    assert_eq!(dokil.len(), 1);
    assert!(dokil[0].contains("'ZMSG001'"), "{}", dokil[0]);
    no_lock_or_delete(&rig);
}

#[test]
fn msag_delete_simulate_gives_one_error_line_when_both_backends_are_down() {
    let mut rig = make_rig("{}");
    rig.fake
        .adt
        .push_back(Err(TransportError::PreSendConnectivity(
            "no adt route".into(),
        )));
    rig.fake
        .rfc
        .push_back(Err(TransportError::PreSendConnectivity(
            "no rfc route".into(),
        )));
    let report = msag_delete_simulate(&mut rig, "ZMSG", None);
    assert_eq!(report.results[0].status, DeleteStatus::Rejected);
    let out = &report.outcome.stdout;
    let errors: Vec<&str> = out
        .lines()
        .filter(|line| line.starts_with("ERROR:"))
        .collect();
    assert_eq!(
        errors,
        vec![
            "ERROR: pre-send connectivity failure: no adt route; pre-send connectivity failure: no rfc route"
        ]
    );
    assert!(!out.contains("ERROR: ERROR:"), "{out}");
    assert!(!out.contains("ERROR: REJECTED:"), "{out}");
    assert!(
        out.contains("NOTE: ADT HTTP failed before anything was written; falling back to RFC SADT"),
        "{out}"
    );
    assert!(
        report
            .plan
            .as_ref()
            .is_some_and(|plan| plan.objects.is_empty())
    );
}

#[test]
fn msag_delete_simulate_refuses_a_reply_without_a_package() {
    let mut rig = make_rig("{}");
    let live = reply_xml("ZMSG", "EN", "EN", &msg("001", "First"));
    rig.adt(ok(&live));
    rig.adt(ok(&live));
    rig.adt(ok(&live));
    let report = msag_delete_simulate(&mut rig, "ZMSG", None);
    assert_eq!(report.results[0].status, DeleteStatus::Rejected);
    assert_eq!(
        report.results[0].reason.as_deref(),
        Some("package is unknown")
    );
    assert!(
        report
            .plan
            .as_ref()
            .is_some_and(|plan| plan.objects.is_empty())
    );
    let out = &report.outcome.stdout;
    assert!(out.contains("ERROR: package is unknown"), "{out}");
    assert!(!out.contains("SIMULATED_OK"), "{out}");
    no_lock_or_delete(&rig);
}

#[test]
fn msag_delete_plan_hash_changes_with_a_text_and_with_a_long_text_row() {
    let other_usage = ok(
        r#"<usageReferences:usageReferenceResult xmlns:usageReferences="http://www.sap.com/adt/ris/usageReferences" xmlns:adtcore="http://www.sap.com/adt/core" numberOfResults="0"><usageReferences:referencedObjects/></usageReferences:usageReferenceResult>"#,
    );
    let run = |messages: &str, rows: &[(&str, &str, &str, &str, &str)], usage: Reply| -> String {
        let mut rig = make_rig("{}");
        let live = delete_class_reply("ZPKG", "DEVUSER", "EN", messages);
        rig.adt(ok(&live));
        rig.adt(ok(&live));
        let mut master = vec![ok(&live)];
        master.extend(statement("DOKIL", delete_dokil_rows(rows)));
        rig.adt_replies(master);
        rig.adt_replies(vec![ok(&live), usage]);
        let report = msag_delete_simulate(&mut rig, "ZMSG", Some(TR));
        assert_eq!(
            report.results[0].status,
            DeleteStatus::SimulatedOk,
            "{}",
            report.outcome.stdout
        );
        report.results[0].clone().hash.expect("plan hash")
    };
    let messages = [msg("001", "First"), msg("002", "Second")].join("");
    let base_rows = [("ZMSG002", "NA", "E", "N", "")];
    let base = run(&messages, &base_rows, delete_usage_reply());
    assert_eq!(base, run(&messages, &base_rows, other_usage));
    let changed_text = [msg("001", "Changed"), msg("002", "Second")].join("");
    assert_ne!(base, run(&changed_text, &base_rows, delete_usage_reply()));
    let long_rows = [
        ("ZMSG001", "NA", "E", "A", ""),
        ("ZMSG002", "NA", "E", "N", ""),
    ];
    assert_ne!(base, run(&messages, &long_rows, delete_usage_reply()));
}

#[test]
fn msag_delete_simulate_sends_one_dokil_statement_per_100_messages() {
    let mut rig = make_rig("{}");
    let live = delete_class_reply("ZPKG", "DEVUSER", "EN", "");
    rig.adt(ok(&live));
    rig.adt(ok(&live));
    rig.adt_replies(vec![ok(&live)]);
    rig.adt_replies(vec![ok(&live), delete_usage_reply()]);
    let report = msag_delete_simulate(&mut rig, "ZMSG", Some(TR));
    assert_eq!(report.results[0].status, DeleteStatus::SimulatedOk);
    let out = &report.outcome.stdout;
    assert!(out.contains("messages 0"), "{out}");
    assert!(
        rig.fake
            .log
            .calls
            .borrow()
            .iter()
            .all(|call| !String::from_utf8_lossy(&call.body).contains("DOKIL"))
    );

    let mut rig = make_rig("{}");
    let messages: String = (1..=101)
        .map(|number| msg(&format!("{number:03}"), "Text"))
        .collect();
    let live = delete_class_reply("ZPKG", "DEVUSER", "EN", &messages);
    rig.adt(ok(&live));
    rig.adt(ok(&live));
    let mut master = vec![ok(&live)];
    master.extend(statement("DOKIL", delete_dokil_rows(&[])));
    master.extend(statement("DOKIL", delete_dokil_rows(&[])));
    rig.adt_replies(master);
    rig.adt_replies(vec![ok(&live), delete_usage_reply()]);
    let report = msag_delete_simulate(&mut rig, "ZMSG", Some(TR));
    assert_eq!(report.results[0].status, DeleteStatus::SimulatedOk);
    let out = &report.outcome.stdout;
    assert!(out.contains("messages 101"), "{out}");
    let dokil: Vec<String> = rig
        .fake
        .log
        .calls
        .borrow()
        .iter()
        .map(|call| String::from_utf8_lossy(&call.body).into_owned())
        .filter(|body| body.contains("FROM DOKIL"))
        .collect();
    assert_eq!(dokil.len(), 2);
    assert_eq!(dokil[0].matches("'ZMSG").count(), 100);
    assert!(dokil[0].contains("'ZMSG001'"), "{}", dokil[0]);
    assert!(dokil[0].contains("'ZMSG100'"), "{}", dokil[0]);
    assert!(!dokil[0].contains("'ZMSG101'"), "{}", dokil[0]);
    assert_eq!(dokil[1].matches("'ZMSG").count(), 1);
    assert!(dokil[1].contains("'ZMSG101'"), "{}", dokil[1]);
}

fn msag_delete_reads(rig: &mut Rig, live: &str, usage: bool) {
    rig.adt(ok(live));
    rig.adt(ok(live));
    let mut master = vec![ok(live)];
    master.extend(statement("DOKIL", delete_dokil_rows(&[])));
    rig.adt_replies(master);
    if usage {
        rig.adt_replies(vec![ok(live), delete_usage_reply()]);
    }
}

fn stateless_adt_reads(rig: &mut Rig, live: &str, usage: bool) {
    rig.adt_replies_stateful(vec![ok(live)], Some(false));
    rig.adt_replies(vec![ok(live)]);
    let mut master = vec![ok(live)];
    master.extend(statement("DOKIL", delete_dokil_rows(&[])));
    rig.adt_replies(master);
    if usage {
        rig.adt_replies(vec![ok(live), delete_usage_reply()]);
    }
}

fn find_call(calls: &[Request], test: impl Fn(&Request) -> bool) -> usize {
    calls.iter().position(test).unwrap()
}

fn msag_delete_plan(rig: &mut Rig, live: &str) -> abapreach::operation::delete::Plan {
    msag_delete_reads(rig, live, true);
    let report = msag_delete_simulate(rig, "ZMSG", Some(TR));
    assert_eq!(report.results[0].status, DeleteStatus::SimulatedOk);
    report.plan.expect("plan")
}

fn msag_delete_locked(rig: &mut Rig, lock: Reply, live: &str, stateful: Option<bool>) {
    let mut replies = vec![lock, ok(live)];
    replies.extend(statement("DOKIL", delete_dokil_rows(&[])));
    replies.push(ok(""));
    rig.adt_replies_stateful(replies, stateful);
}

fn msag_delete_execute_on(
    rig: &mut Rig,
    backend: Option<BackendKind>,
    names: &[&str],
    tr: Option<&str>,
    plan: &abapreach::operation::delete::Plan,
) -> abapreach::operation::delete::DeleteReport {
    let connection = connect(rig);
    let policies = Policies::default();
    let context = Context {
        conn: "DEV_100",
        user: "DEVUSER",
        policies: &policies,
        confirmer: &NoConfirm,
    };
    let targets = msag_delete_targets(names);
    let mut delete = MsagDelete::new(&connection, backend, &mut rig.fake);
    delete_execute(&mut delete, &context, &targets, tr, plan).expect("execute")
}

fn msag_delete_execute(
    rig: &mut Rig,
    name: &str,
    tr: Option<&str>,
    plan: &abapreach::operation::delete::Plan,
) -> abapreach::operation::delete::DeleteReport {
    msag_delete_execute_on(rig, None, &[name], tr, plan)
}

fn msag_delete_rejected(report: &abapreach::operation::delete::DeleteReport, reason: &str) {
    assert_eq!(report.results[0].status, DeleteStatus::Rejected);
    assert_eq!(report.results[0].reason.as_deref(), Some(reason));
}

fn msag_delete_targets(names: &[&str]) -> Vec<DeleteTarget> {
    names
        .iter()
        .map(|name| DeleteTarget {
            kind: DeleteKind::Msag,
            name: (*name).to_owned(),
        })
        .collect()
}

#[test]
fn msag_delete_execute_locks_compares_and_unlocks() {
    let live = delete_class_reply("ZPKG", "DEVUSER", "EN", &msg("001", "First"))
        .replace(r#"adtcore:name="ZMSG""#, r#"adtcore:name="zmsg""#);
    let mut rig = make_rig("{}");
    let plan = msag_delete_plan(&mut rig, &live);
    rig.fake.log.calls.borrow_mut().clear();
    msag_delete_reads(&mut rig, &live, false);
    let mut replies = vec![lock_reply("h1", false, TR), ok(&live)];
    replies.extend(statement("DOKIL", delete_dokil_rows(&[])));
    replies.push(open_request(TR, "R", "user"));
    replies.push(ok(""));
    rig.adt_replies(replies);
    let report = msag_delete_execute(&mut rig, "ZMSG", Some(TR), &plan);
    msag_delete_rejected(
        &report,
        &format!("request {TR} is not modifiable (TRSTATUS=R)"),
    );
    let calls = logged(&rig);
    let lock = find_call(&calls, |c| c.uri.contains("_action=LOCK"));
    let tail = &calls[lock..];
    let uri = tail[0].uri.as_str();
    assert!(uri.ends_with("/messageclass/zmsg?_action=LOCK&accessMode=MODIFY"));
    let body = |call: &Request| String::from_utf8_lossy(&call.body).into_owned();
    let get = find_call(tail, |c| c.method == "GET");
    let dokil = find_call(tail, |c| body(c).contains("FROM DOKIL"));
    let unlock = find_call(tail, |c| c.uri.contains("_action=UNLOCK"));
    assert!(get < dokil && dokil < unlock);
    assert!(body(&tail[dokil]).contains("'ZMSG001'"));
    let count = |part: &str| tail.iter().filter(|c| c.uri.contains(part)).count();
    assert_eq!((count("_action=LOCK"), count("_action=UNLOCK")), (1, 1));
    let adt = rig.fake.log.adt.borrow();
    assert_eq!(adt.last().unwrap().as_deref(), Some("EN"));
    assert!(calls.iter().all(|c| c.method != "DELETE"));
    assert!(!has(&calls, "usageReferences"));
}

#[test]
fn msag_delete_execute_refuses_a_class_changed_before_or_under_the_lock() {
    let live = delete_class_reply("ZPKG", "DEVUSER", "EN", &msg("001", "First"));
    let changed = delete_class_reply("ZPKG", "DEVUSER", "EN", &msg("001", "Other"));
    let mut rig = make_rig("{}");
    let plan = msag_delete_plan(&mut rig, &live);
    msag_delete_reads(&mut rig, &changed, false);
    let report = msag_delete_execute(&mut rig, "ZMSG", Some(TR), &plan);
    msag_delete_rejected(&report, "Plan changed since simulate; simulate again");
    assert!(!has(&logged(&rig), "_action=LOCK") && !has(&logged(&rig), "_action=UNLOCK"));

    let mut rig = make_rig("{}");
    let plan = msag_delete_plan(&mut rig, &live);
    msag_delete_reads(&mut rig, &live, false);
    msag_delete_locked(&mut rig, lock_reply("h2", false, TR), &changed, None);
    let report = msag_delete_execute(&mut rig, "ZMSG", Some(TR), &plan);
    msag_delete_rejected(&report, "Plan changed since simulate; simulate again");
    assert!(has(&logged(&rig), "_action=UNLOCK"));
}

#[test]
fn msag_delete_execute_refuses_without_a_lock_or_a_stateful_session() {
    let live = delete_class_reply("ZPKG", "DEVUSER", "EN", &msg("001", "First"));
    let mut rig = make_rig("{}");
    let plan = msag_delete_plan(&mut rig, &live);
    msag_delete_reads(&mut rig, &live, false);
    let body = "<err><localizedMessage>Locked by user</localizedMessage></err>";
    rig.adt(Ok(Response::text(403, body)));
    let report = msag_delete_execute(&mut rig, "ZMSG", Some(TR), &plan);
    msag_delete_rejected(&report, "lock failed: HTTP 403: Locked by user");
    assert!(!has(&logged(&rig), "_action=UNLOCK"));

    let mut rig = make_rig("{}");
    let plan = msag_delete_plan(&mut rig, &live);
    msag_delete_reads(&mut rig, &live, false);
    msag_delete_locked(&mut rig, lock_reply("h3", false, TR), &live, Some(false));
    let report = msag_delete_execute(&mut rig, "ZMSG", Some(TR), &plan);
    let reason = "ADT HTTP stateful session unavailable (no sap-contextid)";
    msag_delete_rejected(&report, reason);
    assert!(has(&logged(&rig), "_action=UNLOCK"));
}

#[test]
fn msag_delete_execute_cancelled_before_the_lock_sends_none() {
    let live = delete_class_reply("ZPKG", "DEVUSER", "EN", &msg("001", "First"));
    let mut rig = make_rig("{}");
    let plan = msag_delete_plan(&mut rig, &live);
    msag_delete_reads(&mut rig, &live, false);
    rig.adt_replies(vec![]);
    rig.fake.cancel.set();
    let report = msag_delete_execute(&mut rig, "ZMSG", Some(TR), &plan);
    msag_delete_rejected(&report, "CANCELED: interrupted before the lock was taken");
    no_lock_or_delete(&rig);
    assert!(!has(&logged(&rig), "_action=UNLOCK"));
}

fn local_rig(live: &str) -> (Rig, abapreach::operation::delete::Plan) {
    let mut rig = make_rig("{}");
    let plan = msag_delete_plan(&mut rig, live);
    rig.fake.log.calls.borrow_mut().clear();
    msag_delete_reads(&mut rig, live, false);
    (rig, plan)
}

fn local_locked(rig: &mut Rig, live: &str, lock: Reply, tail: Vec<Reply>, cancel: bool) {
    let mut replies = vec![lock, ok(live)];
    replies.extend(statement("DOKIL", delete_dokil_rows(&[])));
    replies.extend(tail);
    rig.fake.adt.push_back(Ok(Box::new(Session {
        replies: replies.into(),
        log: rig.fake.log.clone(),
        stateful: None,
        cancel_on_dokil: cancel.then(|| rig.fake.cancel.clone()),
        fail_close: false,
        on_request: None,
    })));
}

fn local_back(rig: &mut Rig, reply: Reply, fail_close: bool, on_request: Option<RequestHook>) {
    rig.fake.adt.push_back(Ok(Box::new(Session {
        replies: vec![reply].into(),
        log: rig.fake.log.clone(),
        stateful: None,
        cancel_on_dokil: None,
        fail_close,
        on_request,
    })));
}

fn transport_locked(
    rig: &mut Rig,
    live: &str,
    lock: Reply,
    request: Option<Reply>,
    tail: Vec<Reply>,
) {
    let mut replies = vec![lock, ok(live)];
    replies.extend(statement("DOKIL", delete_dokil_rows(&[])));
    replies.extend(request);
    replies.extend(tail);
    rig.adt_replies(replies);
}

fn local_run(
    live: &str,
    lock: Reply,
    tail: Vec<Reply>,
    back: Vec<Reply>,
    cancel: bool,
) -> (abapreach::operation::delete::DeleteReport, Vec<Request>) {
    let (mut rig, plan) = local_rig(live);
    local_locked(&mut rig, live, lock, tail, cancel);
    for reply in back {
        local_back(&mut rig, reply, false, None);
    }
    let report = msag_delete_execute(&mut rig, "ZMSG", Some(TR), &plan);
    (report, logged(&rig))
}

fn assert_partial(report: &abapreach::operation::delete::DeleteReport, calls: &[Request]) {
    assert_eq!(report.results[0].status, DeleteStatus::Partial);
    assert_eq!(calls.iter().filter(|c| c.method == "DELETE").count(), 1);
    assert!(!has(calls, "_action=UNLOCK"));
}

#[test]
fn msag_delete_execute_deletes_a_local_class_and_reads_it_back() {
    let live = delete_class_reply("$TMP", "DEVUSER", "EN", &msg("001", "First"));
    let tail = vec![Ok(Response::empty(204))];
    let back = vec![Ok(Response::text(404, ""))];
    let (report, calls) = local_run(&live, lock_reply("h1", true, ""), tail, back, false);
    assert_eq!(report.results[0].status, DeleteStatus::Deleted);
    assert_eq!(report.outcome.exit, 0);
    let lock = find_call(&calls, |c| c.uri.contains("_action=LOCK"));
    let delete = find_call(&calls, |c| c.method == "DELETE");
    let body = |c: &Request| String::from_utf8_lossy(&c.body).into_owned();
    let dokil = lock + find_call(&calls[lock..delete], |c| body(c).contains("DOKIL"));
    assert!(lock < dokil && dokil < delete);
    let uri = calls[delete].uri.as_str();
    assert_eq!(uri, "/sap/bc/adt/messageclass/zmsg?lockHandle=h1");
    assert_eq!(calls.last().unwrap().method, "GET");
    assert!(!has(&calls, "_action=UNLOCK") && !has(&calls, "usageReferences"));
    let out = &report.outcome.stdout;
    let object = "DELETE MSAG ZMSG package $TMP author DEVUSER TR -";
    let ignored = "W: local object; --tr DEVK900001 ignored";
    assert!(out.contains(object) && out.contains(ignored), "{out}");
}

#[test]
fn msag_delete_execute_refuses_a_class_that_is_not_local() {
    let local = delete_class_reply("$TMP", "DEVUSER", "EN", &msg("001", "First"));
    let other = delete_class_reply("ZPKG", "DEVUSER", "EN", &msg("001", "First"));
    for (live, lock, reason) in [
        (
            &other,
            lock_reply("hl", true, ""),
            "--tr is not allowed for a local ($TMP) object",
        ),
        (
            &local,
            lock_reply("hn", false, ""),
            "package $TMP and the lock reply disagree whether the object is local",
        ),
        (
            &local,
            lock_reply("h11", true, TR),
            "package $TMP and the lock reply disagree whether the object is local",
        ),
    ] {
        let (report, calls) = local_run(live, lock, vec![ok("")], vec![], false);
        msag_delete_rejected(&report, reason);
        assert!(has(&calls, "_action=UNLOCK") && calls.iter().all(|c| c.method != "DELETE"));
    }
}

#[test]
fn msag_delete_execute_reports_a_delete_that_sap_did_not_accept() {
    let live = delete_class_reply("$TMP", "DEVUSER", "EN", &msg("001", "First"));
    let run = |lock: Reply, tail| local_run(&live, lock, tail, vec![], false);
    let handle = "h/1+=";
    let body = format!("<err><localizedMessage>Locked by {handle}</localizedMessage></err>");
    let tail = vec![Ok(Response::text(423, body)), ok("")];
    let (report, calls) = run(lock_reply(handle, true, ""), tail);
    msag_delete_rejected(&report, "DELETE failed: HTTP 423: Locked by <lock handle>");
    let out = &report.outcome.stdout;
    assert!(!out.contains(handle) && !out.contains("h%2F1%2B%3D"));
    assert!(has(&calls, "_action=UNLOCK"));
    let tail = vec![Ok(Response::text(404, ""))];
    let (report, calls) = run(lock_reply("h2", true, ""), tail);
    assert_eq!(report.results[0].status, DeleteStatus::NotFound);
    assert!(!has(&calls, "_action=UNLOCK"));
    let tail = vec![
        Err(TransportError::PreSendConnectivity("no route".into())),
        ok(""),
    ];
    let (report, calls) = run(lock_reply("h3", true, ""), tail);
    let reason = "DELETE not sent: pre-send connectivity failure: no route";
    msag_delete_rejected(&report, reason);
    assert!(has(&calls, "_action=UNLOCK"));
}

#[test]
fn msag_delete_execute_reports_partial_when_the_delete_is_not_proven() {
    let live = delete_class_reply("$TMP", "DEVUSER", "EN", &msg("001", "First"));
    let run = |tail, back| local_run(&live, lock_reply("h1", true, ""), tail, back, false);
    let (report, calls) = run(vec![Ok(Response::empty(204))], vec![ok(&live)]);
    let reason = report.results[0].reason.as_deref().unwrap_or_default();
    assert!(reason.contains("DELETE answered 2xx but ZMSG still exists in a new session"));
    assert_partial(&report, &calls);
    let back = vec![Ok(Response::text(500, ""))];
    let (report, calls) = run(vec![Ok(Response::empty(204))], back);
    let reason = report.results[0].reason.as_deref().unwrap_or_default();
    assert!(reason.contains("the read back failed: the message class read answered HTTP 500"));
    assert_partial(&report, &calls);
}

#[test]
fn msag_delete_execute_settles_a_lost_delete_reply_as_reconciled() {
    let live = delete_class_reply("$TMP", "DEVUSER", "EN", &msg("001", "First"));
    let handle = "hz/1+=";
    let encoded = "hz%2F1%2B%3D";
    let check = |report: &abapreach::operation::delete::DeleteReport, calls: &[Request]| {
        assert_eq!(report.results[0].status, DeleteStatus::DeletedReconciled);
        assert_eq!(report.outcome.exit, 1);
        let out = &report.outcome.stdout;
        assert!(out.contains("DELETED (reconciled)"), "{out}");
        assert_eq!(
            out.matches("W: a lock may remain on the object").count(),
            1,
            "{out}"
        );
        assert!(!out.contains(handle) && !out.contains(encoded), "{out}");
        assert_eq!(calls.iter().filter(|c| c.method == "DELETE").count(), 1);
        assert!(!has(calls, "_action=UNLOCK"));
    };

    let (mut rig, plan) = local_rig(&live);
    let tail = vec![Err(TransportError::PostSendUncertain(format!(
        "lost reply with {handle} or {encoded}"
    )))];
    local_locked(&mut rig, &live, lock_reply(handle, true, ""), tail, false);
    let cancel = rig.fake.cancel.clone();
    let answer = Rc::new(Cell::new(None::<InterruptAction>));
    let slot = answer.clone();
    let on_request = Box::new(move |request: &Request| {
        if request.method == "GET" {
            slot.set(Some(cancel.on_interrupt()));
        }
    });
    local_back(
        &mut rig,
        Ok(Response::text(404, "")),
        false,
        Some(on_request),
    );
    let report = msag_delete_execute(&mut rig, "ZMSG", Some(TR), &plan);
    check(&report, &logged(&rig));
    assert_eq!(answer.get(), Some(InterruptAction::Deferred));

    let (mut rig, plan) = local_rig(&live);
    let body = format!(r#"<err><localizedMessage>lock {handle} failed</localizedMessage></err>"#);
    let tail = vec![Ok(Response::text(500, &body))];
    local_locked(&mut rig, &live, lock_reply(handle, true, ""), tail, false);
    let seen = Rc::new(Cell::new(false));
    let mark = seen.clone();
    let on_request = Box::new(move |request: &Request| {
        if request.method == "GET" {
            mark.set(true);
        }
    });
    local_back(
        &mut rig,
        Ok(Response::text(200, "")),
        false,
        Some(on_request),
    );
    let report = msag_delete_execute(&mut rig, "ZMSG", Some(TR), &plan);
    check(&report, &logged(&rig));
    assert!(seen.get());
}

#[test]
fn msag_delete_execute_reports_partial_when_a_lost_delete_is_not_settled() {
    let live = delete_class_reply("$TMP", "DEVUSER", "EN", &msg("001", "First"));
    let tail = vec![Err(TransportError::PostSendUncertain("timeout".into()))];
    let (report, calls) = local_run(
        &live,
        lock_reply("h1", true, ""),
        tail.clone(),
        vec![ok(&live)],
        false,
    );
    assert_partial(&report, &calls);
    let reason = report.results[0].reason.as_deref().unwrap_or_default();
    assert!(
        reason.starts_with("status unknown: reply lost ("),
        "{reason}"
    );
    assert!(reason.contains("the object still exists"), "{reason}");
    let (report, calls) = local_run(
        &live,
        lock_reply("h1", true, ""),
        tail,
        vec![Ok(Response::text(500, ""))],
        false,
    );
    assert_partial(&report, &calls);
    let reason = report.results[0].reason.as_deref().unwrap_or_default();
    assert!(
        reason.starts_with("status unknown: reply lost ("),
        "{reason}"
    );
    assert!(
        reason.contains("the check failed: the message class read answered HTTP 500"),
        "{reason}"
    );
}

#[test]
fn msag_delete_execute_closes_the_lock_session_before_the_next_read() {
    let live = delete_class_reply("$TMP", "DEVUSER", "EN", &msg("001", "First"));
    for (tail, expected) in [
        (vec![Ok(Response::empty(204))], DeleteStatus::Deleted),
        (
            vec![Err(TransportError::PostSendUncertain("timeout".into()))],
            DeleteStatus::DeletedReconciled,
        ),
    ] {
        let (mut rig, plan) = local_rig(&live);
        local_locked(&mut rig, &live, lock_reply("h1", true, ""), tail, false);
        let closes = rig.fake.log.closes.clone();
        let log = rig.fake.log.clone();
        let at_get = Rc::new(Cell::new((0usize, 0usize)));
        let record = at_get.clone();
        let on_request = Box::new(move |request: &Request| {
            if request.method == "GET" {
                record.set((closes.get(), log.adt.borrow().len()));
            }
        });
        local_back(
            &mut rig,
            Ok(Response::text(404, "")),
            false,
            Some(on_request),
        );
        let report = msag_delete_execute(&mut rig, "ZMSG", Some(TR), &plan);
        assert_eq!(report.results[0].status, expected);
        let (closed, opened) = at_get.get();
        assert_eq!(closed + 1, opened, "closes {closed}, opens {opened}");
        let calls = logged(&rig);
        assert_eq!(calls.iter().filter(|c| c.method == "DELETE").count(), 1);
    }
}

#[test]
fn msag_delete_execute_keeps_the_status_when_a_session_close_fails() {
    let live = delete_class_reply("$TMP", "DEVUSER", "EN", &msg("001", "First"));
    let (mut rig, plan) = local_rig(&live);
    let tail = vec![Err(TransportError::PostSendUncertain("timeout".into()))];
    local_locked(&mut rig, &live, lock_reply("h1", true, ""), tail, false);
    local_back(&mut rig, Ok(Response::text(404, "")), true, None);
    let report = msag_delete_execute(&mut rig, "ZMSG", Some(TR), &plan);
    assert_eq!(report.results[0].status, DeleteStatus::DeletedReconciled);
    assert_eq!(report.outcome.exit, 1);
    let out = &report.outcome.stdout;
    assert!(out.contains("DELETED (reconciled)"), "{out}");
    assert_eq!(out.matches("W: session close failed").count(), 1, "{out}");
    let calls = logged(&rig);
    assert_eq!(calls.iter().filter(|c| c.method == "DELETE").count(), 1);
}

#[test]
fn msag_delete_execute_checks_the_request_after_a_lost_delete_reply() {
    let live = delete_class_reply("ZPKG", "DEVUSER", "EN", &msg("001", "First"));
    let cases: Vec<(&str, Reply)> = vec![
        ("none", e071_rows(&[("R3TR", "MSAG", "ZMSG")])),
        ("not recorded", e071_rows(&[])),
        ("not checked", Ok(Response::text(500, "<exc/>"))),
    ];
    for (expected, e071) in cases {
        let mut rig = make_rig("{}");
        msag_delete_reads(&mut rig, &live, true);
        let simulated = msag_delete_simulate(&mut rig, "ZMSG", None);
        assert_eq!(simulated.results[0].status, DeleteStatus::SimulatedOk);
        let plan = simulated.plan.expect("plan");
        rig.fake.log.calls.borrow_mut().clear();
        msag_delete_reads(&mut rig, &live, false);
        transport_locked(
            &mut rig,
            &live,
            lock_reply("h31", false, TR),
            Some(open_request(TR, "D", "user")),
            vec![Err(TransportError::PostSendUncertain("timeout".into()))],
        );
        local_back(&mut rig, Ok(Response::text(404, "")), false, None);
        rig.adt_replies(recording_steps(e070_rows(&[(TR, "")]), e071));
        let report = msag_delete_execute(&mut rig, "ZMSG", None, &plan);
        assert_eq!(report.results[0].status, DeleteStatus::DeletedReconciled);
        assert_eq!(report.outcome.exit, 1);
        let out = &report.outcome.stdout;
        assert!(out.contains("DELETED (reconciled)"), "{out}");
        assert!(!out.contains("W: W:"), "{out}");
        let reason = report.results[0].reason.as_deref().unwrap_or_default();
        assert!(
            !reason.contains("not recorded") && !reason.contains("not checked"),
            "{reason}"
        );
        match expected {
            "none" => {
                assert!(!out.contains("not recorded"), "{out}");
                assert!(!out.contains("not checked"), "{out}");
            }
            "not recorded" => {
                assert_eq!(
                    out.matches(&format!("W: not recorded in the request {TR} "))
                        .count(),
                    1,
                    "{out}"
                );
                assert!(!out.contains("not checked"), "{out}");
            }
            "not checked" => {
                assert_eq!(
                    out.matches(&format!("W: request {TR} not checked ("))
                        .count(),
                    1,
                    "{out}"
                );
                assert!(!out.contains("not recorded"), "{out}");
            }
            _ => unreachable!(),
        }
        let calls = logged(&rig);
        assert_eq!(calls.iter().filter(|c| c.method == "DELETE").count(), 1);
    }
    let two = delete_class_reply(
        "ZPKG",
        "DEVUSER",
        "EN",
        &[msg("001", "First"), msg("002", "Second")].join(""),
    );
    let mut rig = make_rig("{}");
    msag_delete_reads(&mut rig, &two, true);
    let simulated = msag_delete_simulate(&mut rig, "ZMSG", None);
    assert_eq!(simulated.results[0].status, DeleteStatus::SimulatedOk);
    let plan = simulated.plan.expect("plan");
    rig.fake.log.calls.borrow_mut().clear();
    msag_delete_reads(&mut rig, &two, false);
    transport_locked(
        &mut rig,
        &two,
        lock_reply("k72", false, TR),
        Some(open_request(TR, "D", "user")),
        vec![Err(TransportError::PostSendUncertain("timeout".into()))],
    );
    local_back(&mut rig, Ok(Response::text(404, "")), false, None);
    rig.adt_replies(recording_steps(
        e070_rows(&[(TR, "")]),
        e071_rows(&[("LIMU", "MESS", "ZMSG001"), ("LIMU", "MESS", "ZMSG 002")]),
    ));
    let report = msag_delete_execute(&mut rig, "ZMSG", None, &plan);
    assert_eq!(report.results[0].status, DeleteStatus::DeletedReconciled);
    assert_eq!(report.outcome.exit, 1);
    let out = &report.outcome.stdout;
    assert!(out.contains("DELETED (reconciled)"), "{out}");
    assert!(!out.contains(&format!("W: request {TR}")), "{out}");
    assert!(
        !out.contains(&format!("W: not recorded in the request {TR}")),
        "{out}"
    );
}

#[test]
fn msag_delete_execute_keeps_the_status_when_the_e071_session_fails() {
    let live = delete_class_reply("ZPKG", "DEVUSER", "EN", &msg("001", "First"));
    for close_fails in [false, true] {
        let mut rig = make_rig("{}");
        msag_delete_reads(&mut rig, &live, true);
        let simulated = msag_delete_simulate(&mut rig, "ZMSG", None);
        assert_eq!(simulated.results[0].status, DeleteStatus::SimulatedOk);
        let plan = simulated.plan.expect("plan");
        rig.fake.log.calls.borrow_mut().clear();
        msag_delete_reads(&mut rig, &live, false);
        transport_locked(
            &mut rig,
            &live,
            lock_reply("h41", false, TR),
            Some(open_request(TR, "D", "user")),
            vec![Err(TransportError::PostSendUncertain("timeout".into()))],
        );
        local_back(&mut rig, Ok(Response::text(404, "")), false, None);
        if close_fails {
            rig.fake.adt.push_back(Ok(Box::new(Session {
                replies: recording_steps(
                    e070_rows(&[(TR, "")]),
                    e071_rows(&[("R3TR", "MSAG", "ZMSG")]),
                )
                .into(),
                log: rig.fake.log.clone(),
                stateful: None,
                cancel_on_dokil: None,
                fail_close: true,
                on_request: None,
            })));
        } else {
            rig.fake
                .adt
                .push_back(Err(TransportError::PreSendConnectivity("no route".into())));
        }
        let report = msag_delete_execute(&mut rig, "ZMSG", None, &plan);
        assert_eq!(report.results[0].status, DeleteStatus::DeletedReconciled);
        assert_eq!(report.outcome.exit, 1);
        let out = &report.outcome.stdout;
        assert!(out.contains("DELETED (reconciled)"), "{out}");
        let calls = logged(&rig);
        assert_eq!(calls.iter().filter(|c| c.method == "DELETE").count(), 1);
        if close_fails {
            assert_eq!(out.matches("W: session close failed").count(), 1, "{out}");
            assert!(!out.contains("not checked"), "{out}");
        } else {
            assert_eq!(
                out.matches(&format!("W: request {TR} not checked ("))
                    .count(),
                1,
                "{out}"
            );
            assert!(!out.contains("W: session close failed"), "{out}");
        }
    }
}

#[test]
fn msag_delete_execute_reports_a_vanished_class_as_not_found() {
    let live = delete_class_reply("$TMP", "DEVUSER", "EN", &msg("001", "First"));
    let mut rig = make_rig("{}");
    let plan = msag_delete_plan(&mut rig, &live);
    rig.adt(Ok(Response::text(404, "")));
    let report = msag_delete_execute(&mut rig, "ZMSG", Some(TR), &plan);
    assert_eq!(report.results[0].status, DeleteStatus::NotFound);
    assert!(!has(&logged(&rig), "_action=LOCK"));
}

#[test]
fn msag_delete_execute_reports_a_lock_that_was_not_released() {
    let live = delete_class_reply("ZPKG", "DEVUSER", "EN", &msg("001", "First"));
    let tail = vec![Ok(Response::text(500, ""))];
    let (report, _) = local_run(&live, lock_reply("h1", true, ""), tail, vec![], false);
    let reason = "--tr is not allowed for a local ($TMP) object; a lock may remain on the object";
    msag_delete_rejected(&report, reason);
}

#[test]
fn msag_delete_execute_deletes_a_transportable_class_recorded_in_the_request() {
    let live = delete_class_reply("ZPKG", "DEVUSER", "EN", &msg("001", "First"));
    for (corrnr, tr, marker) in [(TR, None, true), ("", Some(TR), false)] {
        let mut rig = make_rig("{}");
        msag_delete_reads(&mut rig, &live, true);
        let simulated = msag_delete_simulate(&mut rig, "ZMSG", tr);
        assert_eq!(simulated.results[0].status, DeleteStatus::SimulatedOk);
        if marker {
            assert!(
                simulated
                    .outcome
                    .stdout
                    .contains("TR: decided by the lock at execute"),
                "{}",
                simulated.outcome.stdout
            );
        }
        let plan = simulated.plan.expect("plan");
        rig.fake.log.calls.borrow_mut().clear();
        msag_delete_reads(&mut rig, &live, false);
        transport_locked(
            &mut rig,
            &live,
            lock_reply("h21", false, corrnr),
            Some(open_request(TR, "D", "user")),
            vec![Ok(Response::empty(204))],
        );
        local_back(&mut rig, Ok(Response::text(404, "")), false, None);
        rig.adt_replies(recording_steps(
            e070_rows(&[(TR, "")]),
            e071_rows(&[("R3TR", "MSAG", "ZMSG")]),
        ));
        let report = msag_delete_execute(&mut rig, "ZMSG", tr, &plan);
        assert_eq!(
            report.results[0].status,
            DeleteStatus::Deleted,
            "{}",
            report.outcome.stdout
        );
        assert_eq!(report.outcome.exit, 0);
        let calls = logged(&rig);
        let body = |call: &Request| String::from_utf8_lossy(&call.body).into_owned();
        let delete_at = find_call(&calls, |c| c.method == "DELETE");
        let e070 = find_call(&calls, |c| {
            body(c).contains(&format!("FROM E070 WHERE TRKORR IN ( '{TR}' )"))
        });
        assert!(e070 < delete_at);
        assert!(
            calls[delete_at].uri.contains(&format!("&corrNr={TR}")),
            "{}",
            calls[delete_at].uri
        );
        let back = delete_at + find_call(&calls[delete_at..], |c| c.method == "GET");
        let e071 = find_call(&calls, |c| body(c).contains("FROM E071"));
        assert!(back < e071, "{back} {e071}");
    }
}

#[test]
fn msag_delete_execute_refuses_a_transportable_delete_without_a_usable_request() {
    let live = delete_class_reply("ZPKG", "DEVUSER", "EN", &msg("001", "First"));
    let other = "DEVK900002";
    let cases: Vec<(Option<&str>, Reply, Option<Reply>, &str)> = vec![
        (
            None,
            lock_reply("h23", false, ""),
            None,
            "the object is not local but the lock returned no transport request; pass --tr <request> to add the object to a modifiable request of yours",
        ),
        (
            Some(other),
            lock_reply("h24", false, TR),
            None,
            "--tr DEVK900002 does not match the transport request DEVK900001 of the lock",
        ),
        (
            None,
            lock_reply("h25", false, TR),
            Some(open_request(TR, "R", "user")),
            "request DEVK900001 is not modifiable (TRSTATUS=R)",
        ),
    ];
    for (tr, lock, request, reason) in cases {
        let mut rig = make_rig("{}");
        msag_delete_reads(&mut rig, &live, true);
        let simulated = msag_delete_simulate(&mut rig, "ZMSG", tr);
        assert_eq!(simulated.results[0].status, DeleteStatus::SimulatedOk);
        let plan = simulated.plan.expect("plan");
        rig.fake.log.calls.borrow_mut().clear();
        msag_delete_reads(&mut rig, &live, false);
        transport_locked(&mut rig, &live, lock, request, vec![ok("")]);
        let report = msag_delete_execute(&mut rig, "ZMSG", tr, &plan);
        msag_delete_rejected(&report, reason);
        let calls = logged(&rig);
        assert!(
            has(&calls, "_action=UNLOCK") && calls.iter().all(|c| c.method != "DELETE"),
            "{reason}"
        );
    }
}

#[test]
fn msag_delete_execute_deletes_a_class_sap_reports_local_without_a_request() {
    let live = delete_class_reply("ZPKG", "DEVUSER", "EN", &msg("001", "First"));
    let mut rig = make_rig("{}");
    msag_delete_reads(&mut rig, &live, true);
    let simulated = msag_delete_simulate(&mut rig, "ZMSG", None);
    assert_eq!(simulated.results[0].status, DeleteStatus::SimulatedOk);
    let plan = simulated.plan.expect("plan");
    rig.fake.log.calls.borrow_mut().clear();
    msag_delete_reads(&mut rig, &live, false);
    transport_locked(
        &mut rig,
        &live,
        lock_reply("h26", true, ""),
        None,
        vec![Ok(Response::empty(204))],
    );
    local_back(&mut rig, Ok(Response::text(404, "")), false, None);
    let report = msag_delete_execute(&mut rig, "ZMSG", None, &plan);
    assert_eq!(
        report.results[0].status,
        DeleteStatus::Deleted,
        "{}",
        report.outcome.stdout
    );
    assert_eq!(report.outcome.exit, 0);
    let out = &report.outcome.stdout;
    assert!(
        out.contains("W: SAP reports the object as local; no transport request records the delete"),
        "{out}"
    );
    let calls = logged(&rig);
    let delete = &calls[find_call(&calls, |c| c.method == "DELETE")];
    assert_eq!(delete.uri, "/sap/bc/adt/messageclass/zmsg?lockHandle=h26");
    assert!(
        calls
            .iter()
            .all(|call| !String::from_utf8_lossy(&call.body).contains("FROM E071"))
    );
}

#[test]
fn msag_delete_execute_reports_partial_when_the_request_does_not_record_the_delete() {
    let live = |name: &str| {
        delete_class_reply("ZPKG", "DEVUSER", "EN", &msg("001", "First")).replace("ZMSG", name)
    };
    let mut rig = make_rig("{}");
    msag_delete_reads(&mut rig, &live("ZMSA"), true);
    msag_delete_reads(&mut rig, &live("ZMSB"), true);
    let simulated = msag_delete_simulate_on(&mut rig, None, &["ZMSA", "ZMSB"], None);
    assert_eq!(simulated.results.len(), 2);
    assert!(
        simulated
            .results
            .iter()
            .all(|r| r.status == DeleteStatus::SimulatedOk)
    );
    let plan = simulated.plan.expect("plan");
    rig.fake.log.calls.borrow_mut().clear();
    msag_delete_reads(&mut rig, &live("ZMSA"), false);
    transport_locked(
        &mut rig,
        &live("ZMSA"),
        lock_reply("h27", false, TR),
        Some(open_request(TR, "D", "user")),
        vec![Ok(Response::empty(204))],
    );
    local_back(&mut rig, Ok(Response::text(404, "")), false, None);
    rig.adt_replies(recording_steps(e070_rows(&[(TR, "")]), e071_rows(&[])));
    let report = msag_delete_execute_on(&mut rig, None, &["ZMSA", "ZMSB"], None, &plan);
    assert_eq!(report.results[0].status, DeleteStatus::Partial);
    assert_eq!(report.results[1].status, DeleteStatus::Skipped);
    assert_eq!(report.outcome.exit, 1);
    let reason = report.results[0].reason.as_deref().unwrap_or_default();
    assert!(
        reason.starts_with("not recorded in the request"),
        "{reason}"
    );
    assert!(!report.outcome.stdout.contains("status unknown"));
}

#[test]
fn msag_delete_execute_accepts_limu_mess_for_every_message() {
    let live = delete_class_reply(
        "ZPKG",
        "DEVUSER",
        "EN",
        &[msg("001", "First"), msg("002", "Second")].join(""),
    );
    let cases: Vec<(Reply, DeleteStatus, Option<String>)> = vec![
        (
            e071_rows(&[("LIMU", "MESS", "ZMSG001"), ("LIMU", "MESS", "ZMSG 002")]),
            DeleteStatus::Deleted,
            None,
        ),
        (
            e071_rows(&[("LIMU", "MESS", "ZMSG001")]),
            DeleteStatus::Partial,
            Some(format!(
                "not recorded in the request {TR} (neither R3TR MSAG ZMSG nor LIMU MESS for 002); check the request before releasing it"
            )),
        ),
    ];
    for (e071, status, reason) in cases {
        let mut rig = make_rig("{}");
        msag_delete_reads(&mut rig, &live, true);
        let simulated = msag_delete_simulate(&mut rig, "ZMSG", None);
        assert_eq!(simulated.results[0].status, DeleteStatus::SimulatedOk);
        let plan = simulated.plan.expect("plan");
        rig.fake.log.calls.borrow_mut().clear();
        msag_delete_reads(&mut rig, &live, false);
        transport_locked(
            &mut rig,
            &live,
            lock_reply("k71", false, TR),
            Some(open_request(TR, "D", "user")),
            vec![Ok(Response::empty(204))],
        );
        local_back(&mut rig, Ok(Response::text(404, "")), false, None);
        rig.adt_replies(recording_steps(e070_rows(&[(TR, "")]), e071));
        let report = msag_delete_execute(&mut rig, "ZMSG", None, &plan);
        assert_eq!(report.results[0].status, status);
        if status == DeleteStatus::Deleted {
            assert_eq!(report.outcome.exit, 0);
            assert!(
                report.outcome.stdout.contains("DELETED"),
                "{}",
                report.outcome.stdout
            );
        } else {
            assert_eq!(report.outcome.exit, 1);
            assert_eq!(report.results[0].reason, reason);
            let reason = report.results[0].reason.as_deref().unwrap_or_default();
            assert!(!reason.contains("PARTIAL: "), "{reason}");
        }
    }
}

#[test]
fn msag_delete_execute_ignores_msad_and_a_bare_class_mess() {
    let live = delete_class_reply("ZPKG", "DEVUSER", "EN", &msg("001", "First"));
    let mut rig = make_rig("{}");
    msag_delete_reads(&mut rig, &live, true);
    let simulated = msag_delete_simulate(&mut rig, "ZMSG", None);
    assert_eq!(simulated.results[0].status, DeleteStatus::SimulatedOk);
    let plan = simulated.plan.expect("plan");
    rig.fake.log.calls.borrow_mut().clear();
    msag_delete_reads(&mut rig, &live, false);
    transport_locked(
        &mut rig,
        &live,
        lock_reply("k73", false, TR),
        Some(open_request(TR, "D", "user")),
        vec![Ok(Response::empty(204))],
    );
    local_back(&mut rig, Ok(Response::text(404, "")), false, None);
    rig.adt_replies(recording_steps(
        e070_rows(&[(TR, "")]),
        e071_rows(&[("LIMU", "MSAD", "ZMSG001"), ("LIMU", "MESS", "ZMSG")]),
    ));
    let report = msag_delete_execute(&mut rig, "ZMSG", None, &plan);
    assert_eq!(report.results[0].status, DeleteStatus::Partial);
    assert_eq!(report.outcome.exit, 1);
    assert_eq!(
        report.results[0].reason.as_deref(),
        Some(
            format!(
                "not recorded in the request {TR} (neither R3TR MSAG ZMSG nor LIMU MESS for 001); check the request before releasing it"
            )
            .as_str()
        )
    );
}

#[test]
fn msag_delete_execute_needs_the_class_entry_for_an_empty_class() {
    let live = delete_class_reply("ZPKG", "DEVUSER", "EN", "");
    let mut rig = make_rig("{}");
    rig.adt(ok(&live));
    rig.adt(ok(&live));
    rig.adt(ok(&live));
    rig.adt_replies(vec![ok(&live), delete_usage_reply()]);
    let simulated = msag_delete_simulate(&mut rig, "ZMSG", None);
    assert_eq!(simulated.results[0].status, DeleteStatus::SimulatedOk);
    let plan = simulated.plan.expect("plan");
    rig.fake.log.calls.borrow_mut().clear();
    rig.adt(ok(&live));
    rig.adt(ok(&live));
    rig.adt(ok(&live));
    rig.adt_replies(vec![
        lock_reply("k74", false, TR),
        ok(&live),
        open_request(TR, "D", "user"),
        Ok(Response::empty(204)),
    ]);
    local_back(&mut rig, Ok(Response::text(404, "")), false, None);
    rig.adt_replies(recording_steps(e070_rows(&[(TR, "")]), e071_rows(&[])));
    let report = msag_delete_execute(&mut rig, "ZMSG", None, &plan);
    assert_eq!(report.results[0].status, DeleteStatus::Partial);
    assert_eq!(report.outcome.exit, 1);
    assert_eq!(
        report.results[0].reason.as_deref(),
        Some(
            format!(
                "not recorded in the request {TR} (no R3TR MSAG ZMSG); check the request before releasing it"
            )
            .as_str()
        )
    );
}

#[test]
fn msag_delete_execute_fails_a_delete_it_cannot_prove() {
    let live = |name: &str| {
        delete_class_reply("ZPKG", "DEVUSER", "EN", &msg("001", "First")).replace("ZMSG", name)
    };
    let mut rig = make_rig("{}");
    msag_delete_reads(&mut rig, &live("ZMSA"), true);
    msag_delete_reads(&mut rig, &live("ZMSB"), true);
    let simulated = msag_delete_simulate_on(&mut rig, None, &["ZMSA", "ZMSB"], None);
    assert_eq!(simulated.results.len(), 2);
    assert!(
        simulated
            .results
            .iter()
            .all(|r| r.status == DeleteStatus::SimulatedOk)
    );
    let plan = simulated.plan.expect("plan");
    rig.fake.log.calls.borrow_mut().clear();
    msag_delete_reads(&mut rig, &live("ZMSA"), false);
    transport_locked(
        &mut rig,
        &live("ZMSA"),
        lock_reply("h28", false, TR),
        Some(open_request(TR, "D", "user")),
        vec![Ok(Response::empty(204))],
    );
    local_back(&mut rig, Ok(Response::text(404, "")), false, None);
    rig.adt_replies(recording_steps(
        e070_rows(&[(TR, "")]),
        Ok(Response::text(500, "<exc/>")),
    ));
    let report = msag_delete_execute_on(&mut rig, None, &["ZMSA", "ZMSB"], None, &plan);
    assert_eq!(report.results[0].status, DeleteStatus::DeletedUnproven);
    assert_eq!(report.results[0].status.token(), "DELETED");
    assert_eq!(report.results[1].status, DeleteStatus::Skipped);
    assert_eq!(report.outcome.exit, 1);
    let out = &report.outcome.stdout;
    assert_eq!(out.matches("W: request").count(), 1, "{out}");
}

#[test]
fn msag_delete_execute_cancelled_under_the_lock_sends_no_delete() {
    let live = delete_class_reply("$TMP", "DEVUSER", "EN", &msg("001", "First"));
    let tail = vec![ok("")];
    let (report, calls) = local_run(&live, lock_reply("h1", true, ""), tail, vec![], true);
    msag_delete_rejected(&report, "CANCELED: interrupted while the lock was held");
    assert!(has(&calls, "_action=UNLOCK") && calls.iter().all(|c| c.method != "DELETE"));
}

#[test]
fn msag_delete_switches_to_rfc_when_adt_http_keeps_no_session() {
    let adt_live = delete_class_reply("$TMP", "ADTUSER", "EN", &msg("001", "First"));
    let rfc_live = delete_class_reply("$TMP", "RFCUSER", "EN", &msg("001", "First"));
    let mut rig = make_rig("{}");
    rig.adt_replies_stateful(vec![ok(&adt_live)], Some(false));
    let mut master = vec![ok(&rfc_live)];
    master.extend(statement("DOKIL", delete_dokil_rows(&[])));
    rig.rfc_replies(master);
    rig.rfc_replies(vec![ok(&rfc_live), delete_usage_reply()]);

    let report = msag_delete_simulate(&mut rig, "ZMSG", None);
    assert_eq!(
        report.results[0].status,
        DeleteStatus::SimulatedOk,
        "{}",
        report.outcome.stdout
    );
    let simulate_out = &report.outcome.stdout;
    assert!(simulate_out.contains(NOTE_RFC_SWITCH), "{simulate_out}");
    assert!(
        simulate_out.contains("DELETE MSAG ZMSG package $TMP author ADTUSER TR -"),
        "{simulate_out}"
    );
    assert!(!simulate_out.contains("author RFCUSER"), "{simulate_out}");
    assert!(simulate_out.contains("USED-BY PROG ZA"), "{simulate_out}");
    assert_eq!(rig.fake.log.adt.borrow().len(), 1);
    assert_eq!(rig.fake.log.rfc.borrow().len(), 2);
    let plan = report.plan.clone().expect("plan");
    let calls = logged(&rig);
    assert_eq!(calls[0].method, "GET");
    assert_eq!(calls[0].uri, "/sap/bc/adt/messageclass/zmsg");
    let usage = find_call(&calls, |c| c.uri.contains("usageReferences"));
    assert!(usage > 0, "{:?}", calls.len());
    assert!(
        calls
            .iter()
            .any(|c| String::from_utf8_lossy(&c.body).contains("FROM DOKIL"))
    );

    rig.adt_replies_stateful(vec![ok(&adt_live)], Some(false));
    let mut master = vec![ok(&rfc_live)];
    master.extend(statement("DOKIL", delete_dokil_rows(&[])));
    rig.rfc_replies(master);
    let mut locked = vec![lock_reply("h1", true, "")];
    locked.push(ok(&rfc_live));
    locked.extend(statement("DOKIL", delete_dokil_rows(&[])));
    locked.push(Ok(Response::empty(204)));
    rig.rfc_replies(locked);
    rig.rfc_replies(vec![Ok(Response::text(404, ""))]);

    let before = logged(&rig).len();
    let delete = msag_delete_execute(&mut rig, "ZMSG", None, &plan);
    assert_eq!(
        delete.results[0].status,
        DeleteStatus::Deleted,
        "{}",
        delete.outcome.stdout
    );
    assert_eq!(delete.outcome.exit, 0, "{}", delete.outcome.stdout);
    assert!(
        delete.outcome.stdout.contains(NOTE_RFC_SWITCH),
        "{}",
        delete.outcome.stdout
    );
    let calls = logged(&rig);
    let run = &calls[before..];
    assert_eq!(run[0].method, "GET");
    assert_eq!(run[0].uri, "/sap/bc/adt/messageclass/zmsg");
    assert_eq!(rig.fake.log.adt.borrow().len(), 2);
    assert_eq!(rig.fake.log.rfc.borrow().len(), 5);
    let lock = find_call(run, |c| c.uri.contains("_action=LOCK"));
    let delete_at = find_call(run, |c| c.method == "DELETE");
    assert!(lock < delete_at, "{lock} {delete_at}");
    assert!(delete_at < run.len() - 1);
    assert_eq!(run.last().unwrap().method, "GET");
    assert!(
        run.iter()
            .any(|c| String::from_utf8_lossy(&c.body).contains("FROM DOKIL"))
    );

    let mut plain = make_rig("{}");
    msag_delete_reads(&mut plain, &adt_live, true);
    let baseline = msag_delete_simulate(&mut plain, "ZMSG", None);
    assert_eq!(baseline.results[0].status, DeleteStatus::SimulatedOk);
    let baseline_hash = baseline.plan.expect("plan").objects[0].2.clone();
    assert_eq!(plan.objects[0].2, baseline_hash);
}

#[test]
fn msag_delete_execute_checks_the_request_over_rfc_after_the_switch() {
    let live = delete_class_reply("ZPKG", "DEVUSER", "EN", &msg("001", "First"));
    let mut rig = make_rig("{}");
    rig.adt_replies_stateful(vec![ok(&live)], Some(false));
    let mut master = vec![ok(&live)];
    master.extend(statement("DOKIL", delete_dokil_rows(&[])));
    rig.rfc_replies(master);
    rig.rfc_replies(vec![ok(&live), delete_usage_reply()]);
    let simulated = msag_delete_simulate(&mut rig, "ZMSG", None);
    assert_eq!(
        simulated.results[0].status,
        DeleteStatus::SimulatedOk,
        "{}",
        simulated.outcome.stdout
    );
    let plan = simulated.plan.expect("plan");
    let calls = logged(&rig);
    assert_eq!(calls[0].method, "GET");
    assert_eq!(calls[0].uri, "/sap/bc/adt/messageclass/zmsg");
    assert_eq!(rig.fake.log.adt.borrow().len(), 1);
    assert_eq!(rig.fake.log.rfc.borrow().len(), 2);

    rig.adt_replies_stateful(vec![ok(&live)], Some(false));
    let mut master = vec![ok(&live)];
    master.extend(statement("DOKIL", delete_dokil_rows(&[])));
    rig.rfc_replies(master);
    let mut locked = vec![lock_reply("h41", false, TR)];
    locked.push(ok(&live));
    locked.extend(statement("DOKIL", delete_dokil_rows(&[])));
    locked.push(open_request(TR, "D", "user"));
    locked.push(Ok(Response::empty(204)));
    rig.rfc_replies(locked);
    rig.rfc_replies(vec![Ok(Response::text(404, ""))]);
    rig.rfc_replies(recording_steps(
        e070_rows(&[(TR, "")]),
        e071_rows(&[("R3TR", "MSAG", "ZMSG")]),
    ));

    let before = logged(&rig).len();
    let report = msag_delete_execute(&mut rig, "ZMSG", None, &plan);
    assert_eq!(
        report.results[0].status,
        DeleteStatus::Deleted,
        "{}",
        report.outcome.stdout
    );
    assert_eq!(report.outcome.exit, 0, "{}", report.outcome.stdout);
    let calls = logged(&rig);
    let run = &calls[before..];
    assert_eq!(run[0].method, "GET");
    assert_eq!(run[0].uri, "/sap/bc/adt/messageclass/zmsg");
    assert_eq!(rig.fake.log.adt.borrow().len(), 2);
    assert_eq!(rig.fake.log.rfc.borrow().len(), 6);
    let body = |call: &Request| String::from_utf8_lossy(&call.body).into_owned();
    let delete_at = find_call(run, |c| c.method == "DELETE");
    let e070 = find_call(run, |c| body(c).contains("FROM E070 WHERE TRKORR"));
    let e071 = find_call(run, |c| body(c).contains("FROM E071"));
    assert!(e070 > 0 && e070 < delete_at, "{e070} {delete_at}");
    assert!(e071 > delete_at, "{delete_at} {e071}");
}

#[test]
fn msag_delete_refuses_a_stateless_session_it_cannot_leave() {
    let live = delete_class_reply("$TMP", "ADTUSER", "EN", &msg("001", "First"));
    for (with_rfc, backend, note, reason) in [
        (
            true,
            Some(BackendKind::AdtHttp),
            NOTE_DELETE_NEEDS_RFC,
            DELETE_NEEDS_RFC,
        ),
        (false, None, NOTE_DELETE_NO_RFC, DELETE_NEEDS_NO_RFC),
    ] {
        let mut rig = make_rig_rfc("{}", with_rfc);
        stateless_adt_reads(&mut rig, &live, true);
        let report = msag_delete_simulate_on(&mut rig, backend, &["ZMSG"], None);
        assert_eq!(
            report.results[0].status,
            DeleteStatus::SimulatedOk,
            "{}",
            report.outcome.stdout
        );
        assert!(
            report.outcome.stdout.contains(note),
            "{}",
            report.outcome.stdout
        );
        no_lock_or_delete(&rig);
        assert!(rig.fake.log.rfc.borrow().is_empty());
        let plan = report.plan.clone().expect("plan");

        stateless_adt_reads(&mut rig, &live, false);
        rig.fake.log.calls.borrow_mut().clear();
        let delete = msag_delete_execute_on(&mut rig, backend, &["ZMSG"], None, &plan);
        msag_delete_rejected(&delete, reason);
        assert!(
            delete.outcome.stdout.contains(note),
            "{}",
            delete.outcome.stdout
        );
        no_lock_or_delete(&rig);
        assert!(rig.fake.log.rfc.borrow().is_empty());
    }

    let mut rig = make_rig("{}");
    rig.adt_replies_stateful(vec![ok(&live)], Some(false));
    rig.fake
        .rfc
        .push_back(Err(TransportError::PreSendConnectivity(
            "no rfc route".into(),
        )));
    let report = msag_delete_simulate(&mut rig, "ZMSG", None);
    msag_delete_rejected(&report, "pre-send connectivity failure: no rfc route");
    let out = &report.outcome.stdout;
    assert!(out.contains(NOTE_RFC_SWITCH), "{out}");
    assert!(!out.contains("SIMULATED_OK"), "{out}");
    assert_eq!(rig.fake.log.adt.borrow().len(), 1);
    assert_eq!(rig.fake.log.calls.borrow().len(), 1);
    no_lock_or_delete(&rig);
}

#[test]
fn msag_delete_simulate_is_allowed_on_a_write_off_connection() {
    let live = delete_class_reply("$TMP", "DEVUSER", "EN", &msg("001", "First"));
    let policies = r#"{"mcp_write":"token","write":"off"}"#;

    let mut rig = make_rig(policies);
    msag_delete_reads(&mut rig, &live, true);
    let plan = rig.dir.path().join("plan.json");
    let plan_arg = plan.to_str().unwrap();
    let simulate = rig.cli(&[
        "delete",
        "MSAG:zmsg",
        "--simulate",
        "--plan",
        plan_arg,
        "--conn",
        "DEV_100",
    ]);
    assert_eq!(simulate.code, 0, "{}", simulate.stderr);
    assert!(
        simulate.stdout.contains("SIMULATED_OK"),
        "{}",
        simulate.stdout
    );
    no_lock_or_delete(&rig);

    let mut rig = make_rig(policies);
    msag_delete_reads(&mut rig, &live, true);
    let result = rig.write(
        "abap_delete_simulate",
        json!({"conn": "DEV_100", "objects": ["MSAG:zmsg"]}),
    );
    assert!(!result.is_error, "{}", result.text);
    assert_eq!(result.structured["objects"][0]["status"], "SIMULATED_OK");
    assert!(result.text.contains("SIMULATED_OK"), "{}", result.text);
    no_lock_or_delete(&rig);
}

#[test]
fn msag_delete_cli_simulates_then_deletes_a_local_class() {
    let live = delete_class_reply("$TMP", "DEVUSER", "EN", &msg("001", "First"));
    let mut rig = make_rig("{}");
    let plan = rig.dir.path().join("plan.json");
    let plan_arg = plan.to_str().unwrap();
    msag_delete_reads(&mut rig, &live, true);
    let simulate = rig.cli(&[
        "delete",
        "MSAG:zmsg",
        "--simulate",
        "--plan",
        plan_arg,
        "--conn",
        "DEV_100",
    ]);
    assert_eq!(simulate.code, 0, "{}", simulate.stderr);
    assert!(
        simulate.stdout.contains("SIMULATED_OK"),
        "{}",
        simulate.stdout
    );
    let guards = "guards active: Z/Y scope, another object's documentation is never removed, \
                   plan hash compared again under the lock";
    assert!(simulate.stdout.contains(guards), "{}", simulate.stdout);
    assert!(
        simulate.stdout.contains(
            "guards not applied on the ADT route: system change option, client CCNOCLIIND, \
             SE06/software component, server-side self-guard"
        ),
        "{}",
        simulate.stdout
    );
    assert!(
        !simulate.stdout.contains("lock request agreement"),
        "{}",
        simulate.stdout
    );
    assert!(plan.exists());

    rig.fake.log.calls.borrow_mut().clear();
    msag_delete_reads(&mut rig, &live, false);
    let mut locked = vec![lock_reply("h1", true, "")];
    locked.push(ok(&live));
    locked.extend(statement("DOKIL", delete_dokil_rows(&[])));
    locked.push(Ok(Response::empty(204)));
    rig.adt_replies(locked);
    rig.adt(Ok(Response::text(404, "")));
    let delete = rig.cli(&[
        "delete",
        "MSAG:zmsg",
        "--plan",
        plan_arg,
        "--conn",
        "DEV_100",
    ]);
    assert_eq!(delete.code, 0, "{}", delete.stderr);
    assert!(
        delete.stdout.contains("DELETE: DELETED"),
        "{}",
        delete.stdout
    );
    assert!(delete.stdout.contains("SUMMARY: 1 OK"), "{}", delete.stdout);
    assert!(
        logged(&rig).iter().any(|call| call.method == "DELETE"),
        "{:?}",
        logged(&rig)
    );
}

#[test]
fn msag_delete_cli_stops_a_mixed_batch_before_any_connection() {
    let mut rig = make_rig("{}");
    let plan = rig.dir.path().join("plan.json");
    let plan_arg = plan.to_str().unwrap();
    let exit = rig.cli(&[
        "delete",
        "MSAG:zmsg",
        "CLAS:zcl_test",
        "PROG:zprog",
        "--simulate",
        "--plan",
        plan_arg,
        "--conn",
        "DEV_100",
    ]);
    assert_eq!(exit.code, 2, "{exit:?}");
    assert_eq!(
        exit.stderr,
        "STOP: a delete batch with MSAG holds MSAG rows only; delete CLAS:ZCL_TEST \
         PROG:ZPROG with a second delete command"
    );
    assert!(rig.none_opened());
    assert!(!plan.exists());

    let missing = rig.dir.path().join("missing.json");
    let missing_arg = missing.to_str().unwrap();
    let exit = rig.cli(&[
        "delete",
        "MSAG:zmsg",
        "TR:DEVK900001",
        "--plan",
        missing_arg,
        "--conn",
        "DEV_100",
    ]);
    assert_eq!(exit.code, 2, "{exit:?}");
    assert_eq!(
        exit.stderr,
        "STOP: a delete batch with MSAG holds MSAG rows only; delete TR:DEVK900001 with a \
         second delete command"
    );
    assert!(rig.none_opened());

    let mut rig = make_rig("{}");
    rig.adt(Ok(Response::text(404, "<exc:exception/>")));
    rig.adt(Ok(Response::text(404, "<exc:exception/>")));
    let plan = rig.dir.path().join("plan.json");
    let plan_arg = plan.to_str().unwrap();
    let exit = rig.cli(&[
        "delete",
        "MSAG:ZMISS1",
        "MSAG:ZMISS2",
        "--simulate",
        "--plan",
        plan_arg,
        "--conn",
        "DEV_100",
    ]);
    assert_eq!(exit.code, 1, "{}", exit.stderr);
    assert_eq!(
        exit.stdout.matches("DELETE_SIM: NOT_FOUND").count(),
        2,
        "{}",
        exit.stdout
    );
    assert_eq!(exit.stderr, "");
}

#[test]
fn msag_delete_cli_holds_a_ctrl_c_until_the_report() {
    let live = delete_class_reply("$TMP", "DEVUSER", "EN", &msg("001", "First"));
    let mut rig = make_rig("{}");
    let plan = rig.dir.path().join("plan.json");
    let plan_arg = plan.to_str().unwrap();
    msag_delete_reads(&mut rig, &live, true);
    let simulate = rig.cli(&[
        "delete",
        "MSAG:zmsg",
        "--simulate",
        "--plan",
        plan_arg,
        "--conn",
        "DEV_100",
    ]);
    assert_eq!(simulate.code, 0, "{}", simulate.stderr);
    rig.fake.log.calls.borrow_mut().clear();

    msag_delete_reads(&mut rig, &live, false);
    rig.adt_replies(vec![]);
    let answer = Rc::new(Cell::new(None::<InterruptAction>));
    let slot = answer.clone();
    let opens = Rc::new(Cell::new(0));
    let count = opens.clone();
    rig.fake.on_open = Some(Box::new(move |cancel: &CancelFlag| {
        count.set(count.get() + 1);
        if count.get() == 1 {
            slot.set(Some(cancel.on_interrupt()));
        }
    }));
    let exit = rig.cli(&[
        "delete",
        "MSAG:zmsg",
        "--plan",
        plan_arg,
        "--conn",
        "DEV_100",
    ]);
    assert_eq!(answer.get(), Some(InterruptAction::Deferred));
    assert_eq!(exit.code, 130, "{exit:?}");
    assert!(exit.stdout.contains("DELETE: REJECTED"), "{}", exit.stdout);
    assert!(
        exit.stdout
            .contains("CANCELED: interrupted before the lock was taken"),
        "{}",
        exit.stdout
    );
    assert!(
        exit.stdout.contains("SUMMARY: 0 OK, 1 FAILED"),
        "{}",
        exit.stdout
    );
    no_lock_or_delete(&rig);
}

/// An MCP client that can answer a form and records what each form said.
struct AnswerForm {
    cancel: CancelFlag,
    answer: String,
    forms: Rc<RefCell<Vec<String>>>,
}

impl AnswerForm {
    fn new(answer: &str, cancel: CancelFlag, forms: Rc<RefCell<Vec<String>>>) -> Self {
        Self {
            cancel,
            answer: answer.to_owned(),
            forms,
        }
    }
}

impl abapreach::mcp::Session for AnswerForm {
    fn can_elicit(&self) -> bool {
        true
    }

    fn cancel(&self) -> CancelFlag {
        self.cancel.clone()
    }

    fn elicit(
        &mut self,
        form: &Form,
        _: Duration,
        _: &mut dyn FnMut(&str, &serde_json::Map<String, Value>) -> ToolResult,
    ) -> Answer {
        self.forms.borrow_mut().push(form.message.clone());
        Answer::Accepted(self.answer.clone())
    }

    fn log(&mut self, _: &str) {}
}

impl Rig {
    /// Simulates and then executes a delete with the same gate, so the token of the simulation
    /// admits the second call.
    fn simulate_then_delete(
        &mut self,
        arguments: Value,
        session: &mut dyn abapreach::mcp::Session,
    ) -> (ToolResult, ToolResult) {
        let mut tools = McpTools::new(
            ReadTools::new(self.config(), self.env.clone(), &mut self.fake),
            TokenGate::new(),
        );
        let first = tools.call("abap_delete_simulate", arguments.as_object().unwrap());
        let token = first.structured["plan_token"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let mut delete = arguments;
        delete["plan_token"] = json!(token);
        let second = tools.call_in("abap_delete", delete.as_object().unwrap(), session);
        (first, second)
    }
}

fn delete_named_class_reply(
    name: &str,
    package: &str,
    author: &str,
    master: &str,
    messages: &str,
) -> String {
    delete_class_reply(package, author, master, messages).replace(
        r#"adtcore:name="ZMSG""#,
        &format!(r#"adtcore:name="{name}""#),
    )
}

#[test]
fn msag_mcp_delete_simulates_then_deletes_a_local_class() {
    let live = delete_class_reply("$TMP", "DEVUSER", "EN", &msg("001", "First"));
    let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
    msag_delete_reads(&mut rig, &live, true);
    msag_delete_reads(&mut rig, &live, false);
    let mut locked = vec![lock_reply("h1", true, "")];
    locked.push(ok(&live));
    locked.extend(statement("DOKIL", delete_dokil_rows(&[])));
    locked.push(Ok(Response::empty(204)));
    rig.adt_replies(locked);
    rig.adt(Ok(Response::text(404, "")));
    let forms = Rc::new(RefCell::new(Vec::new()));
    let mut session = AnswerForm::new("ZMSG", CancelFlag::new(), forms.clone());
    let arguments = json!({"conn": "DEV_100", "objects": ["MSAG:zmsg"]});
    let (simulated, deleted) = rig.simulate_then_delete(arguments, &mut session);
    assert!(!simulated.is_error, "{}", simulated.text);
    assert!(simulated.structured["plan_token"].is_string());
    assert_eq!(simulated.structured["objects"][0]["status"], "SIMULATED_OK");
    assert!(
        simulated.text.contains("SIMULATED_OK"),
        "{}",
        simulated.text
    );
    assert!(
        simulated.text.contains("guards active: Z/Y scope"),
        "{}",
        simulated.text
    );
    assert!(!deleted.is_error, "{}", deleted.text);
    assert_eq!(deleted.structured["objects"][0]["status"], "DELETED");
    assert!(deleted.text.contains("DELETED"), "{}", deleted.text);
    let forms = forms.borrow();
    assert_eq!(forms.len(), 1);
    let form = &forms[0];
    assert!(
        form.contains("MSAG:ZMSG\n  W: translations of every message are deleted with the class"),
        "{form}"
    );
    assert!(form.contains("objects (1):"), "{form}");
    assert!(form.contains("Type ZMSG to confirm."), "{form}");
    assert!(!form.contains("messages "), "{form}");
    let calls = logged(&rig);
    assert_eq!(
        calls.iter().filter(|call| call.method == "DELETE").count(),
        1
    );
}

#[test]
fn msag_mcp_delete_stops_a_mixed_batch_before_any_connection() {
    let cases = [
        (
            "abap_delete_simulate",
            json!(["MSAG:zmsg", "CLAS:zcl_test"]),
            "CLAS:ZCL_TEST",
        ),
        (
            "abap_delete",
            json!(["MSAG:zmsg", "DTEL:zdtel"]),
            "DTEL:ZDTEL",
        ),
    ];
    for (tool, objects, other) in cases {
        let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
        let mut arguments = json!({"conn": "DEV_100", "objects": objects});
        if tool == "abap_delete" {
            arguments["plan_token"] = json!("tok");
        }
        let result = rig.write(tool, arguments);
        assert!(result.is_error, "{tool}: {}", result.text);
        assert_eq!(
            result.text,
            format!(
                "STOP: a delete batch with MSAG holds MSAG rows only; delete {other} with a \
                 second delete command"
            ),
            "{tool}"
        );
        assert!(rig.none_opened(), "{tool}");
        assert!(logged(&rig).is_empty(), "{tool}");
    }
}

#[test]
fn msag_mcp_delete_token_pins_the_rfc_backend_after_the_switch() {
    let author = "DEVUSER";
    let live_one = delete_named_class_reply("ZMSG", "$TMP", author, "EN", &msg("001", "First"));
    let live_two = delete_named_class_reply("ZLOG", "$TMP", author, "EN", &msg("001", "First"));
    let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
    rig.adt_replies_stateful(vec![ok(&live_one)], Some(false));
    let mut master = vec![ok(&live_one)];
    master.extend(statement("DOKIL", delete_dokil_rows(&[])));
    rig.rfc_replies(master);
    rig.rfc_replies(vec![ok(&live_one), delete_usage_reply()]);
    msag_delete_reads(&mut rig, &live_two, true);
    for live in [&live_one, &live_two] {
        rig.rfc(ok(live));
        let mut master = vec![ok(live)];
        master.extend(statement("DOKIL", delete_dokil_rows(&[])));
        rig.rfc_replies(master);
        let mut locked = vec![lock_reply("h1", true, "")];
        locked.push(ok(live));
        locked.extend(statement("DOKIL", delete_dokil_rows(&[])));
        locked.push(Ok(Response::empty(204)));
        rig.rfc_replies(locked);
        rig.rfc(Ok(Response::text(404, "")));
    }
    let forms = Rc::new(RefCell::new(Vec::new()));
    let mut session = AnswerForm::new("DELETE 2", CancelFlag::new(), forms.clone());
    let arguments = json!({"conn": "DEV_100", "objects": ["MSAG:zmsg", "MSAG:zlog"]});
    let (simulated, deleted) = rig.simulate_then_delete(arguments, &mut session);
    assert!(!simulated.is_error, "{}", simulated.text);
    assert!(simulated.structured["plan_token"].is_string());
    assert_eq!(simulated.structured["objects"][0]["status"], "SIMULATED_OK");
    assert_eq!(simulated.structured["objects"][1]["status"], "SIMULATED_OK");
    assert!(
        simulated.text.contains(NOTE_RFC_SWITCH),
        "{}",
        simulated.text
    );
    assert!(!deleted.is_error, "{}", deleted.text);
    assert_eq!(deleted.structured["objects"][0]["status"], "DELETED");
    assert_eq!(deleted.structured["objects"][1]["status"], "DELETED");
    let forms = forms.borrow();
    assert_eq!(forms.len(), 1);
    assert!(forms[0].contains(", backend rfc"), "{}", forms[0]);
    assert!(forms[0].contains("MSAG:ZLOG"), "{}", forms[0]);
    let adt = rig.fake.log.adt.borrow();
    assert_eq!(adt.len(), 5);
    assert_eq!(
        adt.iter().filter(|language| language.is_none()).count(),
        3,
        "{adt:?}"
    );
    assert_eq!(
        adt.iter()
            .filter(|language| language.as_deref() == Some("EN"))
            .count(),
        2,
        "{adt:?}"
    );
    let calls = logged(&rig);
    assert_eq!(
        calls.iter().filter(|call| call.method == "DELETE").count(),
        2
    );
    assert_eq!(rig.fake.log.rfc.borrow().len(), 10);
}

#[test]
fn msag_mcp_delete_gives_no_token_when_no_backend_can_delete() {
    let author = "DEVUSER";
    let live_one = delete_named_class_reply("ZMSG", "$TMP", author, "EN", &msg("001", "First"));
    let live_two = delete_named_class_reply("ZLOG", "$TMP", author, "EN", &msg("001", "First"));
    let mut rig = make_rig_rfc(r#"{"mcp_write":"token"}"#, false);
    stateless_adt_reads(&mut rig, &live_one, true);
    msag_delete_reads(&mut rig, &live_two, true);
    let result = rig.write(
        "abap_delete_simulate",
        json!({"conn": "DEV_100", "objects": ["MSAG:zmsg", "MSAG:zlog"]}),
    );
    assert!(!result.is_error, "{}", result.text);
    assert_eq!(result.structured["objects"][0]["status"], "SIMULATED_OK");
    assert_eq!(result.structured["objects"][1]["status"], "SIMULATED_OK");
    assert!(result.text.contains(NOTE_DELETE_NO_RFC), "{}", result.text);
    assert!(
        result.structured.get("plan_token").is_none(),
        "{:?}",
        result.structured
    );
    no_lock_or_delete(&rig);
}

#[test]
fn msag_mcp_delete_cancelled_before_the_lock_sends_no_delete() {
    let live = delete_class_reply("$TMP", "DEVUSER", "EN", &msg("001", "First"));
    let mut rig = make_rig(r#"{"mcp_write":"token"}"#);
    msag_delete_reads(&mut rig, &live, true);
    msag_delete_reads(&mut rig, &live, false);
    rig.adt_replies(vec![]);
    rig.cancel_on_open(8);
    let forms = Rc::new(RefCell::new(Vec::new()));
    let mut session = AnswerForm::new("ZMSG", rig.fake.cancel.clone(), forms.clone());
    let arguments = json!({"conn": "DEV_100", "objects": ["MSAG:zmsg"]});
    let (simulated, deleted) = rig.simulate_then_delete(arguments, &mut session);
    assert!(!simulated.is_error, "{}", simulated.text);
    assert!(simulated.structured["plan_token"].is_string());
    assert!(deleted.is_error, "{}", deleted.text);
    assert!(
        deleted
            .text
            .contains("CANCELED: interrupted before the lock was taken"),
        "{}",
        deleted.text
    );
    no_lock_or_delete(&rig);
}
