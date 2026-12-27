//! The plan of `unlock`: matching own SM12 entries, safe literals and the JSON file.
use crate::operation::locks::{OwnLock, date_text, printable, time_text};
use crate::operation::run_snippet::MAX_LINE;
use serde::{Deserialize, Serialize};
use std::path::Path;
pub const WARNING: &str = "W: the session or run that holds the lock may still be working and may still write; SAP does not tell it. The lock may also come from an editor you still have open.";
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct UnlockPlan {
    pub conn: String,
    pub name: String,
    pub rows: Vec<OwnLock>,
}
impl UnlockPlan {
    pub fn load(path: &Path, conn: &str, name: &str) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|error| format!("plan file cannot be read: {}: {error}", path.display()))?;
        let plan: Self = serde_json::from_str(&text)
            .map_err(|error| format!("plan file cannot be read: {}: {error}", path.display()))?;
        if plan.conn != conn || plan.name != name {
            return Err("plan file is for other arguments".to_owned());
        }
        let Some(reason) = plan.rows.iter().find_map(row_refusal) else {
            return Ok(plan);
        };
        Err(format!("plan file {}: {reason}", path.display()))
    }
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let json = serde_json::to_string_pretty(self).map_err(|error| error.to_string())?;
        std::fs::write(path, json)
            .map_err(|error| format!("plan file cannot be written: {}: {error}", path.display()))
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UnlockResult {
    pub plan: UnlockPlan,
    pub text: String,
    pub errors: Vec<String>,
    pub exit_code: i32,
    pub warning: &'static str,
}
#[rustfmt::skip]
fn row_fields(row: &OwnLock) -> [(&'static str, &str); 10] {
    [
        ("GNAME", &row.gname), ("GARG", &row.garg), ("GMODE", &row.gmode), ("GUSR", &row.gusr), ("GUSRVB", &row.gusrvb),
        ("GOBJ", &row.gobj), ("GCLIENT", &row.gclient), ("GUNAME", &row.guname), ("GTDATE", &row.gtdate), ("GTTIME", &row.gttime),
    ]
}
fn literal_ok(field: &str, value: &str) -> bool {
    let used: usize = value.chars().map(|c| if c == '\'' { 2 } else { 1 }).sum();
    !value.chars().any(char::is_control) && used <= MAX_LINE - 13 - field.chars().count()
}
fn row_refusal(row: &OwnLock) -> Option<String> {
    let (field, _) = row_fields(row)
        .into_iter()
        .find(|(f, v)| !literal_ok(f, v))?;
    let name = format!("row {} {}", printable(&row.gname), printable(&row.garg));
    Some(format!("{name}: {field} is not a safe literal"))
}
#[rustfmt::skip]
fn row_line(row: &OwnLock) -> String {
    let (date, time) = (date_text(&printable(&row.gtdate)), time_text(&printable(&row.gttime)));
    format!("{} {} mode {} since {date} {time}", printable(&row.gname), printable(&row.garg), printable(&row.gmode))
}
pub fn plan(conn: &str, name: &str, rows: Vec<OwnLock>) -> Result<UnlockResult, String> {
    if name.trim().is_empty() {
        return Err("unlock needs a non-blank name; it would plan every own lock".to_owned());
    }
    let needle = name.to_ascii_lowercase();
    let mut plan = UnlockPlan {
        conn: conn.into(),
        name: name.into(),
        rows: vec![],
    };
    let mut errors = Vec::new();
    for row in rows {
        if row.garg.to_ascii_lowercase().contains(&needle) {
            match row_refusal(&row) {
                Some(reason) => errors.push(format!("ERROR: {reason}")),
                None => plan.rows.push(row),
            }
        }
    }
    let lines: Vec<String> = plan.rows.iter().map(row_line).collect();
    let text = if lines.is_empty() {
        "NO LOCKS".to_owned()
    } else {
        lines.join("\n")
    };
    Ok(UnlockResult {
        plan,
        text,
        exit_code: i32::from(!errors.is_empty()),
        errors,
        warning: WARNING,
    })
}
