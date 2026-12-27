//! The XML rows of a DDIC object read over RFC, in the form today's runner writes.

use crate::transport::rfc::{AbapType, FieldType, TypedParameter, TypedValue};

/// One parameter of the RFC reply and its value.
pub type Part<'a> = (&'a TypedParameter, &'a TypedValue);

const MAX_ROW: usize = 255;

const STAMP_CLEARED: [&str; 3] = ["AS4USER", "AS4DATE", "AS4TIME"];

const DTEL_DOMAIN_CLEARED: [&str; 9] = [
    "DATATYPE",
    "LENG",
    "DECIMALS",
    "OUTPUTLEN",
    "LOWERCASE",
    "SIGNFLAG",
    "CONVEXIT",
    "VALEXI",
    "ENTITYTAB",
];

const DD09L_CLEARED: [&str; 5] = ["AS4USER", "AS4DATE", "AS4TIME", "AS4LOCAL", "AS4VERS"];

const DD03P_CLEARED: [&str; 27] = [
    "DATATYPE",
    "LENG",
    "DECIMALS",
    "INTTYPE",
    "INTLEN",
    "DOMNAME",
    "OUTPUTLEN",
    "LOWERCASE",
    "SIGNFLAG",
    "CONVEXIT",
    "ENTITYTAB",
    "SHLPORIGIN",
    "MEMORYID",
    "DDTEXT",
    "REPTEXT",
    "SCRTEXT_S",
    "SCRTEXT_M",
    "SCRTEXT_L",
    "DDLANGUAGE",
    "DTELMASTER",
    "LOGFLAG",
    "HEADLEN",
    "SCRLEN1",
    "SCRLEN2",
    "SCRLEN3",
    "VALEXI",
    "MASK",
];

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
        let entries = row_entries("TEXTPOOL", row, &parameter.fields)?;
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

/// Builds the XML rows of a data element.
pub fn dtel_xml(dd04v: Part<'_>) -> Result<Vec<String>, String> {
    let entries = structure_entries("DD04V", dd04v)?;
    let domname = entries
        .iter()
        .find(|(field, _)| field.name == "DOMNAME")
        .ok_or_else(|| "DD04V DOMNAME: field is missing".to_owned())?;
    let has_domain = match domname.1 {
        TypedValue::Text(text) => !text.trim_end_matches(' ').is_empty(),
        _ => return Err("DD04V DOMNAME: expected a text value".to_owned()),
    };
    let mut cleared = STAMP_CLEARED.to_vec();
    if has_domain {
        cleared.extend(DTEL_DOMAIN_CLEARED);
    }
    let lines = structure_rows("DD04V", &entries, &cleared, 4)?;
    Ok(envelope("LCL_OBJECT_DTEL", wrap_structure("DD04V", lines)))
}

/// Builds the XML rows of a domain and its fixed values, in the order of the reply.
pub fn doma_xml(dd01v: Part<'_>, dd07v: Part<'_>) -> Result<Vec<String>, String> {
    let entries = structure_entries("DD01V", dd01v)?;
    let lines = structure_rows("DD01V", &entries, &STAMP_CLEARED, 4)?;
    let mut values = wrap_structure("DD01V", lines);

    let (parameter, value) = dd07v;
    if parameter.abap_type != AbapType::Table {
        return Err("DD07V_TAB: the parameter is not a table".to_owned());
    }
    let TypedValue::Table(rows) = value else {
        return Err("DD07V_TAB: expected a table value".to_owned());
    };
    check_unique("DD07V", &parameter.fields)?;

    if rows.is_empty() {
        values.push("   <DD07V_TAB/>".to_owned());
    } else {
        values.push("   <DD07V_TAB>".to_owned());
        for row in rows {
            let row = row_entries("DD07V", row, &parameter.fields)?;
            let lines = structure_rows("DD07V", &row, &[], 5)?;
            if lines.is_empty() {
                return Err("DD07V: every field is left out".to_owned());
            }
            values.push("    <DD07V>".to_owned());
            values.extend(lines);
            values.push("    </DD07V>".to_owned());
        }
        values.push("   </DD07V_TAB>".to_owned());
    }
    Ok(envelope("LCL_OBJECT_DOMA", values))
}

/// Builds the XML rows of a table or structure and its index tables.
pub fn tabl_xml(parts: [Part<'_>; 7]) -> Result<Vec<String>, String> {
    let [dd02v, dd09l, dd03p, dd05m, dd08v, dd35v, dd36m] = parts;

    let entries = structure_entries("DD02V", dd02v)?;
    let lines = structure_rows("DD02V", &entries, &STAMP_CLEARED, 4)?;
    let mut values = wrap_structure("DD02V", lines);

    let entries = structure_entries("DD09L", dd09l)?;
    let lines = structure_rows("DD09L", &entries, &DD09L_CLEARED, 4)?;
    values.extend(wrap_structure("DD09L", lines));

    values.extend(dd03p_table(dd03p)?);
    values.extend(plain_table("DD05M_TABLE", "DD05M", dd05m)?);
    values.extend(plain_table("DD08V_TABLE", "DD08V", dd08v)?);
    values.extend(plain_table("DD35V_TALE", "DD35V", dd35v)?);
    values.extend(plain_table("DD36M", "DD36M", dd36m)?);
    Ok(envelope("LCL_OBJECT_TABL", values))
}

/// Builds the XML rows of a table type, its secondary keys and their descriptions.
pub fn ttyp_xml(dd40v: Part<'_>, dd42v: Part<'_>, dd43v: Part<'_>) -> Result<Vec<String>, String> {
    let entries = structure_entries("DD40V", dd40v)?;
    let mut cleared = STAMP_CLEARED.to_vec();
    cleared.push("TYPELEN");
    let lines = structure_rows("DD40V", &entries, &cleared, 4)?;
    let mut values = wrap_structure("DD40V", lines);

    values.extend(plain_table("DD42V", "DD42V", dd42v)?);
    values.extend(plain_table("DD43V", "DD43V", dd43v)?);
    Ok(envelope("LCL_OBJECT_TTYP", values))
}

fn dd03p_table(part: Part<'_>) -> Result<Vec<String>, String> {
    let required = ["ADMINFIELD", "ROLLNAME", "COMPTYPE"];
    table_block("DD03P_TABLE", "DD03P", part, &required, |entries| {
        if entry_text("DD03P", "ADMINFIELD", entries)? != "0" {
            return Ok(None);
        }
        let rollname = entry_text("DD03P", "ROLLNAME", entries)?;
        let comptype = entry_text("DD03P", "COMPTYPE", entries)?;
        let mut cleared = Vec::new();
        if !rollname.is_empty() && comptype != "R" {
            cleared.extend(DD03P_CLEARED);
        }
        cleared.push("DOMNAME3L");
        let lines = structure_rows("DD03P", entries, &cleared, 5)?;
        Ok(Some(lines))
    })
}

fn plain_table(element: &str, row_element: &str, part: Part<'_>) -> Result<Vec<String>, String> {
    table_block(element, row_element, part, &[], |entries| {
        structure_rows(row_element, entries, &[], 5).map(Some)
    })
}

fn table_block<'a, F>(
    element: &str,
    row_element: &str,
    part: Part<'a>,
    required: &[&str],
    mut row: F,
) -> Result<Vec<String>, String>
where
    F: FnMut(&[(&'a FieldType, &'a TypedValue)]) -> Result<Option<Vec<String>>, String>,
{
    let (parameter, value) = part;
    if parameter.abap_type != AbapType::Table {
        return Err(format!("{element}: the parameter is not a table"));
    }
    let TypedValue::Table(rows) = value else {
        return Err(format!("{element}: expected a table value"));
    };
    check_unique(element, &parameter.fields)?;
    for name in required {
        if !parameter.fields.iter().any(|field| field.name == *name) {
            return Err(format!("{row_element} {name}: field is missing"));
        }
    }

    let mut bodies = Vec::new();
    for entries in rows {
        let entries = row_entries(element, entries, &parameter.fields)?;
        let Some(lines) = row(&entries)? else {
            continue;
        };
        if lines.is_empty() {
            return Err(format!("{row_element}: every field is left out"));
        }
        bodies.push(lines);
    }
    if bodies.is_empty() {
        return Ok(vec![format!("   <{element}/>")]);
    }
    let mut values = vec![format!("   <{element}>")];
    for lines in bodies {
        values.push(format!("    <{row_element}>"));
        values.extend(lines);
        values.push(format!("    </{row_element}>"));
    }
    values.push(format!("   </{element}>"));
    Ok(values)
}

fn entry_text(
    element: &str,
    field: &str,
    entries: &[(&FieldType, &TypedValue)],
) -> Result<String, String> {
    let (_, value) = entries
        .iter()
        .find(|(candidate, _)| candidate.name == field)
        .ok_or_else(|| format!("{element} {field}: field is missing"))?;
    let TypedValue::Text(text) = value else {
        return Err(format!("{element} {field}: expected a text value"));
    };
    Ok(text.trim_end_matches(' ').to_owned())
}

fn check_fields(fields: &[FieldType]) -> Result<(), String> {
    check_unique("TEXTPOOL", fields)?;
    for required in ["ID", "KEY"] {
        if !fields.iter().any(|field| field.name == required) {
            return Err(format!("TEXTPOOL {required}: field is missing"));
        }
    }
    Ok(())
}

fn check_unique(element: &str, fields: &[FieldType]) -> Result<(), String> {
    for (index, field) in fields.iter().enumerate() {
        if fields[..index].iter().any(|other| other.name == field.name) {
            return Err(format!("{element} {}: field repeats", field.name));
        }
    }
    Ok(())
}

fn structure_entries<'a>(
    element: &str,
    part: Part<'a>,
) -> Result<Vec<(&'a FieldType, &'a TypedValue)>, String> {
    let (parameter, value) = part;
    if parameter.abap_type != AbapType::Structure {
        return Err(format!("{element}: the parameter is not a structure"));
    }
    let TypedValue::Structure(entries) = value else {
        return Err(format!("{element}: expected a structure value"));
    };
    check_unique(element, &parameter.fields)?;
    row_entries(element, entries, &parameter.fields)
}

fn structure_rows(
    element: &str,
    entries: &[(&FieldType, &TypedValue)],
    cleared: &[&str],
    indent: usize,
) -> Result<Vec<String>, String> {
    let pad = " ".repeat(indent);
    let mut lines = Vec::new();
    for (field, value) in entries {
        if cleared.contains(&field.name.as_str()) {
            continue;
        }
        let label = format!("{element} {}", field.name);
        let Some(text) = leaf_text(&label, field.abap_type, value)? else {
            continue;
        };
        let line = format!("{pad}<{}>{}</{}>", field.name, escape(&text), field.name);
        if line.encode_utf16().count() > MAX_ROW {
            return Err(format!("{label}: XML row over {MAX_ROW} UTF-16 units"));
        }
        lines.push(line);
    }
    Ok(lines)
}

fn wrap_structure(name: &str, field_lines: Vec<String>) -> Vec<String> {
    if field_lines.is_empty() {
        return vec![format!("   <{name}/>")];
    }
    let mut lines = vec![format!("   <{name}>")];
    lines.extend(field_lines);
    lines.push(format!("   </{name}>"));
    lines
}

fn row_entries<'a>(
    element: &str,
    row: &'a [(String, TypedValue)],
    fields: &'a [FieldType],
) -> Result<Vec<(&'a FieldType, &'a TypedValue)>, String> {
    for (index, (name, _)) in row.iter().enumerate() {
        if !fields.iter().any(|field| &field.name == name) {
            return Err(format!("{element} {name}: no such field"));
        }
        if row[..index].iter().any(|(other, _)| other == name) {
            return Err(format!("{element} {name}: field repeats"));
        }
    }
    fields
        .iter()
        .map(|field| {
            row.iter()
                .find(|(name, _)| name == &field.name)
                .map(|(_, value)| (field, value))
                .ok_or_else(|| format!("{element} {}: no value", field.name))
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
