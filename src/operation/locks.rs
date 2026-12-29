//! The enqueue (SM12) entries, read with the standard `ENQUEUE_READ` function module.
//!
//! `list` reads the logon user's entries: the call sends no `GUNAME` and no `GCLIENT`, so SAP
//! keeps the logon user and the own client. It reads no user into an entry.
//! `list_all` reads the entries of every user and reads user and client into each entry; a later
//! command decides how to show them.
//! Each entry of `list` prints as one plain line; no user, host or owner id is in it.

use crate::transport::TransportError;
use crate::transport::rfc::{FunctionApi, TypedCall, TypedResult, TypedValue};
use serde::{Deserialize, Serialize};

/// The standard function module that lists enqueue entries.
pub const ENQUEUE_READ: &str = "ENQUEUE_READ";

/// Its exporting table.
const ENQ: &str = "ENQ";

/// One enqueue entry of the logon user.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LockEntry {
    pub object: String,
    pub argument: String,
    pub mode: String,
    pub transaction: String,
    pub date: String,
    pub time: String,
}

impl LockEntry {
    /// `<GNAME> <GARG> mode <GMODE> transaction <GTCODE or -> since <YYYY-MM-DD> <HH:MM:SS>`.
    /// A control character in any value prints as `?`; a date or time of an unexpected length
    /// prints as received.
    pub fn line(&self) -> String {
        let object = printable(&self.object);
        let argument = printable(&self.argument);
        let mode = printable(&self.mode);
        let transaction = printable(&self.transaction);
        let transaction = if transaction.is_empty() {
            "-".to_owned()
        } else {
            transaction
        };
        let date = date_text(&printable(&self.date));
        let time = time_text(&printable(&self.time));

        format!("{object} {argument} mode {mode} transaction {transaction} since {date} {time}")
    }
}

fn protocol(detail: &str) -> TransportError {
    TransportError::Protocol(format!("{ENQUEUE_READ}: {detail}"))
}

/// One enqueue entry together with the user and client that hold it, as received from SAP.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UserLock {
    pub entry: LockEntry,
    pub user: String,
    pub client: String,
}

/// The text of one field of an `ENQ` row, or `Protocol` when the field is absent or not text.
fn field(row: &[(String, TypedValue)], index: usize, name: &str) -> Result<String, TransportError> {
    let Some((_, value)) = row.iter().find(|(field, _)| field == name) else {
        return Err(protocol(&format!("row {index} has no {name}")));
    };

    match value {
        TypedValue::Text(text) => Ok(text.clone()),
        _ => Err(protocol(&format!("row {index} field {name} is not text"))),
    }
}

pub(crate) fn printable(value: &str) -> String {
    value
        .chars()
        .map(|character| {
            if character.is_control() {
                '?'
            } else {
                character
            }
        })
        .collect()
}

pub(crate) fn date_text(value: &str) -> String {
    if value.len() == 8 && value.bytes().all(|byte| byte.is_ascii_digit()) {
        format!("{}-{}-{}", &value[0..4], &value[4..6], &value[6..8])
    } else {
        value.to_owned()
    }
}

pub(crate) fn time_text(value: &str) -> String {
    if value.len() == 6 && value.bytes().all(|byte| byte.is_ascii_digit()) {
        format!("{}:{}:{}", &value[0..2], &value[2..4], &value[4..6])
    } else {
        value.to_owned()
    }
}

/// The logon user's enqueue entries, in SAP's order. A `name` keeps the entries whose argument
/// contains it, ASCII case-insensitively; no mapping per object type is applied.
pub fn list(
    api: &mut dyn FunctionApi,
    name: Option<&str>,
) -> Result<Vec<LockEntry>, TransportError> {
    let call = TypedCall {
        function: ENQUEUE_READ.to_owned(),
        inputs: Vec::new(),
        outputs: vec![ENQ.to_owned()],
    };
    let result = api.call_function_typed(&call)?;
    let rows = table_rows(&result)?;
    let mut entries = Vec::with_capacity(rows.len());

    for (index, row) in rows.iter().enumerate() {
        entries.push(LockEntry {
            object: field(row, index, "GNAME")?,
            argument: field(row, index, "GARG")?,
            mode: field(row, index, "GMODE")?,
            transaction: field(row, index, "GTCODE")?,
            date: field(row, index, "GTDATE")?,
            time: field(row, index, "GTTIME")?,
        });
    }

    if let Some(name) = name {
        let needle = name.to_ascii_lowercase();

        entries.retain(|entry| entry.argument.to_ascii_lowercase().contains(&needle));
    }

    Ok(entries)
}

/// The enqueue entries of all users, in SAP's order. A `name` keeps the entries whose argument
/// contains it, ASCII case-insensitively; an empty name keeps every entry.
///
/// Both `GUNAME` and `GCLIENT` are sent as empty text, which leaves the function module's
/// defaults (`SY-UNAME`, `SY-MANDT`) out of the call. UNVERIFIED: that a blank value makes the
/// kernel (`C_ENQUEUE`) return the entries of every user and every client. Fakes cannot show
/// it and this code has not been run against a live system.
pub fn list_all(api: &mut dyn FunctionApi, name: &str) -> Result<Vec<UserLock>, TransportError> {
    let call = TypedCall {
        function: ENQUEUE_READ.to_owned(),
        inputs: vec![
            ("GUNAME".to_owned(), TypedValue::Text(String::new())),
            ("GCLIENT".to_owned(), TypedValue::Text(String::new())),
        ],
        outputs: vec![ENQ.to_owned()],
    };
    let result = api.call_function_typed(&call)?;
    let rows = table_rows(&result)?;
    let mut entries = Vec::with_capacity(rows.len());

    for (index, row) in rows.iter().enumerate() {
        entries.push(UserLock {
            entry: LockEntry {
                object: field(row, index, "GNAME")?,
                argument: field(row, index, "GARG")?,
                mode: field(row, index, "GMODE")?,
                transaction: field(row, index, "GTCODE")?,
                date: field(row, index, "GTDATE")?,
                time: field(row, index, "GTTIME")?,
            },
            user: field(row, index, "GUNAME")?,
            client: field(row, index, "GCLIENT")?,
        });
    }

    let needle = name.to_ascii_lowercase();
    entries.retain(|lock| lock.entry.argument.to_ascii_lowercase().contains(&needle));

    Ok(entries)
}

fn table_rows(result: &TypedResult) -> Result<&Vec<Vec<(String, TypedValue)>>, TransportError> {
    let Some((_, value)) = result.outputs.iter().find(|(name, _)| name == ENQ) else {
        return Err(protocol("the reply has no ENQ table"));
    };

    match value {
        TypedValue::Table(rows) => Ok(rows),
        _ => Err(protocol("ENQ is not a table")),
    }
}

/// One enqueue entry of the logon user, with every field `ENQUEUE_READ` returns.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "UPPERCASE", deny_unknown_fields)]
pub struct OwnLock {
    pub gname: String,
    pub garg: String,
    pub gmode: String,
    pub gusr: String,
    pub gusrvb: String,
    pub gobj: String,
    pub gclient: String,
    pub guname: String,
    pub gtdate: String,
    pub gttime: String,
}

/// The logon user's enqueue entries, in SAP's order. `ENQUEUE_READ` without inputs returns only
/// the logon user's entries in the logon client.
pub fn list_own(api: &mut dyn FunctionApi) -> Result<Vec<OwnLock>, TransportError> {
    let call = TypedCall {
        function: ENQUEUE_READ.to_owned(),
        inputs: Vec::new(),
        outputs: vec![ENQ.to_owned()],
    };
    let result = api.call_function_typed(&call)?;
    let rows = table_rows(&result)?;
    rows.iter()
        .enumerate()
        .map(|(index, row)| {
            Ok(OwnLock {
                gname: field(row, index, "GNAME")?,
                garg: field(row, index, "GARG")?,
                gmode: field(row, index, "GMODE")?,
                gusr: field(row, index, "GUSR")?,
                gusrvb: field(row, index, "GUSRVB")?,
                gobj: field(row, index, "GOBJ")?,
                gclient: field(row, index, "GCLIENT")?,
                guname: field(row, index, "GUNAME")?,
                gtdate: field(row, index, "GTDATE")?,
                gttime: field(row, index, "GTTIME")?,
            })
        })
        .collect()
}
