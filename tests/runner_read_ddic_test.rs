//! `read` of `DTEL`, `DOMA`, `TABL`, and `TTYP`, over the RFC reader where the command uses it
//! and otherwise over the temporary runner class (M6 Task 18), driven through the command line
//! against a fake SAP. The fake keeps the runner class state,
//! answers the data previews, and answers the classrun POST with a run bound to the nonce that the
//! generated payload carries, so the product code sees exactly what a real run would send. No SAP.
//!
//! The XML fixtures under `tests/fixtures/m6/` are in the layout that `rfc-deploy read` writes
//! (the envelope of the reference tool's serialize: XML header, `abapGit` root, the asXML
//! document indented by one blank per level). They are written to that layout, not recorded from
//! a system; the live byte comparison against the Python tool is Task 30.
//!
//! Ports of the Python `read` cases (`tools/test_rfc_deploy.py`, `rfc_deploy.read_live`) and their
//! intentional differences:
//! - `test_read_subcommand_writes_file`: ported (`the_xml_is_written_...`), the output adds the
//!   `RUNNER:` lines.
//! - `test_read_refuses_overwrite_unless_force`: ported (`an_existing_file_...`).
//! - `read_live` status not ACTIVE is a `Stop` (exit 2): here `NOT_FOUND` and `REJECTED` are exit 1
//!   like every other status of an operation that reached SAP.
//! - `read_live` hash mismatch is a `Stop` (exit 2): here exit 1 and no file, because the client is
//!   not at fault.
//! - The Python tool opens one RFC call and has no `--lines`; here `--lines` is a `STOP`, a
//!   temporary class is created and removed, and the repository preflight runs first.

mod common;

use abapreach::backend::{BackendKind, Failure};
use abapreach::cli::Owner;
use abapreach::config::{Config, ConfigPaths, Connection};
use abapreach::hash::source_hash;
use abapreach::mcp::{ToolHandler, ToolResult};
use abapreach::mcp_read::ReadTools;
use abapreach::mcp_write::{McpTools, TokenGate};
use abapreach::operation::ddic_reader::{read_doma, read_dtel, read_tabl, read_text, read_ttyp};
use abapreach::operation::deploy::CancelFlag;
use abapreach::operation::payload::Kind;
use abapreach::operation::read_ddic::{RunnerRead, RunnerReader};
use abapreach::operation::runner::STATELESS;
use abapreach::transport::rfc::{
    AbapType, Direction, FieldType, FunctionApi, FunctionCall, FunctionInfo, FunctionResult,
    TypedCall, TypedFunction, TypedParameter, TypedResult, TypedValue,
};
use abapreach::transport::{Request, Response, SadtTransport, TransportError};
use abapreach::{Exit, Factories, RfcLibraryInfo, run};
use common::preview;
use common::runner_fake::{PostReply, Shared, World, http_session, new_sap, rfc_session};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

type Opened = Result<Box<dyn SadtTransport>, TransportError>;

const CLASSRUN: &str = "/sap/bc/adt/oo/classrun/";
const PAYLOAD_PREFIX: &str = "    lv_b64 = lv_b64 && '";
const RUNNER_DONE: &str = "(temporary, $TMP, post via";
const WRONG_HASH: &str = "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff";
const PREFLIGHT: &str =
    "RUNNER: preflight T000 CCCATEGORY=C CCCORACTIV=1 CCNOCLIIND=- TRNSPACE /0CUST/ EDITFLAG=X";
const DOMA_FUNCTION: &str = "DD_DOMA_GET";
const TABL_FUNCTION: &str = "RS_ABAP_GET_DDIF_TABL_E";
const DTEL_FUNCTION: &str = "SRTT_GET_REMOTE_DTEL_DEF";
const TTYP_FUNCTION: &str = "SCI_GET_TTYP";
const TEXT_FUNCTION: &str = "RPY_PROGRAM_READ";
const SYSTEM_INFO_FUNCTION: &str = "RFC_SYSTEM_INFO";
const SYSTEM_INFO_STRUCTURE: &str = "RFCSI_EXPORT";
/// The text pool fixture of a program, its literal hash and the row debris the client rule cuts.
const TEXT_XML: &str = include_str!("fixtures/m6/text_pool.xml");
const TEXT_HASH: &str = "b9b0c87dc25bbeb1a333ef02b8a96808814cad07f361f214300b2a4a5278d9c8";

/// `(token, fixture, name in the fixture, hash of the normalized rows)`; the hash is the SHA-256
/// of the rows joined by line feeds, computed outside the product.
const FIXTURES: [(&str, &str, &str, &str); 4] = [
    (
        "DTEL",
        include_str!("fixtures/m6/read_dtel.xml"),
        "ZDTEL",
        "20039b6579a46ebe9fa56621124d686a39cc568aa00aa1545705cfb6faa2c9b3",
    ),
    (
        "DOMA",
        include_str!("fixtures/m6/read_doma.xml"),
        "ZDOMA",
        "7b09e24bb6adfd98d4edf3bf86de307756b0ac06dfc816c260ae9e9c66f2d259",
    ),
    (
        "TABL",
        include_str!("fixtures/m6/read_tabl.xml"),
        "ZTABL",
        "435a3bfe483aaf819b820f9936d105cd48176f40020ed12222c2fcedd517e5e5",
    ),
    (
        "TTYP",
        include_str!("fixtures/m6/read_ttyp.xml"),
        "ZTTYP",
        "e300360da6106e4e729430f9c6291c52187bf06acaf1c43880986345b6207e3d",
    ),
];

// ---- the runner output ------------------------------------------------------------------------

fn hex(text: &str) -> String {
    text.bytes().map(|byte| format!("{byte:02X}")).collect()
}

/// A whole run: BEGIN, the body, the status, and the closing count, as the classrun frames it.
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

fn data(text: &str) -> String {
    format!("LINE:{}", hex(text))
}

fn fact(key: &str, text: &str) -> String {
    format!("FACT:{key}:{}", hex(text))
}

fn message(level: &str, text: &str) -> String {
    format!("MSG:{level}:{}", hex(text))
}

/// The rows the runner sends for a fixture: the normalized rows plus the debris that the client
/// rule removes (a trailing blank on a row, empty rows at the end).
fn rows_of(xml: &str) -> Vec<String> {
    xml.trim_end_matches('\n')
        .split('\n')
        .map(str::to_owned)
        .collect()
}

fn ok_run(nonce: &str, rows: &[String], hash: &str) -> String {
    let mut body: Vec<String> = rows.iter().map(|row| data(row)).collect();

    body.push(fact("HASH", hash));

    run_output(nonce, &body, "OK")
}

fn dirty(rows: &[String]) -> Vec<String> {
    let mut sent = rows.to_vec();

    sent[2].push_str("  ");
    sent.push(String::new());
    sent.push(String::new());

    sent
}

// ---- the payload the class carries --------------------------------------------------------------

fn base64_value(byte: u8) -> u32 {
    match byte {
        b'A'..=b'Z' => u32::from(byte - b'A'),
        b'a'..=b'z' => u32::from(byte - b'a') + 26,
        b'0'..=b'9' => u32::from(byte - b'0') + 52,
        b'+' => 62,
        b'/' => 63,
        _ => panic!("not base64: {byte}"),
    }
}

fn base64_decode(text: &str) -> String {
    let bytes = text.trim_end_matches('=').as_bytes();
    let mut out = Vec::new();

    for chunk in bytes.chunks(4) {
        let mut bits = 0u32;

        for (index, byte) in chunk.iter().enumerate() {
            bits |= base64_value(*byte) << (18 - 6 * index);
        }

        for index in 0..chunk.len() - 1 {
            out.push((bits >> (16 - 8 * index)) as u8);
        }
    }

    String::from_utf8(out).unwrap()
}

/// The decoded payload document of a generated class source, as `KEY` to `VALUE` (the XML rows
/// are not part of a `READ`).
fn payload_of(source: &str) -> BTreeMap<String, String> {
    let encoded: String = source
        .lines()
        .filter_map(|line| line.strip_prefix(PAYLOAD_PREFIX)?.strip_suffix("'."))
        .collect();

    base64_decode(&encoded)
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect()
}

// ---- the fake system ----------------------------------------------------------------------------

type Script = Rc<dyn Fn(&str) -> PostReply>;

fn no_class() -> Script {
    Rc::new(|_| panic!("this read expects no class"))
}

#[derive(Default)]
struct Trace {
    asked: RefCell<Vec<String>>,
    events: RefCell<Vec<&'static str>>,
}

/// A small typed RFC stub: it answers release `758` (or the scripted release), the active state
/// and minimal parts, and records the object name it was asked for and its drop.
struct Stub {
    release: String,
    masterlang: String,
    trace: Rc<Trace>,
}

impl Stub {
    fn description(&self, function: &str) -> Option<TypedFunction> {
        use AbapType::{Char, Structure, Table};
        use Direction::{Export, Import, Tables};
        let rows: &[(&str, Direction, AbapType, &[&str])] = match function {
            DOMA_FUNCTION => &[
                ("DOMAIN_NAME", Import, Char, &[]),
                ("GET_STATE", Import, Structure, &["DOMA"]),
                ("LANGU", Import, Char, &[]),
                ("WITHTEXT", Import, Char, &[]),
                ("DD07V_TAB_A", Tables, Table, &[]),
                ("DD07V_TAB_N", Tables, Table, &[]),
                ("DD01V_WA_A", Export, Structure, &["VALEXI"]),
                ("GOT_STATE", Export, Structure, &["DOMA"]),
            ],
            TABL_FUNCTION => &[
                ("P_NAME", Import, Char, &[]),
                ("P_STATE", Import, Char, &[]),
                ("P_LANGU", Import, Char, &[]),
                ("P_GOTSTATE", Export, Char, &[]),
                ("P_DD02V_WA", Export, Structure, &[]),
                ("P_DD09L_WA", Export, Structure, &[]),
                (
                    "P_DD03P_TAB",
                    Tables,
                    Table,
                    &["ADMINFIELD", "ROLLNAME", "COMPTYPE"],
                ),
                ("P_DD05M_TAB", Tables, Table, &[]),
                ("P_DD08V_TAB", Tables, Table, &[]),
                ("P_DD35V_TAB", Tables, Table, &[]),
                ("P_DD36M_TAB", Tables, Table, &[]),
            ],
            DTEL_FUNCTION => &[
                ("IV_DTEL_NAME", Import, Char, &[]),
                ("ET_TADIR", Export, Structure, &["MASTERLANG"]),
                (
                    "EV_DD04V",
                    Export,
                    Structure,
                    &[
                        "ROLLNAME",
                        "DDLANGUAGE",
                        "DOMNAME",
                        "DDTEXT",
                        "DTELMASTER",
                        "DATATYPE",
                    ],
                ),
                ("EV_GOTSTATE", Export, Char, &[]),
            ],
            TTYP_FUNCTION => &[
                ("NAME", Import, Char, &[]),
                ("STATE", Import, Char, &[]),
                ("LANGU", Import, Char, &[]),
                ("DD42V_TAB", Tables, Table, &[]),
                ("DD43V_TAB", Tables, Table, &[]),
                (
                    "DD40V_WA",
                    Export,
                    Structure,
                    &[
                        "TYPENAME",
                        "DDLANGUAGE",
                        "DATATYPE",
                        "ROWTYPE",
                        "ROWKIND",
                        "ACCESSMODE",
                        "KEYDEF",
                        "KEYKIND",
                        "DDTEXT",
                    ],
                ),
                ("GOTSTATE", Export, Char, &[]),
            ],
            TEXT_FUNCTION => &[
                ("PROGRAM_NAME", Import, Char, &[]),
                ("LANGUAGE", Import, Char, &[]),
                ("ONLY_TEXTS", Import, Char, &[]),
                (
                    "TEXTELEMENTS",
                    Tables,
                    Table,
                    &["ID", "KEY", "ENTRY", "LENGTH"],
                ),
            ],
            _ => return None,
        };
        let parameters = rows
            .iter()
            .map(|(parameter, direction, abap_type, fields)| TypedParameter {
                name: (*parameter).to_owned(),
                direction: *direction,
                abap_type: *abap_type,
                length: 1,
                decimals: 0,
                optional: false,
                fields: fields
                    .iter()
                    .map(|field| FieldType {
                        name: (*field).to_owned(),
                        abap_type: Char,
                        length: 1,
                        decimals: 0,
                    })
                    .collect(),
            })
            .collect();

        Some(TypedFunction {
            name: function.to_owned(),
            parameters,
        })
    }

    fn reply(&self, function: &str) -> TypedResult {
        let description = self
            .description(function)
            .expect("the stub knows the module");
        let mut outputs = Vec::new();

        for parameter in description.parameters {
            if !matches!(parameter.direction, Direction::Export | Direction::Tables) {
                continue;
            }
            let value = match parameter.abap_type {
                AbapType::Char => TypedValue::Text("A".to_owned()),
                AbapType::Table => TypedValue::Table(Vec::new()),
                AbapType::Structure => {
                    let mut fields = Vec::new();
                    for field in parameter.fields {
                        let text = match field.name.as_str() {
                            "DOMA" => "A",
                            "MASTERLANG" => self.masterlang.as_str(),
                            "DDLANGUAGE" | "DTELMASTER" => "E",
                            "DDTEXT" => "Test definition",
                            "DATATYPE" => "CHAR",
                            "ROWTYPE" => "ZTABL",
                            "ROWKIND" => "S",
                            "ACCESSMODE" => "T",
                            "KEYDEF" => "D",
                            "KEYKIND" => "N",
                            _ => "",
                        };
                        fields.push((field.name, TypedValue::Text(text.to_owned())));
                    }
                    TypedValue::Structure(fields)
                }
                other => panic!("the stub has no default for {other:?}"),
            };
            outputs.push((parameter.name, value));
        }

        TypedResult { outputs }
    }
}

impl FunctionApi for Stub {
    fn describe_function(&mut self, _: &str) -> Result<Option<FunctionInfo>, TransportError> {
        panic!("the DDIC reader does not call describe_function")
    }

    fn describe_function_types(
        &mut self,
        name: &str,
    ) -> Result<Option<TypedFunction>, TransportError> {
        Ok(self.description(name))
    }

    fn call_function(&mut self, _: &FunctionCall) -> Result<FunctionResult, TransportError> {
        panic!("the DDIC reader does not call call_function")
    }

    fn call_function_typed(&mut self, call: &TypedCall) -> Result<TypedResult, TransportError> {
        if call.function == SYSTEM_INFO_FUNCTION {
            let release = TypedValue::Text(self.release.clone());
            let info = TypedValue::Structure(vec![("RFCSAPRL".to_owned(), release)]);
            let outputs = vec![(SYSTEM_INFO_STRUCTURE.to_owned(), info)];
            return Ok(TypedResult { outputs });
        }
        if let Some((_, TypedValue::Text(name))) = call.inputs.iter().find(|(name, _)| {
            matches!(
                name.as_str(),
                "P_NAME" | "DOMAIN_NAME" | "IV_DTEL_NAME" | "NAME" | "PROGRAM_NAME"
            )
        }) {
            self.trace.asked.borrow_mut().push(name.clone());
        }

        Ok(self.reply(&call.function))
    }
}

impl Drop for Stub {
    fn drop(&mut self) {
        self.trace.events.borrow_mut().push("drop");
    }
}

fn rfc_fixture(kind: Kind, name: &str) -> (Vec<String>, String) {
    let mut stub = Stub {
        release: "758".to_owned(),
        masterlang: "E".to_owned(),
        trace: Rc::default(),
    };
    let read = match kind {
        Kind::Doma => read_doma,
        Kind::Tabl => read_tabl,
        Kind::Dtel => read_dtel,
        Kind::Ttyp => read_ttyp,
        Kind::Text => read_text,
        _ => unreachable!("only DTEL, DOMA, TABL, TTYP and TEXT read over RFC"),
    };
    let source = read(&mut stub, name, "EN").expect("the stub reads");

    (source.rows, source.hash)
}

/// Wraps a session: when the classrun POST arrives it reads the nonce from the class source that
/// the product wrote and queues the scripted reply for it, then lets the fake SAP answer.
struct Responder {
    inner: Box<dyn SadtTransport>,
    sap: Shared,
    script: Script,
    /// The reply of the `TRNSPACE` preview, when a test wants another namespace state.
    namespace: Option<&'static str>,
    /// Every request of the session fails with this error before it is sent.
    fail_requests: Option<TransportError>,
}

impl SadtTransport for Responder {
    fn request(&mut self, request: Request) -> Result<Response, TransportError> {
        if let Some(error) = &self.fail_requests {
            return Err(error.clone());
        }

        if request.method == "POST"
            && let Some(name) = request.uri.strip_prefix(CLASSRUN)
        {
            let source = self
                .sap
                .borrow()
                .classes
                .get(&name.to_ascii_uppercase())
                .cloned()
                .unwrap_or_default();
            let nonce = payload_of(&source)
                .get("NONCE")
                .cloned()
                .unwrap_or_default();
            let reply = (self.script)(&nonce);

            self.sap.borrow_mut().post_replies.push_back(reply);
        }

        if let Some(flag) = self.namespace
            && request.uri.starts_with("/sap/bc/adt/datapreview/ddic")
            && String::from_utf8_lossy(&request.body).contains("FROM TRNSPACE")
        {
            return Ok(Response::text(200, preview(&[("EDITFLAG", &[Some(flag)])])));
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

struct Fake {
    sap: Shared,
    script: Script,
    cancel: CancelFlag,
    namespace: Option<&'static str>,
    /// The ADT connection cannot be opened.
    adt_failure: Option<TransportError>,
    /// Every request of an ADT session fails with this error.
    adt_requests_failure: Option<TransportError>,
    /// Every request of an RFC session fails with this error.
    rfc_requests_failure: Option<TransportError>,
    adt_opens: usize,
    rfc_opens: usize,
    languages: Vec<Option<String>>,
    /// The scripted answer of `rfc_ping`; without one `rfc_ping` panics.
    ping: Option<Result<(), TransportError>>,
    /// The release the stub answers; `758` when unset.
    stub_release: Option<&'static str>,
    /// The master language the stub answers in `ET_TADIR`; `E` when unset.
    stub_masterlang: Option<&'static str>,
    /// The trace shared with the stub of `function_api`.
    trace: Rc<Trace>,
    /// Writes this file when an ADT session opens, as a file that appears during a preview.
    write_out_on_adt_open: Option<(PathBuf, &'static str)>,
}

impl Fake {
    fn wrap(&self, inner: Opened, fail_requests: Option<TransportError>) -> Opened {
        Ok(Box::new(Responder {
            inner: inner?,
            sap: self.sap.clone(),
            script: self.script.clone(),
            namespace: self.namespace,
            fail_requests,
        }))
    }
}

impl Factories for Fake {
    fn adt(&mut self, connection: &Connection) -> Opened {
        self.adt_opens += 1;
        self.languages.push(connection.http_language.clone());
        self.trace.events.borrow_mut().push("adt");

        if let Some((path, content)) = &self.write_out_on_adt_open {
            fs::write(path, content).unwrap();
        }

        if let Some(error) = &self.adt_failure {
            return Err(error.clone());
        }

        self.wrap(http_session(&self.sap), self.adt_requests_failure.clone())
    }

    fn rfc(&mut self, _: &Connection) -> Opened {
        self.rfc_opens += 1;
        self.trace.events.borrow_mut().push("rfc");

        self.wrap(rfc_session(&self.sap), self.rfc_requests_failure.clone())
    }

    fn rfc_library(&mut self, _: &Connection) -> Result<RfcLibraryInfo, String> {
        panic!("a read probes no library")
    }

    fn rfc_ping(&mut self, _: &Connection) -> Result<(), TransportError> {
        self.trace.events.borrow_mut().push("ping");

        match &self.ping {
            Some(result) => result.clone(),
            None => panic!("a read pings nothing"),
        }
    }

    fn function_api(&mut self, _: &Connection) -> Result<Box<dyn FunctionApi>, TransportError> {
        self.trace.events.borrow_mut().push("function_api");

        Ok(Box::new(Stub {
            release: self.stub_release.unwrap_or("758").to_owned(),
            masterlang: self.stub_masterlang.unwrap_or("E").to_owned(),
            trace: self.trace.clone(),
        }))
    }

    fn cancel(&self) -> CancelFlag {
        self.cancel.clone()
    }
}

/// A factory set that fails the test on any call: the command must stop before a connection.
struct NoTransport;

impl Factories for NoTransport {
    fn adt(&mut self, _: &Connection) -> Opened {
        panic!("this command opens no ADT connection")
    }

    fn rfc(&mut self, _: &Connection) -> Opened {
        panic!("this command opens no RFC connection")
    }

    fn rfc_library(&mut self, _: &Connection) -> Result<RfcLibraryInfo, String> {
        panic!("no library")
    }

    fn rfc_ping(&mut self, _: &Connection) -> Result<(), TransportError> {
        panic!("no ping")
    }
}

fn env_in(directory: &Path) -> BTreeMap<String, String> {
    env_in_with_lang(directory, None)
}

fn env_in_with_lang(directory: &Path, lang: Option<&str>) -> BTreeMap<String, String> {
    let mut config = concat!(
        r#"{"servers":[{"systemId":"DEV","host":"example.com","port":443,"clients":["100"],"#,
        r#""rfc":{"ashost":"example.com","sysnr":"00"}},"#,
        r#"{"systemId":"QAS","clients":["100"],"#,
        r#""rfc":{"ashost":"example.com","sysnr":"02"}},"#,
        r#"{"systemId":"DEV","id":"DEV_NORFC","host":"example.com","port":443,"#,
        r#""clients":["100"]},"#,
        r#"{"systemId":"DEV","id":"DEV_NORFC_OFF","host":"example.com","port":443,"#,
        r#""clients":["100"],"policies":{"write":"off"}},"#,
        r#"{"systemId":"DEV","id":"DEV_OFF","host":"example.com","port":443,"#,
        r#""clients":["100"],"rfc":{"ashost":"example.com","sysnr":"00"},"#,
        r#""policies":{"write":"off"}}]}"#,
    )
    .to_owned();

    if let Some(lang) = lang {
        config = config.replacen(
            r#""systemId":"DEV""#,
            &format!(r#""systemId":"DEV","lang":"{lang}""#),
            1,
        );
    }

    fs::write(directory.join("connections.json"), config).unwrap();

    BTreeMap::from([
        (
            "ABAP_CONNECTIONS".to_owned(),
            directory.join("connections.json").display().to_string(),
        ),
        ("DEV_100_USER".to_owned(), "user".to_owned()),
        ("DEV_100_PASS".to_owned(), "secret-pw".to_owned()),
        ("QAS_100_USER".to_owned(), "user".to_owned()),
        ("QAS_100_PASS".to_owned(), "secret-pw".to_owned()),
        ("DEV_NORFC_100_USER".to_owned(), "user".to_owned()),
        ("DEV_NORFC_100_PASS".to_owned(), "secret-pw".to_owned()),
        ("DEV_NORFC_OFF_100_USER".to_owned(), "user".to_owned()),
        ("DEV_NORFC_OFF_100_PASS".to_owned(), "secret-pw".to_owned()),
        ("DEV_OFF_100_USER".to_owned(), "user".to_owned()),
        ("DEV_OFF_100_PASS".to_owned(), "secret-pw".to_owned()),
    ])
}

fn sap(stateful: bool, world: World) -> Shared {
    new_sap(
        stateful,
        &Rc::new(Cell::new(Duration::ZERO)),
        Box::new(move |_| world),
    )
}

const PRESENT: World = World {
    definition: true,
    directory: true,
    inactive: false,
    broken: false,
};

/// One scripted command: the system, the reply to the POST, and the command line.
struct Case {
    kind: &'static str,
    name: &'static str,
    conn: &'static str,
    extra: Vec<&'static str>,
    sap: Shared,
    script: Script,
    namespace: Option<&'static str>,
    adt_failure: Option<TransportError>,
    adt_requests_failure: Option<TransportError>,
    rfc_requests_failure: Option<TransportError>,
    cancel: CancelFlag,
    /// An existing file the command may not overwrite, when set.
    existing: Option<&'static str>,
    ping: Option<Result<(), TransportError>>,
    stub_release: Option<&'static str>,
    stub_masterlang: Option<&'static str>,
    trace: Rc<Trace>,
    write_out_on_adt_open: Option<&'static str>,
    lang: Option<&'static str>,
}

struct Done {
    exit: Exit,
    sap: Shared,
    directory: tempfile::TempDir,
    out: PathBuf,
    adt_opens: usize,
    rfc_opens: usize,
    languages: Vec<Option<String>>,
    trace: Rc<Trace>,
}

impl Done {
    fn file(&self) -> Option<String> {
        fs::read_to_string(&self.out).ok()
    }

    /// The runner class names the command created.
    fn creates(&self) -> usize {
        self.sap
            .borrow()
            .log
            .iter()
            .filter(|(_, line)| line == "POST /sap/bc/adt/oo/classes")
            .count()
    }
}

impl Case {
    fn new(kind: &'static str, name: &'static str, script: Script) -> Self {
        let extra = if matches!(kind, "DTEL" | "TTYP") {
            vec!["--backend", "adt"]
        } else {
            Vec::new()
        };

        Self {
            kind,
            name,
            conn: "DEV_100",
            extra,
            sap: sap(true, PRESENT),
            script,
            namespace: None,
            adt_failure: None,
            adt_requests_failure: None,
            rfc_requests_failure: None,
            cancel: CancelFlag::new(),
            existing: None,
            ping: None,
            stub_release: None,
            stub_masterlang: None,
            trace: Rc::default(),
            write_out_on_adt_open: None,
            lang: None,
        }
    }

    fn go(self) -> Done {
        let directory = tempfile::tempdir().unwrap();
        let out = directory.path().join("out.xml");

        if let Some(text) = self.existing {
            fs::write(&out, text).unwrap();
        }

        let mut args: Vec<String> = ["abapreach", "read", self.kind, self.name]
            .iter()
            .map(|argument| (*argument).to_owned())
            .collect();

        args.push(out.display().to_string());
        args.extend(self.extra.iter().map(|argument| (*argument).to_owned()));
        args.extend(["--conn".to_owned(), self.conn.to_owned()]);

        let trace = self.trace.clone();
        let mut fake = Fake {
            sap: self.sap.clone(),
            script: self.script,
            cancel: self.cancel,
            namespace: self.namespace,
            adt_failure: self.adt_failure,
            adt_requests_failure: self.adt_requests_failure,
            rfc_requests_failure: self.rfc_requests_failure,
            adt_opens: 0,
            rfc_opens: 0,
            languages: Vec::new(),
            ping: self.ping,
            stub_release: self.stub_release,
            stub_masterlang: self.stub_masterlang,
            trace: trace.clone(),
            write_out_on_adt_open: self
                .write_out_on_adt_open
                .map(|content| (out.clone(), content)),
        };
        let exit = run(
            args,
            env_in_with_lang(directory.path(), self.lang),
            &mut fake,
        );

        Done {
            exit,
            sap: self.sap,
            directory,
            out,
            adt_opens: fake.adt_opens,
            rfc_opens: fake.rfc_opens,
            languages: fake.languages,
            trace,
        }
    }
}

fn reply(make: impl Fn(&str) -> String + 'static) -> Script {
    Rc::new(move |nonce| PostReply::Output(make(nonce)))
}

/// The scripted reply of a successful run of a fixture.
fn fixture_reply(xml: &'static str, hash: &'static str) -> Script {
    reply(move |nonce| ok_run(nonce, &dirty(&rows_of(xml)), hash))
}

#[track_caller]
fn assert_clean(done: &Done) {
    assert!(
        done.sap.borrow().classes.is_empty(),
        "a runner class was left: {:?}",
        done.sap.borrow().classes.keys().collect::<Vec<_>>()
    );
}

/// The `RUNNER:` line of the output, with the class name cut out and checked.
#[track_caller]
fn runner_line(stdout: &str, post: &str) -> String {
    let line = stdout
        .lines()
        .find(|line| line.starts_with("RUNNER: YCL_ABAPREACH_RUN_"))
        .unwrap_or_else(|| panic!("no RUNNER line in {stdout:?}"));
    let rest = line.strip_prefix("RUNNER: YCL_ABAPREACH_RUN_").unwrap();
    let (suffix, tail) = rest.split_at(8);

    assert!(
        suffix
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit()),
        "{line}"
    );
    assert_eq!(
        tail,
        format!(" {RUNNER_DONE} {post}, removed after the run)"),
        "{line}"
    );

    format!("YCL_ABAPREACH_RUN_{suffix}")
}

// ---- a successful read ----------------------------------------------------------------------------

#[test]
fn the_xml_is_written_and_printed_for_each_type_on_adt_http() {
    for (kind, xml, name, hash) in FIXTURES {
        let mut case = Case::new(kind, name, fixture_reply(xml, hash));

        if matches!(kind, "DOMA" | "TABL") {
            case.extra = vec!["--backend", "adt"];
        }

        let done = case.go();

        assert_eq!(done.exit.code, 0, "{kind}: {}", done.exit.stderr);
        assert_eq!(done.exit.stderr, "", "{kind}");
        // The file is the Python layout after the client rule: no blank at the end of a row,
        // no empty row at the end, one line feed per row.
        assert_eq!(done.file().as_deref(), Some(xml), "{kind}");

        let rows = rows_of(xml).len();
        let runner = runner_line(&done.exit.stdout, "http");

        assert_eq!(
            done.exit.stdout,
            format!(
                "RUNNER: {runner} {RUNNER_DONE} http, removed after the run)\n{PREFLIGHT}\n\
                 {rows} lines -> {}\npackage $TMP\nhash {hash}",
                done.out.display()
            ),
            "{kind}"
        );
        assert_eq!(source_hash(&rows_of(xml)), hash, "{kind}");
        assert_eq!(done.creates(), 1, "{kind}");
        assert_eq!(done.sap.borrow().posts, 1, "{kind}");
        assert_clean(&done);
        assert_eq!((done.adt_opens > 0, done.rfc_opens), (true, 0), "{kind}");
    }
}

#[test]
fn ddic_read_logs_on_in_the_connection_language() {
    let (_, xml, name, hash) = FIXTURES[0];
    let mut case = Case::new("DTEL", name, fixture_reply(xml, hash));

    case.lang = Some("DE");

    let done = case.go();

    assert_eq!(done.exit.code, 0, "{}", done.exit.stderr);
    assert!(done.adt_opens > 0, "no ADT session opened");
    assert!(
        done.languages
            .iter()
            .all(|language| language.as_deref() == Some("DE")),
        "{:?}",
        done.languages
    );
}

#[test]
fn the_xml_is_written_and_printed_for_each_type_on_rfc_sadt() {
    for (kind, xml, name, hash) in FIXTURES {
        let mut case = Case::new(kind, name, fixture_reply(xml, hash));

        case.extra = vec!["--backend", "rfc"];
        case.ping = Some(Err(TransportError::PreSendConnectivity(
            "no RFC logon in this test".to_owned(),
        )));

        let done = case.go();

        assert_eq!(done.exit.code, 0, "{kind}: {}", done.exit.stderr);
        assert_eq!(done.file().as_deref(), Some(xml), "{kind}");
        runner_line(&done.exit.stdout, "sadt");
        assert!(
            done.exit.stdout.contains(&format!("hash {hash}")),
            "{kind}: {}",
            done.exit.stdout
        );
        assert_clean(&done);
        assert_eq!((done.adt_opens, done.rfc_opens > 0), (0, true), "{kind}");
    }
}

#[test]
fn an_rfc_only_connection_reads_on_rfc_without_a_flag() {
    let (kind, xml, name, hash) = FIXTURES[0];
    let mut case = Case::new(kind, name, fixture_reply(xml, hash));

    case.conn = "QAS_100";
    case.extra.clear();
    case.ping = Some(Err(TransportError::PreSendConnectivity(
        "no RFC logon in this test".to_owned(),
    )));

    let done = case.go();
    let note = format!(
        "NOTE: read {kind} over RFC is not available (the RFC logon failed); using the temporary class"
    );

    assert_eq!(done.exit.code, 0, "{}", done.exit.stderr);
    assert!(done.exit.stderr.contains(&note), "{}", done.exit.stderr);
    runner_line(&done.exit.stdout, "sadt");
    assert_eq!((done.adt_opens, done.rfc_opens > 0), (0, true));
}

#[test]
fn a_lower_case_name_is_the_same_object_and_the_payload_is_a_read() {
    let (kind, xml, _, hash) = FIXTURES[0];
    let seen: Rc<RefCell<Vec<BTreeMap<String, String>>>> = Rc::default();
    let sap = sap(true, PRESENT);
    let script: Script = {
        let sap = sap.clone();
        let seen = seen.clone();

        Rc::new(move |nonce| {
            let source = sap.borrow().classes.values().next().cloned().unwrap();

            seen.borrow_mut().push(payload_of(&source));

            PostReply::Output(ok_run(nonce, &rows_of(xml), hash))
        })
    };
    let mut case = Case::new(kind, "zdtel", script);

    case.sap = sap;

    let done = case.go();
    let payloads = seen.borrow();

    assert_eq!(done.exit.code, 0, "{}", done.exit.stderr);
    assert_eq!(payloads.len(), 1);
    assert_eq!(payloads[0]["MODE"], "READ");
    assert_eq!(payloads[0]["TYPE"], "DTEL");
    assert_eq!(payloads[0]["NAME"], "ZDTEL");
    assert_eq!(payloads[0]["NONCE"].len(), 32);
    // A read carries no value besides the object and the nonce.
    assert!(
        payloads[0]
            .keys()
            .all(|key| ["FORMAT", "NONCE", "MODE", "TYPE", "NAME"].contains(&key.as_str())),
        "{:?}",
        payloads[0]
    );
}

#[test]
fn the_xml_is_data_and_reaches_the_file_only() {
    let (kind, _, name, _) = FIXTURES[0];
    let rows = vec![
        "<?xml version=\"1.0\"?>".to_owned(),
        "<A>ABAPREACH:FAKE:STATUS:OK $(touch x) `id`; rm -rf /</A>".to_owned(),
    ];
    let hash = source_hash(&rows);
    let done = Case::new(
        kind,
        name,
        reply({
            let rows = rows.clone();
            let hash = hash.clone();

            move |nonce| ok_run(nonce, &rows, &hash)
        }),
    )
    .go();

    assert_eq!(done.exit.code, 0, "{}", done.exit.stderr);
    assert_eq!(done.file().unwrap(), format!("{}\n{}\n", rows[0], rows[1]));
    // The rows are in the file; neither stream carries any of their text.
    for stream in [&done.exit.stdout, &done.exit.stderr] {
        assert!(
            !stream.contains("touch x") && !stream.contains("FAKE"),
            "{stream}"
        );
    }
}

#[test]
fn xml_with_a_control_character_is_not_written() {
    // The write side refuses such a row, so a file with one could not be deployed again.
    let (kind, _, name, _) = FIXTURES[0];
    let rows = vec![
        "<?xml version=\"1.0\"?>".to_owned(),
        "<A>\u{1b}[31mred</A>".to_owned(),
    ];
    let hash = source_hash(&rows);
    let done = Case::new(kind, name, reply(move |nonce| ok_run(nonce, &rows, &hash))).go();

    assert_eq!(done.exit.code, 1);
    assert!(done.file().is_none());
    assert!(
        done.exit.stderr.contains(
            "ERROR: read DTEL ZDTEL: XML row 2 has a control character; nothing was written"
        ),
        "{}",
        done.exit.stderr
    );
    assert!(!done.exit.stderr.contains('\u{1b}'));
    assert_clean(&done);
}

#[test]
fn a_ddic_read_prints_the_package_of_its_evidence_row_without_a_further_preview() {
    let (kind, xml, name, hash) = FIXTURES[0];
    let done = Case::new(kind, name, fixture_reply(xml, hash)).go();
    assert_eq!(done.exit.code, 0, "{}", done.exit.stderr);
    assert!(
        done.exit.stdout.ends_with(&format!(
            "lines -> {}\npackage $TMP\nhash {hash}",
            done.out.display()
        )),
        "{}",
        done.exit.stdout
    );
    assert_eq!(done.sap.borrow().previews, 7);
    assert!(
        done.sap
            .borrow()
            .previewed
            .iter()
            .any(|body| body.contains("DEVCLASS, DELFLAG FROM TADIR")),
        "{:?}",
        done.sap.borrow().previewed
    );
}

#[test]
fn a_read_sends_at_most_the_preview_budget() {
    let (kind, xml, name, hash) = FIXTURES[0];
    let done = Case::new(kind, name, fixture_reply(xml, hash)).go();

    // Two for the preflight, one for the `OUT` type, one for the directory proof of the runner
    // and three for the evidence.
    assert_eq!(done.sap.borrow().previews, 7);
}

// ---- reads over RFC --------------------------------------------------------------------------------

#[test]
fn a_tabl_and_a_doma_read_over_rfc_write_the_file_without_a_class() {
    for (kind, typed, name, upper) in [
        ("DOMA", Kind::Doma, "zdoma", "ZDOMA"),
        ("TABL", Kind::Tabl, "ztabl", "ZTABL"),
    ] {
        let (rows, hash) = rfc_fixture(typed, upper);
        let mut case = Case::new(kind, name, no_class());

        case.ping = Some(Ok(()));

        let done = case.go();
        let xml = format!("{}\n", rows.join("\n"));
        let out = done.out.display();
        let expected = format!("{} lines -> {}\npackage $TMP\nhash {hash}", rows.len(), out);

        assert_eq!(done.exit.code, 0, "{kind}: {}", done.exit.stderr);
        assert_eq!(done.exit.stderr, "", "{kind}");
        assert_eq!(done.trace.asked.borrow().as_slice(), [upper], "{kind}");
        assert_eq!(done.file().as_deref(), Some(xml.as_str()), "{kind}");
        assert_eq!(done.exit.stdout, expected, "{kind}");
        assert_eq!((done.creates(), done.sap.borrow().posts), (0, 0), "{kind}");
        assert_clean(&done);
    }
}

#[test]
fn a_failed_tadir_preview_only_warns_on_the_rfc_read() {
    let (rows, hash) = rfc_fixture(Kind::Doma, "ZDOMA");
    let mut case = Case::new("DOMA", "ZDOMA", no_class());

    case.ping = Some(Ok(()));
    case.sap = sap(
        true,
        World {
            broken: true,
            ..PRESENT
        },
    );

    let done = case.go();
    let xml = format!("{}\n", rows.join("\n"));

    assert_eq!(done.exit.code, 0, "{}", done.exit.stderr);
    assert_eq!(done.file().as_deref(), Some(xml.as_str()));
    assert!(done.exit.stdout.ends_with(&format!("hash {hash}")));
    assert!(done.exit.stderr.starts_with("W: package not read: "));
}

#[test]
fn a_file_that_appears_during_the_preview_is_not_overwritten() {
    let mut case = Case::new("DOMA", "ZDOMA", no_class());

    case.ping = Some(Ok(()));
    case.write_out_on_adt_open = Some("keep me");

    let done = case.go();

    assert_eq!(done.exit.code, 1);
    let out = done.out.display();
    let expected = format!("ERROR: {out} already exists; use --force to overwrite");

    assert_eq!(done.exit.stderr, expected);
    assert_eq!(done.exit.stdout, "");
    assert_eq!(done.file().as_deref(), Some("keep me"));
    assert_eq!(done.creates(), 0);
}

#[test]
fn an_unavailable_rfc_read_prints_the_note_and_reads_through_the_class() {
    let (kind, xml, name, hash) = FIXTURES[1];
    let causes = [
        (
            "ping",
            Err(TransportError::PreSendConnectivity("no route".to_owned())),
            None,
            "the RFC logon failed",
        ),
        (
            "release",
            Ok(()),
            Some("740"),
            "the system release is not 758: the DDIC read is unavailable",
        ),
    ];

    for (label, ping, stub_release, reason) in causes {
        let mut case = Case::new(kind, name, fixture_reply(xml, hash));

        case.ping = Some(ping);
        case.stub_release = stub_release;

        let done = case.go();

        assert_eq!(done.exit.code, 0, "{label}: {}", done.exit.stderr);
        assert_eq!(done.file().as_deref(), Some(xml), "{label}");
        let note = format!(
            "NOTE: read {kind} over RFC is not available ({reason}); using the temporary class"
        );

        assert_eq!(done.exit.stderr, note, "{label}");
        runner_line(&done.exit.stdout, "http");
        assert_clean(&done);

        if label == "release" {
            let events = done.trace.events.borrow();
            let drops = events.iter().filter(|event| **event == "drop").count();
            let drop = events.iter().position(|event| *event == "drop").unwrap();
            let is_open = |event: &&str| matches!(*event, "adt" | "rfc");
            let open = events.iter().position(is_open).unwrap();

            assert_eq!(drops, 1, "{label}");
            assert!(drop < open, "{events:?}");
        }
    }
}

#[test]
fn a_refused_logon_opens_nothing_more() {
    let mut case = Case::new("DOMA", "ZDOMA", no_class());

    case.ping = Some(Err(TransportError::Authorization("HTTP 401".to_owned())));

    let done = case.go();

    assert_eq!(done.exit.code, 1);
    assert_eq!(done.exit.stderr, "ERROR: authorization failed: HTTP 401");
    assert_eq!(done.exit.stdout, "");
    assert!(done.file().is_none() && done.creates() == 0);
    assert_eq!((done.adt_opens, done.rfc_opens), (0, 0));
    assert_eq!(&done.trace.events.borrow()[..], ["ping"]);
}

/// The three write guard cases of a CLI read: `--no-write`, a `write: off` connection, and both.
const GUARDS: [(&str, &str, &[&str]); 3] = [
    ("--no-write", "DEV_100", &["--no-write"]),
    ("write: off", "DEV_OFF_100", &[]),
    ("both", "DEV_OFF_100", &["--no-write"]),
];

#[test]
fn no_write_and_write_off_read_over_rfc_without_a_class() {
    let (rows, hash) = rfc_fixture(Kind::Doma, "ZDOMA");
    let xml = format!("{}\n", rows.join("\n"));

    for (label, conn, extra) in GUARDS {
        let mut case = Case::new("DOMA", "zdoma", no_class());

        case.conn = conn;
        case.extra = extra.to_vec();
        case.ping = Some(Ok(()));

        let done = case.go();
        let out = done.out.display();
        let expected = format!("{} lines -> {}\npackage $TMP\nhash {hash}", rows.len(), out);

        assert_eq!(done.exit.code, 0, "{label}: {}", done.exit.stderr);
        assert_eq!(done.exit.stderr, "", "{label}");
        assert_eq!(done.trace.asked.borrow().as_slice(), ["ZDOMA"], "{label}");
        assert_eq!(done.file().as_deref(), Some(xml.as_str()), "{label}");
        assert_eq!(done.exit.stdout, expected, "{label}");
        assert_eq!((done.creates(), done.sap.borrow().posts), (0, 0), "{label}");
        assert_clean(&done);
    }
}

#[test]
fn no_write_and_write_off_stop_when_the_reader_is_unavailable() {
    let note = "NOTE: read TABL over RFC is not available (the RFC logon failed); \
                using the temporary class";

    for (label, conn, extra) in GUARDS {
        let mut case = Case::new("TABL", "ZTABL", no_class());

        case.conn = conn;
        case.extra = extra.to_vec();
        case.ping = Some(Err(TransportError::PreSendConnectivity(
            "no route".to_owned(),
        )));

        let done = case.go();
        let stopped = if label == "--no-write" {
            "STOP: read TABL needs a temporary class in $TMP, which --no-write refuses"
        } else {
            "STOP: read TABL is refused for DEV_OFF_100 (policy write: off)"
        };

        assert_eq!(done.exit.code, 2, "{label}: {}", done.exit.stderr);
        assert_eq!(done.exit.stderr, format!("{note}\n{stopped}"), "{label}");
        assert_eq!(done.exit.stdout, "", "{label}");
        assert!(done.file().is_none(), "{label}");
        assert_eq!(done.creates(), 0, "{label}");
        assert_eq!((done.adt_opens, done.rfc_opens), (0, 0), "{label}");
        assert_eq!(&done.trace.events.borrow()[..], ["ping"], "{label}");
        assert_clean(&done);
    }
}

#[test]
fn no_write_and_write_off_open_nothing_more_after_a_refused_logon() {
    for (label, conn, extra) in GUARDS {
        let mut case = Case::new("DOMA", "ZDOMA", no_class());

        case.conn = conn;
        case.extra = extra.to_vec();
        case.ping = Some(Err(TransportError::Authorization("HTTP 401".to_owned())));

        let done = case.go();

        assert_eq!(done.exit.code, 1, "{label}");
        assert_eq!(
            done.exit.stderr, "ERROR: authorization failed: HTTP 401",
            "{label}"
        );
        assert_eq!(done.exit.stdout, "", "{label}");
        assert!(done.file().is_none() && done.creates() == 0, "{label}");
        assert_eq!((done.adt_opens, done.rfc_opens), (0, 0), "{label}");
        assert_eq!(&done.trace.events.borrow()[..], ["ping"], "{label}");
        assert_clean(&done);
    }
}

#[test]
fn dtel_and_ttyp_reads_over_rfc_write_the_file_without_a_class() {
    for (kind, typed, name, upper) in [
        ("DTEL", Kind::Dtel, "zdtel", "ZDTEL"),
        ("TTYP", Kind::Ttyp, "zttyp", "ZTTYP"),
    ] {
        let (rows, hash) = rfc_fixture(typed, upper);
        let xml = format!("{}\n", rows.join("\n"));
        let guards = [
            ("no guard", "DEV_100", &[][..]),
            ("--no-write", "DEV_100", &["--no-write"][..]),
            ("write: off", "DEV_OFF_100", &[][..]),
        ];

        for (label, conn, extra) in guards {
            let mut case = Case::new(kind, name, no_class());

            case.conn = conn;
            case.extra = extra.to_vec();
            case.ping = Some(Ok(()));

            let done = case.go();
            let out = done.out.display();
            let expected = format!("{} lines -> {}\npackage $TMP\nhash {hash}", rows.len(), out);

            assert_eq!(done.exit.code, 0, "{kind} {label}: {}", done.exit.stderr);
            assert_eq!(done.exit.stderr, "", "{kind} {label}");
            assert_eq!(
                done.trace.asked.borrow().as_slice(),
                [upper],
                "{kind} {label}"
            );
            assert_eq!(done.file().as_deref(), Some(xml.as_str()), "{kind} {label}");
            assert_eq!(done.exit.stdout, expected, "{kind} {label}");
            assert_eq!(
                (done.creates(), done.sap.borrow().posts),
                (0, 0),
                "{kind} {label}"
            );
            assert_clean(&done);
        }
    }
}

#[test]
fn a_text_read_over_rfc_takes_the_pool_of_the_found_program_without_a_class() {
    let (rows, _) = rfc_fixture(Kind::Text, "SAPLZPROG");
    let xml = format!("{}\n", rows.join("\n"));

    for conn in ["DEV_100", "DEV_OFF_100"] {
        let mut case = Case::new("TEXT", "zprog", no_class());

        case.conn = conn;
        case.extra = vec!["--owner", "FUGR"];
        case.ping = Some(Ok(()));

        let done = case.go();

        assert_eq!(done.exit.code, 0, "{conn}: {}", done.exit.stderr);
        assert_eq!(
            done.trace.asked.borrow().as_slice(),
            ["SAPLZPROG"],
            "{conn}"
        );
        assert_eq!(done.file().as_deref(), Some(xml.as_str()), "{conn}");
        let events = done.trace.events.borrow();
        let adt = events
            .iter()
            .position(|event| *event == "adt")
            .expect("an ADT session");
        let ping = events
            .iter()
            .position(|event| *event == "ping")
            .expect("a ping");
        assert!(adt < ping, "{conn}: {events:?}");
        assert!(
            done.sap
                .borrow()
                .previewed
                .iter()
                .any(|body| body.contains("OBJECT = 'FUGR' AND OBJ_NAME = 'ZPROG'")),
            "{conn}"
        );
        assert_eq!((done.creates(), done.sap.borrow().posts), (0, 0), "{conn}");
        assert_clean(&done);
    }
}

#[test]
fn a_text_name_without_a_pool_program_reads_through_the_class_without_an_rfc_logon() {
    let note = "NOTE: read TEXT over RFC is not available (more than one owner of that name); \
                using the temporary class";
    let case = Case::new("TEXT", "ZPROG", fixture_reply(TEXT_XML, TEXT_HASH));

    let done = case.go();

    assert_eq!(done.exit.code, 0, "{}", done.exit.stderr);
    assert_eq!(done.exit.stderr, note);
    assert_eq!(done.file().as_deref(), Some(TEXT_XML));
    assert_eq!((done.creates(), done.sap.borrow().posts), (1, 1));
    assert!(!done.trace.events.borrow().contains(&"ping"));
    assert_clean(&done);

    let mut guarded = Case::new("TEXT", "ZPROG", no_class());
    guarded.conn = "DEV_OFF_100";

    let done = guarded.go();
    let stopped = "STOP: read TEXT is refused for DEV_OFF_100 (policy write: off)";

    assert_eq!(done.exit.code, 2, "{}", done.exit.stderr);
    assert_eq!(done.exit.stderr, format!("{note}\n{stopped}"));
    assert!(done.file().is_none());
    assert_eq!(done.creates(), 0);
    assert!(!done.trace.events.borrow().contains(&"ping"));
    assert_clean(&done);
}

#[test]
fn a_failed_text_pool_lookup_ends_the_read() {
    let sap = sap(true, PRESENT);

    sap.borrow_mut().preview_refusal = Some(("REPOTEXT".to_owned(), 401));

    let mut case = Case::new("TEXT", "ZPROG", no_class());
    case.extra = vec!["--owner", "PROG"];
    case.sap = sap;

    let done = case.go();

    assert_eq!(done.exit.code, 1, "{}", done.exit.stderr);
    assert!(
        done.exit.stderr.starts_with("ERROR: "),
        "{}",
        done.exit.stderr
    );
    assert!(!done.exit.stderr.contains("NOTE:"), "{}", done.exit.stderr);
    assert_eq!(&done.trace.events.borrow()[..], ["adt"]);
    assert!(done.file().is_none() && done.creates() == 0);
}

#[test]
fn a_text_lookup_falls_back_to_rfc_only_when_the_adt_host_is_not_reached() {
    let mut case = Case::new("TEXT", "ZPROG", no_class());

    case.extra = vec!["--owner", "PROG"];
    case.adt_failure = Some(TransportError::Authorization("HTTP 401".to_owned()));
    case.ping = Some(Ok(()));

    let done = case.go();

    assert_eq!(done.exit.code, 1);
    assert_eq!(done.exit.stderr, "ERROR: authorization failed: HTTP 401");
    assert_eq!(&done.trace.events.borrow()[..], ["adt"]);

    let mut case = Case::new("TEXT", "ZPROG", no_class());

    case.extra = vec!["--owner", "PROG"];
    case.adt_requests_failure = Some(TransportError::PreSendConnectivity("no route".to_owned()));
    case.ping = Some(Ok(()));

    let done = case.go();

    assert_eq!(done.exit.code, 0, "{}", done.exit.stderr);
    assert_eq!(done.trace.asked.borrow().as_slice(), ["ZPROG"]);
    let events = done.trace.events.borrow().clone();
    let rfc = events
        .iter()
        .position(|event| *event == "rfc")
        .expect("an RFC session");
    let ping = events
        .iter()
        .position(|event| *event == "ping")
        .expect("a ping");

    assert!(rfc < ping, "{events:?}");
    assert!(
        done.exit.stderr.contains("falling back to RFC SADT"),
        "{}",
        done.exit.stderr
    );
    assert_eq!((done.creates(), done.sap.borrow().posts), (0, 0));
    assert_clean(&done);

    let mut case = Case::new("TEXT", "ZPROG", no_class());

    case.extra = vec!["--owner", "PROG", "--backend", "rfc"];
    case.rfc_requests_failure = Some(TransportError::PreSendConnectivity("no route".to_owned()));
    case.ping = Some(Ok(()));

    let done = case.go();

    assert_eq!(done.exit.code, 1);
    assert!(
        done.exit.stderr.starts_with("ERROR: "),
        "{}",
        done.exit.stderr
    );
    assert!(!done.trace.events.borrow().contains(&"ping"));
    assert!(done.file().is_none() && done.creates() == 0);
    assert_clean(&done);
}

#[test]
fn a_dtel_of_another_master_language_reads_through_the_class_or_stops() {
    let (kind, xml, name, hash) = FIXTURES[0];
    let note = "NOTE: read DTEL over RFC is not available (the data element master language is \
                not the connection language); using the temporary class";
    let mut case = Case::new(kind, name, fixture_reply(xml, hash));

    case.extra.clear();
    case.ping = Some(Ok(()));
    case.stub_masterlang = Some("D");

    let done = case.go();

    assert_eq!(done.exit.code, 0, "{}", done.exit.stderr);
    assert_eq!(done.exit.stderr, note);
    assert_eq!(done.file().as_deref(), Some(xml));
    runner_line(&done.exit.stdout, "http");
    assert_eq!((done.creates(), done.sap.borrow().posts), (1, 1));
    assert_clean(&done);

    let mut guarded = Case::new(kind, name, no_class());

    guarded.conn = "DEV_OFF_100";
    guarded.extra.clear();
    guarded.ping = Some(Ok(()));
    guarded.stub_masterlang = Some("D");

    let done = guarded.go();
    let stopped = "STOP: read DTEL is refused for DEV_OFF_100 (policy write: off)";

    assert_eq!(done.exit.code, 2, "{}", done.exit.stderr);
    assert_eq!(done.exit.stderr, format!("{note}\n{stopped}"));
    assert_eq!(done.exit.stdout, "");
    assert!(done.file().is_none());
    assert_eq!((done.creates(), done.sap.borrow().posts), (0, 0));
    assert_eq!((done.adt_opens, done.rfc_opens), (0, 0));
    assert_eq!(
        &done.trace.events.borrow()[..],
        ["ping", "function_api", "drop"]
    );
    assert_clean(&done);
}

#[test]
fn a_pinned_adt_backend_or_no_rfc_reads_as_today() {
    let (kind, xml, name, hash) = FIXTURES[2];

    for (label, conn, extra) in [
        ("pinned adt", "DEV_100", vec!["--backend", "adt"]),
        ("no rfc", "DEV_NORFC_100", Vec::new()),
    ] {
        let mut case = Case::new(kind, name, fixture_reply(xml, hash));

        case.conn = conn;
        case.extra = extra;

        let done = case.go();

        assert_eq!(done.exit.code, 0, "{label}: {}", done.exit.stderr);
        assert_eq!(done.file().as_deref(), Some(xml), "{label}");
        assert_eq!(done.exit.stderr, "", "{label}");
        runner_line(&done.exit.stdout, "http");
        let hash_line = format!("hash {hash}");
        assert!(done.exit.stdout.contains(&hash_line), "{label}");
        assert_clean(&done);
        assert_eq!(done.creates(), 1, "{label}");
        let events = done.trace.events.borrow();
        assert!(events.iter().all(|event| *event != "ping"), "{label}");
    }

    let pins = [
        (
            "no rfc, write off",
            vec!["--conn", "DEV_NORFC_OFF_100"],
            "STOP: read TABL is refused for DEV_NORFC_OFF_100 (policy write: off)",
        ),
        (
            "pinned adt, write off",
            vec!["--backend", "adt", "--conn", "DEV_OFF_100"],
            "STOP: read TABL is refused for DEV_OFF_100 (policy write: off)",
        ),
        (
            "pinned adt, no-write",
            vec!["--backend", "adt", "--no-write", "--conn", "DEV_100"],
            "STOP: read TABL needs a temporary class in $TMP, which --no-write refuses",
        ),
    ];

    for (label, extra, expected) in pins {
        let directory = tempfile::tempdir().unwrap();
        let out = directory.path().join("out.xml");
        let mut args: Vec<String> = ["abapreach", "read", "TABL", "ZTABL"]
            .iter()
            .map(|argument| (*argument).to_owned())
            .collect();

        args.push(out.display().to_string());
        args.extend(extra.iter().map(|argument| (*argument).to_owned()));

        let exit = run(args, env_in(directory.path()), &mut NoTransport);

        assert_eq!(exit.code, 2, "{label}");
        assert_eq!(exit.stderr, expected, "{label}");
        assert_eq!(exit.stdout, "", "{label}");
        assert!(!out.exists(), "{label}");
    }
}

// ---- the file rules ---------------------------------------------------------------------------------

#[test]
fn an_existing_file_is_kept_without_force_and_before_any_connection() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out.xml");

    fs::write(&out, "keep me").unwrap();

    let args = [
        "abapreach",
        "read",
        "DTEL",
        "ZD",
        out.to_str().unwrap(),
        "--conn",
        "DEV_100",
    ]
    .map(str::to_owned)
    .to_vec();
    let exit = run(args, env_in(directory.path()), &mut NoTransport);

    assert_eq!(exit.code, 2);
    assert_eq!(
        exit.stderr,
        format!(
            "STOP: {} already exists; use --force to overwrite",
            out.display()
        )
    );
    assert_eq!(fs::read_to_string(&out).unwrap(), "keep me");
}

#[test]
fn force_overwrites_an_existing_file() {
    let (kind, xml, name, hash) = FIXTURES[1];
    let mut case = Case::new(kind, name, fixture_reply(xml, hash));

    case.existing = Some("old content");
    case.extra = vec!["--force", "--backend", "adt"];

    let done = case.go();

    assert_eq!(done.exit.code, 0, "{}", done.exit.stderr);
    assert_eq!(done.file().as_deref(), Some(xml));
}

#[test]
fn a_read_with_no_write_is_refused_before_any_request() {
    for (kind, name) in [("DTEL", "ZD"), ("TEXT", "ZPROG")] {
        let directory = tempfile::tempdir().unwrap();
        let out = directory.path().join("out.xml");
        let mut args: Vec<String> = [
            "abapreach",
            "read",
            kind,
            name,
            out.to_str().unwrap(),
            "--no-write",
            "--conn",
            "DEV_100",
        ]
        .map(str::to_owned)
        .to_vec();

        if matches!(kind, "DTEL" | "TEXT") {
            args.extend(["--backend".to_owned(), "adt".to_owned()]);
        }

        let exit = run(args, env_in(directory.path()), &mut NoTransport);

        assert_eq!(exit.code, 2, "{kind}: {}", exit.stderr);
        assert_eq!(
            exit.stderr,
            format!("STOP: read {kind} needs a temporary class in $TMP, which --no-write refuses"),
            "{kind}"
        );
        assert_eq!(exit.stdout, "", "{kind}");
        assert!(!out.exists(), "{kind}");
    }
}

#[test]
fn lines_is_a_stop_before_any_connection() {
    let directory = tempfile::tempdir().unwrap();
    let args = [
        "abapreach",
        "read",
        "TABL",
        "T000",
        "out.xml",
        "--lines",
        "1-5",
        "--conn",
        "DEV_100",
    ]
    .map(str::to_owned)
    .to_vec();
    let exit = run(args, env_in(directory.path()), &mut NoTransport);

    assert_eq!(exit.code, 2);
    assert_eq!(exit.stderr, "STOP: --lines does not apply to TABL");
    assert_eq!(exit.stdout, "");
}

// ---- what the run answers instead of the XML --------------------------------------------------------

#[test]
fn not_found_is_exit_1_with_the_sap_message_and_no_file() {
    let done = Case::new(
        "DTEL",
        "ZMISSING",
        reply(|nonce| {
            run_output(
                nonce,
                &[message("E", "DTEL ZMISSING active version not found")],
                "NOT_FOUND",
            )
        }),
    )
    .go();

    assert_eq!(done.exit.code, 1);
    assert!(done.file().is_none());
    assert!(
        done.exit
            .stderr
            .contains("read DTEL ZMISSING: NOT_FOUND (DTEL ZMISSING active version not found)"),
        "{}",
        done.exit.stderr
    );
    assert_clean(&done);
}

#[test]
fn a_serialization_failure_is_rejected_and_never_not_found() {
    // What the template answers when the XML transformation raises: the error message, then
    // REJECTED (task 18 defect: it used to end with NOT_FOUND).
    let mut case = Case::new(
        "TABL",
        "TSTCT",
        reply(|nonce| {
            run_output(
                nonce,
                &[message(
                    "E",
                    "XML TABL TSTCT failed: Error occurred during serialization",
                )],
                "REJECTED",
            )
        }),
    );

    case.extra = vec!["--backend", "adt"];

    let done = case.go();

    assert_eq!(done.exit.code, 1);
    assert!(done.file().is_none());
    assert!(
        done.exit
            .stderr
            .contains("REJECTED: XML TABL TSTCT failed: Error occurred during serialization"),
        "{}",
        done.exit.stderr
    );
    assert!(
        !done.exit.stderr.contains("NOT_FOUND"),
        "{}",
        done.exit.stderr
    );
    assert_clean(&done);
}

#[test]
fn the_messages_of_a_run_are_printed_with_their_level() {
    let (kind, xml, name, hash) = FIXTURES[0];
    let done = Case::new(
        kind,
        name,
        reply(move |nonce| {
            let mut body = vec![
                message("W", "check this"),
                message("I", "for your information"),
            ];

            body.extend(rows_of(xml).iter().map(|row| data(row)));
            body.push(fact("HASH", hash));

            run_output(nonce, &body, "OK")
        }),
    )
    .go();

    assert_eq!(done.exit.code, 0);
    assert_eq!(done.exit.stderr, "W: check this");
    assert!(
        done.exit.stdout.contains("\nfor your information\n"),
        "{}",
        done.exit.stdout
    );
}

#[test]
fn a_hash_that_differs_from_the_runner_hash_writes_nothing() {
    let (kind, xml, name, _) = FIXTURES[0];
    let done = Case::new(kind, name, fixture_reply(xml, WRONG_HASH)).go();

    assert_eq!(done.exit.code, 1);
    assert!(done.file().is_none());
    assert!(
        done.exit.stderr.contains(
            "ERROR: read DTEL ZDTEL: the client hash differs from the runner hash \
             (normalization rules out of sync)"
        ),
        "{}",
        done.exit.stderr
    );
    assert_clean(&done);
}

#[test]
fn a_run_without_rows_or_without_a_hash_writes_nothing() {
    let (kind, xml, name, hash) = FIXTURES[0];
    let without_hash = Case::new(
        kind,
        name,
        reply(move |nonce| {
            let body: Vec<String> = rows_of(xml).iter().map(|row| data(row)).collect();

            run_output(nonce, &body, "OK")
        }),
    )
    .go();
    let without_rows = Case::new(
        kind,
        name,
        reply(move |nonce| run_output(nonce, &[fact("HASH", hash)], "OK")),
    )
    .go();

    for done in [without_hash, without_rows] {
        assert_eq!(done.exit.code, 1, "{}", done.exit.stderr);
        assert!(done.file().is_none());
        assert_clean(&done);
    }
}

// ---- uncertain status -------------------------------------------------------------------------------

#[test]
fn a_lost_reply_a_5xx_and_a_broken_run_are_uncertain_and_never_resent() {
    let scripts: [(&str, Script); 3] = [
        ("lost reply", Rc::new(|_| PostReply::Lost)),
        (
            "HTTP 500",
            Rc::new(|nonce| PostReply::Status(500, ok_run(nonce, &[], "x"))),
        ),
        (
            "truncated",
            reply(|nonce| format!("ABAPREACH:{nonce}:BEGIN:READ\n\n")),
        ),
    ];

    for (label, script) in scripts {
        let done = Case::new("DTEL", "ZDTEL", script).go();

        assert_eq!(done.exit.code, 1, "{label}: {}", done.exit.stderr);
        assert!(done.file().is_none(), "{label}");
        assert!(
            done.exit
                .stderr
                .contains("ERROR: read DTEL ZDTEL: the runner status is uncertain ("),
            "{label}: {}",
            done.exit.stderr
        );
        assert!(
            done.exit
                .stderr
                .contains("nothing was written; run the read again"),
            "{label}: {}",
            done.exit.stderr
        );
        // A read has nothing to reconcile and is never resent.
        assert_eq!(done.sap.borrow().posts, 1, "{label}");
        assert_eq!(done.creates(), 1, "{label}");
        assert_clean(&done);
    }
}

#[test]
fn a_refused_post_is_rejected_and_a_missing_handler_is_a_stop() {
    let refused = Case::new(
        "DTEL",
        "ZDTEL",
        Rc::new(|_| PostReply::Status(403, String::new())),
    )
    .go();
    let missing = Case::new(
        "DTEL",
        "ZDTEL",
        Rc::new(|_| PostReply::Status(404, String::new())),
    )
    .go();

    assert_eq!(refused.exit.code, 1);
    assert!(
        refused.exit.stderr.contains(
            "REJECTED: runner POST failed: HTTP 403; the temporary runner class needs CLAS \
             create/activate in $TMP and ADT classrun access"
        ),
        "{}",
        refused.exit.stderr
    );
    assert_eq!(missing.exit.code, 2);
    assert_eq!(
        missing.exit.stderr,
        "STOP: read DTEL needs ADT classrun; not available on DEV (POST 404)"
    );

    for done in [refused, missing] {
        assert!(done.file().is_none());
        assert_clean(&done);
    }
}

// ---- evidence and preflight -------------------------------------------------------------------------

#[test]
fn a_definition_that_the_new_session_does_not_see_is_partial() {
    let (kind, xml, name, hash) = FIXTURES[0];
    let mut case = Case::new(kind, name, fixture_reply(xml, hash));

    case.sap = sap(
        true,
        World {
            definition: false,
            ..PRESENT
        },
    );

    let done = case.go();

    assert_eq!(done.exit.code, 1);
    assert!(done.file().is_none());
    assert!(
        done.exit.stderr.contains(
            "PARTIAL: read DTEL ZDTEL: the runner read the definition but a new session does \
             not confirm it (definition DD04L has no row); nothing was written"
        ),
        "{}",
        done.exit.stderr
    );
    assert_clean(&done);
}

#[test]
fn evidence_that_cannot_be_read_is_a_note_and_the_read_stands() {
    let (kind, xml, name, hash) = FIXTURES[0];
    let mut case = Case::new(kind, name, fixture_reply(xml, hash));

    case.sap = sap(
        true,
        World {
            broken: true,
            ..PRESENT
        },
    );

    let done = case.go();

    assert_eq!(done.exit.code, 0, "{}", done.exit.stderr);
    assert_eq!(done.file().as_deref(), Some(xml));
    assert!(
        done.exit
            .stderr
            .contains("W: the new session could not confirm the definition ("),
        "{}",
        done.exit.stderr
    );
}

#[test]
fn a_repository_that_forbids_a_class_stops_before_any_class_exists() {
    let (kind, xml, name, hash) = FIXTURES[0];
    let mut case = Case::new(kind, name, fixture_reply(xml, hash));

    case.namespace = Some("N");

    let done = case.go();

    assert_eq!(done.exit.code, 2);
    assert_eq!(
        done.exit.stderr,
        "STOP: read DTEL needs a temporary class; repository changes are not allowed on \
         DEV/100 (customer namespace /0CUST/ is not modifiable; TRNSPACE EDITFLAG N)"
    );
    assert_eq!(done.creates(), 0);
    assert_eq!(done.sap.borrow().posts, 0);
    assert!(done.file().is_none());
    assert!(
        done.exit
            .stdout
            .starts_with("RUNNER: preflight T000 CCCATEGORY=C"),
        "{}",
        done.exit.stdout
    );
}

#[test]
fn an_adt_session_without_state_stops_with_the_one_text_when_adt_is_pinned() {
    let (kind, xml, name, hash) = FIXTURES[0];
    let mut case = Case::new(kind, name, fixture_reply(xml, hash));

    case.sap = sap(false, PRESENT);
    case.extra = vec!["--backend", "adt"];

    let done = case.go();

    assert_eq!(done.exit.code, 2);
    assert_eq!(
        done.exit.stderr,
        "STOP: ADT HTTP session is stateless on this release; the temporary runner class needs \
         a stateful session (use the RFC path)"
    );
    assert_eq!(done.creates(), 0);
}

#[test]
fn an_adt_session_without_state_reads_over_rfc_when_nothing_is_pinned() {
    let (kind, xml, name, hash) = FIXTURES[0];
    let mut case = Case::new(kind, name, fixture_reply(xml, hash));

    case.sap = sap(false, PRESENT);
    case.extra.clear();
    case.ping = Some(Err(TransportError::PreSendConnectivity(
        "no RFC logon in this test".to_owned(),
    )));

    let done = case.go();

    assert_eq!(done.exit.code, 0, "{}", done.exit.stderr);
    assert_eq!(done.file().as_deref(), Some(xml));
    runner_line(&done.exit.stdout, "sadt");
    assert_eq!(
        done.exit.stderr,
        format!(
            "NOTE: read {kind} over RFC is not available (the RFC logon failed); using the \
             temporary class\nNOTE: ADT HTTP is stateless on this release; the RFC path is used"
        )
    );
    assert_clean(&done);
}

// ---- cleanup and signals ----------------------------------------------------------------------------

#[test]
fn a_class_that_stays_is_exit_1_although_the_read_succeeded() {
    let (kind, xml, name, hash) = FIXTURES[0];
    let case = Case::new(kind, name, fixture_reply(xml, hash));

    case.sap.borrow_mut().failing_deletes = 100;

    let done = case.go();
    let left: Vec<String> = done.sap.borrow().classes.keys().cloned().collect();

    assert_eq!(left.len(), 1);
    assert_eq!(done.exit.code, 1);
    // The read itself stands: the file is there and the output is the read output.
    assert_eq!(done.file().as_deref(), Some(xml));
    assert!(
        done.exit
            .stdout
            .contains(&format!("\n{} lines -> ", rows_of(xml).len())),
        "{}",
        done.exit.stdout
    );
    assert!(
        done.exit.stderr.contains(&format!(
            "RUNNER_LEFTOVER: {0}\nabapreach delete --simulate CLAS:{0} --plan <FILE> --conn \
             DEV_100\nabapreach delete CLAS:{0} --plan <FILE> --conn DEV_100",
            left[0]
        )),
        "{}",
        done.exit.stderr
    );
}

#[test]
fn ctrl_c_before_the_run_deletes_nothing_and_exits_130() {
    let (kind, xml, name, hash) = FIXTURES[0];
    let case = Case::new(kind, name, fixture_reply(xml, hash));

    case.cancel.set();

    let done = case.go();

    assert_eq!(done.exit.code, 130);
    assert_eq!(done.creates(), 0);
    assert!(done.file().is_none());
    assert_eq!(done.adt_opens + done.rfc_opens, 0);
    assert!(
        done.exit
            .stderr
            .contains("CANCELED: interrupted before the classrun POST; nothing ran"),
        "{}",
        done.exit.stderr
    );
}

#[test]
fn ctrl_c_after_the_post_exits_130_and_removes_the_class() {
    let (kind, xml, name, hash) = FIXTURES[0];
    let case = Case::new(kind, name, fixture_reply(xml, hash));
    let cancel = case.cancel.clone();

    case.sap.borrow_mut().on_post = Some(Box::new(move || cancel.set()));

    let done = case.go();

    assert_eq!(done.exit.code, 130);
    assert_eq!(done.sap.borrow().posts, 1);
    assert_clean(&done);
}

// ---- routing ----------------------------------------------------------------------------------------

#[test]
fn a_connection_that_cannot_be_opened_falls_back_to_rfc_before_anything_is_written() {
    let (kind, xml, name, hash) = FIXTURES[0];
    let mut case = Case::new(kind, name, fixture_reply(xml, hash));

    case.adt_failure = Some(TransportError::PreSendConnectivity("no route".to_owned()));
    case.extra.clear();
    case.ping = Some(Err(TransportError::PreSendConnectivity(
        "no RFC logon in this test".to_owned(),
    )));

    let done = case.go();

    assert_eq!(done.exit.code, 0, "{}", done.exit.stderr);
    assert_eq!(done.file().as_deref(), Some(xml));
    runner_line(&done.exit.stdout, "sadt");
    assert_eq!(
        done.exit.stderr,
        format!(
            "NOTE: read {kind} over RFC is not available (the RFC logon failed); using the \
             temporary class\nNOTE: pre-send connectivity failure: no route\nNOTE: ADT HTTP \
             failed before anything was written; falling back to RFC SADT"
        ),
        "{}",
        done.exit.stderr
    );
}

#[test]
fn a_pinned_backend_does_not_fall_back() {
    let (kind, xml, name, hash) = FIXTURES[0];
    let mut case = Case::new(kind, name, fixture_reply(xml, hash));

    case.adt_failure = Some(TransportError::PreSendConnectivity("no route".to_owned()));
    case.extra = vec!["--backend", "adt"];

    let done = case.go();

    assert_eq!(done.exit.code, 1);
    assert_eq!(done.rfc_opens, 0);
    assert!(done.exit.stderr.contains("ERROR: "), "{}", done.exit.stderr);
    assert!(done.file().is_none());
}

#[test]
fn the_directory_of_the_output_is_not_touched_by_a_failed_read() {
    let done = Case::new("DTEL", "ZMISSING", Rc::new(|_| PostReply::Lost)).go();
    let entries: Vec<_> = fs::read_dir(done.directory.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();

    assert_eq!(entries, ["connections.json"]);
}

// ---- one reader over one class ------------------------------------------------------------------
thread_local! {
    static READER_ANNOUNCED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}
fn record_announcement(line: &str) {
    READER_ANNOUNCED.with(|seen| seen.borrow_mut().push(line.to_owned()));
}
fn quiet_announcement(_: &str) {}
fn reader_opener(sap: Shared, script: Script) -> impl FnMut() -> Opened {
    move || {
        Ok(Box::new(Responder {
            inner: http_session(&sap)?,
            sap: sap.clone(),
            script: script.clone(),
            namespace: None,
            fail_requests: None,
        }))
    }
}
/// A script that hands every POST its index and nonce.
fn counted_script(build: impl Fn(usize, &str) -> PostReply + 'static) -> Script {
    let count = Cell::new(0usize);
    Rc::new(move |nonce| {
        let index = count.get();
        count.set(index + 1);
        build(index, nonce)
    })
}
fn reader_creates(sap: &Shared) -> usize {
    sap.borrow()
        .log
        .iter()
        .filter(|(_, line)| line == "POST /sap/bc/adt/oo/classes")
        .count()
}
fn with_reader<T>(
    open: impl FnMut() -> Opened,
    announce: fn(&str),
    body: impl FnOnce(&mut RunnerReader<'_>) -> T,
) -> (T, Vec<String>, bool) {
    let connection = Connection::test_insecure();
    let cancel = CancelFlag::new();
    let mut open = open;
    let mut reader = RunnerReader::new(
        &connection,
        BackendKind::AdtHttp,
        &mut open,
        &cancel,
        announce,
    );
    let outcome = body(&mut reader);
    let (notes, left) = reader.close();
    (outcome, notes, left)
}
#[test]
fn runner_reader_reads_several_objects_with_one_class_and_removes_it() {
    let sap = sap(true, PRESENT);
    let replies = [
        fixture_reply(FIXTURES[0].1, FIXTURES[0].3),
        fixture_reply(FIXTURES[2].1, FIXTURES[2].3),
        fixture_reply(TEXT_XML, TEXT_HASH),
    ];
    let script = counted_script(move |index, nonce| replies[index](nonce));
    let reads = [
        (Kind::Dtel, "ZDTEL", None, FIXTURES[0].1, FIXTURES[0].3),
        (Kind::Tabl, "ZTABL", None, FIXTURES[2].1, FIXTURES[2].3),
        (Kind::Text, "ZPROG", Some(Owner::Prog), TEXT_XML, TEXT_HASH),
    ];
    let (results, notes, left) = with_reader(
        reader_opener(sap.clone(), script),
        quiet_announcement,
        |reader| {
            reads.map(|(kind, name, owner, xml, hash)| {
                (kind, name, xml, hash, reader.read(kind, name, owner))
            })
        },
    );
    for (kind, name, xml, hash, result) in results {
        assert_eq!(
            result,
            RunnerRead::Read {
                lines: rows_of(xml),
                hash: hash.to_owned(),
            },
            "{kind:?} {name}"
        );
    }
    assert_eq!(
        reader_creates(&sap),
        1,
        "one temporary class for every read"
    );
    assert_eq!(sap.borrow().posts, 3);
    assert!(!left, "the close removed the class: {notes:?}");
    assert!(sap.borrow().classes.is_empty(), "no class after close");
}
#[test]
fn runner_reader_records_a_failed_object_and_reads_the_next() {
    let sap = sap(true, PRESENT);
    let dtel = FIXTURES[0].1;
    let script = counted_script(move |index, nonce| {
        PostReply::Output(match index {
            0 => run_output(
                nonce,
                &[message("E", "DTEL ZMISS active version not found")],
                "NOT_FOUND",
            ),
            1 => ok_run(nonce, &rows_of(dtel), WRONG_HASH),
            _ => ok_run(nonce, &dirty(&rows_of(dtel)), FIXTURES[0].3),
        })
    });
    let (results, _, left) = with_reader(
        reader_opener(sap.clone(), script),
        quiet_announcement,
        |reader| {
            [
                reader.read(Kind::Dtel, "ZMISS", None),
                reader.read(Kind::Dtel, "ZDTEL", None),
                reader.read(Kind::Dtel, "ZDTEL", None),
            ]
        },
    );
    assert_eq!(
        results[0],
        RunnerRead::Failed(
            "read DTEL ZMISS: NOT_FOUND (DTEL ZMISS active version not found)".to_owned()
        )
    );
    assert_eq!(
        results[1],
        RunnerRead::Failed(
            "read DTEL ZDTEL: the client hash differs from the runner hash \
             (normalization rules out of sync); nothing was written"
                .to_owned()
        )
    );
    assert_eq!(
        results[2],
        RunnerRead::Read {
            lines: rows_of(dtel),
            hash: FIXTURES[0].3.to_owned(),
        }
    );
    assert_eq!(reader_creates(&sap), 1, "one class for all three reads");
    assert!(!left);
    assert!(sap.borrow().classes.is_empty());
}
#[test]
fn runner_reader_sends_nothing_after_an_uncertain_run() {
    let sap = sap(true, PRESENT);
    let script: Script = Rc::new(|_| PostReply::Lost);
    READER_ANNOUNCED.with(|seen| seen.borrow_mut().clear());
    let (outcome, notes, left) = with_reader(
        reader_opener(sap.clone(), script),
        record_announcement,
        |reader| {
            let first = reader.read(Kind::Dtel, "ZDTEL", None);
            let requests = sap.borrow().log.len();
            let posts = sap.borrow().posts;
            let next = reader.read(Kind::Tabl, "ZTABL", None);
            (
                first,
                next,
                requests,
                posts,
                sap.borrow().posts,
                sap.borrow().log.len(),
            )
        },
    );
    let (first, next, requests, posts, posts_after, requests_after) = outcome;
    assert!(
        matches!(&first, RunnerRead::Failed(text) if text.starts_with(
            "read DTEL ZDTEL: the runner status is uncertain ("
        ) && text.ends_with("; nothing was written; run the read again")),
        "{first:?}"
    );
    assert_eq!(
        next,
        RunnerRead::Failed("not read: the runner reads stopped at DTEL ZDTEL".to_owned())
    );
    assert_eq!(posts_after, posts, "the stopped reader sends no POST");
    assert_eq!(requests_after, requests, "the stopped reader sends nothing");
    let announced: Vec<String> = READER_ANNOUNCED.with(|seen| seen.borrow().clone());
    let reports: Vec<&String> = announced
        .iter()
        .filter(|line| line.starts_with("RUNNER_LEFTOVER: "))
        .collect();
    let name = sap
        .borrow()
        .classes
        .keys()
        .next()
        .expect("the retired class stays")
        .clone();
    assert!(left, "the close answers that a class stayed");
    assert_eq!(sap.borrow().classes.len(), 1);
    assert!(
        notes.iter().all(|line| !line.contains("RUNNER_LEFTOVER")),
        "no leftover text in the returned lines: {notes:?}"
    );
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert!(
        reports[0].starts_with(&format!("RUNNER_LEFTOVER: {name}")),
        "{reports:?}"
    );
}
#[test]
fn runner_reader_ends_when_no_session_opens() {
    for (error, class) in [
        (
            TransportError::Authorization("HTTP 401".to_owned()),
            Failure::Authorization,
        ),
        (
            TransportError::PreSendConnectivity("no route".to_owned()),
            Failure::PreSendConnectivity,
        ),
    ] {
        let message = error.to_string();
        let (result, _, left) = with_reader(
            move || -> Opened { Err(error.clone()) },
            quiet_announcement,
            |reader| reader.read(Kind::Dtel, "ZDTEL", None),
        );
        match result {
            RunnerRead::End(error) => {
                assert_eq!(error.failure, class);
                assert_eq!(error.message, message);
                assert!(!error.stop);
            }
            other => panic!("expected End with {class:?}, got {other:?}"),
        }
        assert!(!left);
    }
    let sap = sap(false, PRESENT);
    let script: Script = Rc::new(|_| PostReply::Lost);
    let (result, _, left) = with_reader(
        reader_opener(sap.clone(), script),
        quiet_announcement,
        |reader| reader.read(Kind::Dtel, "ZDTEL", None),
    );
    match result {
        RunnerRead::End(error) => {
            assert_eq!(error.failure, Failure::CapabilityUnavailable);
            assert_eq!(error.message, STATELESS);
            assert!(error.stop);
        }
        other => panic!("expected the stateless End, got {other:?}"),
    }
    assert_eq!(reader_creates(&sap), 0, "no class for a stateless session");
    assert!(!left);
    assert!(sap.borrow().classes.is_empty());
}

// ---- MCP reads -------------------------------------------------------------------------------------

const MCP_OFF: &str = r#"{"mcp_write":"off"}"#;
const MCP_TOKEN: &str = r#"{"mcp_write":"token"}"#;
const MCP_WRITE_OFF: &str = r#"{"mcp_write":"token","write":"off"}"#;

fn no_route() -> Option<Result<(), TransportError>> {
    Some(Err(TransportError::PreSendConnectivity("no route".into())))
}

fn mcp_read(
    policies: &str,
    rfc: bool,
    kind: &str,
    name: &str,
    script: Script,
    ping: Option<Result<(), TransportError>>,
) -> (ToolResult, Fake) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("connections.json");
    let rfc = [r#","rfc":{"ashost":"example.com","sysnr":"00"}"#, ""][usize::from(!rfc)];
    let config = format!(
        r#"{{"servers":[{{"systemId":"DEV","host":"example.com","port":443,"clients":["100"]{rfc},"policies":{policies}}}]}}"#
    );
    fs::write(&path, config).unwrap();
    let env = BTreeMap::from([
        ("ABAP_CONNECTIONS".to_owned(), path.display().to_string()),
        ("DEV_100_USER".to_owned(), "user".to_owned()),
        ("DEV_100_PASS".to_owned(), "secret-pw".to_owned()),
    ]);
    let mut fake = Fake {
        sap: sap(true, PRESENT),
        script,
        cancel: CancelFlag::new(),
        namespace: None,
        adt_failure: None,
        adt_requests_failure: None,
        rfc_requests_failure: None,
        adt_opens: 0,
        rfc_opens: 0,
        languages: Vec::new(),
        ping,
        stub_release: None,
        stub_masterlang: None,
        trace: Rc::default(),
        write_out_on_adt_open: None,
    };
    let config = Config::load(ConfigPaths::from_env(&env).unwrap(), &env).unwrap();
    let arguments = serde_json::json!({"conn": "DEV_100", "type": kind, "name": name});
    let result = McpTools::new(ReadTools::new(config, env, &mut fake), TokenGate::default())
        .call("abap_read_source", arguments.as_object().unwrap());
    (result, fake)
}

#[test]
fn mcp_reads_doma_and_tabl_over_rfc_without_a_class() {
    for (kind, name) in [(Kind::Doma, "ZDOMA"), (Kind::Tabl, "ZTABL")] {
        let (rows, hash) = rfc_fixture(kind, name);
        for p in [MCP_OFF, MCP_WRITE_OFF, MCP_TOKEN] {
            let (result, fake) = mcp_read(p, true, kind.token(), name, no_class(), Some(Ok(())));
            let text = &result.text;
            assert!(!result.is_error, "{p}: {text}");
            assert_eq!(result.structured["status"], "ACTIVE");
            assert_eq!(result.structured["source"], rows.join("\n"));
            assert_eq!(result.structured["hash"], hash);
            assert!(text.contains(&format!("{} lines", rows.len())), "{text}");
            assert!(text.contains("package $TMP"), "{text}");
            assert!(text.contains(&format!("hash {hash}")), "{text}");
            assert!(!text.contains("RUNNER:") && result.structured.get("plan_token").is_none());
            assert_eq!(fake.sap.borrow().posts + fake.sap.borrow().classes.len(), 0);
        }
    }
}

#[test]
fn mcp_reads_dtel_and_ttyp_over_rfc_without_a_class() {
    for (kind, name) in [(Kind::Dtel, "ZDTEL"), (Kind::Ttyp, "ZTTYP")] {
        let (rows, hash) = rfc_fixture(kind, name);
        for p in [MCP_OFF, MCP_WRITE_OFF] {
            let (result, fake) = mcp_read(p, true, kind.token(), name, no_class(), Some(Ok(())));
            let text = &result.text;
            assert!(!result.is_error, "{p}: {text}");
            assert_eq!(result.structured["status"], "ACTIVE");
            assert_eq!(result.structured["source"], rows.join("\n"));
            assert_eq!(result.structured["hash"], hash);
            assert!(text.contains(&format!("{} lines", rows.len())), "{text}");
            assert!(text.contains("package $TMP"), "{text}");
            assert!(text.contains(&format!("hash {hash}")), "{text}");
            assert!(!text.contains("RUNNER:") && result.structured.get("plan_token").is_none());
            assert_eq!(fake.sap.borrow().posts + fake.sap.borrow().classes.len(), 0);
        }
    }
}

#[test]
fn mcp_guarded_read_stops_when_the_reader_is_unavailable() {
    for (p, kind, name) in [(MCP_OFF, "DOMA", "ZDOMA"), (MCP_WRITE_OFF, "TABL", "ZTABL")] {
        let (result, fake) = mcp_read(p, true, kind, name, no_class(), no_route());
        let stop = if p == MCP_OFF {
            format!("STOP: reading {kind} needs a temporary class; mcp_write is off for DEV_100")
        } else {
            format!("STOP: read {kind} is refused for DEV_100 (policy write: off)")
        };
        let text = format!(
            "NOTE: read {kind} over RFC is not available (the RFC logon failed); using the temporary class\n{stop}"
        );
        assert!(result.is_error && result.text == text);
        assert_eq!(result.structured["exit"], 2);
        assert!(result.structured["status"].is_null());
        assert_eq!(result.structured["output"], "");
        assert_eq!(result.structured["notes"], text);
        assert_eq!(result.structured["message"], text);
        assert_eq!(fake.sap.borrow().posts + fake.sap.borrow().classes.len(), 0);
        assert_eq!(&fake.trace.events.borrow()[..], ["ping"]);
    }
    let (result, fake) = mcp_read(MCP_OFF, false, "TABL", "ZTABL", no_class(), None);
    let text = "STOP: reading TABL needs a temporary class; mcp_write is off for DEV_100";
    assert!(result.is_error && result.text == text);
    assert_eq!(result.structured, serde_json::json!({"message": text}));
    assert_eq!(fake.sap.borrow().posts + fake.sap.borrow().classes.len(), 0);
    assert!(fake.trace.events.borrow().is_empty());
}

#[test]
fn mcp_unguarded_read_falls_back_to_the_class() {
    let (kind, xml, name, hash) = FIXTURES[1];
    let script = fixture_reply(xml, hash);
    let (result, fake) = mcp_read(MCP_TOKEN, true, kind, name, script, no_route());
    let note = "NOTE: read DOMA over RFC is not available (the RFC logon failed); using the temporary class";
    assert!(!result.is_error && result.structured["exit"] == 0);
    assert_eq!(result.structured["status"], "ACTIVE");
    assert_eq!(result.structured["source"], rows_of(xml).join("\n"));
    assert_eq!(result.structured["hash"], hash);
    assert_eq!(result.structured["notes"], note);
    let runner = result.text.find("RUNNER: YCL_ABAPREACH_RUN_").unwrap();
    assert!(runner < result.text.find(note).unwrap(), "{}", result.text);
    assert_eq!(fake.sap.borrow().posts, 1);
    assert_eq!(fake.sap.borrow().classes.len(), 0);
}

#[test]
fn mcp_refused_logon_opens_nothing_more() {
    let error = "ERROR: authorization failed: HTTP 401";
    let ping = Some(Err(TransportError::Authorization("HTTP 401".to_owned())));
    let (result, fake) = mcp_read(MCP_OFF, true, "DOMA", "ZDOMA", no_class(), ping);
    assert!(result.is_error && result.text == error);
    assert_eq!(result.structured["exit"], 1);
    assert!(result.structured["status"].is_null());
    assert_eq!(result.structured["output"], "");
    assert_eq!(result.structured["notes"], error);
    assert_eq!(result.structured["message"], error);
    assert_eq!(fake.sap.borrow().posts + fake.sap.borrow().classes.len(), 0);
    assert_eq!(&fake.trace.events.borrow()[..], ["ping"]);
}

#[test]
fn mcp_reads_a_text_pool_over_rfc_with_mcp_write_off() {
    let long = "ZPROG_TEXT_POOL_WITH_LONG_NM";
    let (rows, hash) = rfc_fixture(Kind::Text, long);
    let (result, fake) = mcp_read(MCP_OFF, true, "TEXT", long, no_class(), Some(Ok(())));

    assert!(!result.is_error, "{}", result.text);
    assert_eq!(result.structured["source"], rows.join("\n"));
    assert_eq!(result.structured["hash"], hash);
    assert_eq!(fake.sap.borrow().posts + fake.sap.borrow().classes.len(), 0);

    let (result, fake) = mcp_read(MCP_OFF, true, "TEXT", "ZPROG", no_class(), Some(Ok(())));
    let note = "NOTE: read TEXT over RFC is not available (more than one owner of that name); \
                using the temporary class";
    let stop = "STOP: reading TEXT needs a temporary class; mcp_write is off for DEV_100";
    let text = format!("{note}\n{stop}");

    assert!(result.is_error && result.text == text && result.structured["exit"] == 2);
    assert_eq!(fake.sap.borrow().posts + fake.sap.borrow().classes.len(), 0);
}
