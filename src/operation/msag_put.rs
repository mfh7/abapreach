//! The PUT body of a message class deploy: the class, its package reference and the messages to
//! write.

use crate::adt::MessageClass;
use crate::operation::language::sap_language;
use crate::operation::msag::check_text;
use crate::operation::msag_plan::Plan;
use crate::operation::where_used::{Kind as WhereUsedKind, check_plain_name};
use std::collections::BTreeSet;

/// The longest description a message class holds, in UTF-16 units.
const STEXT_LIMIT: usize = 60;

/// Escapes one XML attribute value. A tab is written as `&#9;`; a literal tab would be read back
/// as a blank.
fn escape(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());

    for character in value.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            '\t' => escaped.push_str("&#9;"),
            '\n' => escaped.push_str("&#10;"),
            '\r' => escaped.push_str("&#13;"),
            other => escaped.push(other),
        }
    }

    escaped
}

fn root_line(name: &str, description: &str, language: &str, master_language: &str) -> String {
    format!(
        r#"<mc:messageClass xmlns:mc="http://www.sap.com/adt/MessageClass" xmlns:adtcore="http://www.sap.com/adt/core" adtcore:name="{}" adtcore:type="MSAG/N" adtcore:description="{}" adtcore:language="{}" adtcore:masterLanguage="{}">"#,
        escape(name),
        escape(description),
        escape(language),
        escape(master_language),
    )
}

/// Builds the POST body that creates an empty message class in a package.
pub fn create_body(
    name: &str,
    description: &str,
    language: &str,
    package: &str,
) -> Result<String, String> {
    let name = name.to_ascii_uppercase();
    check_plain_name(WhereUsedKind::Msag, &name)?;
    if !name.starts_with(['Z', 'Y']) {
        return Err(format!(
            "write and delete accept only Z and Y names: {name}"
        ));
    }
    if description.trim().is_empty() {
        return Err("the description is empty".to_owned());
    }
    check_text("the description", description)?;
    if description.encode_utf16().count() > STEXT_LIMIT {
        return Err(format!("description over {STEXT_LIMIT} UTF-16 units"));
    }
    let language_code = language.trim();
    sap_language(language_code)
        .ok_or_else(|| format!("language {language_code:?} is not a known SAP language code"))?;
    let language = language_code.to_ascii_uppercase();
    let package = package.to_ascii_uppercase();
    let lines = [
        r#"<?xml version="1.0" encoding="utf-8"?>"#.to_owned(),
        root_line(&name, description, &language, &language),
        format!(
            r#" <adtcore:packageRef adtcore:name="{}"/>"#,
            escape(&package)
        ),
        "</mc:messageClass>".to_owned(),
    ];

    Ok(format!("{}\n", lines.join("\n")))
}

fn documented_attribute(documented: Option<&str>) -> String {
    documented.map_or_else(String::new, |flag| {
        format!(r#" mc:documented="{}""#, escape(flag))
    })
}

fn changed_message(
    number: &str,
    text: &str,
    self_explainatory: &str,
    documented: Option<&str>,
) -> String {
    format!(
        r#" <mc:messages mc:msgno="{}" mc:msgtext="{}" mc:selfexplainatory="{}"{}/>"#,
        escape(number),
        escape(text),
        escape(self_explainatory),
        documented_attribute(documented),
    )
}

fn added_message(number: &str, text: &str) -> String {
    format!(
        r#" <mc:messages mc:msgno="{}" mc:msgtext="{}" mc:selfexplainatory="false" mc:documented="false"/>"#,
        escape(number),
        escape(text),
    )
}

fn deleted_message(number: &str) -> String {
    format!(r#" <mc:deletedmessages mc:msgno="{}"/>"#, escape(number))
}

/// Builds the PUT body: the class with its package reference, then the changed messages without a
/// `T100U` row, the other changed messages, the added messages and the deleted numbers. Each
/// group is sorted by number. A reply without a package name is refused.
pub fn put_body(
    live: &MessageClass,
    plan: &Plan,
    without_t100u: &BTreeSet<String>,
) -> Result<String, String> {
    let package = live
        .package
        .as_deref()
        .filter(|package| !package.is_empty())
        .ok_or_else(|| {
            format!(
                "message class {}: the read reply names no package",
                live.name
            )
        })?;
    let description = plan
        .description
        .as_ref()
        .map_or(live.description.as_str(), |(_, new)| new.as_str());

    let mut changed: Vec<_> = plan.changed.iter().collect();
    changed.sort_by(|a, b| a.0.cmp(&b.0));
    let mut added: Vec<_> = plan.added.iter().collect();
    added.sort_by(|a, b| a.0.cmp(&b.0));
    let mut deleted: Vec<_> = plan.deleted.iter().collect();
    deleted.sort_by(|a, b| a.0.cmp(&b.0));

    let mut lines = vec![
        r#"<?xml version="1.0" encoding="utf-8"?>"#.to_owned(),
        root_line(
            &live.name,
            description,
            &live.master_language,
            &live.master_language,
        ),
        format!(
            r#" <adtcore:packageRef adtcore:name="{}"/>"#,
            escape(package)
        ),
    ];

    for first in [true, false] {
        for (number, _, text, self_explainatory) in changed.iter().copied() {
            if without_t100u.contains(number) != first {
                continue;
            }

            let documented = live
                .messages
                .iter()
                .find(|message| message.number.as_str() == number.as_str())
                .and_then(|message| message.documented.as_deref());

            lines.push(changed_message(number, text, self_explainatory, documented));
        }
    }

    for (number, text) in added.iter().copied() {
        lines.push(added_message(number, text));
    }

    for (number, _) in deleted.iter().copied() {
        lines.push(deleted_message(number));
    }

    lines.push("</mc:messageClass>".to_owned());

    Ok(format!("{}\n", lines.join("\n")))
}
