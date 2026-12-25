//! Object state for `status`: the inactive entry and the last change of one object.

use crate::backend::Failure;
use crate::config::conn_arg;
use crate::operation::dictionary::PreviewError;
use crate::operation::locks::UserLock;
use crate::operation::read_table::TableData;
use crate::operation::tr_objects::{group_candidate, is_name};
use crate::operation::transport_check::{
    CheckError, Owners, Part, owner_of, printable, statement, values,
};
use crate::operation::transport_inactive::inactive_objects;
use crate::policy::Policies;
use crate::transport::SadtTransport;
use clap::ValueEnum;
use std::collections::BTreeMap;

const LISTED: &str = "INACTIVE: listed in SAP's list of inactive objects (DWINACTIV)";
const NONE: &str = "INACTIVE: no entry in SAP's list of inactive objects (DWINACTIV)";
const TOKENS: [&str; 8] = [
    "PROG", "FUNC", "CLAS", "INTF", "DOMA", "DTEL", "TABL", "TTYP",
];
const SRC: &str = "SELECT PROGNAME, R3STATE, UNAM, UDAT, UTIME FROM REPOSRC WHERE PROGNAME";

/// The object types `status` reads.
#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub enum Kind {
    #[value(name = "PROG")]
    Prog,
    #[value(name = "FUNC")]
    Func,
    #[value(name = "CLAS")]
    Clas,
    #[value(name = "INTF")]
    Intf,
    #[value(name = "DOMA")]
    Doma,
    #[value(name = "DTEL")]
    Dtel,
    #[value(name = "TABL")]
    Tabl,
    #[value(name = "TTYP")]
    Ttyp,
}

/// The inactive entry and the last-change lines of one object.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ObjectState {
    pub inactive: Vec<String>,
    pub last_change: Vec<String>,
}

/// The lock line when `list_all` answered with no entry whose argument matches.
pub const NONE_SEEN: &str =
    "LOCK: none seen (not proof that there is no lock: the lock argument layout is not proven)";

/// The `LOCK:` lines for the holders `list_all` returned, or [`NONE_SEEN`] when there are none.
pub fn lock_lines(locks: &[UserLock]) -> Vec<String> {
    if locks.is_empty() {
        return vec![NONE_SEEN.to_owned()];
    }

    locks
        .iter()
        .map(|lock| {
            printable(&format!(
                "LOCK: {} user {} client {}",
                lock.entry.line(),
                lock.user,
                lock.client
            ))
        })
        .collect()
}

/// The `LOCK: UNKNOWN:` line of a lock read that could not answer.
pub fn lock_unknown(reason: &str) -> String {
    printable(&format!("LOCK: UNKNOWN: {reason}"))
}

/// The `I:` hint after an unsettled run or write: the commands that show what is left.
pub(crate) fn check_hint(connection: &str, target: Option<(&str, &str)>) -> String {
    let conn = conn_arg(connection);

    match target {
        Some((kind, name)) => format!(
            "I: check with abapreach status {kind} {name} {conn}, abapreach locks {conn} and \
             abapreach dumps {conn}"
        ),
        None => format!("I: check with abapreach locks {conn} and abapreach dumps {conn}"),
    }
}

/// The report lines: the lock lines first, then the inactive and last-change lines of `state`.
pub fn report(lock: &[String], state: &ObjectState) -> Vec<String> {
    lock.iter()
        .chain(state.inactive.iter())
        .chain(state.last_change.iter())
        .cloned()
        .collect()
}

/// True when a report line says that a lock, the inactive entry or the last change is unknown.
pub fn has_unknown(lines: &[String]) -> bool {
    lines.iter().any(|line| {
        line.starts_with("LOCK: UNKNOWN: ")
            || line.starts_with("INACTIVE: UNKNOWN: ")
            || line.starts_with("LAST CHANGE: UNKNOWN: ")
    })
}

fn checked(error: CheckError) -> PreviewError {
    match error {
        CheckError::Read(e) => e,
        CheckError::Stop(m) | CheckError::Unusable(m) => PreviewError::Rejected(m),
    }
}

fn fatal(error: &PreviewError) -> bool {
    matches!(
        error,
        PreviewError::Failed {
            failure: Failure::PreSendConnectivity | Failure::Authorization,
            ..
        }
    )
}

fn reason(error: &PreviewError) -> String {
    match error {
        PreviewError::Refused(m) | PreviewError::Rejected(m) => m.clone(),
        PreviewError::Failed { message, .. } => message.clone(),
    }
}

fn unknown(label: &str, reason: &str) -> String {
    printable(&format!("{label}: UNKNOWN: {reason}"))
}

/// Turns a failed read into one `UNKNOWN` line for its part; a connectivity or logon failure
/// stays an error.
fn part(
    result: Result<Vec<String>, PreviewError>,
    label: &str,
) -> Result<Vec<String>, PreviewError> {
    match result {
        Err(error) if !fatal(&error) => Ok(vec![unknown(label, &reason(&error))]),
        other => other,
    }
}

/// Reads the inactive entry and the last change of `kind` `name`.
pub fn object_state(
    transport: &mut dyn SadtTransport,
    kind: Kind,
    name: &str,
    policies: &Policies,
) -> Result<ObjectState, PreviewError> {
    let name = name.to_ascii_uppercase();
    let long = matches!(kind, Kind::Func | Kind::Clas | Kind::Intf) && name.chars().count() > 30;
    if !is_name(&name) || long {
        return Err(PreviewError::Rejected(format!(
            "invalid {} name {name}",
            TOKENS[kind as usize]
        )));
    }
    let (group, include) = match kind {
        Kind::Func => match tfdir(transport, &name, policies) {
            Ok(Some((group, include))) => (Some(group), include),
            Ok(None) => {
                return Ok(ObjectState {
                    inactive: vec![NONE.to_owned()],
                    last_change: vec![no_row("active"), no_row("inactive")],
                });
            }
            Err(error) if fatal(&error) => return Err(error),
            Err(error) => {
                return Ok(ObjectState {
                    inactive: vec![unknown("INACTIVE", &reason(&error))],
                    last_change: vec![unknown("LAST CHANGE", &reason(&error))],
                });
            }
        },
        _ => (None, String::new()),
    };
    let inactive = part(
        inactive_part(transport, kind, &name, group.as_deref(), policies),
        "INACTIVE",
    )?;
    let last_change = part(
        change_part(transport, kind, &name, &include, policies),
        "LAST CHANGE",
    )?;
    Ok(ObjectState {
        inactive,
        last_change,
    })
}

fn tfdir(
    transport: &mut dyn SadtTransport,
    name: &str,
    policies: &Policies,
) -> Result<Option<(String, String)>, PreviewError> {
    let text = format!("SELECT FUNCNAME, PNAME, INCLUDE FROM TFDIR WHERE FUNCNAME = '{name}'");
    let data = read(transport, "TFDIR", &text, policies)?;
    let pnames = values(&data, "PNAME").map_err(checked)?;
    let includes = values(&data, "INCLUDE").map_err(checked)?;
    let bad = |r: String| Err(PreviewError::Rejected(r));
    let [pname] = pnames.as_slice() else {
        if pnames.is_empty() {
            return Ok(None);
        }
        return bad(format!("TFDIR has more than one row for FUNC {name}"));
    };
    let local = pname
        .strip_prefix('/')
        .map_or(pname.as_str(), |r| r.split_once('/').map_or("", |(_, l)| l));
    let group = local
        .starts_with("SAPL")
        .then(|| group_candidate(pname))
        .flatten();
    let Some(group) = group else {
        return bad(format!("TFDIR PNAME {pname} is not a SAPL function pool"));
    };
    let suffix = includes.first().map_or("", String::as_str);
    if suffix.len() != 2
        || !suffix
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    {
        return bad(format!("TFDIR INCLUDE {suffix} is not 2 letters or digits"));
    }
    let prefix = match group.strip_prefix('/').and_then(|r| r.split_once('/')) {
        Some((space, local)) => format!("/{space}/L{local}"),
        None => format!("L{group}"),
    };
    Ok(Some((group, format!("{prefix}U{suffix}"))))
}

fn inactive_part(
    transport: &mut dyn SadtTransport,
    kind: Kind,
    name: &str,
    group: Option<&str>,
    policies: &Policies,
) -> Result<Vec<String>, PreviewError> {
    let mut owners = Owners {
        whole: Vec::new(),
        parts: Vec::new(),
        groups: Vec::new(),
        not_checked: Vec::new(),
        incomplete: Vec::new(),
    };
    match group {
        Some(g) => owners.parts.push(Part {
            object: "FUNC".to_owned(),
            name: name.to_owned(),
            owner: owner_of("FUGR", g),
        }),
        None => owners.whole.push(owner_of(TOKENS[kind as usize], name)),
    }
    let result = inactive_objects(transport, &owners, policies).map_err(checked)?;
    if !result.incomplete.is_empty() {
        return Err(PreviewError::Rejected(result.incomplete.join("; ")));
    }
    let mut lines = result.lines;
    lines.extend(result.not_checked);
    lines.insert(0, if lines.is_empty() { NONE } else { LISTED }.to_owned());
    Ok(lines.iter().map(|line| printable(line)).collect())
}

fn change_part(
    transport: &mut dyn SadtTransport,
    kind: Kind,
    name: &str,
    include: &str,
    policies: &Policies,
) -> Result<Vec<String>, PreviewError> {
    let ddic = matches!(kind, Kind::Doma | Kind::Dtel | Kind::Tabl | Kind::Ttyp);
    let (table, key) = match kind {
        Kind::Doma => ("DD01L", "DOMNAME"),
        Kind::Dtel => ("DD04L", "ROLLNAME"),
        Kind::Tabl => ("DD02L", "TABNAME"),
        Kind::Ttyp => ("DD40L", "TYPENAME"),
        _ => ("REPOSRC", ""),
    };
    let pool = matches!(kind, Kind::Clas | Kind::Intf).then(|| format!("{name:=<30}"));
    let text = if ddic {
        format!("SELECT AS4LOCAL, AS4USER, AS4DATE, AS4TIME FROM {table} WHERE {key} = '{name}'")
    } else if let Some(pool) = &pool {
        format!("{SRC} LIKE '{pool}%'")
    } else {
        let target = if kind == Kind::Func { include } else { name };
        format!("{SRC} = '{target}'")
    };
    let data = read(transport, table, &text, policies)?;
    let (state_column, user_column, date_column, time_column) = if ddic {
        ("AS4LOCAL", "AS4USER", "AS4DATE", "AS4TIME")
    } else {
        ("R3STATE", "UNAM", "UDAT", "UTIME")
    };
    let states = values(&data, state_column).map_err(checked)?;
    let users = values(&data, user_column).map_err(checked)?;
    let dates = values(&data, date_column).map_err(checked)?;
    let times = values(&data, time_column).map_err(checked)?;
    let prog_names = match &pool {
        Some(_) => Some(values(&data, "PROGNAME").map_err(checked)?),
        None => None,
    };
    let inactive_state = if ddic { "N" } else { "I" };
    let mut newest: BTreeMap<String, usize> = BTreeMap::new();
    for index in 0..states.len() {
        if let (Some(pool), Some(prog_names)) = (&pool, &prog_names)
            && !prog_names[index].starts_with(pool)
        {
            continue;
        }
        let state = states[index].clone();
        let is_newer = match newest.get(&state) {
            Some(&old) => (&dates[index], &times[index]) > (&dates[old], &times[old]),
            None => true,
        };
        if is_newer {
            newest.insert(state, index);
        }
    }
    let line = |label: &str, state: &str| match newest.get(state) {
        Some(&index) => {
            let user = users[index].as_str();
            let user = if user.is_empty() { "-" } else { user };
            format!(
                "LAST CHANGE {label}: {} {} by {user}",
                stamp(&dates[index], 8, '-'),
                stamp(&times[index], 6, ':')
            )
        }
        None => no_row(label),
    };
    let mut lines = vec![line("active", "A"), line("inactive", inactive_state)];
    for state in newest.keys().filter(|x| *x != "A" && *x != inactive_state) {
        lines.push(line(&format!("state {state}"), state));
    }
    Ok(lines.iter().map(|line| printable(line)).collect())
}

fn read(
    transport: &mut dyn SadtTransport,
    table: &str,
    text: &str,
    policies: &Policies,
) -> Result<TableData, PreviewError> {
    let mut incomplete = Vec::new();
    let data = statement(transport, table, text, policies, &mut incomplete).map_err(checked)?;
    if !incomplete.is_empty() {
        return Err(PreviewError::Rejected(incomplete.join("; ")));
    }
    Ok(data)
}

fn no_row(label: &str) -> String {
    format!("LAST CHANGE {label}: no row")
}

/// `YYYYMMDD` becomes `YYYY-MM-DD` and `HHMMSS` becomes `HH:MM:SS`; other text prints as received.
fn stamp(value: &str, digits: usize, separator: char) -> String {
    if value.len() != digits || !value.bytes().all(|b| b.is_ascii_digit()) {
        return value.to_owned();
    }
    let (first, second) = if digits == 8 { (4, 6) } else { (2, 4) };
    format!(
        "{}{separator}{}{separator}{}",
        &value[..first],
        &value[first..second],
        &value[second..]
    )
}
