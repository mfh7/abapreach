//! `drift::classify` and `drift::report` on hand-built values: the status of each object from the
//! manifest, the live read and the file hash, and the printed lines. No transport, no disk.

use abapreach::operation::drift::{Row, Status, classify, report};
use abapreach::operation::export::Collected;
use abapreach::operation::manifest::{Entry, Manifest};
use std::collections::BTreeMap;

type Files = BTreeMap<String, Result<Option<String>, String>>;

fn entry(hash: &str) -> Entry {
    Entry {
        file: "object.abap".to_owned(),
        hash: hash.to_owned(),
    }
}

fn manifest(
    objects: BTreeMap<String, Entry>,
    failed: BTreeMap<String, String>,
    skipped: BTreeMap<String, String>,
) -> Manifest {
    Manifest {
        format: 1,
        conn: "DEV_100".to_owned(),
        package: "ZPKG".to_owned(),
        exported_at: "2026-01-01T00:00:00Z".to_owned(),
        runner: false,
        text: false,
        objects,
        failed,
        skipped,
    }
}

fn collected(
    objects: BTreeMap<String, Entry>,
    failed: BTreeMap<String, String>,
    skipped: BTreeMap<String, String>,
) -> Collected {
    Collected {
        files: Vec::new(),
        objects,
        failed,
        skipped,
        other: BTreeMap::new(),
        groups: 0,
        warnings: Vec::new(),
    }
}

fn file(hash: &str) -> Result<Option<String>, String> {
    Ok(Some(hash.to_owned()))
}

fn row(key: &str, status: Status, detail: Option<&str>) -> Row {
    Row {
        key: key.to_owned(),
        status,
        detail: detail.map(str::to_owned),
    }
}

#[test]
fn drift_classify_compares_the_three_hashes() {
    let manifest = manifest(
        BTreeMap::from([
            ("PROG ZOK".to_owned(), entry("aaa")),
            ("PROG ZSAP".to_owned(), entry("aaa")),
            ("PROG ZLOCAL".to_owned(), entry("aaa")),
            ("PROG ZBOTH".to_owned(), entry("aaa")),
            ("PROG ZSAME".to_owned(), entry("aaa")),
        ]),
        BTreeMap::new(),
        BTreeMap::new(),
    );
    let live = collected(
        BTreeMap::from([
            ("PROG ZOK".to_owned(), entry("aaa")),
            ("PROG ZSAP".to_owned(), entry("bbb")),
            ("PROG ZLOCAL".to_owned(), entry("aaa")),
            ("PROG ZBOTH".to_owned(), entry("bbb")),
            ("PROG ZSAME".to_owned(), entry("bbb")),
        ]),
        BTreeMap::new(),
        BTreeMap::new(),
    );
    let files: Files = BTreeMap::from([
        ("PROG ZOK".to_owned(), file("aaa")),
        ("PROG ZSAP".to_owned(), file("aaa")),
        ("PROG ZLOCAL".to_owned(), file("ccc")),
        ("PROG ZBOTH".to_owned(), file("ccc")),
        ("PROG ZSAME".to_owned(), file("bbb")),
    ]);

    assert_eq!(
        classify(&manifest, &live, &files),
        [
            row("PROG ZBOTH", Status::Both, None),
            row("PROG ZLOCAL", Status::Local, None),
            row("PROG ZOK", Status::Ok, None),
            row("PROG ZSAME", Status::Both, Some("same content")),
            row("PROG ZSAP", Status::Sap, None),
        ]
    );
}

#[test]
fn drift_classify_reports_new_and_missing_objects() {
    let manifest = manifest(
        BTreeMap::from([
            ("PROG ZGONE".to_owned(), entry("aaa")),
            ("PROG ZNOFILE".to_owned(), entry("aaa")),
        ]),
        BTreeMap::new(),
        BTreeMap::from([(
            "DTEL ZSKIP".to_owned(),
            "not read (export without --runner)".to_owned(),
        )]),
    );
    let live = collected(
        BTreeMap::from([
            ("PROG ZNEW".to_owned(), entry("bbb")),
            ("PROG ZNOFILE".to_owned(), entry("aaa")),
            ("CLAS ZCL_NEW CCDEF".to_owned(), entry("ccc")),
        ]),
        BTreeMap::new(),
        BTreeMap::from([
            (
                "DTEL ZD1".to_owned(),
                "not read (export without --runner)".to_owned(),
            ),
            (
                "DTEL ZSKIP".to_owned(),
                "not read (export without --runner)".to_owned(),
            ),
        ]),
    );
    let files: Files = BTreeMap::from([
        ("PROG ZGONE".to_owned(), file("aaa")),
        ("PROG ZNOFILE".to_owned(), Ok(None)),
    ]);

    assert_eq!(
        classify(&manifest, &live, &files),
        [
            row("CLAS ZCL_NEW CCDEF", Status::NewSap, None),
            row("DTEL ZD1", Status::NewSap, None),
            row("PROG ZGONE", Status::MissingSap, None),
            row("PROG ZNEW", Status::NewSap, None),
            row("PROG ZNOFILE", Status::MissingLocal, None),
        ]
    );
}

#[test]
fn drift_classify_reports_read_and_file_errors() {
    let manifest = manifest(
        BTreeMap::from([
            ("CLAS ZCL_X".to_owned(), entry("aaa")),
            ("CLAS ZCL_X CCDEF".to_owned(), entry("aaa")),
            ("PROG ZBAD".to_owned(), entry("aaa")),
        ]),
        BTreeMap::new(),
        BTreeMap::new(),
    );
    let live = collected(
        BTreeMap::from([("PROG ZBAD".to_owned(), entry("aaa"))]),
        BTreeMap::from([("CLAS ZCL_X".to_owned(), "no access".to_owned())]),
        BTreeMap::new(),
    );
    let files: Files = BTreeMap::from([
        ("CLAS ZCL_X".to_owned(), file("aaa")),
        ("CLAS ZCL_X CCDEF".to_owned(), file("aaa")),
        (
            "PROG ZBAD".to_owned(),
            Err("cannot read the file".to_owned()),
        ),
    ]);

    assert_eq!(
        classify(&manifest, &live, &files),
        [
            row("CLAS ZCL_X", Status::Error, Some("no access")),
            row("CLAS ZCL_X CCDEF", Status::Error, Some("no access")),
            row("PROG ZBAD", Status::Error, Some("cannot read the file")),
        ]
    );
}

#[test]
fn drift_classify_reports_objects_that_failed_at_export() {
    let manifest = manifest(
        BTreeMap::new(),
        BTreeMap::from([
            ("PROG ZFAIL".to_owned(), "not found".to_owned()),
            ("PROG ZGONE".to_owned(), "not found".to_owned()),
        ]),
        BTreeMap::new(),
    );
    let live = collected(
        BTreeMap::from([("PROG ZFAIL".to_owned(), entry("aaa"))]),
        BTreeMap::new(),
        BTreeMap::new(),
    );

    assert_eq!(
        classify(&manifest, &live, &BTreeMap::new()),
        [row(
            "PROG ZFAIL",
            Status::Error,
            Some("failed during export: not found")
        )]
    );
}

#[test]
fn drift_classify_marks_entries_it_cannot_read_unchecked() {
    let manifest = manifest(
        BTreeMap::from([
            ("DTEL ZD1".to_owned(), entry("aaa")),
            ("TABL ZT1".to_owned(), entry("aaa")),
            ("TEXT ZPROG PROG".to_owned(), entry("aaa")),
        ]),
        BTreeMap::new(),
        BTreeMap::new(),
    );
    let live = collected(
        BTreeMap::new(),
        BTreeMap::new(),
        BTreeMap::from([
            (
                "DTEL ZD1".to_owned(),
                "not read (export without --runner)".to_owned(),
            ),
            (
                "TEXT ZPROG PROG".to_owned(),
                "not read (export without --runner)".to_owned(),
            ),
        ]),
    );
    let files: Files = BTreeMap::from([
        ("DTEL ZD1".to_owned(), file("aaa")),
        ("TABL ZT1".to_owned(), file("aaa")),
        ("TEXT ZPROG PROG".to_owned(), file("aaa")),
    ]);

    assert_eq!(
        classify(&manifest, &live, &files),
        [
            row("DTEL ZD1", Status::Unchecked, None),
            row("TABL ZT1", Status::MissingSap, None),
            row("TEXT ZPROG PROG", Status::Unchecked, None),
        ]
    );
}

#[test]
fn drift_report_prints_rows_skipped_counts_and_summary() {
    let manifest = manifest(
        BTreeMap::new(),
        BTreeMap::new(),
        BTreeMap::from([
            (
                "DTEL ZD1".to_owned(),
                "not read (export without --runner)".to_owned(),
            ),
            (
                "DTEL ZD2".to_owned(),
                "not read (export without --runner)".to_owned(),
            ),
            (
                "TABL ZT1".to_owned(),
                "not read (export without --runner)".to_owned(),
            ),
        ]),
    );
    let rows = [
        row("PROG ZOK", Status::Ok, None),
        row("PROG ZOK2", Status::Ok, None),
        row("PROG ZS", Status::Sap, None),
        row("CLAS ZCL_X", Status::Both, Some("same content")),
        row("PROG ZNEW", Status::NewSap, None),
        row("PROG ZGONE", Status::MissingSap, None),
        row("PROG ZNOFILE", Status::MissingLocal, None),
        row("PROG ZBAD", Status::Error, Some("no access\nretry later")),
        row("DTEL ZD9", Status::Unchecked, None),
    ];
    let other = BTreeMap::from([("VIEW".to_owned(), 3)]);

    let result = report(&manifest, &rows, &other, 2);

    assert_eq!(
        result.lines,
        [
            "SAP PROG ZS",
            "BOTH CLAS ZCL_X (same content)",
            "NEW-SAP PROG ZNEW",
            "MISSING-SAP PROG ZGONE",
            "MISSING-LOCAL PROG ZNOFILE",
            "ERROR PROG ZBAD: no access?retry later",
            "UNCHECKED DTEL ZD9",
            "SKIPPED DTEL 2: not read (export without --runner)",
            "SKIPPED TABL 1: not read (export without --runner)",
            "SKIPPED VIEW 3: no read for this type",
            "SKIPPED FUGR 2: function group includes are not exported",
            "DRIFT: 2 OK, 1 SAP, 1 BOTH, 1 NEW-SAP, 1 MISSING-SAP, 1 MISSING-LOCAL, 1 ERROR, 1 UNCHECKED",
        ]
    );
    assert!(!result.passed);

    let only_ok = [row("PROG ZOK", Status::Ok, None)];
    let clean = report(&manifest, &only_ok, &BTreeMap::new(), 0);

    assert_eq!(
        clean.lines,
        [
            "SKIPPED DTEL 2: not read (export without --runner)",
            "SKIPPED TABL 1: not read (export without --runner)",
            "DRIFT: 1 OK",
        ]
    );
    assert!(clean.passed);
}
