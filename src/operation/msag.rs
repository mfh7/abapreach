//! Message classes (`MSAG`): reading a message class reply and rendering its abapGit XML file.

use crate::adt::{MessageClass, MessageClassMessage, is_xml_char};
use crate::backend::Failure;
use crate::hash::source_hash;
use crate::operation::dictionary::PreviewError;
use crate::operation::language::sap_language;
use crate::transport::{Request, SadtTransport, TransportError};
use quick_xml::escape::partial_escape;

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
