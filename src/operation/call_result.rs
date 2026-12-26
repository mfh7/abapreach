//! The result of a typed function call as compact JSON text, with its warning lines.

use super::call_args::check_parameter_type;
use crate::transport::rfc::{
    AbapType, Direction, TypedFunction, TypedParameter, TypedResult, TypedValue,
};
use std::fmt::Write as _;

/// The JSON text of one call result and the warnings about rows it left out.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CallResult {
    pub json: String,
    pub warnings: Vec<String>,
}

enum Output {
    Value(String),
    Table(TableOutput),
}

struct TableOutput {
    name: String,
    rows: Vec<String>,
    row_cut: usize,
    byte_cut: usize,
}

struct SectionOut {
    label: &'static str,
    params: Vec<(String, Output)>,
}

/// Renders `result` against `function`, applying the row limit first and then the byte limit.
pub fn call_result(
    function: &TypedFunction,
    result: &TypedResult,
    row_limit: usize,
    byte_limit: usize,
) -> Result<CallResult, String> {
    let mut sections = build_sections(function, result, row_limit)?;
    apply_byte_limit(&mut sections, byte_limit);
    Ok(CallResult {
        json: render(&sections),
        warnings: warnings(&sections),
    })
}

fn build_sections(
    function: &TypedFunction,
    result: &TypedResult,
    row_limit: usize,
) -> Result<Vec<SectionOut>, String> {
    let definitions = [
        (Direction::Export, "EXPORTING"),
        (Direction::Changing, "CHANGING"),
        (Direction::Tables, "TABLES"),
    ];
    let mut sections = Vec::new();
    for (direction, label) in definitions {
        let mut params = Vec::new();
        for parameter in &function.parameters {
            if parameter.direction != direction {
                continue;
            }
            let Some((_, value)) = result
                .outputs
                .iter()
                .find(|(name, _)| name == &parameter.name)
            else {
                return Err(format!("the result lacks output {}", parameter.name));
            };
            check_parameter_type(parameter)?;
            let output = render_parameter(parameter, value, row_limit)?;
            params.push((parameter.name.clone(), output));
        }
        if !params.is_empty() {
            sections.push(SectionOut { label, params });
        }
    }
    Ok(sections)
}

fn render_parameter(
    parameter: &TypedParameter,
    value: &TypedValue,
    row_limit: usize,
) -> Result<Output, String> {
    let name = &parameter.name;
    match parameter.abap_type {
        AbapType::Structure => {
            let TypedValue::Structure(entries) = value else {
                return Err(format!("parameter {name} does not hold a structure"));
            };
            let fields = render_fields(parameter, None, entries)?;
            Ok(Output::Value(object(fields)))
        }
        AbapType::Table => {
            let TypedValue::Table(rows) = value else {
                return Err(format!("parameter {name} does not hold a table"));
            };
            let mut kept = Vec::with_capacity(rows.len().min(row_limit));
            let mut kept_count = 0;
            for (index, row) in rows.iter().enumerate() {
                let fields = render_fields(parameter, Some(index), row)?;
                if kept_count < row_limit {
                    kept.push(object(fields));
                    kept_count += 1;
                }
            }
            Ok(Output::Table(TableOutput {
                name: name.clone(),
                rows: kept,
                row_cut: rows.len() - kept_count,
                byte_cut: 0,
            }))
        }
        abap_type => {
            let label = format!("parameter {name}");
            Ok(Output::Value(render_leaf(&label, abap_type, value)?))
        }
    }
}

fn render_fields(
    parameter: &TypedParameter,
    row: Option<usize>,
    entries: &[(String, TypedValue)],
) -> Result<Vec<(String, String)>, String> {
    let label = match row {
        Some(index) => format!("parameter {} row {}", parameter.name, index + 1),
        None => format!("parameter {}", parameter.name),
    };
    for (index, (key, _)) in entries.iter().enumerate() {
        if !parameter.fields.iter().any(|field| &field.name == key) {
            return Err(format!("{label} has no field {key}"));
        }
        if entries[..index].iter().any(|(other, _)| other == key) {
            return Err(format!("{label} field {key} repeats"));
        }
    }
    let mut rendered = Vec::with_capacity(parameter.fields.len());
    for field in &parameter.fields {
        let Some((_, value)) = entries.iter().find(|(key, _)| key == &field.name) else {
            return Err(format!("{label} lacks field {}", field.name));
        };
        let field_label = format!("{label} field {}", field.name);
        let text = render_leaf(&field_label, field.abap_type, value)?;
        rendered.push((field.name.clone(), text));
    }
    Ok(rendered)
}

fn render_leaf(label: &str, abap_type: AbapType, value: &TypedValue) -> Result<String, String> {
    match (abap_type, value) {
        (AbapType::Raw | AbapType::XString, TypedValue::Bytes(bytes)) => Ok(quote(&hex(bytes))),
        (AbapType::Raw | AbapType::XString, _) => Err(format!("{label} takes a bytes value")),
        (AbapType::Structure | AbapType::Table | AbapType::Other(_), _) => {
            Err(format!("{label} has an unsupported type"))
        }
        (_, TypedValue::Text(text)) => Ok(quote(text)),
        (_, _) => Err(format!("{label} takes a text value")),
    }
}

fn object(fields: Vec<(String, String)>) -> String {
    let parts: Vec<String> = fields
        .into_iter()
        .map(|(name, value)| format!("{}:{value}", quote(&name)))
        .collect();
    format!("{{{}}}", parts.join(","))
}

fn quote(text: &str) -> String {
    let quoted = serde_json::to_string(text).expect("a string encodes as JSON");
    if !quoted.chars().any(char::is_control) {
        return quoted;
    }
    let mut escaped = String::with_capacity(quoted.len());
    for character in quoted.chars() {
        if character.is_control() {
            write!(escaped, "\\u{:04x}", character as u32)
                .expect("writing to a String cannot fail");
        } else {
            escaped.push(character);
        }
    }
    escaped
}

fn hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(text, "{byte:02X}").expect("writing to a String cannot fail");
    }
    text
}

fn table_positions(sections: &[SectionOut]) -> Vec<(usize, usize)> {
    let mut positions = Vec::new();
    for (section_index, section) in sections.iter().enumerate() {
        for (param_index, (_, output)) in section.params.iter().enumerate() {
            if matches!(output, Output::Table(_)) {
                positions.push((section_index, param_index));
            }
        }
    }
    positions
}

fn total_bytes(sections: &[SectionOut]) -> usize {
    let mut len = 2;
    for (section_index, section) in sections.iter().enumerate() {
        if section_index > 0 {
            len += 1;
        }
        len += quote(section.label).len() + 1 + 2;
        for (param_index, (name, output)) in section.params.iter().enumerate() {
            if param_index > 0 {
                len += 1;
            }
            len += quote(name).len() + 1;
            match output {
                Output::Value(text) => len += text.len(),
                Output::Table(table) => {
                    len += 2 + table.rows.iter().map(String::len).sum::<usize>();
                    len += table.rows.len().saturating_sub(1);
                }
            }
        }
    }
    len
}

fn apply_byte_limit(sections: &mut [SectionOut], byte_limit: usize) {
    let mut total = total_bytes(sections);
    for (section_index, param_index) in table_positions(sections).into_iter().rev() {
        while total > byte_limit {
            let Output::Table(table) = &mut sections[section_index].params[param_index].1 else {
                unreachable!("table_positions lists tables only");
            };
            let Some(row) = table.rows.pop() else {
                break;
            };
            total -= row.len() + usize::from(!table.rows.is_empty());
            table.byte_cut += 1;
        }
    }
}

fn render(sections: &[SectionOut]) -> String {
    let mut json = String::from("{");
    for (section_index, section) in sections.iter().enumerate() {
        if section_index > 0 {
            json.push(',');
        }
        write!(json, "{}:{{", quote(section.label)).expect("writing to a String cannot fail");
        for (param_index, (name, output)) in section.params.iter().enumerate() {
            if param_index > 0 {
                json.push(',');
            }
            write!(json, "{}:", quote(name)).expect("writing to a String cannot fail");
            match output {
                Output::Value(text) => json.push_str(text),
                Output::Table(table) => {
                    write!(json, "[{}]", table.rows.join(","))
                        .expect("writing to a String cannot fail");
                }
            }
        }
        json.push('}');
    }
    json.push('}');
    json
}

fn cut_line(name: &str, count: usize, limit: &str) -> String {
    format!("W: table {name}: {count} rows left out by the {limit} limit")
}

fn warnings(sections: &[SectionOut]) -> Vec<String> {
    let mut lines = Vec::new();
    for section in sections {
        for (_, output) in &section.params {
            let Output::Table(table) = output else {
                continue;
            };
            if table.row_cut > 0 {
                lines.push(cut_line(&table.name, table.row_cut, "row"));
            }
            if table.byte_cut > 0 {
                lines.push(cut_line(&table.name, table.byte_cut, "byte"));
            }
        }
    }
    lines
}
