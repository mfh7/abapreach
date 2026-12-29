//! Reading one object for the package export and writing one export to disk: each object's main
//! source, a class's local includes and a message class read in its master language, then the
//! package's files and its manifest. A message class takes a GET on the export session to learn
//! its master language and a second GET in a session opened in that language. Each part carries
//! its own failure, so one unreadable include leaves the other parts in place. A runner source
//! reads the package's `DTEL`, `DOMA`, `TABL` and `TTYP` objects as `<name>.dtel.xml`,
//! `<name>.doma.xml`, `<name>.tabl.xml` and `<name>.ttyp.xml`, and with the text option the text
//! pools of its programs, classes and function groups as `<name>.<prog|clas|fugr>.text.xml`;
//! without a source those names are skipped as not read (export without --runner).
//! `export_package_with_runner` runs one whole export with a single [`RunnerReader`] and closes it
//! under the interrupt guard.

use crate::backend::{BackendKind, Failure};
use crate::cli::{IncludeKind, ObjectKind, Owner};
use crate::config::Connection;
use crate::hash::source_hash;
use crate::operation::ddic_reader::ExportReader;
use crate::operation::delete_adt::Opener;
use crate::operation::deploy::{CancelFlag, WriteScope};
use crate::operation::export_msag::{MsagRead, read_msag};
use crate::operation::manifest;
use crate::operation::mirror;
use crate::operation::package::{self, Object};
use crate::operation::payload::Kind;
use crate::operation::read::{ReadError, ReadProg, ReadTarget, fetch_class_include};
use crate::operation::read_ddic::{RunnerRead, RunnerReader};
use crate::operation::session_renewal::RenewingSession;
use crate::operation::transport_check::CheckError;
use crate::operation::where_used::{Kind as WhereUsedKind, check_plain_name};
use crate::policy::Policies;
use crate::transport::{SadtTransport, TransportError};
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
pub(crate) fn fatal(error: &ReadError) -> bool {
    matches!(
        error.failure,
        Failure::Authorization | Failure::PreSendConnectivity | Failure::PostSendUncertain
    )
}

/// Opens a new session in the master language of a message class.
pub type LanguageOpener<'a> =
    dyn FnMut(&str) -> Result<Box<dyn SadtTransport>, TransportError> + 'a;

/// The export session's backend and logon language, and the master-language session opener.
/// `language` is the logon language of the export session.
pub struct MasterLogon<'a> {
    pub backend: BackendKind,
    pub language: &'a str,
    pub open: &'a mut LanguageOpener<'a>,
}

/// The runner source of one export: it reads one DDIC object or text pool and the caller closes
/// its reader.
pub type RunnerSource<'a> = dyn FnMut(Kind, &str, Option<Owner>) -> RunnerRead + 'a;

/// One package read into memory: its files, objects, failed and skipped entries, the listing
/// counts and the `W:` lines of message class sessions whose close failed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Collected {
    pub files: Vec<(String, Vec<u8>)>,
    pub objects: BTreeMap<String, manifest::Entry>,
    pub failed: BTreeMap<String, String>,
    pub skipped: BTreeMap<String, String>,
    pub other: BTreeMap<String, usize>,
    pub groups: usize,
    pub warnings: Vec<String>,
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
/// file and sends no write. A message class is read in its master language, in a session opened
/// through `logon` unless RFC SADT already uses that language. Its failed close is one `W:` line in
/// `warnings`. The command builds the renewing session, reports its `warnings` and ends it, as
/// `gate` does. Without a runner source every `DTEL`, `DOMA`, `TABL` and `TTYP` name is skipped as
/// not read (export without --runner); `collect_with` adds the source. It never reads a text pool.
pub fn collect(
    session: &mut RenewingSession<'_>,
    package: &str,
    logon: &mut MasterLogon<'_>,
    policies: &Policies,
) -> Result<Collected, CollectError> {
    collect_with(session, package, logon, policies, false, None)
}

/// `collect` with an optional runner source and the text option: given a source, each `DTEL`,
/// `DOMA`, `TABL` and `TTYP` name of the listing is asked once in listing order and written as
/// `<name>.dtel.xml`, `<name>.doma.xml`, `<name>.tabl.xml` or `<name>.ttyp.xml`. With `text`,
/// each listed `PROG`, each `CLAS` and every function group name is asked after the DDIC names as
/// `<name>.<prog|clas|fugr>.text.xml`; without a source those owners are skipped as not read
/// (export without --runner). A refused file name is one `failed` entry without asking the source;
/// `RunnerRead::Failed` is one `failed` entry and the next name is still read;
/// `RunnerRead::Unavailable(reason)` is one `skipped` entry as not read over RFC without --runner
/// with the reason, and the next name is still read; `RunnerRead::End` stops the collection.
pub fn collect_with(
    session: &mut RenewingSession<'_>,
    package: &str,
    logon: &mut MasterLogon<'_>,
    policies: &Policies,
    text: bool,
    runner: Option<&mut RunnerSource<'_>>,
) -> Result<Collected, CollectError> {
    collect_from(session, package, logon, policies, text, runner, None)
}

/// `collect_with` with the RFC reader of `export_package_with_reader`: each listed `DTEL`, `DOMA`,
/// `TABL` and `TTYP` name is asked once in listing order. With `text`, each listed `PROG`, each
/// `CLAS` and every function group name has its text pool read through `read_text_of` on the
/// export session; a failed session open after such a call ends the collection.
pub fn collect_with_reader(
    session: &mut RenewingSession<'_>,
    package: &str,
    logon: &mut MasterLogon<'_>,
    policies: &Policies,
    text: bool,
    reader: &mut ExportReader<'_>,
) -> Result<Collected, CollectError> {
    collect_from(session, package, logon, policies, text, None, Some(reader))
}

/// The shared body of `collect_with` and `collect_with_reader`.
fn collect_from(
    session: &mut RenewingSession<'_>,
    package: &str,
    logon: &mut MasterLogon<'_>,
    policies: &Policies,
    text: bool,
    mut runner: Option<&mut RunnerSource<'_>>,
    mut reader: Option<&mut ExportReader<'_>>,
) -> Result<Collected, CollectError> {
    let listing = package::list(session, package, policies).map_err(CollectError::List)?;
    let text_owners = if text {
        text_owners(&listing)
    } else {
        Vec::new()
    };
    let mut collected = Collected {
        files: Vec::new(),
        objects: BTreeMap::new(),
        failed: BTreeMap::new(),
        skipped: BTreeMap::new(),
        other: listing.other,
        groups: listing.groups,
        warnings: Vec::new(),
    };
    let mut refused_languages: BTreeMap<String, String> = BTreeMap::new();
    let has_source = runner.is_some() || reader.is_some();

    for failed in &listing.failed {
        collected.failed.insert(
            format!("{} {}", failed.object, failed.name),
            failed.reason.clone(),
        );
    }
    for (object, names) in &listing.ddic {
        if has_source {
            continue;
        }
        for name in names {
            collected.skipped.insert(
                format!("{object} {name}"),
                "not read (export without --runner)".to_owned(),
            );
        }
    }

    for object in &listing.objects {
        let key = object_key(object, None);
        let main_file = match mirror::file_name(object, None) {
            Ok(file) => file,
            Err(reason) => {
                collected.failed.insert(key, reason);
                continue;
            }
        };
        if object.object == "MSAG" {
            if let Err(reason) = check_plain_name(WhereUsedKind::Msag, &object.name) {
                collected.failed.insert(key, reason);
                continue;
            }
            let outcome = read_msag(
                session,
                &object.name,
                logon,
                &mut refused_languages,
                &mut collected.warnings,
            )
            .map_err(CollectError::Read)?;
            match outcome {
                MsagRead::File(file) => {
                    collected
                        .files
                        .push((main_file.clone(), source_bytes(&file.lines)));
                    collected.objects.insert(
                        key,
                        manifest::Entry {
                            file: main_file,
                            hash: file.hash,
                        },
                    );
                }
                MsagRead::Failed(reason) => {
                    collected.failed.insert(key, reason);
                }
            }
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

    if has_source {
        for (object_type, names) in &listing.ddic {
            let kind = ddic_kind(object_type);
            for name in names {
                let object = Object {
                    object: object_type.clone(),
                    name: name.clone(),
                    group: None,
                };
                let key = object_key(&object, None);
                let file = match mirror::file_name(&object, None) {
                    Ok(file) => file,
                    Err(reason) => {
                        collected.failed.insert(key, reason);
                        continue;
                    }
                };
                let outcome = if let Some(source) = runner.as_deref_mut() {
                    source(kind, name, None)
                } else if let Some(reader) = reader.as_deref_mut() {
                    reader.read(kind, name)
                } else {
                    unreachable!("a source was checked")
                };
                match outcome {
                    RunnerRead::Read { lines, hash } => {
                        collected.files.push((file.clone(), source_bytes(&lines)));
                        collected
                            .objects
                            .insert(key, manifest::Entry { file, hash });
                    }
                    RunnerRead::Failed(reason) => {
                        collected.failed.insert(key, reason);
                    }
                    RunnerRead::Unavailable(reason) => {
                        collected.skipped.insert(key, not_read_over_rfc(&reason));
                    }
                    RunnerRead::End(error) => return Err(CollectError::Read(error)),
                }
            }
        }
        if text {
            for (owner, name) in &text_owners {
                let key = text_key(*owner, name);
                let file = match mirror::text_file_name(*owner, name) {
                    Ok(file) => file,
                    Err(reason) => {
                        collected.failed.insert(key, reason);
                        continue;
                    }
                };
                let outcome = if let Some(reader) = reader.as_deref_mut() {
                    let result = reader.read_text_of(session, name, Some(*owner));
                    if let Some(error) = session.failed_open() {
                        return Err(CollectError::Read(ReadError {
                            failure: Failure::from(error),
                            message: error.to_string(),
                            stop: false,
                        }));
                    }
                    result
                } else if let Some(source) = runner.as_deref_mut() {
                    source(Kind::Text, name, Some(*owner))
                } else {
                    unreachable!("a source was checked")
                };
                match outcome {
                    RunnerRead::Read { lines, hash } => {
                        collected.files.push((file.clone(), source_bytes(&lines)));
                        collected
                            .objects
                            .insert(key, manifest::Entry { file, hash });
                    }
                    RunnerRead::Failed(reason) => {
                        collected.failed.insert(key, reason);
                    }
                    RunnerRead::Unavailable(reason) => {
                        collected.skipped.insert(key, not_read_over_rfc(&reason));
                    }
                    RunnerRead::End(error) => return Err(CollectError::Read(error)),
                }
            }
        }
    } else if text {
        for (owner, name) in &text_owners {
            collected.skipped.insert(
                text_key(*owner, name),
                "not read (export without --runner)".to_owned(),
            );
        }
    }

    Ok(collected)
}

fn text_owners(listing: &package::Listing) -> Vec<(Owner, String)> {
    let mut owners = Vec::new();

    for object in &listing.objects {
        if object.object == "PROG" {
            owners.push((Owner::Prog, object.name.clone()));
        }
    }
    for object in &listing.objects {
        if object.object == "CLAS" {
            owners.push((Owner::Clas, object.name.clone()));
        }
    }
    for group in &listing.group_names {
        owners.push((Owner::Fugr, group.clone()));
    }

    owners
}

fn text_key(owner: Owner, name: &str) -> String {
    format!("TEXT {} {}", name, owner.token())
}

fn ddic_kind(object: &str) -> Kind {
    match object {
        "DTEL" => Kind::Dtel,
        "DOMA" => Kind::Doma,
        "TABL" => Kind::Tabl,
        "TTYP" => Kind::Ttyp,
        other => unreachable!("package::list gives only DDIC types: {other}"),
    }
}

/// The `skipped` reason of an object the RFC reader could not read.
fn not_read_over_rfc(reason: &str) -> String {
    format!("not read over RFC without --runner ({reason})")
}

/// Writes one export of `package` below `dir`: first the folder check, then the whole package read,
/// then its files and manifest. A failed folder check sends no request and leaves the disk alone.
/// A failed collection writes nothing, even with `force`, so an existing export stays as it was. A
/// failed write leaves no manifest. The warnings of the message class sessions come before those
/// of the manifest. `passed` is false exactly when an object failed. Without a runner source the
/// manifest says `runner` is false and the DDIC objects are skipped; `export_package_with` adds
/// the source, which writes those DDIC XML files and marks the manifest `runner` true. The text
/// option is passed to `collect_with`, and `manifest.text` is true exactly when it is set and a
/// source is given.
#[allow(clippy::too_many_arguments)]
pub fn export_package(
    session: &mut RenewingSession<'_>,
    package: &str,
    dir: &Path,
    force: bool,
    conn: &str,
    exported_at: &str,
    logon: &mut MasterLogon<'_>,
    policies: &Policies,
) -> Result<Exported, ExportError> {
    export_package_with(
        session,
        package,
        dir,
        force,
        conn,
        exported_at,
        logon,
        policies,
        false,
        None,
    )
}

/// `export_package` with an optional runner source for the package's `DTEL`, `DOMA`, `TABL` and
/// `TTYP` objects, and the text option for the text pools of its programs, classes and function
/// groups. The manifest `runner` is true exactly when a source is given, and `text` is true
/// exactly when the text option is set and a source is given.
#[allow(clippy::too_many_arguments)]
pub fn export_package_with(
    session: &mut RenewingSession<'_>,
    package: &str,
    dir: &Path,
    force: bool,
    conn: &str,
    exported_at: &str,
    logon: &mut MasterLogon<'_>,
    policies: &Policies,
    text: bool,
    runner: Option<&mut RunnerSource<'_>>,
) -> Result<Exported, ExportError> {
    let folder = mirror::folder(dir, package, force).map_err(ExportError::Folder)?;
    let has_runner = runner.is_some();
    let collected = collect_with(session, package, logon, policies, text, runner)
        .map_err(ExportError::Collect)?;

    write_export(
        folder,
        package,
        conn,
        exported_at,
        collected,
        has_runner,
        text && has_runner,
    )
}

/// `export_package_with` with the RFC reader of `export_package_with_reader`: each listed `DTEL`,
/// `DOMA`, `TABL` and `TTYP` name is read over RFC and, with `text`, each text pool is read
/// through the reader. The manifest keeps `format` 1 and `runner` false, and `text` is true
/// exactly when the text option is set.
#[allow(clippy::too_many_arguments)]
pub fn export_package_with_reader(
    session: &mut RenewingSession<'_>,
    package: &str,
    dir: &Path,
    force: bool,
    conn: &str,
    exported_at: &str,
    logon: &mut MasterLogon<'_>,
    policies: &Policies,
    text: bool,
    reader: &mut ExportReader<'_>,
) -> Result<Exported, ExportError> {
    let folder = mirror::folder(dir, package, force).map_err(ExportError::Folder)?;
    let collected = collect_with_reader(session, package, logon, policies, text, reader)
        .map_err(ExportError::Collect)?;

    write_export(folder, package, conn, exported_at, collected, false, text)
}

/// Writes the collected package below `folder` with its manifest, whose `runner` and `text` flags
/// the caller sets.
fn write_export(
    folder: PathBuf,
    package: &str,
    conn: &str,
    exported_at: &str,
    collected: Collected,
    runner: bool,
    text: bool,
) -> Result<Exported, ExportError> {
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
        runner,
        text,
        objects: collected.objects,
        failed: collected.failed,
        skipped: collected.skipped,
    };
    let manifest_warnings =
        manifest::write(&folder, &manifest, &collected.files).map_err(ExportError::Write)?;
    let mut warnings = collected.warnings;
    warnings.extend(manifest_warnings);

    Ok(Exported {
        folder,
        manifest,
        other: collected.other,
        groups: collected.groups,
        warnings,
        passed,
    })
}

/// One export run with the runner reader: the result of `export_package_with`, the `W:` lines of
/// the reader's `close`, whether a class stayed in SAP, and whether a signal arrived.
#[derive(Debug)]
pub struct RunnerExport {
    pub exported: Result<Exported, ExportError>,
    pub notes: Vec<String>,
    pub class_left: bool,
    pub interrupted: bool,
}

/// `export_package_with` with one [`RunnerReader`] as its runner source and the package's `DTEL`,
/// `DOMA`, `TABL` and `TTYP` objects and, with `text`, its text pools read through one temporary
/// class. The reader is built on the first call of the source, which also takes one write guard
/// before the reader's first `read`; the guard is dropped after `RunnerReader::close` has returned,
/// so a signal in the gap between two reads or before the close is deferred, ends the reads with
/// `RunnerRead::End`, and is reported in `interrupted` after the guard ended. The reader is closed
/// on success and on every error of the export, and prints every `RUNNER_LEFTOVER` report through
/// `announce` itself; `notes` holds none. A package with no DDIC object and `text` false never
/// calls the source, so no class and no guard exist. An `End` of the reader is the export's
/// `ExportError::Collect(CollectError::Read(..))`; no file is written then.
#[allow(clippy::too_many_arguments)]
pub fn export_package_with_runner<'a>(
    session: &mut RenewingSession<'_>,
    package: &str,
    dir: &Path,
    force: bool,
    conn: &str,
    exported_at: &str,
    logon: &mut MasterLogon<'_>,
    policies: &Policies,
    text: bool,
    connection: &'a Connection,
    backend: BackendKind,
    open: &'a mut Opener<'a>,
    cancel: &'a CancelFlag,
    announce: fn(&str),
) -> RunnerExport {
    let (exported, notes, class_left, interrupted) =
        with_runner_reader(connection, backend, open, cancel, announce, |source| {
            export_package_with(
                session,
                package,
                dir,
                force,
                conn,
                exported_at,
                logon,
                policies,
                text,
                Some(source),
            )
        });

    RunnerExport {
        exported,
        notes,
        class_left,
        interrupted,
    }
}

/// Runs `run` with one [`RunnerReader`] behind every read of its source. The reader is built on
/// the first call, which also takes one write guard before the reader's first `read`; the guard is
/// dropped after `RunnerReader::close`, so a signal in the gap between reads or before the close
/// is deferred and reported after it. The reader is closed on success and on every error, prints
/// every `RUNNER_LEFTOVER` report through `announce` only, and a run that never calls the source
/// creates no class. Answers `run`'s result, the `W:` lines of `close`, class left and signal.
pub(crate) fn with_runner_reader<'a, T>(
    connection: &'a Connection,
    backend: BackendKind,
    open: &'a mut Opener<'a>,
    cancel: &'a CancelFlag,
    announce: fn(&str),
    run: impl FnOnce(&mut RunnerSource<'_>) -> T,
) -> (T, Vec<String>, bool, bool) {
    let mut open = Some(open);
    let mut reader: Option<RunnerReader<'a>> = None;
    let mut guard: Option<WriteScope<'a>> = None;
    let result = {
        let mut source = |kind: Kind, name: &str, owner: Option<Owner>| -> RunnerRead {
            if reader.is_none() {
                guard = Some(cancel.hold_write());
                reader = Some(RunnerReader::new(
                    connection,
                    backend,
                    open.take().expect("the opener is taken once"),
                    cancel,
                    announce,
                ));
            }
            reader
                .as_mut()
                .expect("the reader exists after its first call")
                .read(kind, name, owner)
        };
        run(&mut source)
    };
    let (notes, class_left) = match reader {
        Some(reader) => reader.close(),
        None => (Vec::new(), false),
    };
    drop(guard);
    let interrupted = cancel.is_set();

    (result, notes, class_left, interrupted)
}

fn object_key(object: &Object, include: Option<IncludeKind>) -> String {
    match include {
        Some(include) => format!("{} {} {}", object.object, object.name, include.token()),
        None => format!("{} {}", object.object, object.name),
    }
}

/// The bytes `read` writes for these lines: LF between lines and one trailing LF, nothing when
/// there is no line.
pub(crate) fn source_bytes(lines: &[String]) -> Vec<u8> {
    let mut text = lines.join("\n");

    if !text.is_empty() {
        text.push('\n');
    }

    text.into_bytes()
}
