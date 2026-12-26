//! The text of a typed function description: one line per parameter in description order and one
//! indented line per field of a structure or table.
use super::call_args::check_parameter_type;
use super::transport_check::printable;
use crate::transport::rfc::{AbapType, Direction, FieldType, TypedFunction, TypedParameter};

/// The lines of `function` in description order. Every line goes through [`printable`].
pub fn describe_lines(function: &TypedFunction) -> Vec<String> {
    let mut lines = Vec::new();

    for parameter in &function.parameters {
        lines.push(printable(&parameter_line(parameter)));

        if matches!(parameter.abap_type, AbapType::Structure | AbapType::Table) {
            for field in &parameter.fields {
                lines.push(printable(&field_line(field)));
            }
        }
    }

    lines
}

fn parameter_line(parameter: &TypedParameter) -> String {
    let mut line = format!(
        "{} {} {}{}{}",
        section(parameter.direction),
        parameter.name,
        type_name(parameter.abap_type),
        length_part(parameter.abap_type, parameter.length),
        decimals_part(parameter.abap_type, parameter.decimals)
    );

    if matches!(
        parameter.direction,
        Direction::Import | Direction::Changing | Direction::Tables
    ) {
        line.push_str(if parameter.optional {
            " optional"
        } else {
            " required"
        });
    }

    if let Err(reason) = check_parameter_type(parameter) {
        line.push_str(" UNSUPPORTED: ");
        line.push_str(&reason);
    }

    line
}

fn field_line(field: &FieldType) -> String {
    let name = if field.name.is_empty() {
        "(unnamed)"
    } else {
        field.name.as_str()
    };

    format!(
        "  {name} {}{}{}",
        type_name(field.abap_type),
        length_part(field.abap_type, field.length),
        decimals_part(field.abap_type, field.decimals)
    )
}

fn section(direction: Direction) -> String {
    match direction {
        Direction::Import => "IMPORTING".to_owned(),
        Direction::Export => "EXPORTING".to_owned(),
        Direction::Changing => "CHANGING".to_owned(),
        Direction::Tables => "TABLES".to_owned(),
        Direction::Other(code) => format!("OTHER({code})"),
    }
}

fn type_name(abap_type: AbapType) -> String {
    match abap_type {
        AbapType::Char => "CHAR".to_owned(),
        AbapType::Date => "DATE".to_owned(),
        AbapType::Packed => "PACKED".to_owned(),
        AbapType::Time => "TIME".to_owned(),
        AbapType::Raw => "RAW".to_owned(),
        AbapType::Table => "TABLE".to_owned(),
        AbapType::Numc => "NUMC".to_owned(),
        AbapType::Float => "FLOAT".to_owned(),
        AbapType::Int4 => "INT4".to_owned(),
        AbapType::Int2 => "INT2".to_owned(),
        AbapType::Int1 => "INT1".to_owned(),
        AbapType::Structure => "STRUCTURE".to_owned(),
        AbapType::Decf16 => "DECF16".to_owned(),
        AbapType::Decf34 => "DECF34".to_owned(),
        AbapType::String => "STRING".to_owned(),
        AbapType::XString => "XSTRING".to_owned(),
        AbapType::Int8 => "INT8".to_owned(),
        AbapType::Other(code) => format!("OTHER({code})"),
    }
}

fn length_part(abap_type: AbapType, length: u32) -> String {
    let unit = match abap_type {
        AbapType::String | AbapType::XString | AbapType::Structure | AbapType::Table => {
            return String::new();
        }
        AbapType::Char | AbapType::Numc | AbapType::Date | AbapType::Time => "characters",
        _ => "bytes",
    };

    format!(" {length} {unit}")
}

fn decimals_part(abap_type: AbapType, decimals: u32) -> String {
    if matches!(abap_type, AbapType::Packed) {
        format!(" decimals {decimals}")
    } else {
        String::new()
    }
}
