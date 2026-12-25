//! Object state for `status`: the inactive entry of one object.

use crate::backend::Failure;
use crate::operation::dictionary::PreviewError;
use crate::operation::read_table::TableData;
use crate::operation::tr_objects::{group_candidate, is_name};
use crate::operation::transport_check::{
    CheckError, Owners, Part, owner_of, printable, statement, values,
};
use crate::operation::transport_inactive::inactive_objects;
use crate::policy::Policies;
use crate::transport::SadtTransport;

const LISTED: &str = "INACTIVE: listed in SAP's list of inactive objects (DWINACTIV)";
const NONE: &str = "INACTIVE: no entry in SAP's list of inactive objects (DWINACTIV)";
const TOKENS: [&str; 8] = [
    "PROG", "FUNC", "CLAS", "INTF", "DOMA", "DTEL", "TABL", "TTYP",
];

/// The object types `status` reads.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Prog,
    Func,
    Clas,
    Intf,
    Doma,
    Dtel,
    Tabl,
    Ttyp,
}

/// The inactive entry of one object.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ObjectState {
    pub inactive: Vec<String>,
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

fn unknown(reason: &str) -> String {
    printable(&format!("INACTIVE: UNKNOWN: {reason}"))
}

/// Reads the inactive entry of `kind` `name`.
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
    let group = match kind {
        Kind::Func => match tfdir(transport, &name, policies) {
            Ok(Some(group)) => Some(group),
            Ok(None) => {
                return Ok(ObjectState {
                    inactive: vec![NONE.to_owned()],
                });
            }
            Err(error) if fatal(&error) => return Err(error),
            Err(error) => {
                return Ok(ObjectState {
                    inactive: vec![unknown(&reason(&error))],
                });
            }
        },
        _ => None,
    };
    let inactive = match inactive_part(transport, kind, &name, group.as_deref(), policies) {
        Err(error) if !fatal(&error) => vec![unknown(&reason(&error))],
        other => other?,
    };
    Ok(ObjectState { inactive })
}

fn tfdir(
    transport: &mut dyn SadtTransport,
    name: &str,
    policies: &Policies,
) -> Result<Option<String>, PreviewError> {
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
    Ok(Some(group))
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
