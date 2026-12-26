//! `package::list` on a scripted transport: the statements sent, the sorted listing and its
//! failure cases.

mod common;

use abapreach::backend::Failure;
use abapreach::operation::dictionary::PreviewError;
use abapreach::operation::package::{Listing, Object, list};
use abapreach::operation::read_table::CLI_MAX_ROWS;
use abapreach::operation::sql::FREESTYLE_URI;
use abapreach::operation::transport_check::CheckError;
use abapreach::policy::Policies;
use abapreach::transport::{Response, TransportError};
use common::{ScriptedTransport, preview};
use std::collections::BTreeMap;

type Reply = Result<Response, TransportError>;

const TDEVC_TEXT: &str = "SELECT DEVCLASS, PARENTCL FROM TDEVC WHERE DEVCLASS = 'ZPKG'";
const TADIR_TEXT: &str = "SELECT OBJECT, OBJ_NAME FROM TADIR WHERE PGMID = 'R3TR' AND DEVCLASS = 'ZPKG' AND DELFLAG = ' ' ORDER BY OBJECT, OBJ_NAME";
const PAGE_TEXT: &str = "SELECT OBJECT, OBJ_NAME FROM TADIR WHERE PGMID = 'R3TR' AND DEVCLASS = 'ZPKG' AND DELFLAG = ' ' AND ( OBJECT > 'PROG' OR ( OBJECT = 'PROG' AND OBJ_NAME > 'ZQ''UOTE' ) ) ORDER BY OBJECT, OBJ_NAME";

fn ok(body: impl AsRef<str>) -> Reply {
    Ok(Response::text(200, body.as_ref()))
}

fn dd02l(table: &str) -> Reply {
    ok(preview(&[
        ("TABNAME", &[Some(table)]),
        ("TABCLASS", &[Some("TRANSP")]),
        ("VIEWCLASS", &[None]),
    ]))
}

fn tdevc(rows: &[(&str, &str)]) -> Reply {
    let devclass: Vec<Option<&str>> = rows.iter().map(|row| Some(row.0)).collect();
    let parent: Vec<Option<&str>> = rows.iter().map(|row| Some(row.1)).collect();
    ok(preview(&[("DEVCLASS", &devclass), ("PARENTCL", &parent)]))
}

fn tadir(rows: &[(&str, &str)]) -> Reply {
    let objects: Vec<Option<&str>> = rows.iter().map(|row| Some(row.0)).collect();
    let names: Vec<Option<&str>> = rows.iter().map(|row| Some(row.1)).collect();
    ok(preview(&[("OBJECT", &objects), ("OBJ_NAME", &names)]))
}

fn tadir_page(object: &str, names: &[String]) -> Reply {
    let rows: Vec<(&str, &str)> = names.iter().map(|name| (object, name.as_str())).collect();
    tadir(&rows)
}

fn tfdir(rows: &[(&str, &str)]) -> Reply {
    let functions: Vec<Option<&str>> = rows.iter().map(|row| Some(row.0)).collect();
    let programs: Vec<Option<&str>> = rows.iter().map(|row| Some(row.1)).collect();
    ok(preview(&[("FUNCNAME", &functions), ("PNAME", &programs)]))
}

fn bodies(transport: &ScriptedTransport) -> Vec<String> {
    transport
        .calls
        .iter()
        .filter(|call| call.uri.starts_with(FREESTYLE_URI))
        .map(|call| String::from_utf8(call.body.clone()).unwrap())
        .collect()
}

fn object(object: &str, name: &str, group: Option<&str>) -> Object {
    Object {
        object: object.to_owned(),
        name: name.to_owned(),
        group: group.map(str::to_owned),
    }
}

fn package_replies(tail: Vec<Reply>) -> ScriptedTransport {
    let mut replies = vec![dd02l("TDEVC"), tdevc(&[("ZPKG", "")]), dd02l("TADIR")];
    replies.extend(tail);
    ScriptedTransport::replies(replies)
}

fn full_names(count: usize) -> Vec<String> {
    (0..count).map(|index| format!("ZP{index:05}")).collect()
}

#[test]
fn package_listing_reads_tdevc_tadir_and_tfdir_and_returns_it_sorted() {
    let mut transport = package_replies(vec![
        tadir(&[
            ("PROG", "ZPROG_A"),
            ("CLAS", "ZCL_A"),
            ("MSAG", "ZMSG"),
            ("DTEL", "ZDTEL2"),
            ("DTEL", "ZDTEL1"),
            ("DOMA", "ZDOMA"),
            ("TABL", "ZTABL"),
            ("TTYP", "ZTTYP"),
            ("FUGR", "/NS/ZFG"),
            ("FUGR", "ZFG_EMPTY"),
            ("ENQU", "ZENQU"),
            ("VIEW", "ZVIEW"),
        ]),
        dd02l("TFDIR"),
        tfdir(&[("Z_FUNC", "/NS/SAPLZFG")]),
    ]);

    let listing = list(&mut transport, "zpkg", &Policies::default()).unwrap();

    assert_eq!(
        listing,
        Listing {
            objects: vec![
                object("CLAS", "ZCL_A", None),
                object("FUNC", "Z_FUNC", Some("/NS/ZFG")),
                object("MSAG", "ZMSG", None),
                object("PROG", "ZPROG_A", None),
            ],
            failed: Vec::new(),
            ddic: BTreeMap::from([
                ("DOMA".to_owned(), vec!["ZDOMA".to_owned()]),
                (
                    "DTEL".to_owned(),
                    vec!["ZDTEL1".to_owned(), "ZDTEL2".to_owned()],
                ),
                ("TABL".to_owned(), vec!["ZTABL".to_owned()]),
                ("TTYP".to_owned(), vec!["ZTTYP".to_owned()]),
            ]),
            other: BTreeMap::from([("ENQU".to_owned(), 1), ("VIEW".to_owned(), 1)]),
            groups: 2,
            group_names: vec!["/NS/ZFG".to_owned(), "ZFG_EMPTY".to_owned()],
        }
    );
    assert_eq!(
        bodies(&transport),
        [
            TDEVC_TEXT,
            TADIR_TEXT,
            "SELECT FUNCNAME, PNAME FROM TFDIR WHERE PNAME IN ( '/NS/SAPLZFG', 'SAPLZFG_EMPTY' )",
        ]
        .map(str::to_owned)
    );
    transport.assert_finished();
}

#[test]
fn package_listing_pages_tadir_until_a_page_is_not_full() {
    let mut names = full_names(CLI_MAX_ROWS as usize - 1);
    names.push("ZQ'UOTE".to_owned());
    let mut transport = package_replies(vec![
        tadir_page("PROG", &names),
        dd02l("TADIR"),
        tadir(&[("PROG", "ZLAST")]),
    ]);

    let listing = list(&mut transport, "ZPKG", &Policies::default()).unwrap();

    assert_eq!(listing.objects.len(), names.len());
    assert!(listing.objects.iter().any(|entry| entry.name == "ZLAST"));
    assert_eq!(listing.failed.len(), 1);
    assert_eq!(listing.failed[0].object, "PROG");
    assert_eq!(listing.failed[0].name, "ZQ'UOTE");
    assert_eq!(
        bodies(&transport),
        [TDEVC_TEXT, TADIR_TEXT, PAGE_TEXT].map(str::to_owned)
    );
    transport.assert_finished();
}

#[test]
fn package_listing_refuses_a_repeated_row_instead_of_looping() {
    let names = full_names(CLI_MAX_ROWS as usize);
    let last = names.last().cloned().unwrap();
    let mut transport = package_replies(vec![
        tadir_page("PROG", &names),
        dd02l("TADIR"),
        tadir(&[("PROG", last.as_str())]),
    ]);

    let error = list(&mut transport, "ZPKG", &Policies::default()).unwrap_err();

    assert!(
        matches!(&error, CheckError::Unusable(message)
            if message.contains("repeats") && message.contains(&last)),
        "{error:?}"
    );
    assert_eq!(bodies(&transport).len(), 3);
    transport.assert_finished();
}

#[test]
fn package_listing_lists_refused_names_as_failed_and_never_drops_them() {
    let long_function = format!("Z{}", "F".repeat(30));
    let long_message = "ZMSGCLASS123456789012";
    let long_dtel = format!("Z{}", "D".repeat(30));
    let good_dtel = format!("Z{}", "D".repeat(29));
    let mut transport = package_replies(vec![
        tadir(&[
            ("PROG", "ZGOOD"),
            ("PROG", "Z BAD"),
            ("PROG", "Z\tBAD"),
            ("DTEL", long_dtel.as_str()),
            ("DTEL", good_dtel.as_str()),
            ("MSAG", long_message),
            ("FUGR", "/NS/ZFG"),
        ]),
        dd02l("TFDIR"),
        tfdir(&[(long_function.as_str(), "/NS/SAPLZFG")]),
    ]);

    let listing = list(&mut transport, "ZPKG", &Policies::default()).unwrap();

    assert_eq!(listing.objects, [object("PROG", "ZGOOD", None)]);
    assert_eq!(
        listing.ddic,
        BTreeMap::from([("DTEL".to_owned(), vec![good_dtel.clone()])])
    );
    let failed: Vec<(&str, &str)> = listing
        .failed
        .iter()
        .map(|entry| (entry.object.as_str(), entry.name.as_str()))
        .collect();
    assert_eq!(
        failed,
        [
            ("DTEL", long_dtel.as_str()),
            ("FUNC", long_function.as_str()),
            ("MSAG", long_message),
            ("PROG", "Z BAD"),
            ("PROG", "Z?BAD"),
        ]
    );
    assert!(listing.failed.iter().all(|entry| {
        !entry.name.chars().any(char::is_control) && !entry.reason.chars().any(char::is_control)
    }));
    assert!(listing.failed[0].reason.contains("> 30 characters"));
    assert_eq!(listing.groups, 1);
    transport.assert_finished();
}

#[test]
fn package_listing_checks_the_name_before_any_request_and_that_the_package_exists() {
    for bad in ["Z'PKG", "Z PKG", "Z%PKG", "Z\tPKG", ""] {
        let mut transport = ScriptedTransport::replies(Vec::new());
        let error = list(&mut transport, bad, &Policies::default()).unwrap_err();
        let CheckError::Stop(message) = &error else {
            panic!("{bad:?}: {error:?}");
        };
        assert!(
            !message.chars().any(char::is_control),
            "{bad:?}: {message:?}"
        );
        if bad == "Z\tPKG" {
            assert!(message.contains("Z?PKG"), "{message:?}");
        }
        assert!(transport.calls.is_empty(), "{bad:?} sent a request");
    }

    for package in ["$TMP", "/NS/PKG"] {
        let mut transport = ScriptedTransport::replies(vec![
            dd02l("TDEVC"),
            tdevc(&[(package, "")]),
            dd02l("TADIR"),
            tadir(&[]),
        ]);
        let listing = list(&mut transport, package, &Policies::default()).unwrap();
        assert!(
            listing.objects.is_empty()
                && listing.failed.is_empty()
                && listing.ddic.is_empty()
                && listing.other.is_empty()
                && listing.groups == 0
        );
        let tdevc = format!("SELECT DEVCLASS, PARENTCL FROM TDEVC WHERE DEVCLASS = '{package}'");
        assert_eq!(bodies(&transport)[0], tdevc);
        transport.assert_finished();
    }

    let mut transport = ScriptedTransport::replies(vec![dd02l("TDEVC"), tdevc(&[])]);
    let error = list(&mut transport, "ZNOPE", &Policies::default()).unwrap_err();
    assert_eq!(
        error,
        CheckError::Stop("package ZNOPE does not exist".to_owned())
    );
    transport.assert_finished();
}

#[test]
fn package_listing_gives_no_partial_listing() {
    let names = full_names(CLI_MAX_ROWS as usize);
    let mut transport = package_replies(vec![
        tadir_page("PROG", &names),
        dd02l("TADIR"),
        Err(TransportError::Authorization("logon refused".to_owned())),
    ]);

    let error = list(&mut transport, "ZPKG", &Policies::default()).unwrap_err();

    match error {
        CheckError::Read(PreviewError::Failed { failure, .. }) => {
            assert_eq!(failure, Failure::Authorization);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(bodies(&transport).len(), 3);
    assert_eq!(transport.calls.len(), 6);
    transport.assert_finished();

    let mut transport = package_replies(vec![
        tadir(&[("FUGR", "ZFG")]),
        dd02l("TFDIR"),
        tfdir(&[("Z_FUNC", "SAPLZFG"); CLI_MAX_ROWS as usize]),
    ]);

    let error = list(&mut transport, "ZPKG", &Policies::default()).unwrap_err();

    assert_eq!(
        error,
        CheckError::Unusable(format!(
            "TFDIR: the reply reached the {CLI_MAX_ROWS} row limit"
        ))
    );
    transport.assert_finished();

    let mut transport = package_replies(vec![
        tadir(&[("FUGR", "ZFG")]),
        dd02l("TFDIR"),
        tfdir(&[("Z_FUNC", "SAPLZOTHER")]),
    ]);

    let error = list(&mut transport, "ZPKG", &Policies::default()).unwrap_err();

    assert!(
        matches!(&error, CheckError::Unusable(message)
            if message.contains("Z_FUNC") && message.contains("SAPLZOTHER")),
        "{error:?}"
    );
    transport.assert_finished();
}
