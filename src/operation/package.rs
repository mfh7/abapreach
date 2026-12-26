//! The objects of one package: `TDEVC` for the package, the `TADIR` rows of its `R3TR` objects
//! and `TFDIR` for the modules of its function groups, through the read-only data preview.

use crate::hash::validate_name_within;
use crate::operation::read_table::CLI_MAX_ROWS;
use crate::operation::transport_check::{
    CheckError, in_list, printable, sapl_group, sapl_program, statement, values,
};
use crate::policy::Policies;
use crate::transport::SadtTransport;
use std::collections::{BTreeMap, BTreeSet};

const GROUP_CHUNK: usize = 30;
const PACKAGE_MAX: usize = 30;
const PROG_MAX: usize = 40;
const OBJECT_MAX: usize = 30;
const FUGR_MAX: usize = 26;
const MSAG_MAX: usize = 20;

/// One readable repository object of the package.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Object {
    /// The object type: `PROG`, `INTF`, `CLAS`, `FUNC` or `MSAG`.
    pub object: String,
    pub name: String,
    /// The function group of a function module; `None` for every other type.
    pub group: Option<String>,
}

/// One name that the length rule of its object type refuses.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Failed {
    pub object: String,
    pub name: String,
    pub reason: String,
}

/// The objects of one package. Every list is sorted, and both maps are keyed by `TADIR` type.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Listing {
    pub objects: Vec<Object>,
    pub failed: Vec<Failed>,
    /// The `DTEL`, `DOMA`, `TABL` and `TTYP` names per type.
    pub ddic: BTreeMap<String, Vec<String>>,
    /// Every other `TADIR` type per type: no readable type, no `FUGR` and no DDIC type.
    pub other: BTreeMap<String, usize>,
    /// Every `FUGR` row: a function group is not itself an object.
    pub groups: usize,
    /// The `FUGR` names that pass the length rule, also a group with no function module.
    pub group_names: Vec<String>,
}

/// Lists the objects of `package` through `TDEVC`, the `TADIR` rows in sorted pages and the
/// `TFDIR` modules of its function groups. It opens nothing; the later command wraps the transport
/// in a renewing session (`RenewingSession`, ticket 2d1b). Any failed or cut read gives `Err` and
/// no listing.
pub fn list(
    transport: &mut dyn SadtTransport,
    package: &str,
    policies: &Policies,
) -> Result<Listing, CheckError> {
    let package = package_name(package)?;
    package_exists(transport, &package, policies)?;
    let rows = tadir_rows(transport, &package, policies)?;

    let mut objects = BTreeSet::new();
    let mut failed = BTreeSet::new();
    let mut ddic: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut other: BTreeMap<String, usize> = BTreeMap::new();
    let mut groups: BTreeSet<String> = BTreeSet::new();
    let mut group_count = 0usize;

    for (object, name) in rows {
        match object.as_str() {
            "PROG" | "INTF" | "CLAS" | "MSAG" => {
                let max = match object.as_str() {
                    "PROG" => PROG_MAX,
                    "MSAG" => MSAG_MAX,
                    _ => OBJECT_MAX,
                };
                if name_check(&object, &name, max, &mut failed) {
                    objects.insert(Object {
                        object,
                        name,
                        group: None,
                    });
                }
            }
            "FUGR" => {
                group_count += 1;
                if name_check(&object, &name, FUGR_MAX, &mut failed) {
                    groups.insert(name);
                }
            }
            "DTEL" | "DOMA" | "TABL" | "TTYP" => {
                if name_check(&object, &name, OBJECT_MAX, &mut failed) {
                    ddic.entry(object).or_default().insert(name);
                }
            }
            _ => {
                *other.entry(object).or_default() += 1;
            }
        }
    }

    let group_names: Vec<String> = groups.into_iter().collect();
    for (function, group) in function_modules(transport, &group_names, policies)? {
        if name_check("FUNC", &function, OBJECT_MAX, &mut failed) {
            objects.insert(Object {
                object: "FUNC".to_owned(),
                name: function,
                group: Some(group),
            });
        }
    }

    let ddic: BTreeMap<String, Vec<String>> = ddic
        .into_iter()
        .map(|(object, names)| (object, names.into_iter().collect()))
        .collect();

    Ok(Listing {
        objects: objects.into_iter().collect(),
        failed: failed.into_iter().collect(),
        ddic,
        other,
        groups: group_count,
        group_names,
    })
}

pub(crate) fn package_name(package: &str) -> Result<String, CheckError> {
    let name = package.to_ascii_uppercase();
    let rest = name.strip_prefix('$').unwrap_or(&name);
    if name.chars().count() > PACKAGE_MAX {
        return Err(CheckError::Stop(printable(&format!(
            "package name {name} is not valid: more than {PACKAGE_MAX} characters"
        ))));
    }
    validate_name_within(rest, PACKAGE_MAX).map_err(|reason| {
        CheckError::Stop(printable(&format!(
            "package name {name} is not valid: {reason}"
        )))
    })?;
    Ok(name)
}

fn package_exists(
    transport: &mut dyn SadtTransport,
    package: &str,
    policies: &Policies,
) -> Result<(), CheckError> {
    let text = format!("SELECT DEVCLASS, PARENTCL FROM TDEVC WHERE DEVCLASS = '{package}'");
    let mut cut = Vec::new();
    let data = statement(transport, "TDEVC", &text, policies, &mut cut)?;
    if let Some(line) = cut.first() {
        return Err(CheckError::Unusable(printable(line)));
    }
    let devclass = values(&data, "DEVCLASS")?;
    values(&data, "PARENTCL")?;
    if devclass.is_empty() {
        return Err(CheckError::Stop(format!(
            "package {package} does not exist"
        )));
    }
    Ok(())
}

fn tadir_rows(
    transport: &mut dyn SadtTransport,
    package: &str,
    policies: &Policies,
) -> Result<Vec<(String, String)>, CheckError> {
    let mut rows = Vec::new();
    let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
    let mut after: Option<(String, String)> = None;

    loop {
        let text = tadir_statement(package, after.as_ref())?;
        // A full page is how the read continues, so its row-limit note is not an error.
        let mut cut = Vec::new();
        let data = statement(transport, "TADIR", &text, policies, &mut cut)?;
        let objects = values(&data, "OBJECT")?;
        let names = values(&data, "OBJ_NAME")?;

        for (object, name) in objects.into_iter().zip(names) {
            if !seen.insert((object.clone(), name.clone())) {
                return Err(CheckError::Unusable(printable(&format!(
                    "the TADIR page repeats {object} {name}; the read does not move"
                ))));
            }
            rows.push((object, name));
        }

        if data.rows.len() < CLI_MAX_ROWS as usize {
            return Ok(rows);
        }
        let Some(last) = rows.last().cloned() else {
            return Ok(rows);
        };
        after = Some(last);
    }
}

fn tadir_statement(package: &str, after: Option<&(String, String)>) -> Result<String, CheckError> {
    let mut text = format!(
        "SELECT OBJECT, OBJ_NAME FROM TADIR WHERE PGMID = 'R3TR' AND DEVCLASS = '{package}' AND DELFLAG = ' '"
    );
    if let Some((object, name)) = after {
        let object = key(object)?;
        let name = key(name)?;
        text.push_str(&format!(
            " AND ( OBJECT > '{object}' OR ( OBJECT = '{object}' AND OBJ_NAME > '{name}' ) )"
        ));
    }
    text.push_str(" ORDER BY OBJECT, OBJ_NAME");
    Ok(text)
}

fn key(value: &str) -> Result<String, CheckError> {
    if value.chars().any(char::is_control) {
        return Err(CheckError::Unusable(printable(&format!(
            "the TADIR key {value} holds a control character"
        ))));
    }
    Ok(value.replace('\'', "''"))
}

fn function_modules(
    transport: &mut dyn SadtTransport,
    groups: &[String],
    policies: &Policies,
) -> Result<BTreeSet<(String, String)>, CheckError> {
    let mut modules = BTreeSet::new();
    for chunk in groups.chunks(GROUP_CHUNK) {
        let programs: Vec<String> = chunk.iter().map(|group| sapl_program(group)).collect();
        let text = format!(
            "SELECT FUNCNAME, PNAME FROM TFDIR WHERE PNAME IN ({})",
            in_list(&programs)
        );
        let mut cut = Vec::new();
        let data = statement(transport, "TFDIR", &text, policies, &mut cut)?;
        if let Some(line) = cut.first() {
            return Err(CheckError::Unusable(printable(line)));
        }
        let function_names = values(&data, "FUNCNAME")?;
        let pnames = values(&data, "PNAME")?;
        for (function, program) in function_names.into_iter().zip(pnames) {
            let Some(group) = sapl_group(&program).filter(|group| chunk.contains(group)) else {
                return Err(CheckError::Unusable(printable(&format!(
                    "the TFDIR row {function} names the program {program} outside its function groups"
                ))));
            };
            modules.insert((function, group));
        }
    }
    Ok(modules)
}

fn name_check(object: &str, name: &str, max: usize, failed: &mut BTreeSet<Failed>) -> bool {
    match validate_name_within(name, max) {
        Ok(()) => true,
        Err(reason) => {
            failed.insert(Failed {
                object: printable(object),
                name: printable(name),
                reason: printable(&reason),
            });
            false
        }
    }
}
