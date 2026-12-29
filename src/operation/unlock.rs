//! The plan, snippet and per-row outcome of `unlock`: own SM12 entries that match a name.

use crate::domain::Outcome;
use crate::operation::locks::{OwnLock, date_text, printable, time_text};
use crate::operation::run::{RunResult, Verdict};
use crate::operation::run_snippet::MAX_LINE;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// The warning printed with every unlock result: the holder may still work and may still write;
/// SAP does not tell it.
pub const WARNING: &str = "W: the session or run that holds the lock may still be working and may still write; SAP does not tell it. The lock may also come from an editor you still have open.";

/// A saved unlock plan: the connection id, the name and the matching own locks.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct UnlockPlan {
    pub conn: String,
    pub name: String,
    pub rows: Vec<OwnLock>,
}

impl UnlockPlan {
    /// Loads a plan file, checks that it is for `conn` and `name` and that every row is safe to
    /// quote.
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

    /// Writes the plan as pretty JSON to `path`.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let json = serde_json::to_string_pretty(self).map_err(|error| error.to_string())?;
        std::fs::write(path, json)
            .map_err(|error| format!("plan file cannot be written: {}: {error}", path.display()))
    }
}

/// The plan, printed text, row errors, exit code and warning of one unlock run.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UnlockResult {
    pub plan: UnlockPlan,
    pub text: String,
    pub errors: Vec<String>,
    pub exit_code: i32,
    pub warning: &'static str,
}

fn row_fields(row: &OwnLock) -> [(&'static str, &str); 10] {
    [
        ("GNAME", &row.gname),
        ("GARG", &row.garg),
        ("GMODE", &row.gmode),
        ("GUSR", &row.gusr),
        ("GUSRVB", &row.gusrvb),
        ("GOBJ", &row.gobj),
        ("GCLIENT", &row.gclient),
        ("GUNAME", &row.guname),
        ("GTDATE", &row.gtdate),
        ("GTTIME", &row.gttime),
    ]
}

fn literal_ok(field: &str, value: &str) -> bool {
    let used: usize = value.chars().map(|c| if c == '\'' { 2 } else { 1 }).sum();
    !value.chars().any(char::is_control) && used <= MAX_LINE - 13 - field.chars().count()
}

fn row_refusal(row: &OwnLock) -> Option<String> {
    let (field, _) = row_fields(row)
        .into_iter()
        // ABAP drops a literal's trailing blanks, so the delete guard would not see them.
        .find(|(f, v)| v.ends_with(' ') || !literal_ok(f, v))?;
    let name = format!("row {} {}", printable(&row.gname), printable(&row.garg));
    Some(format!("{name}: {field} is not a safe literal"))
}

fn row_line(row: &OwnLock) -> String {
    let (date, time) = (
        date_text(&printable(&row.gtdate)),
        time_text(&printable(&row.gttime)),
    );
    format!(
        "{} {} mode {} since {date} {time}",
        printable(&row.gname),
        printable(&row.garg),
        printable(&row.gmode)
    )
}

pub(crate) fn check_name(name: &str) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err("unlock needs a non-blank name; it would plan every own lock".to_owned());
    }
    Ok(())
}

/// Builds the unlock result for the own locks whose argument contains `name`, ASCII
/// case-insensitively; a row that is not a safe literal becomes an error.
pub fn plan(conn: &str, name: &str, rows: Vec<OwnLock>) -> Result<UnlockResult, String> {
    check_name(name)?;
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

const FIELD_NAMES: [&str; 10] = [
    "gname", "garg", "gmode", "gusr", "gusrvb", "gobj", "gclient", "guname", "gtdate", "gttime",
];

const FIRST_READ_FAILED: &str = "UNLOCK_FIRST_READ_FAILED";

fn quoted(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn equal_lines(left: &str, right: &str) -> Vec<String> {
    FIELD_NAMES
        .iter()
        .enumerate()
        .map(|(index, field)| {
            let head = if index == 0 { "    IF" } else { "        AND" };
            let last = index + 1 == FIELD_NAMES.len();
            let tail = if last { "." } else { "" };
            format!("{head} {left}-{field} = {right}-{field}{tail}")
        })
        .collect()
}

/// The ABAP snippet that removes exactly the live rows equal to a plan row.
pub fn snippet(plan: &UnlockPlan) -> Result<String, String> {
    if let Some(reason) = plan.rows.iter().find_map(row_refusal) {
        return Err(reason);
    }
    let mut lines: Vec<String> = vec![
        "TYPES: BEGIN OF ty_plan,".to_owned(),
        "  gname TYPE string, garg TYPE string, gmode TYPE string, gusr TYPE string, gusrvb TYPE string,".to_owned(),
        "  gobj TYPE string, gclient TYPE string, guname TYPE string, gtdate TYPE string, gttime TYPE string,".to_owned(),
        "END OF ty_plan.".to_owned(),
        "DATA lt_live TYPE STANDARD TABLE OF seqg3.".to_owned(),
        "DATA lt_plan TYPE STANDARD TABLE OF ty_plan.".to_owned(),
        "DATA lt_delete TYPE STANDARD TABLE OF seqg3.".to_owned(),
        "DATA ls_plan TYPE ty_plan.".to_owned(),
        "DATA ls_live TYPE seqg3.".to_owned(),
        "DATA lv_subrc TYPE sy-subrc.".to_owned(),
        "DATA lv_row TYPE i.".to_owned(),
        "DATA lv_found TYPE abap_bool.".to_owned(),
        "DATA lv_passed TYPE abap_bool.".to_owned(),
        "DATA lv_still TYPE abap_bool.".to_owned(),
    ];
    for row in &plan.rows {
        lines.push("CLEAR ls_plan.".to_owned());
        lines.push("ls_plan = VALUE ty_plan(".to_owned());
        for (index, (field, value)) in row_fields(row).into_iter().enumerate() {
            let last = index + 1 == FIELD_NAMES.len();
            let tail = if last { " )." } else { "" };
            lines.push(format!("    {field} = {}{tail}", quoted(value)));
        }
        lines.push("APPEND ls_plan TO lt_plan.".to_owned());
    }
    lines.extend(
        [
            "CLEAR lt_delete.",
            "CLEAR: lt_live, lv_subrc.",
            "CALL FUNCTION 'ENQUEUE_READ'",
            "  EXPORTING",
            "    guname = sy-uname",
            "  IMPORTING",
            "    subrc = lv_subrc",
            "  TABLES",
            "    enq = lt_live",
            "  EXCEPTIONS",
            "    OTHERS = 1.",
            "IF sy-subrc <> 0 OR lv_subrc <> 0.",
            "  print( 'UNLOCK_FIRST_READ_FAILED nothing was removed' ).",
            "  RETURN.",
            "ENDIF.",
            "LOOP AT lt_live INTO ls_live.",
            "  CLEAR lv_found.",
            "  LOOP AT lt_plan INTO ls_plan.",
        ]
        .map(str::to_owned),
    );
    lines.extend(equal_lines("ls_live", "ls_plan"));
    lines.extend(
        [
            "      lv_found = abap_true.",
            "      EXIT.",
            "    ENDIF.",
            "  ENDLOOP.",
            "  IF lv_found = abap_true.",
            "    APPEND ls_live TO lt_delete.",
            "  ENDIF.",
            "ENDLOOP.",
            "IF lt_delete IS NOT INITIAL.",
            "  CALL FUNCTION 'ENQUE_DELETE'",
            "    IMPORTING",
            "      subrc = lv_subrc",
            "    TABLES",
            "      enq = lt_delete.",
            "  IF lv_subrc <> 0.",
            "    print( |UNLOCK_DELETE_SUBRC { lv_subrc }| ).",
            "  ENDIF.",
            "ENDIF.",
            "CLEAR: lt_live, lv_subrc.",
            "CALL FUNCTION 'ENQUEUE_READ'",
            "  EXPORTING",
            "    guname = sy-uname",
            "  IMPORTING",
            "    subrc = lv_subrc",
            "  TABLES",
            "    enq = lt_live",
            "  EXCEPTIONS",
            "    OTHERS = 1.",
            "IF sy-subrc <> 0 OR lv_subrc <> 0.",
            "  LOOP AT lt_plan INTO ls_plan.",
            "    lv_row = sy-tabix.",
            "    print( |UNLOCK { lv_row } UNKNOWN| ).",
            "  ENDLOOP.",
            "  RETURN.",
            "ENDIF.",
            "LOOP AT lt_plan INTO ls_plan.",
            "  lv_row = sy-tabix.",
            "  CLEAR lv_passed.",
            "  CLEAR lv_still.",
            "  LOOP AT lt_delete INTO ls_live.",
        ]
        .map(str::to_owned),
    );
    lines.extend(equal_lines("ls_live", "ls_plan"));
    lines.extend(
        [
            "      lv_passed = abap_true.",
            "      EXIT.",
            "    ENDIF.",
            "  ENDLOOP.",
            "  LOOP AT lt_live INTO ls_live.",
        ]
        .map(str::to_owned),
    );
    lines.extend(equal_lines("ls_live", "ls_plan"));
    lines.extend(
        [
            "      lv_still = abap_true.",
            "      EXIT.",
            "    ENDIF.",
            "  ENDLOOP.",
            "  IF lv_passed = abap_true AND lv_still = abap_false.",
            "    print( |UNLOCK { lv_row } UNLOCKED| ).",
            "  ELSEIF lv_passed = abap_true.",
            "    print( |UNLOCK { lv_row } STILL_LOCKED| ).",
            "  ELSE.",
            "    print( |UNLOCK { lv_row } GONE_OR_CHANGED| ).",
            "  ENDIF.",
            "ENDLOOP.",
        ]
        .map(str::to_owned),
    );
    let text = lines.join("\n") + "\n";
    crate::operation::run_snippet::check(&text)?;
    Ok(text)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RowStatus {
    Unlocked,
    GoneOrChanged,
    StillLocked,
    Unknown,
}

impl RowStatus {
    fn token(self) -> &'static str {
        match self {
            Self::Unlocked => "UNLOCKED",
            Self::GoneOrChanged => "GONE_OR_CHANGED",
            Self::StillLocked => "STILL_LOCKED",
            Self::Unknown => "UNKNOWN",
        }
    }

    fn parse(token: &str) -> Option<Self> {
        Some(match token {
            "UNLOCKED" => Self::Unlocked,
            "GONE_OR_CHANGED" => Self::GoneOrChanged,
            "STILL_LOCKED" => Self::StillLocked,
            "UNKNOWN" => Self::Unknown,
            _ => return None,
        })
    }
}

fn marker(line: &str) -> Option<(usize, RowStatus)> {
    let rest = line.strip_prefix("UNLOCK ")?;
    let (number, token) = rest.split_once(' ')?;
    let number = number.parse::<usize>().ok().filter(|n| *n != 0)?;
    Some((number, RowStatus::parse(token)?))
}

/// The per-row answer of one unlock run, with the runner stderr kept unchanged.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UnlockRun {
    pub outcome: Outcome,
    pub notes: Vec<String>,
}

/// Turns one run into an outcome per plan row; a run that did not start claims no row.
pub fn outcome(plan: &UnlockPlan, result: &RunResult) -> UnlockRun {
    if matches!(result.verdict, None | Some(Verdict::Refused)) {
        return UnlockRun {
            outcome: Outcome {
                status: None,
                exit: result.outcome.exit,
                stdout: result.outcome.stdout.clone(),
                stderr: result.outcome.stderr.clone(),
            },
            notes: Vec::new(),
        };
    }
    let lines: Vec<&str> = result.outcome.stdout.lines().collect();
    let first_failed = lines.iter().any(|line| line.starts_with(FIRST_READ_FAILED));
    let failed_or_unknown = matches!(result.verdict, Some(Verdict::Failed | Verdict::Unknown));
    let mut statuses = vec![RowStatus::Unknown; plan.rows.len()];
    let mut seen = vec![false; plan.rows.len()];
    if !failed_or_unknown && !first_failed {
        for line in &lines {
            if let Some((number, status)) = marker(line)
                && let Some(slot) = statuses.get_mut(number - 1)
                && let Some(flag) = seen.get_mut(number - 1)
                && !*flag
            {
                *slot = status;
                *flag = true;
            }
        }
    }
    let mut stdout: Vec<String> = lines
        .iter()
        .filter(|line| {
            !line.trim().is_empty()
                && !line.starts_with(FIRST_READ_FAILED)
                && marker(line).is_none()
        })
        .map(|line| (*line).to_owned())
        .collect();
    for (row, status) in plan.rows.iter().zip(&statuses) {
        stdout.push(format!("{} {}", status.token(), row_line(row)));
    }
    let mut notes = Vec::new();
    if failed_or_unknown {
        notes.push(format!(
            "W: a lock removal is not rolled back; check with locks --name {}",
            plan.name
        ));
    } else if first_failed {
        notes.push(format!(
            "W: the first read failed; nothing was removed; check with locks --name {}",
            plan.name
        ));
    } else if statuses.contains(&RowStatus::Unknown) {
        notes.push(format!("W: check with locks --name {}", plan.name));
    }
    let all_unlocked = statuses.iter().all(|status| *status == RowStatus::Unlocked);
    let exit = if result.outcome.exit != 0 {
        result.outcome.exit
    } else if all_unlocked {
        0
    } else {
        1
    };
    UnlockRun {
        outcome: Outcome {
            status: None,
            exit,
            stdout: stdout.join("\n"),
            stderr: result.outcome.stderr.clone(),
        },
        notes,
    }
}
