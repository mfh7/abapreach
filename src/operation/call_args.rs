//! The arguments of a typed function call, read from a JSON file and checked against the
//! description before anything is sent.

use crate::transport::rfc::{
    AbapType, Direction, MAX_CALL_ROWS, MAX_TYPED_STRING, TypedCall, TypedFunction, TypedParameter,
    TypedValue,
};
use AbapType::{
    Char, Date, Decf16, Decf34, Float, Int1, Int2, Int4, Int8, Numc, Other as OtherType, Packed,
    Raw, Structure, Table, Time, XString,
};
use Direction::{Changing, Export, Import, Tables};
use serde::Deserialize;
use serde::de::{Deserializer, MapAccess, SeqAccess, Visitor};
use std::fmt;

/// The most characters of a numeric text; repeats the private `MAX_TYPED_NUMERIC` of
/// `src/transport/rfc.rs`.
const MAX_TYPED_NUMERIC: usize = 64;

/// A JSON value that keeps every object entry, so a repeated key is not lost.
enum Json {
    Text(String),
    Integer(String),
    Float,
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
    Other,
}

struct JsonVisitor;

impl<'de> Visitor<'de> for JsonVisitor {
    type Value = Json;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON value")
    }

    fn visit_bool<E>(self, _: bool) -> Result<Json, E> {
        Ok(Json::Other)
    }

    fn visit_i64<E>(self, value: i64) -> Result<Json, E> {
        Ok(Json::Integer(value.to_string()))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Json, E> {
        Ok(Json::Integer(value.to_string()))
    }

    fn visit_f64<E>(self, _: f64) -> Result<Json, E> {
        Ok(Json::Float)
    }

    fn visit_str<E>(self, value: &str) -> Result<Json, E> {
        Ok(Json::Text(value.to_owned()))
    }

    fn visit_string<E>(self, value: String) -> Result<Json, E> {
        Ok(Json::Text(value))
    }

    fn visit_unit<E>(self) -> Result<Json, E> {
        Ok(Json::Other)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Json, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = seq.next_element::<Json>()? {
            items.push(item);
        }
        Ok(Json::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Json, A::Error> {
        let mut entries = Vec::new();
        while let Some(key) = map.next_key::<String>()? {
            let value = map.next_value::<Json>()?;
            entries.push((key, value));
        }
        Ok(Json::Object(entries))
    }
}

impl<'de> Deserialize<'de> for Json {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(JsonVisitor)
    }
}

/// Reads the bytes of a JSON arguments file and checks it against the function description.
/// Returns the given inputs and every output in description order; an error names the section,
/// parameter or field, never its value.
pub fn typed_call(function: &TypedFunction, arguments: &[u8]) -> Result<TypedCall, String> {
    let tree = serde_json::from_slice::<Json>(arguments)
        .map_err(|error| format!("the arguments file is not valid JSON: {error}"))?;
    check_duplicates(&tree)?;
    let Json::Object(root) = &tree else {
        return Err("the arguments file must be a JSON object".to_owned());
    };
    let mut sections: Vec<(&str, &[(String, Json)])> = Vec::new();
    for (key, value) in root {
        let section = match key.as_str() {
            "IMPORTING" | "CHANGING" | "TABLES" => key.as_str(),
            _ => return Err(format!("unknown section {key}")),
        };
        let Json::Object(entries) = value else {
            return Err(format!("section {section} must be a JSON object"));
        };
        sections.push((section, entries));
    }
    for (section, entries) in &sections {
        for (name, _) in *entries {
            let Some(parameter) = function.parameters.iter().find(|p| &p.name == name) else {
                return Err(format!("no parameter {name}"));
            };
            match section_of(parameter.direction) {
                Some(expected) if expected == *section => {}
                Some(expected) => {
                    return Err(format!(
                        "{name} is in the wrong section; expected {expected}"
                    ));
                }
                None => return Err(format!("{name} is in the wrong section; it takes no input")),
            }
        }
    }
    let mut inputs = Vec::new();
    for parameter in &function.parameters {
        let given = find_given(&sections, &parameter.name);
        let is_input = section_of(parameter.direction).is_some();
        if is_input && !parameter.optional && given.is_none() {
            let message = match parameter.direction {
                Tables => format!(
                    "parameter {} is required; an empty table is []",
                    parameter.name
                ),
                _ => format!("parameter {} is required", parameter.name),
            };
            return Err(message);
        }
        if is_output(parameter.direction) || given.is_some() {
            check_parameter_type(parameter)?;
        }
        if let Some(value) = given {
            inputs.push((parameter.name.clone(), parameter_value(parameter, value)?));
        }
    }
    let outputs = function
        .parameters
        .iter()
        .filter(|p| is_output(p.direction));
    Ok(TypedCall {
        function: function.name.clone(),
        inputs,
        outputs: outputs.map(|p| p.name.clone()).collect(),
    })
}

fn section_of(direction: Direction) -> Option<&'static str> {
    match direction {
        Import => Some("IMPORTING"),
        Changing => Some("CHANGING"),
        Tables => Some("TABLES"),
        _ => None,
    }
}

fn is_output(direction: Direction) -> bool {
    matches!(direction, Export | Changing | Tables)
}

fn find_given<'a>(sections: &'a [(&str, &'a [(String, Json)])], name: &str) -> Option<&'a Json> {
    sections
        .iter()
        .flat_map(|(_, entries)| entries.iter())
        .find(|(key, _)| key == name)
        .map(|(_, value)| value)
}

fn check_duplicates(value: &Json) -> Result<(), String> {
    match value {
        Json::Object(entries) => {
            for (index, (key, child)) in entries.iter().enumerate() {
                if entries[..index].iter().any(|(other, _)| other == key) {
                    return Err(format!("the key {key} repeats"));
                }
                check_duplicates(child)?;
            }
        }
        Json::Array(items) => items.iter().try_for_each(check_duplicates)?,
        _ => {}
    }
    Ok(())
}

pub(crate) fn check_parameter_type(parameter: &TypedParameter) -> Result<(), String> {
    let name = &parameter.name;
    if matches!(parameter.abap_type, OtherType(_)) {
        return Err(format!("parameter {name} has an unsupported type"));
    }
    if matches!(parameter.abap_type, Structure | Table) {
        for field in &parameter.fields {
            if field.name.is_empty() {
                return Err(format!("parameter {name} has an unnamed field"));
            }
            if matches!(field.abap_type, Structure | Table | OtherType(_)) {
                return Err(format!(
                    "{name} field {} has an unsupported type",
                    field.name
                ));
            }
        }
    }
    Ok(())
}

fn parameter_value(parameter: &TypedParameter, value: &Json) -> Result<TypedValue, String> {
    let name = &parameter.name;
    match parameter.abap_type {
        Structure => {
            let Json::Object(entries) = value else {
                return Err(format!("parameter {name} takes a structure object"));
            };
            Ok(TypedValue::Structure(fields_value(parameter, entries)?))
        }
        Table => {
            let Json::Array(rows) = value else {
                return Err(format!("parameter {name} takes a table array"));
            };
            if rows.len() > MAX_CALL_ROWS {
                return Err(format!("{name} is over the {MAX_CALL_ROWS} row limit"));
            }
            let mut lines = Vec::with_capacity(rows.len());
            for row in rows {
                let Json::Object(entries) = row else {
                    return Err(format!("{name} row takes a structure object"));
                };
                lines.push(fields_value(parameter, entries)?);
            }
            Ok(TypedValue::Table(lines))
        }
        abap_type => leaf_value(name, abap_type, parameter.length, value),
    }
}

fn fields_value(
    parameter: &TypedParameter,
    entries: &[(String, Json)],
) -> Result<Vec<(String, TypedValue)>, String> {
    for (key, _) in entries {
        if !parameter.fields.iter().any(|field| &field.name == key) {
            return Err(format!("parameter {} has no field {key}", parameter.name));
        }
    }
    let mut fields = Vec::new();
    for field in &parameter.fields {
        let Some((_, value)) = entries.iter().find(|(key, _)| key == &field.name) else {
            continue;
        };
        let label = format!("parameter {} field {}", parameter.name, field.name);
        let value = leaf_value(&label, field.abap_type, field.length, value)?;
        fields.push((field.name.clone(), value));
    }
    Ok(fields)
}

fn leaf_value(
    label: &str,
    abap_type: AbapType,
    length: u32,
    value: &Json,
) -> Result<TypedValue, String> {
    let (is_text, limit) = match abap_type {
        Char | Numc | Date | Time => (true, length as usize),
        Int1 | Int2 | Int4 | Int8 | Packed | Float | Decf16 | Decf34 => (true, MAX_TYPED_NUMERIC),
        AbapType::String => (true, MAX_TYPED_STRING),
        Raw => (false, length as usize),
        XString => (false, MAX_TYPED_STRING),
        Structure | Table | OtherType(_) => {
            return Err(format!("{label} has an unsupported type"));
        }
    };
    let converted = match value {
        Json::Float => {
            return Err(format!("{label}: write a fraction or exponent as text"));
        }
        Json::Array(_) | Json::Object(_) | Json::Other => {
            if is_text {
                return Err(format!("{label} takes a text or integer value"));
            }
            return Err(format!("{label} takes hex text"));
        }
        Json::Text(text) if is_text => TypedValue::Text(text.clone()),
        Json::Integer(digits) if is_text => TypedValue::Text(digits.clone()),
        Json::Integer(_) => return Err(format!("{label} takes hex text, not a number")),
        Json::Text(text) => {
            let Some(bytes) = hex_bytes(text) else {
                return Err(format!("{label} takes hex text of even length"));
            };
            TypedValue::Bytes(bytes)
        }
    };
    let (size, unit) = match &converted {
        TypedValue::Text(text) => (text.chars().count(), "characters"),
        TypedValue::Bytes(bytes) => (bytes.len(), "bytes"),
        _ => unreachable!(),
    };
    if size > limit {
        return Err(format!("{label} is over the limit of {limit} {unit}"));
    }
    Ok(converted)
}

fn hex_bytes(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    text.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            let high = (pair[0] as char).to_digit(16)? as u8;
            let low = (pair[1] as char).to_digit(16)? as u8;
            Some((high << 4) | low)
        })
        .collect()
}
