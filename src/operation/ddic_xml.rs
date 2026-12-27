//! The XML rows of a DDIC object read over RFC, in the form today's runner writes.

use crate::transport::rfc::{AbapType, FieldType, TypedParameter, TypedValue};

/// One parameter of the RFC reply and its value.
pub type Part<'a> = (&'a TypedParameter, &'a TypedValue);

const MAX_ROW: usize = 255;

/// Builds the XML rows of a text pool: the envelope and one `TEXTPOOL` element per row, sorted
/// by `ID` and `KEY`.
pub fn text_xml(pool: Part<'_>) -> Result<Vec<String>, String> {
    let (parameter, value) = pool;
    if parameter.abap_type != AbapType::Table {
        return Err("TPOOL: the parameter is not a table".to_owned());
    }
    let TypedValue::Table(rows) = value else {
        return Err("TPOOL: expected a table value".to_owned());
    };
    check_fields(&parameter.fields)?;

    let mut sorted = Vec::with_capacity(rows.len());
    for row in rows {
        let entries = row_entries(row, &parameter.fields)?;
        let mut id = String::new();
        let mut key = String::new();
        let mut lines = Vec::new();
        for (field, value) in entries {
            let label = format!("TEXTPOOL {}", field.name);
            let text = leaf_text(&label, field.abap_type, value)?;
            if field.name == "ID" {
                id = text.clone().unwrap_or_default();
            } else if field.name == "KEY" {
                key = text.clone().unwrap_or_default();
            }
            if let Some(text) = text {
                let line = format!("     <{}>{}</{}>", field.name, escape(&text), field.name);
                if line.encode_utf16().count() > MAX_ROW {
                    return Err(format!("{label}: XML row over {MAX_ROW} UTF-16 units"));
                }
                lines.push(line);
            }
        }
        if lines.is_empty() {
            return Err("TEXTPOOL: every field is left out".to_owned());
        }
        sorted.push((id, key, lines));
    }
    sorted.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut values = Vec::new();
    if sorted.is_empty() {
        values.push("   <TPOOL/>".to_owned());
    } else {
        values.push("   <TPOOL>".to_owned());
        for (_, _, lines) in sorted {
            values.push("    <TEXTPOOL>".to_owned());
            values.extend(lines);
            values.push("    </TEXTPOOL>".to_owned());
        }
        values.push("   </TPOOL>".to_owned());
    }
    Ok(envelope("LCL_OBJECT_TEXT", values))
}

fn check_fields(fields: &[FieldType]) -> Result<(), String> {
    for (index, field) in fields.iter().enumerate() {
        if fields[..index].iter().any(|other| other.name == field.name) {
            return Err(format!("TEXTPOOL {}: field repeats", field.name));
        }
    }
    for required in ["ID", "KEY"] {
        if !fields.iter().any(|field| field.name == required) {
            return Err(format!("TEXTPOOL {required}: field is missing"));
        }
    }
    Ok(())
}

fn row_entries<'a>(
    row: &'a [(String, TypedValue)],
    fields: &'a [FieldType],
) -> Result<Vec<(&'a FieldType, &'a TypedValue)>, String> {
    for (index, (name, _)) in row.iter().enumerate() {
        if !fields.iter().any(|field| &field.name == name) {
            return Err(format!("TEXTPOOL {name}: no such field"));
        }
        if row[..index].iter().any(|(other, _)| other == name) {
            return Err(format!("TEXTPOOL {name}: field repeats"));
        }
    }
    fields
        .iter()
        .map(|field| {
            row.iter()
                .find(|(name, _)| name == &field.name)
                .map(|(_, value)| (field, value))
                .ok_or_else(|| format!("TEXTPOOL {}: no value", field.name))
        })
        .collect()
}

fn leaf_text(label: &str, ty: AbapType, value: &TypedValue) -> Result<Option<String>, String> {
    if !matches!(
        ty,
        AbapType::Char | AbapType::Numc | AbapType::Int4 | AbapType::Date | AbapType::Time
    ) {
        return Err(format!("{label}: unsupported ABAP type"));
    }
    let TypedValue::Text(value) = value else {
        return Err(format!("{label}: expected a text value"));
    };
    let text = value.trim_end_matches(' ');
    match ty {
        AbapType::Char if text.is_empty() => Ok(None),
        AbapType::Char => {
            check_writable(label, text)?;
            Ok(Some(text.to_owned()))
        }
        AbapType::Numc if zeros_or_blanks(text) => Ok(None),
        AbapType::Numc if text.bytes().all(|byte| byte.is_ascii_digit()) => {
            Ok(Some(text.to_owned()))
        }
        AbapType::Numc => Err(format!(
            "{label}: NUMC value is not zeros, blanks or digits"
        )),
        AbapType::Int4 => {
            let digits = text.strip_prefix('-').unwrap_or(text);
            if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(format!("{label}: INT4 value is not an integer"));
            }
            if digits.bytes().all(|byte| byte == b'0') {
                return Ok(None);
            }
            Ok(Some(text.to_owned()))
        }
        AbapType::Date | AbapType::Time if zeros_or_blanks(text) => Ok(None),
        AbapType::Date | AbapType::Time => {
            Err(format!("{label}: a set date or time is not proven"))
        }
        _ => unreachable!("the type was checked above"),
    }
}

fn zeros_or_blanks(text: &str) -> bool {
    text.chars()
        .all(|character| character == '0' || character == ' ')
}

fn check_writable(label: &str, text: &str) -> Result<(), String> {
    let forbidden = |character: char| {
        matches!(character, '"' | '\'' | '\u{fffe}' | '\u{ffff}') || character.is_control()
    };
    if text.chars().any(forbidden) {
        return Err(format!("{label}: holds a forbidden character"));
    }
    Ok(())
}

fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            other => escaped.push(other),
        }
    }
    escaped
}

fn envelope(serializer: &str, values: Vec<String>) -> Vec<String> {
    let mut rows = vec![
        r#"<?xml version="1.0" encoding="utf-8"?>"#.to_owned(),
        format!(
            r#"<abapGit version="v1.0.0" serializer="{serializer}" serializer_version="v1.0.0">"#
        ),
        r#" <asx:abap xmlns:asx="http://www.sap.com/abapxml" version="1.0">"#.to_owned(),
        "  <asx:values>".to_owned(),
    ];
    rows.extend(values);
    rows.extend(["  </asx:values>", " </asx:abap>", "</abapGit>"].map(str::to_owned));
    rows
}
