//! The PUT body of a message class deploy: the class, its package reference and the messages to
//! write.

use crate::adt::MessageClass;
use crate::operation::msag_plan::Plan;
use std::collections::BTreeSet;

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
        format!(
            r#"<mc:messageClass xmlns:mc="http://www.sap.com/adt/MessageClass" xmlns:adtcore="http://www.sap.com/adt/core" adtcore:name="{}" adtcore:type="MSAG/N" adtcore:description="{}" adtcore:language="{}" adtcore:masterLanguage="{}">"#,
            escape(&live.name),
            escape(description),
            escape(&live.master_language),
            escape(&live.master_language),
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
