//! Package export file names, the export folder of a package and a replacement write that leaves
//! no temporary file behind. The names cover the ABAP source files, message class XML, the DDIC
//! XML files `DTEL`, `DOMA`, `TABL` and `TTYP`, and the text pool XML files
//! `<name>.<prog|clas|fugr>.text.xml`.

use crate::cli::{IncludeKind, Owner};
use crate::hash::validate_name;
use crate::operation::package::{Object, package_name};
use crate::operation::transport_check::CheckError;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const RESERVED: [&str; 22] = [
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// The file name of one object: `<name>.prog.abap`, `<name>.intf.abap`, `<name>.clas.abap` or
/// `<name>.clas.<include>.abap`, `<group>.fugr.<fm>.abap`, `<name>.msag.xml` and
/// `<name>.<dtel|doma|tabl|ttyp>.xml`. Names are lower case and `/` becomes `#`. An unknown type,
/// an include outside a class, a function module without a group, an invalid name and a Windows
/// reserved stem are `Err`.
pub fn file_name(object: &Object, include: Option<IncludeKind>) -> Result<String, String> {
    if include.is_some() && object.object != "CLAS" {
        return Err(format!(
            "an include belongs to a class, not to {} {}",
            object.object, object.name
        ));
    }

    match object.object.as_str() {
        "PROG" | "INTF" | "CLAS" | "MSAG" | "DTEL" | "DOMA" | "TABL" | "TTYP" => {
            validate_name(&object.name)?;
            let stem = file_part(&object.name);
            reserved_stem(&stem)?;
            match object.object.as_str() {
                "PROG" => Ok(format!("{stem}.prog.abap")),
                "INTF" => Ok(format!("{stem}.intf.abap")),
                "MSAG" => Ok(format!("{stem}.msag.xml")),
                "DTEL" => Ok(format!("{stem}.dtel.xml")),
                "DOMA" => Ok(format!("{stem}.doma.xml")),
                "TABL" => Ok(format!("{stem}.tabl.xml")),
                "TTYP" => Ok(format!("{stem}.ttyp.xml")),
                _ => {
                    let suffix = match include {
                        None => "clas",
                        Some(IncludeKind::Ccdef) => "clas.locals_def",
                        Some(IncludeKind::Ccimp) => "clas.locals_imp",
                        Some(IncludeKind::Ccmac) => "clas.macros",
                        Some(IncludeKind::Ccau) => "clas.testclasses",
                    };
                    Ok(format!("{stem}.{suffix}.abap"))
                }
            }
        }
        "FUNC" => {
            validate_name(&object.name)?;
            let group = object
                .group
                .as_deref()
                .ok_or_else(|| format!("function module {} has no function group", object.name))?;
            validate_name(group)?;
            let stem = file_part(group);
            reserved_stem(&stem)?;
            Ok(format!("{stem}.fugr.{}.abap", file_part(&object.name)))
        }
        other => Err(format!("{other} {} has no export file name", object.name)),
    }
}

/// The file name of one text pool: `<name>.<prog|clas|fugr>.text.xml`. Names are lower case and
/// `/` becomes `#`. An invalid name and a Windows reserved stem are `Err`.
pub fn text_file_name(owner: Owner, name: &str) -> Result<String, String> {
    validate_name(name)?;
    let stem = file_part(name);
    reserved_stem(&stem)?;

    Ok(format!(
        "{stem}.{}.text.xml",
        owner.token().to_ascii_lowercase()
    ))
}

/// The folder of `package` below `dir`: `DIR/<package>`, lower case with `/` as `#`. It creates
/// and deletes nothing. Without `force` an existing path is `Err`; with `force` only a real
/// directory is accepted.
pub fn folder(dir: &Path, package: &str, force: bool) -> Result<PathBuf, String> {
    let package = package_name(package).map_err(|error| match error {
        CheckError::Stop(message) | CheckError::Unusable(message) => message,
        CheckError::Read(error) => format!("package name is not valid: {error:?}"),
    })?;
    let stem = package.to_ascii_lowercase().replace('/', "#");
    reserved_stem(&stem)?;
    let path = dir.join(&stem);

    match fs::symlink_metadata(&path) {
        Ok(metadata) => {
            if !force {
                return Err(format!("{} already exists", path.display()));
            }
            if metadata.file_type().is_symlink() || !metadata.is_dir() {
                return Err(format!("{} is not a directory", path.display()));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("cannot inspect {}: {error}", path.display())),
    }

    Ok(path)
}

/// Creates `folder` if it is missing, writes `content` to a new temporary file in it and renames
/// that file over `name`. On failure an existing target is unchanged and no temporary file stays.
pub fn write_file(folder: &Path, name: &str, content: &[u8]) -> std::io::Result<()> {
    fs::create_dir_all(folder)?;
    let (temp, mut file) = create_temp(folder)?;
    let written = file.write_all(content);
    drop(file);

    if let Err(error) = written {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }

    if let Err(error) = fs::rename(&temp, folder.join(name)) {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }

    Ok(())
}

fn file_part(value: &str) -> String {
    value.to_ascii_lowercase().replace('/', "#")
}

fn reserved_stem(stem: &str) -> Result<(), String> {
    let before_dot = stem.split('.').next().unwrap_or(stem);

    if RESERVED.contains(&before_dot) {
        return Err(format!(
            "the name {before_dot} is reserved by Windows and cannot be a file name"
        ));
    }
    Ok(())
}

fn create_temp(folder: &Path) -> std::io::Result<(PathBuf, fs::File)> {
    static NEXT: AtomicU64 = AtomicU64::new(0);

    loop {
        let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = folder.join(format!(".abapreach-{}-{sequence}.tmp", std::process::id()));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
}
