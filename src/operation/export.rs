//! Reading one object for the package export and writing one export to disk: each object's main
//! source and, for a class, its local includes, then the package's files and its manifest. Each
//! part carries its own failure, so one unreadable include leaves the other parts in place.

use crate::backend::Failure;
use crate::cli::{IncludeKind, ObjectKind};
use crate::hash::source_hash;
use crate::operation::manifest;
use crate::operation::mirror;
use crate::operation::package::{self, Object};
use crate::operation::read::{ReadError, ReadProg, ReadTarget, fetch_class_include};
use crate::operation::session_renewal::RenewingSession;
use crate::operation::transport_check::CheckError;
use crate::policy::Policies;
use crate::transport::SadtTransport;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// One part of an object's source: the main source (`include: None`) or a class include. A
/// failure carries the reason and does not end the read of the other parts.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Part {
    pub include: Option<IncludeKind>,
    pub source: Result<Vec<String>, String>,
}

const CLASS_INCLUDES: [IncludeKind; 4] = [
    IncludeKind::Ccdef,
    IncludeKind::Ccimp,
    IncludeKind::Ccmac,
    IncludeKind::Ccau,
];

/// Reads `kind` `name` and, for a class with a readable main source, its local includes. It
/// opens nothing; the later command wraps the transport in a renewing session
/// (`RenewingSession`). A refused logon, a connection failure or an uncertain send ends the read
/// with `Err`; every other failure becomes the reason of its part.
pub fn read_object(
    transport: &mut dyn SadtTransport,
    kind: ObjectKind,
    name: &str,
    group: Option<&str>,
) -> Result<Vec<Part>, ReadError> {
    let target = ReadTarget::new(kind, name).group(group);
    let main = match ReadProg::fetch_lines(transport, target) {
        Ok(lines) => Ok(lines),
        Err(error) if fatal(&error) => return Err(error),
        Err(error) => Err(error.message),
    };
    let main_failed = main.is_err();
    let mut parts = vec![Part {
        include: None,
        source: main,
    }];

    if kind != ObjectKind::Clas || main_failed {
        return Ok(parts);
    }

    for include in CLASS_INCLUDES {
        match fetch_class_include(transport, name, include) {
            Ok(None) => {}
            Ok(Some(lines)) => parts.push(Part {
                include: Some(include),
                source: Ok(lines),
            }),
            Err(error) if fatal(&error) => return Err(error),
            Err(error) => parts.push(Part {
                include: Some(include),
                source: Err(error.message),
            }),
        }
    }

    Ok(parts)
}

/// The classes that end the whole read: a refused logon must not be retried, and a connection
/// failure or an uncertain send makes every later request pointless.
fn fatal(error: &ReadError) -> bool {
    matches!(
        error.failure,
        Failure::Authorization | Failure::PreSendConnectivity | Failure::PostSendUncertain
    )
}

/// One package read into memory: its files, objects, failed and skipped entries, and the listing
/// counts.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Collected {
    pub files: Vec<(String, Vec<u8>)>,
    pub objects: BTreeMap<String, manifest::Entry>,
    pub failed: BTreeMap<String, String>,
    pub skipped: BTreeMap<String, String>,
    pub other: BTreeMap<String, usize>,
    pub groups: usize,
}

/// Why `collect` returned no collection: the listing failed, or a fatal read stopped the run.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CollectError {
    List(CheckError),
    Read(ReadError),
}

/// One package export written to disk: its folder, its manifest, the listing counts, the warnings
/// of the old manifest and whether every object read passed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Exported {
    pub folder: PathBuf,
    pub manifest: manifest::Manifest,
    pub other: BTreeMap<String, usize>,
    pub groups: usize,
    pub warnings: Vec<String>,
    pub passed: bool,
}

/// Why `export_package` wrote no export: the folder check failed, the collection failed, or a file
/// or the manifest could not be written.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExportError {
    Folder(String),
    Collect(CollectError),
    Write(String),
}

/// Lists `package` and reads every object it can into memory with its source hash. It writes no
/// file and sends no write. The command builds the renewing session, reports its `warnings` and
/// ends it, as `gate` does.
pub fn collect(
    session: &mut RenewingSession<'_>,
    package: &str,
    policies: &Policies,
) -> Result<Collected, CollectError> {
    let listing = package::list(session, package, policies).map_err(CollectError::List)?;
    let mut collected = Collected {
        files: Vec::new(),
        objects: BTreeMap::new(),
        failed: BTreeMap::new(),
        skipped: BTreeMap::new(),
        other: listing.other,
        groups: listing.groups,
    };

    for failed in &listing.failed {
        collected.failed.insert(
            format!("{} {}", failed.object, failed.name),
            failed.reason.clone(),
        );
    }
    for (object, names) in &listing.ddic {
        for name in names {
            collected
                .skipped
                .insert(format!("{object} {name}"), "not read yet".to_owned());
        }
    }

    for object in &listing.objects {
        let key = object_key(object, None);
        if object.object == "MSAG" {
            collected.failed.insert(key, "not read yet".to_owned());
            continue;
        }
        if let Err(reason) = mirror::file_name(object, None) {
            collected.failed.insert(key, reason);
            continue;
        }
        let kind = match object.object.as_str() {
            "PROG" => ObjectKind::Prog,
            "INTF" => ObjectKind::Intf,
            "CLAS" => ObjectKind::Clas,
            "FUNC" => ObjectKind::Func,
            _ => unreachable!("package::list gives only readable object types"),
        };
        let parts = read_object(session, kind, &object.name, object.group.as_deref());
        if let Some(error) = session.failed_open() {
            return Err(CollectError::Read(ReadError {
                failure: Failure::from(error),
                message: error.to_string(),
                stop: false,
            }));
        }
        let parts = match parts {
            Ok(parts) => parts,
            Err(error) => return Err(CollectError::Read(error)),
        };
        for part in parts {
            let key = object_key(object, part.include);
            match part.source {
                Ok(lines) => {
                    let file = match mirror::file_name(object, part.include) {
                        Ok(file) => file,
                        Err(reason) => {
                            collected.failed.insert(key, reason);
                            continue;
                        }
                    };
                    collected.files.push((file.clone(), source_bytes(&lines)));
                    collected.objects.insert(
                        key,
                        manifest::Entry {
                            file,
                            hash: source_hash(&lines),
                        },
                    );
                }
                Err(reason) => {
                    collected.failed.insert(key, reason);
                }
            }
        }
    }

    Ok(collected)
}

/// Writes one export of `package` below `dir`: first the folder check, then the whole package read,
/// then its files and manifest. A failed folder check sends no request and leaves the disk alone.
/// A failed collection writes nothing, even with `force`, so an existing export stays as it was. A
/// failed write leaves no manifest. `passed` is false exactly when an object failed.
pub fn export_package(
    session: &mut RenewingSession<'_>,
    package: &str,
    dir: &Path,
    force: bool,
    conn: &str,
    exported_at: &str,
    policies: &Policies,
) -> Result<Exported, ExportError> {
    let folder = mirror::folder(dir, package, force).map_err(ExportError::Folder)?;
    let collected = collect(session, package, policies).map_err(ExportError::Collect)?;
    let name = package::package_name(package).map_err(|error| match error {
        CheckError::Stop(message) | CheckError::Unusable(message) => ExportError::Folder(message),
        CheckError::Read(error) => {
            ExportError::Folder(format!("package name is not valid: {error:?}"))
        }
    })?;
    let passed = collected.failed.is_empty();
    let manifest = manifest::Manifest {
        format: 1,
        conn: conn.to_owned(),
        package: name,
        exported_at: exported_at.to_owned(),
        runner: false,
        text: false,
        objects: collected.objects,
        failed: collected.failed,
        skipped: collected.skipped,
    };
    let warnings =
        manifest::write(&folder, &manifest, &collected.files).map_err(ExportError::Write)?;

    Ok(Exported {
        folder,
        manifest,
        other: collected.other,
        groups: collected.groups,
        warnings,
        passed,
    })
}

fn object_key(object: &Object, include: Option<IncludeKind>) -> String {
    match include {
        Some(include) => format!("{} {} {}", object.object, object.name, include.token()),
        None => format!("{} {}", object.object, object.name),
    }
}

/// The bytes `read` writes for these lines: LF between lines and one trailing LF, nothing when
/// there is no line.
fn source_bytes(lines: &[String]) -> Vec<u8> {
    let mut text = lines.join("\n");

    if !text.is_empty() {
        text.push('\n');
    }

    text.into_bytes()
}
