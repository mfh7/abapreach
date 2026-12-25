//! The field list of a DDIC table or structure, read through the data preview.
//!
//! Three SELECTs in order: DD03L for the active fields, DD04T for the English texts of data
//! elements and DD03T for the English texts of directly typed fields. No other language is read
//! (D-1150).

use crate::operation::dictionary::PreviewError;
use crate::operation::read_table::{CLI_MAX_ROWS, TableData, identifier};
use crate::operation::sql;
use crate::policy::Policies;
use crate::transport::SadtTransport;
use std::collections::HashMap;
use std::fmt::Write;

const HEADER: &str = "FIELDNAME|KEY|DATATYPE|LENG|DECIMALS|DESCRIPTION";

/// Why the field list could not be read or rendered.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FieldsError {
    /// The name or one statement was refused locally.
    Stop(String),
    /// The data preview or its dictionary check failed; 3b routes this with
    /// `preview_error_attempt`.
    Read(PreviewError),
    /// The reply cannot give a complete field list.
    Unusable(String),
}

fn fields_statement(name: &str) -> String {
    format!(
        "SELECT FIELDNAME, KEYFLAG, DATATYPE, LENG, DECIMALS, ROLLNAME FROM DD03L WHERE TABNAME = '{name}' AND AS4LOCAL = 'A' ORDER BY POSITION"
    )
}

fn element_texts_statement(name: &str) -> String {
    format!(
        "SELECT DD03L~FIELDNAME, DD04T~DDTEXT FROM DD03L INNER JOIN DD04T ON DD03L~ROLLNAME = DD04T~ROLLNAME WHERE DD03L~TABNAME = '{name}' AND DD03L~AS4LOCAL = 'A' AND DD04T~DDLANGUAGE = 'E' AND DD04T~AS4LOCAL = 'A'"
    )
}

fn field_texts_statement(name: &str) -> String {
    format!(
        "SELECT FIELDNAME, DDTEXT FROM DD03T WHERE TABNAME = '{name}' AND DDLANGUAGE = 'E' AND AS4LOCAL = 'A'"
    )
}

fn fetch(
    transport: &mut dyn SadtTransport,
    statement: &str,
    policies: &Policies,
) -> Result<TableData, FieldsError> {
    let query = sql::Query::new(statement, CLI_MAX_ROWS, CLI_MAX_ROWS, policies)
        .map_err(FieldsError::Stop)?;
    sql::run(transport, query, policies).map_err(FieldsError::Read)
}

fn cut(name: &str) -> FieldsError {
    FieldsError::Unusable(format!(
        "the field list of {name} may be cut at {CLI_MAX_ROWS} rows"
    ))
}

/// The column cells, trimmed, with tabs and line breaks turned into spaces.
fn column(data: &TableData, name: &str) -> Result<Vec<String>, FieldsError> {
    let index = data
        .column(name)
        .ok_or_else(|| FieldsError::Unusable(format!("the reply has no {name} column")))?;

    Ok(data
        .rows
        .iter()
        .map(|row| row[index].trim().replace(['\t', '\r', '\n'], " "))
        .collect())
}

fn integer(value: &str) -> Result<String, FieldsError> {
    if value.is_empty() {
        return Ok("0".to_owned());
    }

    value
        .parse::<u32>()
        .map(|number| number.to_string())
        .map_err(|_| FieldsError::Unusable(format!("{value:?} is not a number")))
}

fn texts(data: &TableData, key: &str, value: &str) -> Result<HashMap<String, String>, FieldsError> {
    Ok(column(data, key)?
        .into_iter()
        .zip(column(data, value)?)
        .collect())
}

/// Reads the active fields of `name` and prints them with the English descriptions, one line per
/// field after the header. Every line ends in a newline.
pub fn read(
    transport: &mut dyn SadtTransport,
    name: &str,
    policies: &Policies,
) -> Result<String, FieldsError> {
    let name = identifier("table", name).map_err(FieldsError::Stop)?;

    let fields = fetch(transport, &fields_statement(&name), policies)?;
    if fields.rows.is_empty() {
        return Err(FieldsError::Unusable(format!(
            "{name} has no active fields in DD03L"
        )));
    }
    if fields.rows.len() >= CLI_MAX_ROWS as usize {
        return Err(cut(&name));
    }

    let field_names = column(&fields, "FIELDNAME")?;
    let keyflags = column(&fields, "KEYFLAG")?;
    let datatypes = column(&fields, "DATATYPE")?;
    let lengths = column(&fields, "LENG")?
        .iter()
        .map(|value| integer(value))
        .collect::<Result<Vec<_>, _>>()?;
    let decimals = column(&fields, "DECIMALS")?
        .iter()
        .map(|value| integer(value))
        .collect::<Result<Vec<_>, _>>()?;
    let rollnames = column(&fields, "ROLLNAME")?;

    let elements = fetch(transport, &element_texts_statement(&name), policies)?;
    if elements.rows.len() >= CLI_MAX_ROWS as usize {
        return Err(cut(&name));
    }
    let element_texts = texts(&elements, "FIELDNAME", "DDTEXT")?;

    let typed = fetch(transport, &field_texts_statement(&name), policies)?;
    if typed.rows.len() >= CLI_MAX_ROWS as usize {
        return Err(cut(&name));
    }
    let field_texts = texts(&typed, "FIELDNAME", "DDTEXT")?;

    let mut out = String::from(HEADER);
    out.push('\n');

    for (index, field) in field_names.iter().enumerate() {
        if field.starts_with('.') {
            continue;
        }

        let key = if keyflags[index].eq_ignore_ascii_case("X") {
            "X"
        } else {
            ""
        };
        let description = if rollnames[index].is_empty() {
            field_texts.get(field)
        } else {
            element_texts.get(field)
        }
        .map(String::as_str)
        .unwrap_or("");

        let _ = writeln!(
            out,
            "{field}|{key}|{}|{}|{}|{description}",
            datatypes[index], lengths[index], decimals[index]
        );
    }

    Ok(out)
}
