//! Message classes (`MSAG`): reading a message class reply and rendering its abapGit XML file.

use crate::adt::{MessageClass, MessageClassMessage, is_xml_char, parse_message_class};
use crate::app::{Attempt, Exit, Factories, end_session, exit_of, preview_error_attempt, route};
use crate::backend::{BackendKind, Failure, OperationKind};
use crate::cli::{IncludeKind, LineRange};
use crate::config::Connection;
use crate::hash::source_hash;
use crate::operation::dictionary::PreviewError;
use crate::operation::language::sap_language;
use crate::operation::text::squeeze;
use crate::operation::where_used::{Kind as WhereUsedKind, check_plain_name};
use crate::transport::{Request, SadtTransport, TransportError};
use quick_xml::escape::partial_escape;

pub const READ_NOTE: &str =
    "W: translations, self-explanatory flags and long texts are not in the file and not checked";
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
fn fetch(transport: &mut dyn SadtTransport, name: &str) -> Result<MessageClass, PreviewError> {
    let bad = PreviewError::Rejected;
    let xml = String::from_utf8(read_message_class(transport, name)?)
        .map_err(|e| bad(format!("the message class reply is not UTF-8: {e}")))?;
    let class = parse_message_class(&xml).map_err(|m| bad(format!("reply: {}", squeeze(&m))))?;
    if !class.name.eq_ignore_ascii_case(name) {
        return Err(bad(format!("adtcore:name {:?} is not {name}", class.name)));
    }
    Ok(class)
}
fn master_language(class: &MessageClass) -> Result<String, PreviewError> {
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
/// Checks the language and renders; on 740 `adtcore:language` always reports the master language.
fn finish(c: &MessageClass, master: &str, found: &mut Option<MsagFile>) -> Attempt {
    let bad = |m: String| preview_error_attempt(PreviewError::Rejected(m));
    if !c.master_language.trim().eq_ignore_ascii_case(master) {
        return bad(format!(
            "master language {:?} != {master}",
            c.master_language
        ));
    }
    if !c.language.trim().eq_ignore_ascii_case(master) {
        return bad(format!("adtcore:language {:?} != {master}", c.language));
    }
    match render(c) {
        Ok(file) => {
            *found = Some(file);
            crate::mcp_read::done()
        }
        Err(message) => bad(format!("cannot render the message class: {message}")),
    }
}
pub fn read(
    conn: &Connection,
    factories: &mut dyn Factories,
    backend: Option<BackendKind>,
    name: &str,
    found: &mut Option<MsagFile>,
) -> Exit {
    let (mut chosen, mut master) = (None, None);
    let mut first = route(
        OperationKind::ReadMsag,
        backend,
        false,
        conn,
        factories,
        |t, sel, _, _| {
            let result = fetch(t, name);
            let note = end_session(t);
            let class = match result {
                Ok(class) => class,
                Err(error) => return preview_error_attempt(error).noted(note),
            };
            let language = match master_language(&class) {
                Ok(language) => language,
                Err(error) => return preview_error_attempt(error).noted(note),
            };
            if sel.backend == BackendKind::RfcSadt
                && conn.lang.trim().eq_ignore_ascii_case(&language)
            {
                return finish(&class, &language, found).noted(note);
            }
            chosen = Some(sel.backend);
            master = Some(language);
            crate::mcp_read::done().noted(note)
        },
    );
    if first.code != 0 {
        return first;
    }
    let (Some(backend), Some(language)) = (chosen, master) else {
        crate::app::append_note(&mut first.stderr, Some(READ_NOTE.to_owned()));
        return first;
    };
    let mut connection = conn.clone();
    match backend {
        BackendKind::AdtHttp => connection.http_language = Some(language.clone()),
        BackendKind::RfcSadt => connection.lang = language.clone(),
    }
    let opened = match backend {
        BackendKind::AdtHttp => factories.adt(&connection),
        BackendKind::RfcSadt => factories.rfc(&connection),
    };
    let second = match opened {
        Ok(mut t) => {
            let attempt = match fetch(&mut *t, name) {
                Ok(class) => finish(&class, &language, found),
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
    if exit.code == 0 {
        crate::app::append_note(&mut exit.stderr, Some(READ_NOTE.to_owned()));
        return exit;
    }
    if matches!(second.failure, Some(Failure::Authorization)) {
        let note = format!("logon in language {language} was refused");
        exit.stderr = exit
            .stderr
            .replacen("ERROR: ", &format!("ERROR: {note}: "), 1);
    }
    exit
}
/// The abapGit file of one message class and the hash of its lines.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MsagFile {
    pub lines: Vec<String>,
    pub hash: String,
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
        for message in messages {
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

    let hash = source_hash(&lines);
    Ok(MsagFile { lines, hash })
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

fn is_three_digits(number: &str) -> bool {
    number.len() == 3 && number.bytes().all(|byte| byte.is_ascii_digit())
}

fn check_text(label: &str, value: &str) -> Result<(), String> {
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
