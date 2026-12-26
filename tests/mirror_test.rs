//! The export file name, folder and replacement write of `mirror`.

use abapreach::cli::{IncludeKind, ObjectKind, Owner};
use abapreach::operation::check::object_of;
use abapreach::operation::mirror::{file_name, folder, text_file_name, write_file};
use abapreach::operation::package::Object;
use std::fs;
use std::path::Path;

fn object(object: &str, name: &str, group: Option<&str>) -> Object {
    Object {
        object: object.to_owned(),
        name: name.to_owned(),
        group: group.map(str::to_owned),
    }
}

fn entries(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn mirror_names_files_as_check_reads_them() {
    let cases = [
        (
            object("PROG", "/NS/ZPROG", None),
            None,
            "#ns#zprog.prog.abap",
        ),
        (
            object("INTF", "/NS/ZINTF", None),
            None,
            "#ns#zintf.intf.abap",
        ),
        (
            object("CLAS", "/NS/ZCL_A", None),
            None,
            "#ns#zcl_a.clas.abap",
        ),
        (
            object("CLAS", "/NS/ZCL_A", None),
            Some(IncludeKind::Ccdef),
            "#ns#zcl_a.clas.locals_def.abap",
        ),
        (
            object("CLAS", "/NS/ZCL_A", None),
            Some(IncludeKind::Ccimp),
            "#ns#zcl_a.clas.locals_imp.abap",
        ),
        (
            object("CLAS", "/NS/ZCL_A", None),
            Some(IncludeKind::Ccmac),
            "#ns#zcl_a.clas.macros.abap",
        ),
        (
            object("CLAS", "/NS/ZCL_A", None),
            Some(IncludeKind::Ccau),
            "#ns#zcl_a.clas.testclasses.abap",
        ),
        (
            object("FUNC", "Z_FUNC", Some("/NS/ZFG")),
            None,
            "#ns#zfg.fugr.z_func.abap",
        ),
        (object("MSAG", "ZMSG", None), None, "zmsg.msag.xml"),
        (object("DTEL", "ZDTEL", None), None, "zdtel.dtel.xml"),
        (
            object("DOMA", "/NS/ZDOMA", None),
            None,
            "#ns#zdoma.doma.xml",
        ),
        (object("TABL", "ZTABL", None), None, "ztabl.tabl.xml"),
        (object("TTYP", "ZTTYP", None), None, "zttyp.ttyp.xml"),
    ];

    for (item, include, expected) in &cases {
        let name = file_name(item, *include).unwrap();
        assert_eq!(name, *expected);

        match item.object.as_str() {
            "PROG" => assert_eq!(
                object_of(&name).unwrap(),
                (ObjectKind::Prog, item.name.clone(), None)
            ),
            "INTF" => assert_eq!(
                object_of(&name).unwrap(),
                (ObjectKind::Intf, item.name.clone(), None)
            ),
            "CLAS" => assert_eq!(
                object_of(&name).unwrap(),
                (ObjectKind::Clas, item.name.clone(), *include)
            ),
            _ => {}
        }
    }

    let text_cases = [
        (Owner::Prog, "/NS/ZPROG", "#ns#zprog.prog.text.xml"),
        (Owner::Clas, "/NS/ZCL_A", "#ns#zcl_a.clas.text.xml"),
        (Owner::Fugr, "/NS/ZFG", "#ns#zfg.fugr.text.xml"),
    ];

    for (owner, name, expected) in text_cases {
        assert_eq!(text_file_name(owner, name).unwrap(), expected);
    }
}

#[test]
fn mirror_refuses_a_name_that_cannot_be_a_file_name() {
    assert!(file_name(&object("PROG", "../A", None), None).is_err());
    assert!(file_name(&object("FUNC", "Z_FUNC", Some("A.B")), None).is_err());
}

#[test]
fn mirror_refuses_a_windows_reserved_stem() {
    assert!(file_name(&object("PROG", "CON", None), None).is_err());
    assert!(file_name(&object("PROG", "con", None), None).is_err());
    assert!(file_name(&object("FUNC", "Z_FUNC", Some("LPT9")), None).is_err());
    assert_eq!(
        file_name(&object("FUNC", "NUL", Some("ZFG")), None).unwrap(),
        "zfg.fugr.nul.abap"
    );
    assert!(text_file_name(Owner::Prog, "CON").is_err());
    assert!(text_file_name(Owner::Fugr, "lpt9").is_err());
}

#[test]
fn mirror_folder_refuses_an_existing_folder_without_force() {
    let dir = tempfile::tempdir().unwrap();
    let expected = dir.path().join("#ns#pkg");

    assert_eq!(folder(dir.path(), "/NS/PKG", false).unwrap(), expected);
    assert!(!expected.exists());

    fs::create_dir(&expected).unwrap();
    fs::write(expected.join("keep.txt"), b"keep").unwrap();

    assert!(folder(dir.path(), "/NS/PKG", false).is_err());
    assert_eq!(folder(dir.path(), "/NS/PKG", true).unwrap(), expected);
    assert_eq!(fs::read(expected.join("keep.txt")).unwrap(), b"keep");
}

#[test]
fn mirror_folder_with_force_refuses_what_is_not_a_directory() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("zpkg");
    fs::write(&file, b"file").unwrap();

    assert!(folder(dir.path(), "ZPKG", false).is_err());
    assert!(folder(dir.path(), "ZPKG", true).is_err());

    #[cfg(unix)]
    {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("zpkg");
        let target = dir.path().join("target");
        fs::create_dir(&target).unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();

        assert!(folder(dir.path(), "ZPKG", false).is_err());
        assert!(folder(dir.path(), "ZPKG", true).is_err());
    }
}

#[test]
fn mirror_write_creates_the_folder_and_replaces_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("export").join("zpkg");

    write_file(&out, "zprog.prog.abap", b"first\n").unwrap();
    let target = out.join("zprog.prog.abap");
    assert_eq!(fs::read(&target).unwrap(), b"first\n");

    let link = dir.path().join("first-link");
    fs::hard_link(&target, &link).unwrap();

    write_file(&out, "zprog.prog.abap", b"second\n").unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"second\n");
    assert_eq!(fs::read(&link).unwrap(), b"first\n");
    assert_eq!(entries(&out), vec!["zprog.prog.abap"]);
}

#[test]
fn mirror_write_failure_leaves_no_temporary_file() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("export");
    fs::create_dir_all(&out).unwrap();
    fs::create_dir(out.join("blocked")).unwrap();

    assert!(write_file(&out, "blocked", b"data").is_err());
    assert_eq!(entries(&out), vec!["blocked"]);
    assert!(out.join("blocked").is_dir());
}
