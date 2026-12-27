//! Reads a table or structure definition over RFC, without the temporary runner class.

use crate::hash::source_hash;
use crate::operation::ddic_xml::tabl_xml;
use crate::operation::language::sap_language;
use crate::transport::rfc::{
    FunctionApi, SYSTEM_INFO_FUNCTION, SYSTEM_INFO_STRUCTURE, TypedCall, TypedFunction,
    TypedParameter, TypedResult, TypedValue,
};

/// The standard function module that returns the definition of a table or structure.
const TABL_FUNCTION: &str = "RS_ABAP_GET_DDIF_TABL_E";
/// The system release whose reply layout the reader knows.
const RELEASE: &str = "758";
/// The `RFCSI_EXPORT` field that holds the release.
const RELEASE_FIELD: &str = "RFCSAPRL";
const P_NAME: &str = "P_NAME";
const P_STATE: &str = "P_STATE";
const P_LANGU: &str = "P_LANGU";
/// The output that reports which state of the definition was read.
const GOTSTATE: &str = "P_GOTSTATE";
/// The state the reader asks for and the one the module must report.
const ACTIVE: &str = "A";
/// The seven outputs `tabl_xml` takes, in its order.
const PARTS: [&str; 7] = [
    "P_DD02V_WA",
    "P_DD09L_WA",
    "P_DD03P_TAB",
    "P_DD05M_TAB",
    "P_DD08V_TAB",
    "P_DD35V_TAB",
    "P_DD36M_TAB",
];
/// Every output the module call asks for, in order.
const OUTPUTS: [&str; 8] = [
    "P_DD02V_WA",
    "P_DD09L_WA",
    "P_GOTSTATE",
    "P_DD03P_TAB",
    "P_DD05M_TAB",
    "P_DD08V_TAB",
    "P_DD35V_TAB",
    "P_DD36M_TAB",
];

/// The XML rows of a table or structure read over RFC and their source hash.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DdicSource {
    pub rows: Vec<String>,
    pub hash: String,
}

/// Reads the active definition of `name` over one `FunctionApi` handle. `lang` is the connection's
/// ISO language code. `Err` is the reason the read is unavailable; it holds no reply value.
pub fn read_tabl(api: &mut dyn FunctionApi, name: &str, lang: &str) -> Result<DdicSource, String> {
    let Some(key) = sap_language(lang) else {
        return Err("the connection language has no SAP language key".to_owned());
    };

    check_release(api)?;

    let description = api
        .describe_function_types(TABL_FUNCTION)
        .map_err(|_| format!("the description of {TABL_FUNCTION} failed"))?
        .ok_or_else(|| format!("function module {TABL_FUNCTION} is missing"))?;
    require_parameters(&description)?;

    let call = TypedCall {
        function: TABL_FUNCTION.to_owned(),
        inputs: vec![
            (P_NAME.to_owned(), TypedValue::Text(name.to_owned())),
            (P_STATE.to_owned(), TypedValue::Text(ACTIVE.to_owned())),
            (P_LANGU.to_owned(), TypedValue::Text(key.to_string())),
        ],
        outputs: OUTPUTS.iter().map(|output| (*output).to_owned()).collect(),
    };
    let result = api
        .call_function_typed(&call)
        .map_err(|_| format!("the call of {TABL_FUNCTION} failed"))?;

    check_gotstate(&result)?;

    let parts = [
        part(&description, &result, PARTS[0])?,
        part(&description, &result, PARTS[1])?,
        part(&description, &result, PARTS[2])?,
        part(&description, &result, PARTS[3])?,
        part(&description, &result, PARTS[4])?,
        part(&description, &result, PARTS[5])?,
        part(&description, &result, PARTS[6])?,
    ];
    let rows = tabl_xml(parts).map_err(|message| format!("the table XML: {message}"))?;
    let hash = source_hash(&rows);

    Ok(DdicSource { rows, hash })
}

/// Asks `RFC_SYSTEM_INFO` for `RFCSI_EXPORT` and accepts only release `758`.
fn check_release(api: &mut dyn FunctionApi) -> Result<(), String> {
    let call = TypedCall {
        function: SYSTEM_INFO_FUNCTION.to_owned(),
        inputs: Vec::new(),
        outputs: vec![SYSTEM_INFO_STRUCTURE.to_owned()],
    };
    let result = api
        .call_function_typed(&call)
        .map_err(|_| format!("the call of {SYSTEM_INFO_FUNCTION} failed"))?;
    let Some((_, value)) = result
        .outputs
        .iter()
        .find(|(output, _)| output == SYSTEM_INFO_STRUCTURE)
    else {
        return Err(format!(
            "{SYSTEM_INFO_STRUCTURE} is missing from the reply of {SYSTEM_INFO_FUNCTION}"
        ));
    };
    let TypedValue::Structure(entries) = value else {
        return Err(format!("{SYSTEM_INFO_STRUCTURE} is not a structure"));
    };
    let Some((_, value)) = entries.iter().find(|(field, _)| field == RELEASE_FIELD) else {
        return Err(format!(
            "{SYSTEM_INFO_STRUCTURE} {RELEASE_FIELD} is missing"
        ));
    };
    let TypedValue::Text(text) = value else {
        return Err(format!(
            "{SYSTEM_INFO_STRUCTURE} {RELEASE_FIELD} is not a text value"
        ));
    };
    if text.trim_end_matches(' ') != RELEASE {
        return Err(format!(
            "the system release is not {RELEASE}: the DDIC read is unavailable"
        ));
    }
    Ok(())
}

/// Checks that the module describes every input and output the call names.
fn require_parameters(description: &TypedFunction) -> Result<(), String> {
    let needed = [P_NAME, P_STATE, P_LANGU].into_iter().chain(OUTPUTS);

    for name in needed {
        if !description
            .parameters
            .iter()
            .any(|parameter| parameter.name == name)
        {
            return Err(format!("{TABL_FUNCTION}: parameter {name} is missing"));
        }
    }
    Ok(())
}

/// Accepts only the active state as the module's got-state.
fn check_gotstate(result: &TypedResult) -> Result<(), String> {
    let Some((_, value)) = result.outputs.iter().find(|(output, _)| output == GOTSTATE) else {
        return Err(format!("{TABL_FUNCTION}: output {GOTSTATE} is missing"));
    };
    let TypedValue::Text(text) = value else {
        return Err(format!("{TABL_FUNCTION}: {GOTSTATE} is not a text value"));
    };
    if text != ACTIVE {
        return Err(format!(
            "{TABL_FUNCTION}: did not return the active definition"
        ));
    }
    Ok(())
}

/// One `tabl_xml` part: its parameter from the description and its value from the reply.
fn part<'a>(
    description: &'a TypedFunction,
    result: &'a TypedResult,
    name: &str,
) -> Result<(&'a TypedParameter, &'a TypedValue), String> {
    let parameter = description
        .parameters
        .iter()
        .find(|parameter| parameter.name == name)
        .ok_or_else(|| format!("{TABL_FUNCTION}: parameter {name} is missing"))?;
    let value = result
        .outputs
        .iter()
        .find(|(output, _)| output == name)
        .map(|(_, value)| value)
        .ok_or_else(|| format!("{TABL_FUNCTION}: output {name} is missing"))?;

    Ok((parameter, value))
}
