//! Maps the `E071` rows of a transport request to the objects a check can run, and names every
//! entry it cannot place as a `NOT-CHECKED` line.

use crate::operation::aunit::{AunitKind, AunitTarget, TRDIR_CHUNK, columns, preview};
use crate::operation::quality::QualityError;
use crate::operation::read_table::TableData;
use crate::transport::SadtTransport;
use std::collections::{BTreeMap, BTreeSet};

const POOL_NAME_WIDTH: usize = 30;
const CLASS_SUFFIXES: [&str; 10] = [
    "CP", "CU", "CO", "CI", "CT", "CS", "CCDEF", "CCIMP", "CCMAC", "CCAU",
];
const INTERFACE_SUFFIXES: [&str; 2] = ["IP", "IU"];

/// The objects and notes one `E071` read yields.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TrObjects {
    pub targets: Vec<AunitTarget>,
    /// Sorted `NOT-CHECKED` lines, without duplicates.
    pub not_checked: Vec<String>,
    /// `LIMU` entries that are not class parts, function modules, source or text includes.
    pub unmapped: usize,
}

/// Maps the rows of an `E071` read to targets, `NOT-CHECKED` lines and the count of other `LIMU`
/// entries. The lookups run only for names that need them, in the order TFDIR, TLIBG, TRDIR.
pub fn map(transport: &mut dyn SadtTransport, rows: &TableData) -> Result<TrObjects, QualityError> {
    let mut targets = Vec::new();
    let mut not_checked = BTreeSet::new();
    let mut unmapped = 0;
    let mut functions = Vec::new();
    let mut sources: Vec<(&'static str, String)> = Vec::new();
    for row in columns(rows, &["PGMID", "OBJECT", "OBJ_NAME"])? {
        let object = row[1].as_str();
        let name = row[2].to_ascii_uppercase();
        match (row[0].as_str(), object) {
            ("R3TR", "INTF" | "DDLS" | "ENHO") => {
                not_checked.insert(format!("NOT-CHECKED {object} {name}"));
            }
            ("R3TR", "PROG" | "CLAS" | "FUGR") => {
                owner(&mut targets, &mut not_checked, object, &name);
            }
            ("LIMU", "METH" | "CPUB" | "CPRO" | "CPRI" | "CLSD" | "CINC" | "CDEF" | "CIMP") => {
                let class: String = name
                    .chars()
                    .take(30)
                    .take_while(|c| *c != '=' && *c != ' ')
                    .collect();
                if !class.is_empty() {
                    owner(&mut targets, &mut not_checked, "CLAS", &class);
                }
            }
            ("LIMU", "FUNC") => {
                if is_name(&name) {
                    functions.push(name);
                } else {
                    not_checked.insert(format!("NOT-CHECKED LIMU FUNC {name}"));
                }
            }
            ("LIMU", "REPS" | "REPT") => {
                let token = if object == "REPS" { "REPS" } else { "REPT" };
                if let Some((kind, owner_name)) = pool_owner(&name) {
                    if kind == "INTF" {
                        not_checked.insert(format!("NOT-CHECKED INTF {owner_name}"));
                    } else {
                        owner(&mut targets, &mut not_checked, "CLAS", &owner_name);
                    }
                } else if !is_name(&name) {
                    not_checked.insert(format!("NOT-CHECKED LIMU {token} {name}"));
                } else {
                    sources.push((token, name));
                }
            }
            ("LIMU", _) => unmapped += 1,
            _ => {}
        }
    }

    lookup_functions(transport, &functions, &mut targets, &mut not_checked)?;
    lookup_sources(transport, &sources, &mut targets, &mut not_checked)?;
    Ok(TrObjects {
        targets,
        not_checked: not_checked.into_iter().collect(),
        unmapped,
    })
}

/// `LIMU FUNC`: the `TFDIR` program names the group when it is `SAPL<FG>`.
fn lookup_functions(
    transport: &mut dyn SadtTransport,
    functions: &[String],
    targets: &mut Vec<AunitTarget>,
    not_checked: &mut BTreeSet<String>,
) -> Result<(), QualityError> {
    let mut programs = BTreeMap::new();
    for chunk in unique(functions.iter().cloned()).chunks(TRDIR_CHUNK) {
        for row in read(transport, "TFDIR", &["FUNCNAME", "PNAME"], chunk)? {
            programs.insert(row[0].to_ascii_uppercase(), row[1].to_ascii_uppercase());
        }
    }

    for name in functions {
        let group = programs
            .get(name)
            .and_then(|program| program.strip_prefix("SAPL"))
            .filter(|group| is_name(group));
        match group {
            Some(group) => owner(targets, not_checked, "FUGR", group),
            None => {
                not_checked.insert(format!("NOT-CHECKED LIMU FUNC {name}"));
            }
        }
    }
    Ok(())
}

/// `LIMU REPS` and `REPT`, first rule that fits: a group in `TLIBG`, then a `TRDIR` subtype 1, M
/// or S as a program, else `NOT-CHECKED`.
fn lookup_sources(
    transport: &mut dyn SadtTransport,
    sources: &[(&'static str, String)],
    targets: &mut Vec<AunitTarget>,
    not_checked: &mut BTreeSet<String>,
) -> Result<(), QualityError> {
    let candidates = unique(sources.iter().filter_map(|(_, name)| group_candidate(name)));
    let mut groups = BTreeSet::new();
    for chunk in candidates.chunks(TRDIR_CHUNK) {
        for row in read(transport, "TLIBG", &["AREA"], chunk)? {
            groups.insert(row[0].to_ascii_uppercase());
        }
    }

    let programs = unique(
        sources
            .iter()
            .filter(|(_, name)| !group_candidate(name).is_some_and(|group| groups.contains(&group)))
            .map(|(_, name)| name.clone()),
    );
    let mut subtypes = BTreeMap::new();
    for chunk in programs.chunks(TRDIR_CHUNK) {
        for row in read(transport, "TRDIR", &["NAME", "SUBC"], chunk)? {
            subtypes.insert(row[0].to_ascii_uppercase(), row[1].to_ascii_uppercase());
        }
    }

    for (token, name) in sources {
        if let Some(group) = group_candidate(name).filter(|group| groups.contains(group)) {
            owner(targets, not_checked, "FUGR", &group);
            continue;
        }
        match subtypes.get(name).map(String::as_str) {
            Some("1" | "M" | "S") => owner(targets, not_checked, "PROG", name),
            _ => {
                not_checked.insert(format!("NOT-CHECKED LIMU {token} {name}"));
            }
        }
    }
    Ok(())
}

/// A PROG, CLAS or FUGR owner: a plain Z/Y name is a target, anything else is `NOT-CHECKED`.
fn owner(
    targets: &mut Vec<AunitTarget>,
    not_checked: &mut BTreeSet<String>,
    object: &str,
    name: &str,
) {
    let kind = match object {
        "PROG" => AunitKind::Prog,
        "CLAS" => AunitKind::Clas,
        _ => AunitKind::Fugr,
    };
    match AunitTarget::new(kind, name) {
        Ok(target) => targets.push(target),
        Err(_) => {
            not_checked.insert(format!("NOT-CHECKED {} {name}", kind.token()));
        }
    }
}

/// The class or interface of a pool include: the pool name padded with `=` to 30 characters,
/// followed by a pool suffix. A 30-character pool name has no padding and is not recognized.
pub(crate) fn pool_owner(include: &str) -> Option<(&'static str, String)> {
    let head = include.get(..POOL_NAME_WIDTH)?;
    let suffix = &include[POOL_NAME_WIDTH..];
    let name = head.trim_end_matches('=');
    if name.len() == head.len() || !is_name(name) {
        return None;
    }

    if INTERFACE_SUFFIXES.contains(&suffix) {
        return Some(("INTF", name.to_owned()));
    }

    let is_method = suffix.strip_prefix("CM").is_some_and(|index| {
        index.len() == 3
            && index
                .bytes()
                .all(|b| b.is_ascii_digit() || b.is_ascii_uppercase())
    });

    (CLASS_SUFFIXES.contains(&suffix) || is_method).then(|| ("CLAS", name.to_owned()))
}

/// The function group a program or include could belong to: `SAPL<FG>` or `L<FG>xxx`, with an
/// optional namespace. Only `TLIBG` decides whether the group exists.
pub(crate) fn group_candidate(name: &str) -> Option<String> {
    if !is_name(name) {
        return None;
    }
    let (space, local) = match name.strip_prefix('/') {
        Some(rest) => {
            let (space, local) = rest.split_once('/')?;
            (format!("/{space}/"), local)
        }
        None => (String::new(), name),
    };
    let group = if let Some(rest) = local.strip_prefix("SAPL") {
        rest
    } else {
        let rest = local.strip_prefix('L').filter(|rest| rest.len() > 3)?;
        &rest[..rest.len() - 3]
    };
    if group.is_empty() {
        return None;
    }
    let group = format!("{space}{group}");
    is_name(&group).then_some(group)
}

/// A name that may sit in a literal of a lookup: letters, digits, `_` and `/`.
pub(crate) fn is_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 40
        && name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_' || c == '/')
}

fn read(
    transport: &mut dyn SadtTransport,
    table: &str,
    fields: &[&str],
    values: &[String],
) -> Result<Vec<Vec<String>>, QualityError> {
    let data = preview(
        transport,
        table,
        fields,
        &format!("{} IN ({})", fields[0], in_list(values)),
        TRDIR_CHUNK as u32 + 1,
    )?;
    columns(&data, fields)
}

fn unique(names: impl Iterator<Item = String>) -> Vec<String> {
    names.collect::<BTreeSet<_>>().into_iter().collect()
}

fn in_list(names: &[String]) -> String {
    names
        .iter()
        .map(|name| format!("'{name}'"))
        .collect::<Vec<_>>()
        .join(", ")
}
