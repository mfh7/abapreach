//! Inactive objects of a request: the own entries as `DWINACTIV` holds them, through the
//! read-only data preview.

use crate::operation::transport_check::{
    CheckError, Owner, Owners, group_modules, in_list, literal_ok, mapped_owner, owner_of,
    owner_patterns, printable, statement, values,
};
use crate::policy::Policies;
use crate::transport::SadtTransport;
use std::collections::{BTreeMap, BTreeSet};

const CLASS_CHUNK: usize = 10;
const FUNC_CHUNK: usize = 30;
const PATTERN_CHUNK: usize = 20;
/// The `DWINACTIV` row types that already name the `R3TR` object.
const R3TR_ROWS: [&str; 10] = [
    "DDLS", "DOMA", "DTEL", "ENQU", "INTF", "MSAG", "SHLP", "TABL", "TTYP", "VIEW",
];
const B36: &[u8; 36] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";

/// The inactive objects of the own entries of a request as the gate prints them.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Inactive {
    /// Sorted `INACTIVE` lines, without duplicates.
    pub lines: Vec<String>,
    /// Sorted `NOT-CHECKED INACTIVE` lines, without duplicates.
    pub not_checked: Vec<String>,
    /// The statements of this read whose reply reached the row limit.
    pub incomplete: Vec<String>,
}

fn split_entry(entry: &str) -> (&str, &str) {
    let end = entry
        .char_indices()
        .nth(30)
        .map_or(entry.len(), |(at, _)| at);
    (
        entry[..end].trim_end_matches([' ', '=']),
        entry[end..].trim(),
    )
}

fn row_object(object: &str) -> &str {
    match object {
        "DTED" => "DTEL",
        "DOMD" => "DOMA",
        "TABD" => "TABL",
        "TTYD" => "TTYP",
        "VIED" => "VIEW",
        other => other,
    }
}

fn method_include(class: &str, mut index: usize) -> String {
    let mut code = String::new();
    for _ in 0..3 {
        code.insert(0, B36[index % 36] as char);
        index /= 36;
    }
    let padding = 30usize.saturating_sub(class.chars().count());
    format!("{class}{}CM{code}", "=".repeat(padding))
}

fn table_rows(
    transport: &mut dyn SadtTransport,
    text: &str,
    policies: &Policies,
    incomplete: &mut Vec<String>,
) -> Result<Vec<(String, String, String)>, CheckError> {
    let data = statement(transport, "DWINACTIV", text, policies, incomplete)?;
    let objects = values(&data, "OBJECT")?;
    let names = values(&data, "OBJ_NAME")?;
    let users = values(&data, "UNAME")?;
    let rows = (0..objects.len())
        .map(|at| (objects[at].clone(), names[at].clone(), users[at].clone()))
        .collect();
    Ok(rows)
}

/// Lists the inactive objects behind the own entries `owners` placed.
pub fn inactive_objects(
    transport: &mut dyn SadtTransport,
    owners: &Owners,
    policies: &Policies,
) -> Result<Inactive, CheckError> {
    let mut incomplete = Vec::new();
    let whole: BTreeSet<Owner> = owners.whole.iter().cloned().collect();
    let mut parts: BTreeMap<(String, String), Owner> = BTreeMap::new();
    for part in &owners.parts {
        parts.insert((part.object.clone(), part.name.clone()), part.owner.clone());
    }
    let classes: Vec<String> = owners
        .parts
        .iter()
        .filter(|part| part.object == "METH")
        .map(|part| split_entry(&part.name).0.to_owned())
        .filter(|class| literal_ok(class))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let whole_fugr: BTreeSet<String> = owners
        .whole
        .iter()
        .filter(|owner| owner.object == "FUGR")
        .map(|owner| owner.name.clone())
        .collect();
    let mut groups: BTreeSet<String> = owners.groups.iter().cloned().collect();
    groups.extend(whole_fugr.iter().cloned());
    let modules = group_modules(transport, &whole_fugr, policies, &mut incomplete)?;
    let mut methods: BTreeMap<String, Vec<(usize, String)>> = BTreeMap::new();
    for chunk in classes.chunks(CLASS_CHUNK) {
        let text = format!(
            "SELECT CLASSNAME, METHODINDX, METHODNAME FROM TMDIR WHERE CLASSNAME IN ( {} )",
            in_list(chunk)
        );
        let data = statement(transport, "TMDIR", &text, policies, &mut incomplete)?;
        let classnames = values(&data, "CLASSNAME")?;
        let indexes = values(&data, "METHODINDX")?;
        let methodnames = values(&data, "METHODNAME")?;
        for at in 0..classnames.len() {
            let Some(index) = indexes[at].parse::<usize>().ok() else {
                continue;
            };
            let method = methodnames[at].trim().to_owned();
            methods
                .entry(classnames[at].clone())
                .or_default()
                .push((index, method));
        }
    }
    let mut want: BTreeSet<(String, String)> = BTreeSet::new();
    let mut unknown: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for part in &owners.parts {
        if part.object != "METH" {
            want.insert((row_object(&part.object).to_owned(), part.name.clone()));
            continue;
        }
        let (class, method) = split_entry(&part.name);
        let rows = methods.get(class).map(Vec::as_slice).unwrap_or_default();
        let matched: Vec<String> = rows
            .iter()
            .filter(|(_, name)| name == method)
            .map(|(index, _)| method_include(class, *index))
            .collect();
        if matched.is_empty() {
            let includes = rows.iter().map(|(index, _)| method_include(class, *index));
            unknown.insert(class.to_owned(), includes.collect());
        } else {
            for include in matched {
                want.insert(("METH".to_owned(), include));
            }
        }
    }
    let mut rows = Vec::new();
    let mut all_owners = whole.clone();
    all_owners.extend(parts.values().cloned());
    let patterns: BTreeSet<String> = all_owners
        .iter()
        .flat_map(owner_patterns)
        .filter(|pattern| literal_ok(pattern.trim_end_matches('%')))
        .collect();
    let patterns: Vec<String> = patterns.into_iter().collect();
    for chunk in patterns.chunks(PATTERN_CHUNK) {
        let terms: Vec<String> = chunk
            .iter()
            .map(|pattern| format!("OBJ_NAME LIKE '{pattern}'"))
            .collect();
        let text = format!(
            "SELECT OBJECT, OBJ_NAME, UNAME FROM DWINACTIV WHERE {}",
            terms.join(" OR ")
        );
        rows.extend(table_rows(transport, &text, policies, &mut incomplete)?);
    }
    let mut functions: BTreeSet<String> = owners
        .parts
        .iter()
        .filter(|part| part.object == "FUNC")
        .map(|part| part.name.clone())
        .collect();
    functions.extend(modules.keys().cloned());
    functions.retain(|name| literal_ok(name));
    let functions: Vec<String> = functions.into_iter().collect();
    for chunk in functions.chunks(FUNC_CHUNK) {
        let text = format!(
            "SELECT OBJECT, OBJ_NAME, UNAME FROM DWINACTIV WHERE OBJECT = 'FUNC' AND OBJ_NAME IN ( {} )",
            in_list(chunk)
        );
        rows.extend(table_rows(transport, &text, policies, &mut incomplete)?);
    }
    let mut lines = BTreeSet::new();
    let mut not_checked = BTreeSet::new();
    for (object, name, user) in rows {
        let row = (object.clone(), name.clone());
        let owner = if R3TR_ROWS.contains(&object.as_str()) {
            Some(owner_of(&object, &name))
        } else if object == "FUNC" && parts.contains_key(&row) {
            parts.get(&row).cloned()
        } else {
            mapped_owner("LIMU", &object, &name, &groups, &modules)
        };
        let mut counted =
            want.contains(&row) || owner.as_ref().is_some_and(|owner| whole.contains(owner));
        if !counted
            && object == "METH"
            && unknown
                .get(split_entry(&name).0)
                .is_some_and(|includes| !includes.contains(&name))
        {
            counted = true;
        }
        if counted {
            lines.insert(printable(&format!("INACTIVE {object} {name} user={user}")));
            continue;
        }
        let word = name.split([' ', '=']).next().unwrap_or_default();
        if owner.is_none() && !word.is_empty() && whole.iter().any(|o| o.name == word) {
            not_checked.insert(printable(&format!(
                "NOT-CHECKED INACTIVE {object} {name} user={user}"
            )));
        }
    }
    Ok(Inactive {
        lines: lines.into_iter().collect(),
        not_checked: not_checked.into_iter().collect(),
        incomplete,
    })
}
