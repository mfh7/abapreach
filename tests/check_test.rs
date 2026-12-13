//! `check <dir>` part a: the abapGit file mapping and the directory walk, without a server.

use abapreach::cli::{IncludeKind, ObjectKind};
use abapreach::operation::check::{self, Verdict, object_of};
use std::fs;

fn write(dir: &std::path::Path, path: &str, text: &str) {
    let file = dir.join(path);

    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, text).unwrap();
}

fn line(plan: &check::Plan, path: &str) -> (Verdict, String) {
    let results: Vec<&check::FileResult> = plan
        .settled
        .iter()
        .filter(|(key, _)| key.display() == path)
        .map(|(_, result)| result)
        .collect();

    assert_eq!(results.len(), 1, "one result for {path}");
    (results[0].verdict, results[0].lines.join("\n"))
}

#[test]
fn abapgit_file_names_map_to_their_object() {
    assert_eq!(
        object_of("zr_a.prog.abap"),
        Ok((ObjectKind::Prog, "ZR_A".to_owned(), None))
    );
    assert_eq!(
        object_of("zif_a.intf.abap"),
        Ok((ObjectKind::Intf, "ZIF_A".to_owned(), None))
    );
    assert_eq!(
        object_of("#ui5#cl_x.clas.locals_imp.abap"),
        Ok((
            ObjectKind::Clas,
            "/UI5/CL_X".to_owned(),
            Some(IncludeKind::Ccimp)
        ))
    );
    assert_eq!(
        object_of("zcl_a.clas.testclasses.abap"),
        Ok((
            ObjectKind::Clas,
            "ZCL_A".to_owned(),
            Some(IncludeKind::Ccau)
        ))
    );
    assert_eq!(
        object_of("zfg.fugr.zfm.abap"),
        Err("function group files are not checked yet".to_owned())
    );
    assert_eq!(
        object_of("zcl_a.clas.locals_xyz.abap"),
        Err("unknown abapGit name".to_owned())
    );
    assert_eq!(
        object_of("notes.abap"),
        Err("unknown abapGit name".to_owned())
    );
}

#[test]
fn the_walk_groups_a_class_with_its_includes_and_settles_other_files() {
    let dir = tempfile::tempdir().unwrap();

    write(dir.path(), "src/zr_a.prog.abap", "REPORT zr_a.\n");
    write(dir.path(), "src/zr_a.prog.xml", "<xml/>");
    write(
        dir.path(),
        "src/zcl_a.clas.abap",
        "CLASS zcl_a DEFINITION.\n",
    );
    write(dir.path(), "src/zcl_a.clas.locals_imp.abap", "* local\n");
    write(dir.path(), "src/zfg.fugr.zfm.abap", "FUNCTION zfm.\n");
    write(dir.path(), ".git/zr_b.prog.abap", "REPORT zr_b.\n");
    fs::write(dir.path().join("src/zr_c.prog.abap"), [0xff, 0xfe]).unwrap();
    write(dir.path(), "src/zr_d.prog.abap", "");

    let plan = check::plan(dir.path()).unwrap();
    let objects: Vec<(ObjectKind, &str, Vec<&str>)> = plan
        .objects
        .iter()
        .map(|object| {
            (
                object.kind,
                object.name.as_str(),
                object.files.iter().map(|file| file.path.as_str()).collect(),
            )
        })
        .collect();

    assert_eq!(
        objects,
        [
            (
                ObjectKind::Clas,
                "ZCL_A",
                vec!["src/zcl_a.clas.abap", "src/zcl_a.clas.locals_imp.abap"]
            ),
            (ObjectKind::Prog, "ZR_A", vec!["src/zr_a.prog.abap"]),
        ]
    );
    assert_eq!(
        line(&plan, "src/zfg.fugr.zfm.abap"),
        (
            Verdict::Skipped,
            "SKIPPED src/zfg.fugr.zfm.abap: function group files are not checked yet".to_owned()
        )
    );
    assert_eq!(line(&plan, "src/zr_c.prog.abap").0, Verdict::Unchecked);
    assert!(
        line(&plan, "src/zr_c.prog.abap")
            .1
            .starts_with("UNCHECKED src/zr_c.prog.abap: cannot read: ")
    );
    assert_eq!(
        line(&plan, "src/zr_d.prog.abap"),
        (
            Verdict::Unchecked,
            "UNCHECKED src/zr_d.prog.abap: source file is empty".to_owned()
        )
    );
    assert_eq!(plan.settled.len(), 3);
    assert!(check::plan(&dir.path().join("missing")).is_err());
}

#[test]
fn an_object_with_an_unchecked_or_duplicate_file_is_not_checked_in_part() {
    let dir = tempfile::tempdir().unwrap();

    write(dir.path(), "a/zcl_b.clas.abap", "CLASS zcl_b DEFINITION.\n");
    write(dir.path(), "a/zcl_b.clas.locals_def.abap", "");
    write(dir.path(), "a/zcl_c.clas.abap", "CLASS zcl_c DEFINITION.\n");
    write(dir.path(), "a/zcl_c.clas.macros.abap", "* macros\n");
    write(dir.path(), "b/zcl_c.clas.abap", "CLASS zcl_c DEFINITION.\n");
    write(dir.path(), "c/zcl_d.clas.abap", "CLASS zcl_d DEFINITION.\n");
    write(dir.path(), "d/zcl_d.clas.abap", "");

    let plan = check::plan(dir.path()).unwrap();

    assert!(plan.objects.is_empty());
    assert_eq!(
        line(&plan, "a/zcl_b.clas.locals_def.abap").1,
        "UNCHECKED a/zcl_b.clas.locals_def.abap: source file is empty"
    );
    assert_eq!(
        line(&plan, "a/zcl_b.clas.abap").1,
        "UNCHECKED a/zcl_b.clas.abap: a/zcl_b.clas.locals_def.abap of the same object is not \
         checked"
    );
    assert_eq!(
        line(&plan, "a/zcl_c.clas.abap").1,
        "UNCHECKED a/zcl_c.clas.abap: same object file as b/zcl_c.clas.abap"
    );
    assert_eq!(
        line(&plan, "b/zcl_c.clas.abap").1,
        "UNCHECKED b/zcl_c.clas.abap: same object file as a/zcl_c.clas.abap"
    );
    assert_eq!(
        line(&plan, "a/zcl_c.clas.macros.abap").1,
        "UNCHECKED a/zcl_c.clas.macros.abap: a/zcl_c.clas.abap of the same object is not checked"
    );
    assert_eq!(
        line(&plan, "c/zcl_d.clas.abap").1,
        "UNCHECKED c/zcl_d.clas.abap: same object file as d/zcl_d.clas.abap"
    );
    assert_eq!(
        line(&plan, "d/zcl_d.clas.abap").1,
        "UNCHECKED d/zcl_d.clas.abap: same object file as c/zcl_d.clas.abap"
    );
    assert_eq!(plan.settled.len(), 7);
}

/// Linux file systems take names that are not UTF-8; APFS and NTFS refuse them.
#[cfg(target_os = "linux")]
#[test]
fn a_file_name_that_is_not_utf8_is_skipped() {
    use std::os::unix::ffi::OsStrExt;

    let dir = tempfile::tempdir().unwrap();
    let first = std::ffi::OsStr::from_bytes(b"zr_\xff.prog.abap");
    let second = std::ffi::OsStr::from_bytes(b"zr_\xfe.prog.abap");

    fs::write(dir.path().join(first), "REPORT zr_x.\n").unwrap();
    fs::write(dir.path().join(second), "REPORT zr_y.\n").unwrap();

    let plan = check::plan(dir.path()).unwrap();
    let lines: Vec<&str> = plan
        .settled
        .values()
        .map(|result| result.lines[0].as_str())
        .collect();

    assert!(plan.objects.is_empty());
    assert_eq!(
        lines,
        [
            "SKIPPED zr_\u{fffd}.prog.abap: file name is not UTF-8",
            "SKIPPED zr_\u{fffd}.prog.abap: file name is not UTF-8",
        ]
    );
}
