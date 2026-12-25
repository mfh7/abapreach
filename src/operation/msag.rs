//! Message classes (`MSAG`): reading a message class reply and rendering its abapGit XML file.

use crate::adt::{MessageClass, MessageClassMessage, is_xml_char, parse_message_class};
use crate::app::{
    Attempt, Exit, Factories, done, end_session, exit_of, preview_error_attempt, route,
};
use crate::backend::{BackendKind, Failure, OperationKind};
use crate::cli::{IncludeKind, LineRange};
use crate::config::Connection;
use crate::hash::source_hash;
use crate::operation::dictionary::PreviewError;
use crate::operation::language::sap_language;
use crate::operation::read_table::{CLI_MAX_ROWS, TableData};
use crate::operation::sql;
use crate::operation::text::squeeze;
use crate::operation::where_used::{Kind as WhereUsedKind, check_plain_name};
use crate::policy::Policies;
use crate::transport::{Request, Response, SadtTransport, TransportError};
use quick_xml::escape::partial_escape;
use std::collections::BTreeSet;

const NOT_CHECKED: &str = "not checked";
pub fn prepare(
    include: Option<IncludeKind>,
    fugr: Option<&str>,
    main: Option<&str>,
    lines: Option<LineRange>,
    name: &str,
) -> Result<String, String> {
    match (include, fugr, main, lines) {
        (Some(_), _, _, _) => return Err("--include is only valid for CLAS".into()),
        (_, Some(_), _, _) => return Err("--fugr is only valid for FUNC".into()),
        (_, _, Some(_), _) => return Err("--main is only valid for PROG".into()),
        (_, _, _, Some(_)) => return Err("--lines does not apply to MSAG".into()),
        _ => {}
    }
    let name = name.to_ascii_uppercase();
    check_plain_name(WhereUsedKind::Msag, &name).map(|()| name)
}
pub(crate) fn fetch(
    transport: &mut dyn SadtTransport,
    name: &str,
) -> Result<MessageClass, PreviewError> {
    let bad = PreviewError::Rejected;
    let xml = String::from_utf8(read_message_class(transport, name)?)
        .map_err(|e| bad(format!("the message class reply is not UTF-8: {e}")))?;
    let class = parse_message_class(&xml).map_err(|m| bad(format!("reply: {}", squeeze(&m))))?;
    if !class.name.eq_ignore_ascii_case(name) {
        return Err(bad(format!("adtcore:name {:?} is not {name}", class.name)));
    }
    Ok(class)
}
pub(crate) fn master_language(class: &MessageClass) -> Result<String, PreviewError> {
    let bad = PreviewError::Rejected;
    let code = class.master_language.trim();
    if code.is_empty() {
        let msg = "the reply has no adtcore:masterLanguage attribute";
        return Err(bad(msg.into()));
    }
    if sap_language(code).is_none() {
        return Err(bad(format!(
            "adtcore:masterLanguage code {code:?} is not known"
        )));
    }
    Ok(code.to_owned())
}
/// Checks the two language fields; on 740 `adtcore:language` always reports the master language.
pub(crate) fn check_language(
    c: &MessageClass,
    master: &str,
    backend: BackendKind,
) -> Result<(), PreviewError> {
    if !c.master_language.trim().eq_ignore_ascii_case(master) {
        return Err(PreviewError::Rejected(format!(
            "master language {:?} != {master}",
            c.master_language
        )));
    }
    if !c.language.trim().eq_ignore_ascii_case(master) {
        let message = match backend {
            BackendKind::AdtHttp => format!(
                "adtcore:language {:?} != {master}; the system did not answer in the master language {master}, which may not be installed there",
                c.language
            ),
            BackendKind::RfcSadt => format!("adtcore:language {:?} != {master}", c.language),
        };
        return Err(PreviewError::Rejected(message));
    }
    Ok(())
}
/// Opens a new session of `backend` in the master language `language`.
pub(crate) fn open_language_session(
    backend: BackendKind,
    language: &str,
    conn: &Connection,
    factories: &mut dyn Factories,
) -> Result<Box<dyn SadtTransport>, TransportError> {
    let mut connection = conn.clone();
    match backend {
        BackendKind::AdtHttp => connection.http_language = Some(language.to_owned()),
        BackendKind::RfcSadt => connection.lang = language.to_owned(),
    }
    match backend {
        BackendKind::AdtHttp => factories.adt(&connection),
        BackendKind::RfcSadt => factories.rfc(&connection),
    }
}
/// Runs an MSAG operation in the class's master language session and hands the session, the
/// class, that language and the backend to `work`: the first GET, the second logon in the
/// master language (or the first RFC logon when it already uses it), the two language checks,
/// the refused logon note and the session close live here.
pub(crate) fn master_session(
    operation: OperationKind,
    backend: Option<BackendKind>,
    base_given: bool,
    conn: &Connection,
    factories: &mut dyn Factories,
    name: &str,
    mut work: impl FnMut(&mut dyn SadtTransport, &MessageClass, &str, BackendKind) -> Attempt,
) -> Exit {
    let (mut chosen, mut master) = (None, None);
    let first = route(
        operation,
        backend,
        base_given,
        conn,
        factories,
        |t, sel, _, _| {
            let class = match fetch(t, name) {
                Ok(class) => class,
                Err(error) => {
                    let note = end_session(t);
                    return preview_error_attempt(error).noted(note);
                }
            };
            let language = match master_language(&class) {
                Ok(language) => language,
                Err(error) => {
                    let note = end_session(t);
                    return preview_error_attempt(error).noted(note);
                }
            };
            if sel.backend == BackendKind::RfcSadt
                && conn.lang.trim().eq_ignore_ascii_case(&language)
            {
                let attempt = match check_language(&class, &language, sel.backend) {
                    Ok(()) => work(t, &class, &language, sel.backend),
                    Err(error) => preview_error_attempt(error),
                };
                let note = end_session(t);
                return attempt.noted(note);
            }
            chosen = Some(sel.backend);
            master = Some(language);
            let note = end_session(t);
            done().noted(note)
        },
    );
    if first.code != 0 {
        return first;
    }
    let (Some(live_backend), Some(language)) = (chosen, master) else {
        return first;
    };
    let opened = open_language_session(live_backend, &language, conn, factories);
    let second = match opened {
        Ok(mut t) => {
            let attempt = match fetch(&mut *t, name) {
                Ok(class) => match check_language(&class, &language, live_backend) {
                    Ok(()) => work(&mut *t, &class, &language, live_backend),
                    Err(error) => preview_error_attempt(error),
                },
                Err(error) => preview_error_attempt(error),
            };
            attempt.noted(end_session(&mut *t))
        }
        Err(error) => preview_error_attempt(PreviewError::Failed {
            failure: Failure::from(&error),
            message: error.to_string(),
        }),
    };
    let mut exit = exit_of(vec![first.stderr], second.outcome);
    if exit.code != 0 && matches!(second.failure, Some(Failure::Authorization)) {
        let note = format!("logon in language {language} was refused");
        exit.stderr = exit
            .stderr
            .replacen("ERROR: ", &format!("ERROR: {note}: "), 1);
    }
    exit
}
pub fn read(
    conn: &Connection,
    factories: &mut dyn Factories,
    backend: Option<BackendKind>,
    name: &str,
    found: &mut Option<MsagFile>,
) -> Exit {
    let mut report_line = None;
    let mut exit = master_session(
        OperationKind::ReadMsag,
        backend,
        false,
        conn,
        factories,
        name,
        |t, class, language, _| {
            let attempt = match render(class) {
                Ok(file) => {
                    *found = Some(file);
                    done()
                }
                Err(message) => preview_error_attempt(PreviewError::Rejected(format!(
                    "cannot render the message class: {message}"
                ))),
            };
            if attempt.outcome.exit == 0 {
                report_line = Some(report(t, class, language, &conn.policies));
            }
            attempt
        },
    );
    if exit.code == 0 {
        let line = report_line.unwrap_or_else(|| Counts::default().line());
        crate::app::append_note(&mut exit.stderr, Some(line));
    }
    exit
}
/// Builds the `DOKIL` statement over `numbers` of `class`: the read report asks the long-text
/// header rows, the deletion form has no `id` or `typ` filter.
pub fn dokil_select(class: &str, numbers: &[String], deletion: bool) -> String {
    let objects: Vec<String> = numbers
        .iter()
        .map(|number| format!("'{class}{number}'"))
        .collect();

    if deletion {
        format!(
            "SELECT object, id, langu, dokstate, selfdef FROM dokil WHERE object IN ({})",
            objects.join(", ")
        )
    } else {
        format!(
            "SELECT object, langu, dokstate, selfdef FROM dokil WHERE id = 'NA' AND typ = 'E' AND object IN ({})",
            objects.join(", ")
        )
    }
}
fn t100_select(class: &str, key: char) -> String {
    format!("SELECT DISTINCT msgnr FROM t100 WHERE arbgb = '{class}' AND sprsl <> '{key}'")
}
pub(crate) fn t100u_select(class: &str) -> String {
    format!("SELECT msgnr, selfdef FROM t100u WHERE arbgb = '{class}'")
}
#[derive(Default)]
struct Counts {
    translations: Option<usize>,
    only_other: Option<usize>,
    not_three: Option<usize>,
    flags: Option<usize>,
    long_texts: Option<usize>,
}
impl Counts {
    fn line(&self) -> String {
        let show = |value: Option<usize>| match value {
            Some(count) => count.to_string(),
            None => NOT_CHECKED.to_owned(),
        };
        format!(
            "W: not in the file: translations {}, numbers only in other languages {}, self-explanatory flags {}, long texts {}, numbers that are not 3 digits {}",
            show(self.translations),
            show(self.only_other),
            show(self.flags),
            show(self.long_texts),
            show(self.not_three),
        )
    }
}
struct Recorder<'a> {
    inner: &'a mut dyn SadtTransport,
    lost: bool,
}
impl SadtTransport for Recorder<'_> {
    fn request(&mut self, request: Request) -> Result<Response, TransportError> {
        let result = self.inner.request(request);
        if let Err(error) = &result
            && matches!(
                Failure::from(error),
                Failure::PreSendConnectivity | Failure::PostSendUncertain
            )
        {
            self.lost = true;
        }
        result
    }

    fn close(&mut self) -> Result<(), TransportError> {
        self.inner.close()
    }
}
pub(crate) fn cells(data: &TableData, name: &str) -> Option<Vec<String>> {
    let index = data.column(name)?;

    Some(
        data.rows
            .iter()
            .map(|row| row[index].trim().to_owned())
            .collect(),
    )
}
fn run_select(recorder: &mut Recorder<'_>, text: &str, policies: &Policies) -> Option<TableData> {
    let query = sql::Query::new(text, CLI_MAX_ROWS, CLI_MAX_ROWS, policies).ok()?;
    let data = sql::run(recorder, query, policies).ok()?;
    (data.rows.len() < CLI_MAX_ROWS as usize).then_some(data)
}
fn report(
    transport: &mut dyn SadtTransport,
    class: &MessageClass,
    master: &str,
    policies: &Policies,
) -> String {
    let mut counts = Counts::default();
    let Some(key) = sap_language(master) else {
        return counts.line();
    };
    let file: BTreeSet<String> = class.messages.iter().map(|m| m.number.clone()).collect();
    let mut recorder = Recorder {
        inner: transport,
        lost: false,
    };

    let t100 = run_select(&mut recorder, &t100_select(&class.name, key), policies);
    if let Some(numbers) = t100.as_ref().and_then(|data| cells(data, "MSGNR")) {
        let numbers: BTreeSet<String> = numbers.into_iter().collect();
        let translations = numbers.iter().filter(|n| file.contains(*n)).count();
        let only_other = numbers
            .iter()
            .filter(|n| !file.contains(*n) && is_three_digits(n))
            .count();
        counts.translations = Some(translations);
        counts.only_other = Some(only_other);
        counts.not_three = Some(numbers.len() - translations - only_other);
    }
    if recorder.lost {
        return counts.line();
    }

    let mut flags: Option<BTreeSet<String>> = None;
    let t100u = run_select(&mut recorder, &t100u_select(&class.name), policies);
    if recorder.lost {
        return counts.line();
    }
    if let Some(data) = t100u.as_ref()
        && let (Some(numbers), Some(selfdefs)) = (cells(data, "MSGNR"), cells(data, "SELFDEF"))
    {
        let mut marked = BTreeSet::new();
        for (number, selfdef) in numbers.into_iter().zip(selfdefs) {
            if file.contains(&number) && !selfdef.trim().is_empty() {
                marked.insert(number);
            }
        }
        flags = Some(marked);
    }

    let mut dokil_flags = BTreeSet::new();
    let mut long_texts = BTreeSet::new();
    let mut dokil_known = true;
    let numbers: Vec<String> = file.iter().cloned().collect();
    for chunk in numbers.chunks(100) {
        let text = dokil_select(&class.name, chunk, false);
        let Some(data) = run_select(&mut recorder, &text, policies) else {
            dokil_known = false;
            break;
        };
        if recorder.lost {
            return counts.line();
        }
        let (Some(objects), Some(states), Some(selfdefs)) = (
            cells(&data, "OBJECT"),
            cells(&data, "DOKSTATE"),
            cells(&data, "SELFDEF"),
        ) else {
            dokil_known = false;
            break;
        };
        for ((object, state), selfdef) in objects.into_iter().zip(states).zip(selfdefs) {
            let Some(number) = object.strip_prefix(&class.name) else {
                continue;
            };
            if !file.contains(number) {
                continue;
            }
            if !state.trim().eq_ignore_ascii_case("N") {
                long_texts.insert(number.to_owned());
            }
            if !selfdef.trim().is_empty() {
                dokil_flags.insert(number.to_owned());
            }
        }
    }
    if recorder.lost {
        return counts.line();
    }
    if dokil_known {
        counts.long_texts = Some(long_texts.len());
        if let Some(flags) = flags.as_mut() {
            flags.extend(dokil_flags);
            counts.flags = Some(flags.len());
        }
    }
    counts.line()
}

/// The abapGit file of one message class and the hash of its lines.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MsagFile {
    pub lines: Vec<String>,
    pub hash: String,
    /// The description and message texts before XML escaping, for the MCP secret check.
    pub(crate) raw: Vec<String>,
}

/// Whether a raw description or message text holds a configured secret. The rendered file escapes
/// the text and the report prints it with `{:?}`, so a secret with a quote, a backslash, `&` or
/// `<` can pass a check of that output.
pub(crate) fn holds_raw_secret(
    connection: &Connection,
    texts: impl IntoIterator<Item = impl AsRef<str>>,
) -> bool {
    texts
        .into_iter()
        .any(|text| connection.holds_secret(text.as_ref()))
}

/// Reads a message class and returns its reply body. 404 and an empty 200 body (740) mean the
/// class does not exist, any other status is an error.
pub fn read_message_class(
    transport: &mut dyn SadtTransport,
    name: &str,
) -> Result<Vec<u8>, PreviewError> {
    let uri = format!("/sap/bc/adt/messageclass/{}", name.to_ascii_lowercase());
    let mut request = Request::get(uri);

    request
        .headers
        .insert("Accept".to_owned(), "*/*".to_owned());

    let response = transport.request(request).map_err(|error| failed(&error))?;

    if let Some(error) = response.authorization_failure() {
        return Err(failed(&error));
    }

    if response.status == 404 || (response.status == 200 && response.body.is_empty()) {
        return Err(PreviewError::Rejected(format!(
            "message class {name} does not exist"
        )));
    }

    if response.status != 200 {
        let status = response.status;
        let error = TransportError::Http {
            status,
            message: String::new(),
        };

        return Err(PreviewError::Failed {
            failure: Failure::from(&error),
            message: format!("the message class read answered HTTP {status}"),
        });
    }

    Ok(response.body)
}

fn failed(error: &TransportError) -> PreviewError {
    PreviewError::Failed {
        failure: Failure::from(error),
        message: error.to_string(),
    }
}

/// Renders a message class as its abapGit XML file: `T100A` with the class name, its description
/// and the one-character master language key, then `T100` with one row per message sorted by the
/// three-digit number, in the master language only. The hash is `source_hash` over the lines.
pub fn render(class: &MessageClass) -> Result<MsagFile, String> {
    language_key("language", &class.language)?;
    let master = language_key("master language", &class.master_language)?.to_string();
    check_text("the description", &class.description)?;

    let mut messages: Vec<&MessageClassMessage> = class.messages.iter().collect();
    messages.sort_by(|left, right| left.number.cmp(&right.number));

    for (index, message) in messages.iter().enumerate() {
        if !is_three_digits(&message.number) {
            return Err(format!(
                "message number {:?} is not exactly 3 digits",
                message.number
            ));
        }
        if index > 0 && messages[index - 1].number == message.number {
            return Err(format!(
                "message number {} appears more than once",
                message.number
            ));
        }
        if let Some(text) = &message.text {
            check_text(&format!("message {}", message.number), text)?;
        }
    }

    let mut lines = vec![
        r#"<?xml version="1.0" encoding="utf-8"?>"#.to_owned(),
        r#"<abapGit version="v1.0.0" serializer="LCL_OBJECT_MSAG" serializer_version="v1.0.0">"#
            .to_owned(),
        r#" <asx:abap xmlns:asx="http://www.sap.com/abapxml" version="1.0">"#.to_owned(),
        "  <asx:values>".to_owned(),
        "   <T100A>".to_owned(),
        element("    ", "ARBGB", &class.name),
        element("    ", "MASTERLANG", &master),
        element("    ", "STEXT", &class.description),
        "   </T100A>".to_owned(),
    ];

    if messages.is_empty() {
        lines.push("   <T100/>".to_owned());
    } else {
        lines.push("   <T100>".to_owned());
        for message in &messages {
            lines.push("    <T100>".to_owned());
            lines.push(element("     ", "SPRSL", &master));
            lines.push(element("     ", "ARBGB", &class.name));
            lines.push(element("     ", "MSGNR", &message.number));
            lines.push(element(
                "     ",
                "TEXT",
                message.text.as_deref().unwrap_or_default(),
            ));
            lines.push("    </T100>".to_owned());
        }
        lines.push("   </T100>".to_owned());
    }

    lines.extend(["  </asx:values>", " </asx:abap>", "</abapGit>"].map(str::to_owned));

    let raw = std::iter::once(class.description.clone())
        .chain(messages.iter().filter_map(|message| message.text.clone()))
        .collect();
    let hash = source_hash(&lines);
    Ok(MsagFile { lines, hash, raw })
}

fn element(indent: &str, tag: &str, value: &str) -> String {
    if value.is_empty() {
        format!("{indent}<{tag}/>")
    } else {
        format!("{indent}<{tag}>{}</{tag}>", partial_escape(value))
    }
}

fn language_key(label: &str, code: &str) -> Result<char, String> {
    sap_language(code).ok_or_else(|| format!("{label} {code:?} is not a known SAP language code"))
}

pub(crate) fn is_three_digits(number: &str) -> bool {
    number.len() == 3 && number.bytes().all(|byte| byte.is_ascii_digit())
}

pub(crate) fn check_text(label: &str, value: &str) -> Result<(), String> {
    let Some(character) = value
        .chars()
        .find(|&character| character == '\n' || character == '\r' || !is_xml_char(character))
    else {
        return Ok(());
    };
    Err(format!(
        "{label} holds a line break or a character XML 1.0 does not allow: U+{:04X}",
        character as u32
    ))
}
