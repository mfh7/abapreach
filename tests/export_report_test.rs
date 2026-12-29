//! `export_report::report` without a transport and `dumps::utc_timestamp`: the printed lines of an
//! export, the message class warning and the UTC export time.

use abapreach::operation::dumps::utc_timestamp;
use abapreach::operation::export::Exported;
use abapreach::operation::export_report::report;
use abapreach::operation::manifest::{Entry, Manifest};
use std::collections::BTreeMap;
use std::path::PathBuf;

fn entry(file: &str) -> Entry {
    Entry {
        file: file.to_owned(),
        hash: "0".repeat(64),
    }
}

fn exported(
    objects: BTreeMap<String, Entry>,
    failed: BTreeMap<String, String>,
    skipped: BTreeMap<String, String>,
    other: BTreeMap<String, usize>,
    groups: usize,
    warnings: Vec<String>,
) -> Exported {
    Exported {
        folder: PathBuf::from("/exports/zpkg"),
        manifest: Manifest {
            format: 1,
            conn: "DEV_100".to_owned(),
            package: "ZPKG".to_owned(),
            exported_at: "2026-01-01T00:00:00Z".to_owned(),
            runner: false,
            text: false,
            objects,
            failed,
            skipped,
        },
        other,
        groups,
        warnings,
        passed: true,
    }
}

#[test]
fn export_report_lists_every_failed_and_skipped_entry_and_the_counts() {
    let result = report(&exported(
        BTreeMap::from([("PROG ZP".to_owned(), entry("zp.prog.abap"))]),
        BTreeMap::from([
            ("PROG ZBAD".to_owned(), "no access\nretry later".to_owned()),
            ("TABL ZMISS".to_owned(), "not found".to_owned()),
        ]),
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
        BTreeMap::from([("VIEW".to_owned(), 3)]),
        2,
        Vec::new(),
    ));

    assert_eq!(
        result.lines,
        [
            "FAILED PROG ZBAD: no access?retry later",
            "FAILED TABL ZMISS: not found",
            "SKIPPED DTEL 2: not read (export without --runner)",
            "SKIPPED TABL 1: not read (export without --runner)",
            "SKIPPED VIEW 3: no read for this type",
            "SKIPPED FUGR 2: function group includes are not exported",
            "SUMMARY: 1 files, 2 failed, 6 skipped, folder /exports/zpkg",
        ]
    );
    assert!(result.warnings.is_empty());
}

#[test]
fn export_report_warns_once_about_message_class_texts() {
    let warning = "W: session close failed: logoff failed".to_owned();
    let result = report(&exported(
        BTreeMap::from([
            ("MSAG ZA".to_owned(), entry("za.msag.xml")),
            ("MSAG ZB".to_owned(), entry("zb.msag.xml")),
        ]),
        BTreeMap::new(),
        BTreeMap::new(),
        BTreeMap::new(),
        0,
        vec![warning.clone()],
    ));

    assert_eq!(
        result.warnings,
        [
            warning,
            "W: the files hold the master language only; translations, long texts and \
             self-explanatory flags are not in them; read MSAG counts them"
                .to_owned(),
        ]
    );

    let failed = report(&exported(
        BTreeMap::new(),
        BTreeMap::from([("MSAG ZC".to_owned(), "not found".to_owned())]),
        BTreeMap::new(),
        BTreeMap::new(),
        0,
        Vec::new(),
    ));

    assert!(failed.warnings.is_empty());
    assert_eq!(failed.lines[0], "FAILED MSAG ZC: not found");
}

#[test]
fn export_report_warns_once_about_logon_language_texts() {
    let warning = "W: DDIC texts and text pools are in the logon language only".to_owned();
    let result = report(&exported(
        BTreeMap::from([
            ("DTEL ZDTEL".to_owned(), entry("zdtel.dtel.xml")),
            ("TEXT ZPROG PROG".to_owned(), entry("zprog.prog.text.xml")),
        ]),
        BTreeMap::new(),
        BTreeMap::new(),
        BTreeMap::new(),
        0,
        Vec::new(),
    ));

    assert_eq!(
        result.warnings,
        ["W: DDIC texts and text pools are in the logon language only".to_owned()]
    );
    assert_eq!(result.warnings.len(), 1);

    let tabl = report(&exported(
        BTreeMap::from([("TABL ZTABL".to_owned(), entry("ztabl.tabl.xml"))]),
        BTreeMap::new(),
        BTreeMap::new(),
        BTreeMap::new(),
        0,
        Vec::new(),
    ));

    assert_eq!(tabl.warnings, [warning]);

    let none = report(&exported(
        BTreeMap::new(),
        BTreeMap::from([("DOMA ZDOMA".to_owned(), "not found".to_owned())]),
        BTreeMap::from([(
            "TEXT ZPROG PROG".to_owned(),
            "not read (export without --runner)".to_owned(),
        )]),
        BTreeMap::new(),
        0,
        Vec::new(),
    ));

    assert!(none.warnings.is_empty());
    assert_eq!(none.lines[0], "FAILED DOMA ZDOMA: not found");
    assert_eq!(
        none.lines[1],
        "SKIPPED TEXT 1: not read (export without --runner)"
    );
}

#[test]
fn utc_timestamp_formats_utc_seconds() {
    assert_eq!(utc_timestamp(951_827_696), "2000-02-29T12:34:56Z");
    assert_eq!(utc_timestamp(1_798_761_599), "2026-12-31T23:59:59Z");
}
