//! Rust-side validation and the encoded payload document of the DDIC and `TRAN` runner.
//!
//! The classrun endpoint has no input, so every value of an operation travels inside the
//! generated class source. The generator emits only constant template lines plus the lines made
//! here, and these lines hold nothing but base64 characters: no quote, backslash, brace,
//! backtick, or newline can reach the code. `encode` validates every value first (it runs before
//! any connection); the class re-validates after decoding. The decoded document is UTF-8 text of
//! `KEY=VALUE` lines.

use crate::adt::reference_text;
use crate::cli::{AlvColumns, AlvMode, Owner};
use crate::hash::{MAX_LINE, local_source_lines, normalize, validate_name_within};
use quick_xml::events::Event;
use quick_xml::{Reader, XmlVersion};
use std::collections::BTreeSet;

/// Final file size limit (M6 Task 6): proven over ADT HTTP up to a 1 MiB payload.
pub const MAX_XML_BYTES: usize = 256 * 1024;

/// Width of one literal line of the encoded document.
const LINE_WIDTH: usize = 200;
const MAX_PACKAGE: usize = 30;
const MAX_TR: usize = 20;
const MAX_TRAN_TEXT: usize = 36;
const MAX_REPORT: usize = 40;
const BATCH_TYPES: [&str; 10] = [
    "PROG", "FUNC", "CLAS", "INTF", "FUGR", "TRAN", "TTYP", "TABL", "DTEL", "DOMA",
];
const DTD_MESSAGE: &str = "XML file must not declare a DTD or entity (<!DOCTYPE, <!ENTITY)";
const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Read,
    Simulate,
    Deploy,
    CreateSim,
    Create,
    DeleteSim,
    Delete,
}

impl Mode {
    fn token(self) -> &'static str {
        match self {
            Self::Read => "READ",
            Self::Simulate => "SIMULATE",
            Self::Deploy => "DEPLOY",
            Self::CreateSim => "CREATE_SIM",
            Self::Create => "CREATE",
            Self::DeleteSim => "DELETE_SIM",
            Self::Delete => "DELETE",
        }
    }

    fn takes_xml(self) -> bool {
        matches!(
            self,
            Self::Simulate | Self::Deploy | Self::CreateSim | Self::Create
        )
    }

    fn creates(self) -> bool {
        matches!(self, Self::CreateSim | Self::Create)
    }

    fn deletes(self) -> bool {
        matches!(self, Self::DeleteSim | Self::Delete)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Dtel,
    Doma,
    Tabl,
    Ttyp,
    Tran,
    /// The text pool of a program, class or function group; `read` and `deploy`.
    Text,
}

impl Kind {
    pub fn token(self) -> &'static str {
        match self {
            Self::Dtel => "DTEL",
            Self::Doma => "DOMA",
            Self::Tabl => "TABL",
            Self::Ttyp => "TTYP",
            Self::Tran => "TRAN",
            Self::Text => "TEXT",
        }
    }

    pub fn max_name(self) -> usize {
        match self {
            Self::Tran => 20,
            // The longest owner is a program.
            Self::Text => 40,
            _ => 30,
        }
    }

    /// The record element of the abapGit-like XML and its element that names the object.
    fn xml_names(self) -> (&'static str, &'static str) {
        match self {
            Self::Dtel => ("DD04V", "ROLLNAME"),
            Self::Doma => ("DD01V", "DOMNAME"),
            Self::Tabl => ("DD02V", "TABNAME"),
            Self::Ttyp => ("DD40V", "TYPENAME"),
            // A TEXT file is not scanned.
            Self::Tran | Self::Text => ("", ""),
        }
    }
}

/// Everything one runner operation carries. `nonce` is 32 upper-case hex digits (128 bits).
#[derive(Clone, Debug)]
pub struct Request<'a> {
    pub mode: Mode,
    pub kind: Kind,
    pub name: &'a str,
    pub nonce: &'a str,
    pub package: Option<&'a str>,
    pub tr: Option<&'a str>,
    pub base: Option<&'a str>,
    pub plan: Option<&'a str>,
    /// `TRAN` only: the report the transaction starts.
    pub report: Option<&'a str>,
    /// `TRAN`: the transaction text. DDIC: optional, must equal the description in the XML.
    pub text: Option<&'a str>,
    /// Delete only: every `(type, name)` of the batch, for the `Batch order` check.
    pub batch: &'a [(&'a str, &'a str)],
    /// The text of the XML file of a DDIC object.
    pub xml: Option<&'a str>,
    /// Read, simulate and deploy of `TEXT` only: the owner of the text pool, when the name is ambiguous.
    pub owner: Option<Owner>,
}

impl<'a> Request<'a> {
    pub fn new(mode: Mode, kind: Kind, name: &'a str, nonce: &'a str) -> Self {
        Self {
            mode,
            kind,
            name,
            nonce,
            package: None,
            tr: None,
            base: None,
            plan: None,
            report: None,
            text: None,
            batch: &[],
            xml: None,
            owner: None,
        }
    }
}

/// Validates the request and returns the lines of the encoded payload document: base64 only, at
/// most 200 characters each. An `Err` is a STOP with exit 2 and means no connection was made.
pub fn encode(request: &Request<'_>) -> Result<Vec<String>, String> {
    let (mode, kind) = (request.mode, request.kind);
    let tran = kind == Kind::Tran;

    if tran && matches!(mode, Mode::Simulate | Mode::Deploy) {
        return Err("TRAN has no deploy; use create or delete".to_owned());
    }

    let name = object_name(request.name, kind.max_name(), mode != Mode::Read)?;
    let nonce = nonce(request.nonce)?;
    let owner = applies(
        "--owner",
        request.owner.map(Owner::token),
        kind == Kind::Text,
        false,
    )?;
    let package = applies("--package", request.package, mode.creates(), false)?
        .map(|value| {
            token("--package", value, MAX_PACKAGE, "A-Z 0-9 _ $ /", |c| {
                c.is_ascii_uppercase() || c.is_ascii_digit() || matches!(c, '_' | '$' | '/')
            })
        })
        .transpose()?;
    // The deploy simulate of a text pool resolves no request; every other mode that plans or
    // writes one takes it.
    let takes_tr = mode != Mode::Read && (kind != Kind::Text || mode != Mode::Simulate);
    let tr = applies("--tr", request.tr, takes_tr, false)?
        .map(|value| {
            token("--tr", value, MAX_TR, "A-Z 0-9", |c| {
                c.is_ascii_uppercase() || c.is_ascii_digit()
            })
        })
        .transpose()?;
    let base = applies(
        "--base",
        request.base,
        matches!(mode, Mode::Simulate | Mode::Deploy),
        mode == Mode::Deploy,
    )?
    .map(|value| hash("--base", value))
    .transpose()?;
    let plan = applies("plan hash", request.plan, mode == Mode::Delete, true)?
        .map(|value| hash("plan hash", value))
        .transpose()?;
    let report = applies("--prog", request.report, tran && mode.creates(), true)?
        .map(|value| object_name(value, MAX_REPORT, true))
        .transpose()?;
    // A TRAN text is the transaction text; a DDIC text only has to agree with the XML.
    let text = applies(
        "--text",
        request.text,
        if tran {
            mode.creates()
        } else {
            mode.takes_xml()
        },
        tran,
    )?;
    let batch = batch(request.batch, mode.deletes())?;
    let rows = applies("XML file", request.xml, mode.takes_xml() && !tran, !tran)?
        .map(|xml| xml_rows(xml, kind, &name, text.filter(|_| !tran)))
        .transpose()?;
    let text = text.filter(|_| tran).map(tran_text).transpose()?;

    let mut lines = vec![
        "FORMAT=1".to_owned(),
        format!("NONCE={nonce}"),
        format!("MODE={}", mode.token()),
        format!("TYPE={}", kind.token()),
        format!("NAME={name}"),
    ];
    let optional = [
        ("PACKAGE", package),
        ("TR", tr),
        ("BASE", base),
        ("PLAN", plan),
        ("REPORT", report),
        ("TEXT", text),
        ("OWNER", owner.map(str::to_owned)),
    ];

    lines.extend(
        optional
            .into_iter()
            .filter_map(|(key, value)| value.map(|value| format!("{key}={value}"))),
    );
    lines.extend(batch.into_iter().map(|entry| format!("BATCH={entry}")));

    if let Some(rows) = rows {
        lines.push(format!("XMLROWS={}", rows.len()));
        lines.extend(rows.into_iter().map(|row| format!("XML={row}")));
    }

    let mut document = lines.join("\n");
    document.push('\n');

    Ok(wrap(&base64(document.as_bytes())))
}

/// The longest logon user name (`SY-UNAME`).
const MAX_USER: usize = 12;
/// The most `PARAM` lines of a `RUN_PROG` payload.
pub const MAX_RUN_PARAMS: usize = 50;
/// The widest value of a `PARAM`: the length of `RSPARAMS-LOW`.
const MAX_PARAM_VALUE: usize = 45;
/// The most output bytes a run may ask the runner to emit: the parse cap of the protocol less
/// one MiB of headroom for the closing lines and the framing of the classrun reply.
pub const MAX_RUN_OUTPUT: u64 = 7 << 20;

/// What a run mode (`run PROG`, `run SNIPPET`) carries. A snippet is code, so it is not here: it
/// stands in the class source itself and its payload has no object.
#[derive(Clone, Debug)]
pub struct RunRequest<'a> {
    pub nonce: &'a str,
    /// The logon user; the class refuses a run by another user.
    pub user: &'a str,
    /// UTC `YYYYMMDDHHMMSS` after which the class refuses to run.
    pub expires: &'a str,
    /// The most bytes the class emits (the runner's own cut line comes before this).
    pub max_bytes: u64,
    /// `Some` for `RUN_PROG`, `None` for `RUN_SNIPPET`.
    pub prog: Option<RunProg<'a>>,
}

/// The `RUN_PROG` part of a run payload.
#[derive(Clone, Debug)]
pub struct RunProg<'a> {
    pub report: &'a str,
    /// The active source hash of the simulate; the class compares it right before `SUBMIT`.
    pub base: &'a str,
    pub params: &'a [(String, String)],
    pub variant: Option<&'a str>,
    pub alv: AlvMode,
    pub alv_columns: AlvColumns,
}

/// Validates a run request and returns the encoded payload lines, like [`encode`]. An `Err` is a
/// STOP with exit 2 and means no connection was made.
pub fn encode_run(request: &RunRequest<'_>) -> Result<Vec<String>, String> {
    let nonce = nonce(request.nonce)?;
    let user = logon_user(request.user)?;
    let expires = expiry(request.expires)?;

    if request.max_bytes == 0 || request.max_bytes > MAX_RUN_OUTPUT {
        return Err(format!(
            "the output limit must be 1 to {MAX_RUN_OUTPUT} bytes: {}",
            request.max_bytes
        ));
    }

    let mode = if request.prog.is_some() {
        "RUN_PROG"
    } else {
        "RUN_SNIPPET"
    };
    let mut lines = vec![
        "FORMAT=1".to_owned(),
        format!("NONCE={nonce}"),
        format!("MODE={mode}"),
        format!("USER={user}"),
        format!("EXPIRES={expires}"),
        format!("MAXBYTES={}", request.max_bytes),
    ];

    if let Some(prog) = &request.prog {
        let report = object_name(prog.report, MAX_REPORT, false)?;
        let base = hash("--base", prog.base)?;

        if prog.params.len() > MAX_RUN_PARAMS {
            return Err(format!("at most {MAX_RUN_PARAMS} parameters are allowed"));
        }

        lines.push(format!("REPORT={report}"));
        lines.push(format!("BASE={base}"));

        for (name, value) in prog.params {
            lines.push(format!("PARAM={}", run_param(name, value)?));
        }

        if let Some(variant) = prog.variant {
            lines.push(format!("VARIANT={}", run_variant(variant)?));
        }

        lines.push(format!("ALV={}", prog.alv.token()));
        lines.push(format!("ALVCOLS={}", prog.alv_columns.token()));
    }

    let mut document = lines.join("\n");
    document.push('\n');

    Ok(wrap(&base64(document.as_bytes())))
}

fn logon_user(value: &str) -> Result<String, String> {
    token(
        "logon user",
        value,
        MAX_USER,
        "A-Z 0-9 _ # $ & @ . / -",
        |c| c.is_ascii_uppercase() || c.is_ascii_digit() || "_#$&@./-".contains(c),
    )
}

fn expiry(value: &str) -> Result<&str, String> {
    if value.len() != 14 || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!(
            "the run expiry must be 14 digits YYYYMMDDHHMMSS: {:?}",
            value
        ));
    }

    Ok(value)
}

/// One message of an `MSAG` run payload: its three-digit number and its text.
#[derive(Clone, Copy, Debug)]
pub struct MsagMessage<'a> {
    pub number: &'a str,
    pub text: &'a str,
}

/// What the `MSAG` runner mode carries: the class, its master language, package, optional request
/// and the messages to write.
#[derive(Clone, Debug)]
pub struct MsagRequest<'a> {
    pub nonce: &'a str,
    /// The logon user; the class refuses a run by another user.
    pub user: &'a str,
    /// UTC `YYYYMMDDHHMMSS` after which the class refuses to run.
    pub expires: &'a str,
    pub name: &'a str,
    /// The one-character master language key.
    pub language: &'a str,
    pub package: &'a str,
    pub tr: Option<&'a str>,
    pub messages: &'a [MsagMessage<'a>],
}

/// The text of one message fits `T100-TEXT`.
const MAX_MSAG_TEXT: usize = 73;

/// Validates an `MSAG` run request and returns the encoded payload lines, like [`encode`]. An
/// `Err` is a STOP with exit 2 and means no connection was made.
pub fn encode_msag(request: &MsagRequest<'_>) -> Result<Vec<String>, String> {
    let nonce = nonce(request.nonce)?;
    let user = logon_user(request.user)?;
    let expires = expiry(request.expires)?;
    let name = object_name(request.name, 20, true)?;
    let language = request.language;

    if language.is_empty()
        || language.chars().count() > 1
        || !language
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    {
        return Err(format!(
            "master language must be 1 to 1 characters of A-Z 0-9: {language:?}"
        ));
    }
    let package = token(
        "--package",
        request.package,
        MAX_PACKAGE,
        "A-Z 0-9 _ $ /",
        |c| c.is_ascii_uppercase() || c.is_ascii_digit() || matches!(c, '_' | '$' | '/'),
    )?;
    let tr = request
        .tr
        .map(|value| {
            token("--tr", value, MAX_TR, "A-Z 0-9", |c| {
                c.is_ascii_uppercase() || c.is_ascii_digit()
            })
        })
        .transpose()?;

    if request.messages.is_empty() {
        return Err("an MSAG payload needs at least one message".to_owned());
    }

    let mut seen = BTreeSet::new();
    let mut lines = vec![
        "FORMAT=1".to_owned(),
        format!("NONCE={nonce}"),
        "MODE=MSAG".to_owned(),
        format!("USER={user}"),
        format!("EXPIRES={expires}"),
        format!("NAME={name}"),
        format!("LANG={language}"),
        format!("PACKAGE={package}"),
    ];

    if let Some(tr) = tr {
        lines.push(format!("TR={tr}"));
    }

    for message in request.messages {
        if message.number.len() != 3 || !message.number.bytes().all(|b| b.is_ascii_digit()) {
            return Err(format!(
                "message number must be 3 digits: {:?}",
                message.number
            ));
        }

        if !seen.insert(message.number) {
            return Err(format!(
                "message number {} appears more than once",
                message.number
            ));
        }

        if message.text.is_empty() {
            return Err(format!("message {} has an empty text", message.number));
        }

        if message.text.encode_utf16().count() > MAX_MSAG_TEXT {
            return Err(format!(
                "message {} is over {MAX_MSAG_TEXT} UTF-16 units",
                message.number
            ));
        }

        if message.text.chars().any(refused_text_character) {
            return Err(format!(
                "message {} text holds a control character or line break",
                message.number
            ));
        }

        lines.push(format!("MSG={}={}", message.number, message.text));
    }

    let mut document = lines.join("\n");
    document.push('\n');

    Ok(wrap(&base64(document.as_bytes())))
}

/// A control character or a Unicode line separator: neither may reach the runner payload.
pub(crate) fn refused_text_character(character: char) -> bool {
    character.is_control() || matches!(character, '\u{2028}' | '\u{2029}')
}

/// `NAME=VALUE` of one parameter: the name is a selection-screen name, the value fits
/// `RSPARAMS-LOW` and holds no control character.
fn run_param(name: &str, value: &str) -> Result<String, String> {
    let name = name.to_ascii_uppercase();

    if name.is_empty()
        || name.len() > 8
        || !name
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
    {
        return Err(format!(
            "parameter name must be 1 to 8 characters of A-Z 0-9 _: {name:?}"
        ));
    }

    if value.encode_utf16().count() > MAX_PARAM_VALUE || value.chars().any(char::is_control) {
        return Err(format!(
            "parameter {name}: the value has more than {MAX_PARAM_VALUE} characters or a control character"
        ));
    }

    Ok(format!("{name}={value}"))
}

fn run_variant(variant: &str) -> Result<String, String> {
    token("--variant", variant, 14, "A-Z 0-9 _ & %", |c| {
        c.is_ascii_uppercase() || c.is_ascii_digit() || matches!(c, '_' | '&' | '%')
    })
}

/// A field must be present exactly where the operation takes it.
fn applies<'a>(
    label: &str,
    value: Option<&'a str>,
    allowed: bool,
    required: bool,
) -> Result<Option<&'a str>, String> {
    match (value, allowed) {
        (Some(_), false) => Err(format!("{label} does not apply to this operation")),
        (None, true) if required => Err(format!("{label} is required for this operation")),
        _ => Ok(value),
    }
}

/// The object grammar of the tool with the length of the type. Everything except `read` stays
/// inside the Z/Y customer scope, which also rules out the `/NAMESPACE/` forms.
fn object_name(name: &str, max: usize, customer_only: bool) -> Result<String, String> {
    validate_name_within(name, max)?;

    let name = name.to_ascii_uppercase();

    if customer_only && !name.starts_with(['Z', 'Y']) {
        return Err(format!(
            "write and delete accept only Z and Y names: {name}"
        ));
    }

    Ok(name)
}

fn token(
    label: &str,
    value: &str,
    max: usize,
    charset: &str,
    allowed: fn(char) -> bool,
) -> Result<String, String> {
    let value = value.to_ascii_uppercase();

    if value.is_empty() || value.chars().count() > max || !value.chars().all(allowed) {
        return Err(format!(
            "{label} must be 1 to {max} characters of {charset}: {value:?}"
        ));
    }

    Ok(value)
}

fn hash(label: &str, value: &str) -> Result<String, String> {
    let value = value.to_ascii_lowercase();

    if value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        Ok(value)
    } else {
        Err(format!("{label} must be 64 hex digits: {value:?}"))
    }
}

fn nonce(value: &str) -> Result<&str, String> {
    if value.len() == 32
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b))
    {
        Ok(value)
    } else {
        Err("nonce must be 32 upper-case hex digits".to_owned())
    }
}

fn tran_text(text: &str) -> Result<String, String> {
    if text.is_empty() || text.chars().count() > MAX_TRAN_TEXT || text.chars().any(char::is_control)
    {
        return Err(format!(
            "--text must be 1 to {MAX_TRAN_TEXT} printable characters: {text:?}"
        ));
    }

    Ok(text.to_owned())
}

fn batch(entries: &[(&str, &str)], allowed: bool) -> Result<Vec<String>, String> {
    if !allowed && !entries.is_empty() {
        return Err("batch does not apply to this operation".to_owned());
    }

    entries
        .iter()
        .map(|(kind, name)| {
            if !BATCH_TYPES.contains(kind) {
                return Err(format!("unknown object type in the batch: {kind:?}"));
            }

            Ok(format!("{kind}:{}", object_name(name, 40, true)?))
        })
        .collect()
}

/// The checked rows of an XML file: size, DTD and entity declarations, row width, control
/// characters, then the object the file is for and the `--text` rule.
fn xml_rows(xml: &str, kind: Kind, name: &str, text: Option<&str>) -> Result<Vec<String>, String> {
    if xml.len() > MAX_XML_BYTES {
        return Err(format!("XML file larger than {MAX_XML_BYTES} bytes"));
    }

    // The transformation runs on the server, so no declaration may reach it, in any case.
    let lower = xml.to_ascii_lowercase();

    if lower.contains("<!doctype") || lower.contains("<!entity") {
        return Err(DTD_MESSAGE.to_owned());
    }

    let rows = normalize(local_source_lines(xml));

    if rows.is_empty() {
        return Err("XML file is empty".to_owned());
    }

    for (index, row) in rows.iter().enumerate() {
        if row.chars().count() > MAX_LINE {
            return Err(format!(
                "XML row longer than {MAX_LINE} characters (row {})",
                index + 1
            ));
        }

        if row.chars().any(|c| c.is_control() && c != '\t') {
            return Err(format!("XML row {} has a control character", index + 1));
        }
    }

    let found = scan(&rows.join("\n"), kind)?;
    let file_name = found.name.as_deref().unwrap_or_default();

    // A text pool file names no object: the owner is resolved on the server.
    if kind != Kind::Text && file_name != name {
        return Err(wrong_object(file_name, kind, name));
    }

    if kind == Kind::Tabl
        && let Some(row) = found
            .rows
            .iter()
            .map(|row| row.as_deref().unwrap_or_default())
            .find(|row| *row != name)
    {
        return Err(wrong_object(row, kind, name));
    }

    if kind == Kind::Text && found.text_rows == 0 {
        return Err(NO_TEXT_ROWS.to_owned());
    }

    if let Some(other) = found.sub_names.iter().find(|row| *row != name) {
        return Err(wrong_object(other, kind, name));
    }

    if let Some(text) = text
        && found.description.as_deref() != Some(text)
    {
        return Err("--text differs from the description in the XML file".to_owned());
    }

    Ok(rows)
}

fn wrong_object(file_name: &str, kind: Kind, name: &str) -> String {
    let shown: String = file_name
        .chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect();

    format!("XML file is for {shown}, not {} {name}", kind.token())
}

/// The whole path of a text row, from the root element: in the file `read TEXT` writes (the `abapGit`
/// envelope) or, without the envelope, from `asx:abap`. A `TEXTPOOL` element elsewhere, or under any
/// extra outer element, is not a row of the pool.
const TEXT_POOL_PATHS: [&[&str]; 2] = [
    &["ABAPGIT", "ABAP", "VALUES", "TPOOL", "TEXTPOOL"],
    &["ABAP", "VALUES", "TPOOL", "TEXTPOOL"],
];

/// An empty pool is never written: `delete TEXT` removes a pool.
const NO_TEXT_ROWS: &str = "the file has no text rows; use delete TEXT to remove the pool";

#[derive(Default)]
struct Found {
    text_rows: usize,
    name: Option<String>,
    description: Option<String>,
    /// The `TABNAME` of every `DD03P` row; `None` when the row has none.
    rows: Vec<Option<String>>,
    /// The non-empty object name of every row of the other name-keyed sub-tables (`SUB_TABLE_NAMES`).
    sub_names: Vec<String>,
}

/// The rows the DDIC `*_PUT` functions take besides `DD03P`, with the element that names the object.
const SUB_TABLE_NAMES: [(&str, &str); 8] = [
    ("DD07V", "DOMNAME"),
    ("DD09L", "TABNAME"),
    ("DD05M", "TABNAME"),
    ("DD08V", "TABNAME"),
    ("DD35V", "TABNAME"),
    ("DD36M", "TABNAME"),
    ("DD42V", "TYPENAME"),
    ("DD43V", "TYPENAME"),
];

fn scan(xml: &str, kind: Kind) -> Result<Found, String> {
    let (record, name_tag) = kind.xml_names();
    let mut reader = Reader::from_str(xml);
    let mut path: Vec<String> = Vec::new();
    let mut text = String::new();
    let mut found = Found::default();

    loop {
        let event = reader
            .read_event()
            .map_err(|error| format!("XML file cannot be read: {error}"))?;

        match event {
            Event::Start(element) => {
                path.push(element.local_name().into_inner().to_ascii_uppercase());
                text.clear();
                found.open(&path);
            }
            Event::Empty(element) => {
                path.push(element.local_name().into_inner().to_ascii_uppercase());
                found.open(&path);
                found.close(&path, "", record, name_tag);
                path.pop();
            }
            Event::Text(content) => text.push_str(&content.xml_content(XmlVersion::Implicit1_0)),
            Event::CData(content) => text.push_str(&content.into_inner()),
            Event::GeneralRef(reference) => text.push_str(&reference_text(&reference)?),
            Event::End(_) => {
                found.close(&path, &text, record, name_tag);
                path.pop();
                text.clear();
            }
            Event::Eof => return Ok(found),
            _ => {}
        }
    }
}

impl Found {
    fn open(&mut self, path: &[String]) {
        if path.last().is_some_and(|last| last == "DD03P") {
            self.rows.push(None);
        } else if TEXT_POOL_PATHS
            .iter()
            .any(|whole| path.iter().map(String::as_str).eq(whole.iter().copied()))
        {
            self.text_rows += 1;
        }
    }

    fn close(&mut self, path: &[String], text: &str, record: &str, name_tag: &str) {
        let [.., parent, last] = path else {
            return;
        };

        if parent == record && last == name_tag {
            self.name.get_or_insert_with(|| text.trim().to_owned());
        } else if parent == record && last == "DDTEXT" {
            self.description.get_or_insert_with(|| text.to_owned());
        } else if SUB_TABLE_NAMES.contains(&(parent.as_str(), last.as_str())) {
            let name = text.trim();

            if !name.is_empty() {
                self.sub_names.push(name.to_owned());
            }
        } else if parent == "DD03P"
            && last == "TABNAME"
            && let Some(row) = self.rows.last_mut()
        {
            row.get_or_insert_with(|| text.trim().to_owned());
        }
    }
}

fn base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);

    for chunk in bytes.chunks(3) {
        let bits = chunk.iter().enumerate().fold(0u32, |acc, (index, &byte)| {
            acc | (u32::from(byte) << (16 - 8 * index))
        });

        for index in 0..4 {
            if index <= chunk.len() {
                out.push(char::from(BASE64[(bits >> (18 - 6 * index)) as usize & 63]));
            } else {
                out.push('=');
            }
        }
    }

    out
}

fn wrap(encoded: &str) -> Vec<String> {
    encoded
        .as_bytes()
        .chunks(LINE_WIDTH)
        .map(|chunk| chunk.iter().map(|&byte| char::from(byte)).collect())
        .collect()
}
