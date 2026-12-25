//! The export manifest: writing the files of one export in order, reading the manifest back and
//! the warnings for an old manifest.

use abapreach::operation::manifest::{self, Entry, FILE, Manifest};
use std::collections::BTreeMap;
use std::fs;

fn manifest() -> Manifest {
    Manifest {
        format: 1,
        conn: "DEV_100".to_owned(),
        package: "ZTEST".to_owned(),
        exported_at: "2026-01-01T00:00:00Z".to_owned(),
        runner: true,
        text: false,
        objects: BTreeMap::from([(
            "PROG ZTEST".to_owned(),
            Entry {
                file: "ztest.prog.abap".to_owned(),
                hash: "0".repeat(64),
            },
        )]),
        failed: BTreeMap::new(),
        skipped: BTreeMap::new(),
    }
}

fn parse_with_file(file: &str) -> Result<Manifest, String> {
    let mut manifest = manifest();
    manifest.objects.get_mut("PROG ZTEST").unwrap().file = file.to_owned();
    manifest::parse(&serde_json::to_vec(&manifest).unwrap())
}

#[test]
fn manifest_write_creates_the_files_and_reads_back() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("ztest");
    assert!(!folder.exists());
    let mut manifest = manifest();
    manifest
        .skipped
        .insert("DOMA ZDOM".to_owned(), "the type has no read".to_owned());
    let files = vec![("ztest.prog.abap".to_owned(), b"REPORT ztest.\n".to_vec())];

    let lines = manifest::write(&folder, &manifest, &files).unwrap();

    assert!(lines.is_empty(), "{lines:?}");
    assert_eq!(
        fs::read(folder.join("ztest.prog.abap")).unwrap(),
        files[0].1
    );
    let content = fs::read(folder.join(FILE)).unwrap();
    let value: serde_json::Value = serde_json::from_slice(&content).unwrap();
    let mut keys: Vec<&str> = value
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort();
    assert_eq!(
        keys,
        [
            "conn",
            "exported_at",
            "failed",
            "format",
            "objects",
            "package",
            "runner",
            "skipped",
            "text"
        ]
    );
    assert_eq!(value["skipped"]["DOMA ZDOM"], "the type has no read");
    assert_eq!(manifest::parse(&content).unwrap(), manifest);
}

#[test]
fn manifest_parse_refuses_a_file_that_is_not_one_plain_name() {
    for bad in ["..", "a\\b", "C:a"] {
        assert!(parse_with_file(bad).is_err(), "{bad:?} was accepted");
    }
}

#[test]
fn manifest_parse_refuses_another_format() {
    let mut manifest = manifest();
    manifest.format = 2;
    let content = serde_json::to_vec(&manifest).unwrap();

    assert!(manifest::parse(&content).is_err());
}

#[test]
fn manifest_write_reports_old_files_it_did_not_write() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path();
    let mut old = manifest();
    old.objects = BTreeMap::from([
        (
            "PROG A".to_owned(),
            Entry {
                file: "a.prog.abap".to_owned(),
                hash: "a".to_owned(),
            },
        ),
        (
            "PROG B".to_owned(),
            Entry {
                file: "b.prog.abap".to_owned(),
                hash: "b".to_owned(),
            },
        ),
        (
            "PROG OLD".to_owned(),
            Entry {
                file: "old\u{1}.prog.abap".to_owned(),
                hash: "c".to_owned(),
            },
        ),
    ]);
    fs::write(folder.join(FILE), serde_json::to_vec(&old).unwrap()).unwrap();
    fs::write(folder.join("b.prog.abap"), b"old b").unwrap();

    let mut new = manifest();
    new.objects = BTreeMap::from([(
        "PROG A".to_owned(),
        Entry {
            file: "a.prog.abap".to_owned(),
            hash: "0".repeat(64),
        },
    )]);
    let files = vec![("a.prog.abap".to_owned(), b"new a".to_vec())];

    let lines = manifest::write(folder, &new, &files).unwrap();

    assert_eq!(lines.len(), 1, "{lines:?}");
    let line = &lines[0];
    assert!(line.starts_with("W:"), "{line}");
    assert!(line.contains('2'), "{line}");
    assert!(line.contains("old?.prog.abap"), "{line}");
    assert!(!line.chars().any(char::is_control), "{line}");
    assert_eq!(fs::read(folder.join("b.prog.abap")).unwrap(), b"old b");
    assert_eq!(
        manifest::parse(&fs::read(folder.join(FILE)).unwrap()).unwrap(),
        new
    );
}

#[test]
fn manifest_write_goes_on_after_an_unreadable_old_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path();
    fs::write(folder.join(FILE), b"{ not json").unwrap();
    let new = manifest();
    let files = vec![("ztest.prog.abap".to_owned(), b"REPORT ztest.\n".to_vec())];

    let lines = manifest::write(folder, &new, &files).unwrap();

    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].starts_with("W:"), "{}", lines[0]);
    assert_eq!(
        manifest::parse(&fs::read(folder.join(FILE)).unwrap()).unwrap(),
        new
    );
}

#[test]
fn manifest_write_failure_leaves_no_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path();
    let old = manifest();
    fs::write(folder.join(FILE), serde_json::to_vec(&old).unwrap()).unwrap();
    fs::create_dir(folder.join("blocked.prog.abap")).unwrap();
    let new = manifest();
    let files = vec![
        ("ok.prog.abap".to_owned(), b"ok".to_vec()),
        ("blocked.prog.abap".to_owned(), b"blocked".to_vec()),
    ];

    let error = manifest::write(folder, &new, &files).unwrap_err();

    assert!(error.contains("blocked.prog.abap"), "{error}");
    assert!(!folder.join(FILE).exists());
    assert_eq!(fs::read(folder.join("ok.prog.abap")).unwrap(), b"ok");
}
