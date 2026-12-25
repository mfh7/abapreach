//! `check <dir>`: the abapGit file mapping, the directory walk and the checkrun outcome of each
//! file against scripted ADT replies.

mod common;

use abapreach::app::{Factories, Opened, RfcLibraryInfo, run};
use abapreach::cli::{IncludeKind, ObjectKind};
use abapreach::config::Connection;
use abapreach::domain::Outcome;
use abapreach::operation::check::{self, Verdict, object_of};
use abapreach::transport::{Response, TransportError};
use common::ScriptedTransport;
use std::collections::{BTreeMap, VecDeque};
use std::fs;

fn reply(body: impl AsRef<[u8]>) -> Result<Response, TransportError> {
    let mut response = Response::text(200, "");

    response.body = body.as_ref().to_vec();
    Ok(response)
}

fn report(status: &str, text: &str, messages: &str) -> String {
    format!(
        concat!(
            r#"<chkrun:checkRunReports xmlns:chkrun="http://www.sap.com/adt/checkrun">"#,
            r#"<chkrun:checkReport chkrun:status="{}" chkrun:statusText="{}">"#,
            r#"<chkrun:checkMessageList>{}</chkrun:checkMessageList>"#,
            r#"</chkrun:checkReport></chkrun:checkRunReports>"#,
        ),
        status, text, messages
    )
}

/// Writes `files` to a new directory, plans it and runs the plan against the scripted `replies`.
fn run_dir(
    files: &[(&str, &str)],
    replies: Vec<Result<Response, TransportError>>,
) -> (Outcome, ScriptedTransport) {
    let dir = tempfile::tempdir().unwrap();

    for (path, text) in files {
        write(dir.path(), path, text);
    }

    let mut transport = ScriptedTransport::replies(replies);
    let outcome = check::run(&mut transport, &check::plan(dir.path()).unwrap()).unwrap();

    transport.assert_finished();
    (outcome, transport)
}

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

fn lines(text: &str) -> Vec<String> {
    text.split('\n').map(str::to_owned).collect()
}

fn search(group: &str, module: &str) -> String {
    format!(
        r#"<adtcore:objectReferences xmlns:adtcore="http://www.sap.com/adt/core"><adtcore:objectReference adtcore:type="FUGR/FF" adtcore:name="{module}" adtcore:uri="/sap/bc/adt/functions/groups/{group}/fmodules/{module}"/></adtcore:objectReferences>"#
    )
}

fn references(inner: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?><adtcore:objectReferences xmlns:adtcore="http://www.sap.com/adt/core">{inner}</adtcore:objectReferences>"#
    )
}

fn program_ref(name: &str) -> String {
    format!(
        r#"<adtcore:objectReference adtcore:type="PROG/P" adtcore:name="{name}" adtcore:uri="/sap/bc/adt/programs/programs/{}"/>"#,
        name.to_ascii_lowercase()
    )
}

fn main_programs(names: &[&str]) -> String {
    let inner: String = names.iter().map(|name| program_ref(name)).collect();

    references(&inner)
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
        Err("unknown abapGit name".to_owned())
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
fn a_name_the_abapgit_rule_accepts_is_never_decided_by_content() {
    let dir = tempfile::tempdir().unwrap();

    write(dir.path(), "zr_a.prog.abap", "INTERFACE zif_x PUBLIC.\n");
    write(
        dir.path(),
        "zcl_a.clas.locals_imp.abap",
        "CLASS zcl_a DEFINITION PUBLIC.\n",
    );

    let plan = check::plan(dir.path()).unwrap();
    let mut objects = Vec::new();

    for object in &plan.objects {
        for file in &object.files {
            objects.push((
                object.kind,
                object.name.as_str(),
                file.path.as_str(),
                file.include,
            ));
        }
    }

    assert_eq!(
        objects,
        [
            (
                ObjectKind::Clas,
                "ZCL_A",
                "zcl_a.clas.locals_imp.abap",
                Some(IncludeKind::Ccimp)
            ),
            (ObjectKind::Prog, "ZR_A", "zr_a.prog.abap", None),
        ]
    );
}

#[test]
fn a_name_the_abapgit_rule_rejects_is_checked_as_the_object_its_content_declares() {
    let dir = tempfile::tempdir().unwrap();

    write(
        dir.path(),
        "d/lib.abap",
        "CLASS zcl_b DEFINITION PUBLIC FINAL CREATE PUBLIC.\n",
    );
    write(dir.path(), "d/main.abap", "* main\nREPORT zr_a.\n");
    write(dir.path(), "d/if.abap", "INTERFACE zif_c PUBLIC.\n");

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
            (ObjectKind::Clas, "ZCL_B", vec!["d/lib.abap"]),
            (ObjectKind::Intf, "ZIF_C", vec!["d/if.abap"]),
            (ObjectKind::Prog, "ZR_A", vec!["d/main.abap"]),
        ]
    );
    assert!(plan.settled.is_empty());
}

#[test]
fn every_header_form_of_a_function_module_is_rewritten_to_adt_spelling_on_its_own_line() {
    let dir = tempfile::tempdir().unwrap();
    let input = r##"FUNCTION zfm. "#EC *
*"----------------------------------------------------------------------
*"*"Lokale Schnittstelle:
*"  IMPORTING
*"     REFERENCE(I_REF) TYPE RSD_IOBJNM
*"     VALUE(I_UNTYPED)
*"     REFERENCE(I_REF_UNTYPED) DEFAULT 'X'
*"     VALUE(I_WRAP) TYPE CHAR10
*"       OPTIONAL
*"     VALUE(I_TAB) TYPE TABLE
*"     VALUE(I_R) TYPE REF TO CL_RSBK_DTP
*"     VALUE(I_LIKE) LIKE DISVARIANT
*"     VALUE(I_LIKE_STRUCT) LIKE DISVARIANT STRUCTURE
*"       DISVARIANT
*"     VALUE(I_DEFAULT)
*"       DEFAULT 'X'
*"  EXPORTING
*"     REFERENCE(E_OUT) TYPE CHAR20
*"  CHANGING
*"     VALUE(C_CH) TYPE CHAR10
*"  TABLES
*"      T_STRUCT STRUCTURE DSELC
*"      T_UNTYPED OPTIONAL
*"      T_LIKE LIKE DISVARIANT
*"      T_TYPED TYPE TABLE
*"  EXCEPTIONS
*"      NOT_FOUND
*"  RAISING
*"      CX_STATIC_CHECK
*"----------------------------------------------------------------------
  WRITE 'x'.
ENDFUNCTION.
"##;
    let expected = r##"FUNCTION zfm


  IMPORTING
     I_REF TYPE RSD_IOBJNM
     VALUE(I_UNTYPED) TYPE any ##ADT_PARAMETER_UNTYPED
     I_REF_UNTYPED TYPE any DEFAULT 'X' ##ADT_PARAMETER_UNTYPED
     VALUE(I_WRAP) TYPE CHAR10
       OPTIONAL
     VALUE(I_TAB) TYPE TABLE
     VALUE(I_R) TYPE REF TO CL_RSBK_DTP
     VALUE(I_LIKE) LIKE DISVARIANT
     VALUE(I_LIKE_STRUCT) LIKE DISVARIANT

     VALUE(I_DEFAULT) TYPE any
       DEFAULT 'X' ##ADT_PARAMETER_UNTYPED
  EXPORTING
     E_OUT TYPE CHAR20
  CHANGING
     VALUE(C_CH) TYPE CHAR10
  TABLES
      T_STRUCT LIKE DSELC
      T_UNTYPED TYPE STANDARD TABLE OPTIONAL ##ADT_PARAMETER_UNTYPED
      T_LIKE LIKE DISVARIANT
      T_TYPED TYPE TABLE
  EXCEPTIONS
      NOT_FOUND
  RAISING
      CX_STATIC_CHECK. "#EC *

  WRITE 'x'.
ENDFUNCTION.
"##;

    write(dir.path(), "fm.abap", input);

    let plan = check::plan(dir.path()).unwrap();
    let rewritten = &plan.objects[0].files[0].lines;

    assert_eq!(rewritten.len(), lines(input).len());
    assert_eq!(rewritten, &lines(expected));
}

#[test]
fn a_default_operand_named_like_a_section_and_one_holding_like_structure_keep_their_words() {
    let dir = tempfile::tempdir().unwrap();
    let input = r##"FUNCTION zfm.
*"---
*"  IMPORTING
*"     VALUE(I_OPERAND)
*"       DEFAULT a LIKE b STRUCTURE c d
*"     VALUE(I_RAISING) DEFAULT
*"       RAISING
*"  RAISING
*"      CX_STATIC_CHECK
*"---
  WRITE 'x'.
ENDFUNCTION.
"##;
    let expected = r##"FUNCTION zfm

  IMPORTING
     VALUE(I_OPERAND) TYPE any
       DEFAULT a LIKE b STRUCTURE c d ##ADT_PARAMETER_UNTYPED
     VALUE(I_RAISING) TYPE any DEFAULT
       RAISING ##ADT_PARAMETER_UNTYPED
  RAISING
      CX_STATIC_CHECK.

  WRITE 'x'.
ENDFUNCTION.
"##;

    write(dir.path(), "fm.abap", input);

    let plan = check::plan(dir.path()).unwrap();

    assert_eq!(plan.objects[0].files[0].lines, lines(expected));
}

#[test]
fn a_like_structure_operand_named_like_a_modifier_keeps_the_modifier() {
    let dir = tempfile::tempdir().unwrap();
    let input = r##"FUNCTION zfm.
*"---
*"  IMPORTING
*"     A LIKE ls_data STRUCTURE optional OPTIONAL
*"     C LIKE default STRUCTURE ty_row OPTIONAL
*"---
  WRITE 'x'.
ENDFUNCTION.
"##;
    let expected = r##"FUNCTION zfm

  IMPORTING
     A LIKE ls_data OPTIONAL
     C LIKE default OPTIONAL.

  WRITE 'x'.
ENDFUNCTION.
"##;

    write(dir.path(), "fm.abap", input);

    let plan = check::plan(dir.path()).unwrap();

    assert_eq!(plan.objects[0].files[0].lines, lines(expected));
}

#[test]
fn an_adt_format_function_and_a_header_without_entries_are_sent_as_written() {
    let dir = tempfile::tempdir().unwrap();
    let adt = "FUNCTION zfm\n  IMPORTING\n    VALUE(iv) TYPE i.\n  WRITE 'x'.\nENDFUNCTION.\n";

    write(dir.path(), "adt.abap", adt);

    let plan = check::plan(dir.path()).unwrap();

    assert_eq!(plan.objects[0].files[0].lines, lines(adt));

    let dir = tempfile::tempdir().unwrap();
    let empty_header = concat!(
        "FUNCTION zfm. \"#EC *\r\n",
        "*\"---\r\n",
        "*\"*\"Local Interface:\r\n",
        "*\"---\r\n",
        "  WRITE 'x'.\r\n",
        "ENDFUNCTION.\r\n",
    );

    write(dir.path(), "fm.abap", empty_header);

    let plan = check::plan(dir.path()).unwrap();

    assert_eq!(
        plan.objects[0].files[0].lines,
        lines(concat!(
            "FUNCTION zfm. \"#EC *\r\n",
            "\r\n",
            "\r\n",
            "\r\n",
            "  WRITE 'x'.\r\n",
            "ENDFUNCTION.\r\n",
        ))
    );

    let dir = tempfile::tempdir().unwrap();

    let stray = "FUNCTION zfm.\n*\"---\n  WRITE 'x'.\n*\" stray\nENDFUNCTION.\n";
    write(dir.path(), "stray.abap", stray);

    let plan = check::plan(dir.path()).unwrap();
    let (verdict, text) = line(&plan, "stray.abap");

    assert_eq!(verdict, Verdict::Unchecked);
    assert!(
        text.starts_with("UNCHECKED stray.abap: line 4 starts with *\""),
        "{text}"
    );
}

#[test]
fn a_function_module_source_under_a_free_name_is_checked_under_its_function_group() {
    let dir = tempfile::tempdir().unwrap();
    let source =
        "FUNCTION zfm.\n*\"  IMPORTING\n*\"     VALUE(i_a) TYPE c\n  WRITE 'x'.\nENDFUNCTION.\n";

    write(dir.path(), "fm.abap", source);

    let plan = check::plan(dir.path()).unwrap();

    assert!(check::offline(&plan).is_none());

    let error = concat!(
        r#"<chkrun:checkMessage "#,
        r#"chkrun:uri="/sap/bc/adt/functions/groups/zfg/fmodules/zfm/source/main#start=3,0" "#,
        r#"chkrun:type="E" chkrun:shortText="bad"/>"#,
    );
    let replies = vec![
        reply(search("zfg", "zfm")),
        reply(report("processed", "", error)),
    ];
    let mut transport = ScriptedTransport::replies(replies);
    let outcome = check::run(&mut transport, &plan).unwrap();
    let body = String::from_utf8(transport.calls[1].body.clone()).unwrap();

    transport.assert_finished();
    assert_eq!(transport.calls.len(), 2);
    assert_eq!(
        transport.calls[0].uri,
        "/sap/bc/adt/repository/informationsystem/search?operation=quickSearch&query=ZFM&maxResults=10&objectType=FUGR%2FFF"
    );
    assert!(
        body.contains("/sap/bc/adt/functions/groups/zfg/fmodules/zfm"),
        "{body}"
    );
    assert_eq!(
        outcome.stdout,
        [
            "E row 3: bad",
            "ERROR fm.abap",
            "SUMMARY: 1 files, 1 with errors, 0 unchecked",
        ]
        .join("\n")
    );
    assert_eq!(outcome.exit, 1);
}

#[test]
fn a_function_group_that_cannot_be_resolved_leaves_only_that_file_unchecked() {
    let empty = r#"<adtcore:objectReferences xmlns:adtcore="http://www.sap.com/adt/core"/>"#;
    let found_b = search("zfg", "zfm_b");
    let (outcome, transport) = run_dir(
        &[
            ("a.abap", "FUNCTION zfm_a.\n  WRITE 'x'.\nENDFUNCTION.\n"),
            ("b.abap", "FUNCTION zfm_b.\n  WRITE 'x'.\nENDFUNCTION.\n"),
        ],
        vec![
            reply(empty),
            reply(found_b),
            reply(report("processed", "", "")),
        ],
    );

    assert_eq!(transport.calls.len(), 3);
    assert_eq!(
        outcome.stdout,
        [
            "UNCHECKED a.abap: cannot resolve the function group of ZFM_A: the search returned no reference",
            "OK b.abap",
            "SUMMARY: 2 files, 0 with errors, 1 unchecked",
        ]
        .join("\n")
    );
    assert_eq!(outcome.exit, 2);

    let dir = tempfile::tempdir().unwrap();

    write(
        dir.path(),
        "fm.abap",
        "FUNCTION /X/Y.\n  WRITE 'x'.\nENDFUNCTION.\n",
    );

    let plan = check::plan(dir.path()).unwrap();
    let outcome = check::offline(&plan).unwrap();

    assert_eq!(
        outcome.stdout,
        concat!(
            "UNCHECKED fm.abap: a namespaced FUNC name has no verified source path yet: /X/Y\n",
            "SUMMARY: 1 files, 0 with errors, 1 unchecked"
        )
    );
    assert_eq!(outcome.exit, 2);
}

#[test]
fn a_failed_function_group_search_is_routed_when_unsent_and_stops_the_run_otherwise() {
    let two = tempfile::tempdir().unwrap();

    write(
        two.path(),
        "a.abap",
        "FUNCTION zfm_a.\n  WRITE 'x'.\nENDFUNCTION.\n",
    );
    write(
        two.path(),
        "b.abap",
        "FUNCTION zfm_b.\n  WRITE 'x'.\nENDFUNCTION.\n",
    );

    let plan = check::plan(two.path()).unwrap();
    let unsent = TransportError::PreSendConnectivity("refused".to_owned());
    let mut transport = ScriptedTransport::replies(vec![Err(unsent)]);

    assert!(check::run(&mut transport, &plan).is_err());
    assert_eq!(transport.calls.len(), 1);

    let sent = TransportError::PostSendUncertain("HTTP timeout after request send".to_owned());
    let mut transport = ScriptedTransport::replies(vec![Err(sent)]);
    let outcome = check::run(&mut transport, &plan).unwrap();

    assert_eq!(transport.calls.len(), 1);
    assert_eq!(
        outcome.stdout,
        [
            "UNCHECKED a.abap: the check failed: the function group search failed",
            "UNCHECKED b.abap: not checked: the connection failed",
            "SUMMARY: 2 files, 0 with errors, 2 unchecked",
        ]
        .join("\n")
    );
    assert_eq!(outcome.exit, 2);

    let mut transport = ScriptedTransport::replies(vec![Ok(Response::empty(401))]);

    assert!(check::run(&mut transport, &plan).is_err());
    assert_eq!(transport.calls.len(), 1);

    let mixed = tempfile::tempdir().unwrap();

    write(
        mixed.path(),
        "a.clas.abap",
        "CLASS zcl_a DEFINITION PUBLIC.\n",
    );
    write(
        mixed.path(),
        "b.abap",
        "FUNCTION zfm.\n  WRITE 'x'.\nENDFUNCTION.\n",
    );
    write(mixed.path(), "c.prog.abap", "REPORT zr_c.\n");

    let plan = check::plan(mixed.path()).unwrap();
    let mut transport = ScriptedTransport::replies(vec![
        reply(report("processed", "", "")),
        Ok(Response::empty(401)),
    ]);
    let outcome = check::run(&mut transport, &plan).unwrap();

    assert_eq!(transport.calls.len(), 2);
    assert_eq!(
        outcome.stdout,
        [
            "OK a.clas.abap",
            "UNCHECKED b.abap: the check failed: not authorized",
            "UNCHECKED c.prog.abap: not checked: the connection failed",
            "SUMMARY: 3 files, 0 with errors, 2 unchecked",
        ]
        .join("\n")
    );
    assert_eq!(outcome.exit, 2);
}

#[test]
fn an_include_program_is_checked_under_its_first_program_main() {
    let dir = tempfile::tempdir().unwrap();
    let main_programs = references(&format!(
        "{}{}{}",
        r#"<adtcore:objectReference adtcore:type="FUGR/F" adtcore:name="ZFG" adtcore:uri="/sap/bc/adt/functions/groups/zfg"/>"#,
        program_ref("ZB"),
        program_ref("ZA"),
    ));

    write(dir.path(), "src/zinc.prog.abap", "DATA a TYPE i.\n");
    write(dir.path(), "src/zr_a.prog.abap", "REPORT zr_a.\n");

    let replies = || {
        vec![
            Ok(Response::empty(404)),
            Ok(Response::empty(200)),
            reply(main_programs.clone()),
            reply(report("processed", "", "")),
            reply(report("processed", "", "")),
        ]
    };
    let mut sessions = Sessions::default();

    sessions
        .adt
        .push_back(ScriptedTransport::replies(replies()));
    let (code, stdout, stderr) = check_command(dir.path(), &[], &mut sessions);

    assert_eq!(
        (
            code,
            stdout.as_str(),
            stderr.as_str(),
            sessions.opened.as_slice()
        ),
        (
            0,
            "OK zinc.prog.abap\nOK zr_a.prog.abap\nSUMMARY: 2 files, 0 with errors, 0 unchecked",
            "",
            ["adt"].as_slice()
        )
    );

    let plan = check::plan(&dir.path().join("src")).unwrap();
    let mut transport = ScriptedTransport::replies(replies());
    let outcome = check::run(&mut transport, &plan).unwrap();

    transport.assert_finished();
    assert_eq!(outcome.exit, 0);
    assert_eq!(transport.calls.len(), 5);
    assert_eq!(transport.calls[0].uri, "/sap/bc/adt/programs/programs/zinc");
    assert_eq!(transport.calls[1].uri, "/sap/bc/adt/programs/includes/zinc");
    assert_eq!(
        transport.calls[2].uri,
        "/sap/bc/adt/programs/includes/zinc/mainprograms"
    );
    let body = String::from_utf8(transport.calls[3].body.clone()).unwrap();

    assert!(
        body.contains(
            r#"adtcore:uri="/sap/bc/adt/programs/includes/zinc?context=%2Fsap%2Fbc%2Fadt%2Fprograms%2Fprograms%2Fza""#
        ),
        "{body}"
    );
    assert!(
        body.contains(r#"chkrun:uri="/sap/bc/adt/programs/includes/zinc/source/main""#),
        "{body}"
    );
    assert_eq!(
        transport.calls[4].uri,
        "/sap/bc/adt/checkruns?reporters=abapCheckRun"
    );
}

#[test]
fn an_include_shows_its_own_messages_and_only_errors_of_other_objects() {
    let messages = concat!(
        r#"<chkrun:checkMessage chkrun:uri="/sap/bc/adt/programs/includes/zinc/source/main#start=2,0" chkrun:type="W" chkrun:shortText="own"/>"#,
        r#"<chkrun:checkMessage chkrun:uri="/sap/bc/adt/functions/groups/zfg/includes/ZINC/source/main?context=x#start=5,0" chkrun:type="W" chkrun:shortText="own group"/>"#,
        r#"<chkrun:checkMessage chkrun:uri="/sap/bc/adt/programs/programs/zr_other/source/main#start=3,0" chkrun:type="W" chkrun:shortText="other warning"/>"#,
        r#"<chkrun:checkMessage chkrun:uri="/sap/bc/adt/programs/programs/zr_other/source/main#start=4,0" chkrun:type="I" chkrun:shortText="other info"/>"#,
        r#"<chkrun:checkMessage chkrun:uri="/sap/bc/adt/programs/programs/mv45atop/source/main/#start=3,0" chkrun:type="E" chkrun:shortText="bad"/>"#,
    );
    let (outcome, _) = run_dir(
        &[("zinc.prog.abap", "DATA a TYPE i.\n")],
        vec![
            Ok(Response::empty(404)),
            Ok(Response::empty(200)),
            reply(main_programs(&["ZMAIN"])),
            reply(report("processed", "", messages)),
        ],
    );

    assert_eq!(
        outcome.stdout,
        [
            "W row 2: own",
            "W row 5: own group",
            "E MV45ATOP row 3: bad",
            "ERROR zinc.prog.abap",
            "SUMMARY: 1 files, 1 with errors, 0 unchecked",
        ]
        .join("\n")
    );
    assert_eq!(outcome.exit, 1);
}

#[test]
fn an_include_without_a_usable_main_program_is_unchecked() {
    let encoded_program = r#"<adtcore:objectReference adtcore:type="PROG/P" adtcore:name="/NS/PROG" adtcore:uri="/sap/bc/adt/programs/programs/%2fns%2fprog"/>"#;
    let encoded_group = r#"<adtcore:objectReference adtcore:type="FUGR/F" adtcore:name="/NS/FG" adtcore:uri="/sap/bc/adt/functions/groups/%2fns%2ffg"/>"#;
    let cases = [
        (references(""), "the include has no main program"),
        (
            r#"<object><ref name="ZA" uri="/sap/bc/adt/programs/programs/za"/></object>"#
                .to_owned(),
            "the include has no main program",
        ),
        (
            references(encoded_program),
            "the include has no usable main program",
        ),
        (
            references(&program_ref("Z-MAIN")),
            "the include has no usable main program",
        ),
        (
            references(encoded_group),
            "the include has no usable main program",
        ),
        ("<broken".to_owned(), "unreadable reply"),
    ];

    for (body, reason) in cases {
        let (outcome, transport) = run_dir(
            &[("zinc.prog.abap", "DATA a TYPE i.\n")],
            vec![
                Ok(Response::empty(404)),
                Ok(Response::empty(200)),
                reply(body),
            ],
        );

        assert_eq!(transport.calls.len(), 3);
        assert_eq!(
            outcome.stdout,
            format!(
                "UNCHECKED zinc.prog.abap: {reason}\nSUMMARY: 1 files, 0 with errors, 1 unchecked"
            )
        );
        assert_eq!(outcome.exit, 2);
    }
}

#[test]
fn a_function_group_include_is_checked_under_its_group() {
    let group_ref = |name: &str, uri: &str| {
        format!(
            r#"<adtcore:objectReference adtcore:type="FUGR/F" adtcore:name="{name}" adtcore:uri="{uri}"/>"#
        )
    };
    let cases = [
        (
            references(&group_ref("ZFGA", "/sap/bc/adt/functions/groups/zfga")),
            "zfga",
            "",
            0,
            "OK zinc.prog.abap\nSUMMARY: 1 files, 0 with errors, 0 unchecked",
        ),
        (
            references(&group_ref(
                "ZFGB",
                "/sap/bc/adt/functions/groups/ZFGB/source/main",
            )),
            "zfgb",
            "",
            0,
            "OK zinc.prog.abap\nSUMMARY: 1 files, 0 with errors, 0 unchecked",
        ),
        (
            references(&format!(
                "{}{}",
                group_ref("AAA", "/sap/bc/adt/functions/groups/zfgb"),
                group_ref("BBB", "/sap/bc/adt/functions/groups/zfga"),
            )),
            "zfga",
            r#"<chkrun:checkMessage chkrun:uri="/sap/bc/adt/functions/groups/zfga/includes/zinc/source/main#start=2,0" chkrun:type="E" chkrun:shortText="own"/>"#,
            1,
            "E row 2: own\nERROR zinc.prog.abap\nSUMMARY: 1 files, 1 with errors, 0 unchecked",
        ),
    ];

    for (main_programs, group, messages, exit, stdout) in cases {
        let (outcome, transport) = run_dir(
            &[("zinc.prog.abap", "DATA a TYPE i.\n")],
            vec![
                Ok(Response::empty(404)),
                Ok(Response::empty(200)),
                reply(main_programs),
                reply(report("processed", "", messages)),
            ],
        );

        assert_eq!(transport.calls.len(), 4);
        assert_eq!(
            transport.calls[2].uri,
            "/sap/bc/adt/programs/includes/zinc/mainprograms"
        );
        let body = String::from_utf8(transport.calls[3].body.clone()).unwrap();

        assert!(
            body.contains(&format!(
                r#"adtcore:uri="/sap/bc/adt/programs/includes/zinc?context=%2Fsap%2Fbc%2Fadt%2Ffunctions%2Fgroups%2F{group}""#
            )),
            "{body}"
        );
        assert!(!body.contains("%2Fsource%2Fmain"), "{body}");
        assert_eq!(outcome.stdout, stdout);
        assert_eq!(outcome.exit, exit);
    }
}

#[test]
fn a_failed_include_lookup_follows_the_group_search_rule() {
    let dir = tempfile::tempdir().unwrap();

    write(dir.path(), "a.prog.abap", "DATA a TYPE i.\n");

    let plan = check::plan(dir.path()).unwrap();
    let unsent = TransportError::PreSendConnectivity("refused".to_owned());
    let mut transport = ScriptedTransport::replies(vec![Err(unsent)]);

    assert!(check::run(&mut transport, &plan).is_err());
    assert_eq!(transport.calls.len(), 1);

    let dir = tempfile::tempdir().unwrap();

    write(dir.path(), "a.prog.abap", "DATA a TYPE i.\n");
    write(dir.path(), "b.prog.abap", "REPORT b.\n");

    let plan = check::plan(dir.path()).unwrap();
    let mut transport = ScriptedTransport::replies(vec![
        Ok(Response::empty(404)),
        Ok(Response::empty(200)),
        Ok(Response::empty(500)),
        reply(report("processed", "", "")),
    ]);
    let outcome = check::run(&mut transport, &plan).unwrap();

    transport.assert_finished();
    assert_eq!(transport.calls.len(), 4);
    assert_eq!(
        outcome.stdout,
        [
            "UNCHECKED a.prog.abap: cannot read the main programs of include A: HTTP 500",
            "OK b.prog.abap",
            "SUMMARY: 2 files, 0 with errors, 1 unchecked",
        ]
        .join("\n")
    );
    assert_eq!(outcome.exit, 2);

    for error in [
        TransportError::NoResponse("the reply timed out".to_owned()),
        TransportError::PostSendUncertain("HTTP timeout after request send".to_owned()),
    ] {
        let mut transport = ScriptedTransport::replies(vec![Err(error)]);
        let outcome = check::run(&mut transport, &plan).unwrap();

        assert_eq!(transport.calls.len(), 1);
        assert_eq!(
            outcome.stdout,
            [
                "UNCHECKED a.prog.abap: the check failed: the include lookup failed",
                "UNCHECKED b.prog.abap: not checked: the connection failed",
                "SUMMARY: 2 files, 0 with errors, 2 unchecked",
            ]
            .join("\n")
        );
        assert_eq!(outcome.exit, 2);
    }

    let mut transport = ScriptedTransport::replies(vec![
        Ok(Response::empty(404)),
        Ok(Response::empty(200)),
        Err(TransportError::PreSendConnectivity("refused".to_owned())),
    ]);

    assert!(check::run(&mut transport, &plan).is_err());
    assert_eq!(transport.calls.len(), 3);

    let mut transport = ScriptedTransport::replies(vec![Ok(Response::empty(401))]);

    assert!(check::run(&mut transport, &plan).is_err());
    assert_eq!(transport.calls.len(), 1);
}

#[test]
fn a_class_include_or_include_program_under_a_free_name_is_skipped_naming_map() {
    let dir = tempfile::tempdir().unwrap();
    let reason = "cannot tell the object from the source; a class include or an include program \
                  needs --map";

    write(
        dir.path(),
        "loc.abap",
        "CLASS lcl DEFINITION CREATE PUBLIC.\n",
    );
    write(dir.path(), "inc.abap", "DATA a TYPE i.\n");
    write(
        dir.path(),
        "rep.abap",
        "REPORT zr_a.\nCLASS lcl DEFINITION CREATE PUBLIC.\n",
    );
    write(
        dir.path(),
        "def.abap",
        "CLASS zcl_d DEFINITION DEFERRED PUBLIC.\nCLASS zcl_d DEFINITION PUBLIC CREATE PRIVATE.\n",
    );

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
        line(&plan, "loc.abap"),
        (Verdict::Skipped, format!("SKIPPED loc.abap: {reason}"))
    );
    assert_eq!(
        line(&plan, "inc.abap"),
        (Verdict::Skipped, format!("SKIPPED inc.abap: {reason}"))
    );
    assert_eq!(
        objects,
        [
            (ObjectKind::Clas, "ZCL_D", vec!["def.abap"]),
            (ObjectKind::Prog, "ZR_A", vec!["rep.abap"]),
        ]
    );
}

#[test]
fn a_source_with_several_candidates_or_none_or_not_utf8_stays_skipped() {
    let dir = tempfile::tempdir().unwrap();

    write(
        dir.path(),
        "two.abap",
        "REPORT zr_a.\nINTERFACE zif_a PUBLIC.\n",
    );
    write(dir.path(), "empty.abap", "");
    fs::write(dir.path().join("bad.abap"), [0xff, 0xfe]).unwrap();

    let plan = check::plan(dir.path()).unwrap();

    assert_eq!(
        line(&plan, "two.abap"),
        (
            Verdict::Skipped,
            "SKIPPED two.abap: the source declares more than one object".to_owned()
        )
    );
    assert_eq!(
        line(&plan, "empty.abap"),
        (
            Verdict::Skipped,
            "SKIPPED empty.abap: cannot tell the object from the source; a class include or an \
             include program needs --map"
                .to_owned()
        )
    );
    assert!(
        line(&plan, "bad.abap")
            .1
            .starts_with("SKIPPED bad.abap: cannot read: "),
        "{}",
        line(&plan, "bad.abap").1
    );
    assert!(
        plan.settled
            .values()
            .all(|result| result.verdict == Verdict::Skipped)
    );
}

#[test]
fn a_detected_file_with_a_syntax_error_turns_a_zero_exit_directory_into_exit_1() {
    let message = r#"<chkrun:checkMessage chkrun:type="E" chkrun:shortText="bad"/>"#;
    let (outcome, transport) = run_dir(
        &[("lib.abap", "CLASS zcl_b DEFINITION PUBLIC.\n")],
        vec![reply(report("processed", "", message))],
    );

    assert_eq!(transport.calls.len(), 1);
    assert!(
        String::from_utf8(transport.calls[0].body.clone())
            .unwrap()
            .contains("/sap/bc/adt/oo/classes/zcl_b")
    );
    assert!(
        outcome.stdout.contains("ERROR lib.abap"),
        "{}",
        outcome.stdout
    );
    assert_eq!(outcome.exit, 1);
}

#[test]
fn an_assignment_to_a_variable_named_like_a_keyword_is_not_an_object_declaration() {
    let dir = tempfile::tempdir().unwrap();

    write(
        dir.path(),
        "lib.abap",
        "CLASS /ui5/cl_x DEFINITION PUBLIC.\nMETHOD m.\nfunction = 1.\nENDMETHOD.\nENDCLASS.\n",
    );

    let plan = check::plan(dir.path()).unwrap();
    let outcome = check::offline(&plan).unwrap();

    assert!(plan.settled.is_empty());
    assert_eq!(
        outcome.stdout,
        concat!(
            "UNCHECKED lib.abap: a namespaced CLAS name has no verified source path yet: /UI5/CL_X\n",
            "SUMMARY: 1 files, 0 with errors, 1 unchecked"
        )
    );
    assert_eq!(outcome.exit, 2);
}

#[test]
fn a_malformed_class_name_under_a_free_name_is_unchecked_not_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let reason = "object name must be 30 characters or less of A-Z 0-9 _ with an optional \
                  /NAMESPACE/ prefix: Z=BAD";

    write(dir.path(), "lib.abap", "CLASS z=bad DEFINITION PUBLIC.\n");

    let plan = check::plan(dir.path()).unwrap();
    let outcome = check::offline(&plan).unwrap();

    assert!(plan.objects.is_empty());
    assert_eq!(
        line(&plan, "lib.abap"),
        (Verdict::Unchecked, format!("UNCHECKED lib.abap: {reason}"))
    );
    assert_eq!(
        outcome.stdout,
        format!("UNCHECKED lib.abap: {reason}\nSUMMARY: 1 files, 0 with errors, 1 unchecked")
    );
    assert_eq!(outcome.exit, 2);
}

#[test]
fn a_function_module_file_of_a_function_group_is_checked_under_that_group() {
    let dir = tempfile::tempdir().unwrap();
    let source = concat!(
        "FUNCTION zfm.\n",
        "*\"----------------------------------------------------------------------\n",
        "*\"*\"Local Interface:\n",
        "*\"  IMPORTING\n",
        "*\"     VALUE(I_A) TYPE C\n",
        "*\"----------------------------------------------------------------------\n",
        "  WRITE 'x'.\n",
        "ENDFUNCTION.\n",
    );

    write(dir.path(), "zfg.fugr.other.abap", source);

    let plan = check::plan(dir.path()).unwrap();

    assert!(check::offline(&plan).is_none());

    let error = concat!(
        r#"<chkrun:checkMessage "#,
        r#"chkrun:uri="/sap/bc/adt/functions/groups/zfg/fmodules/zfm/source/main#start=3,0" "#,
        r#"chkrun:type="E" chkrun:shortText="bad"/>"#,
    );
    let replies = vec![
        reply(search("zfg", "zfm")),
        reply(report("processed", "", error)),
    ];
    let mut transport = ScriptedTransport::replies(replies);
    let outcome = check::run(&mut transport, &plan).unwrap();
    let body = String::from_utf8(transport.calls[1].body.clone()).unwrap();

    transport.assert_finished();
    assert_eq!(transport.calls.len(), 2);
    assert_eq!(
        transport.calls[0].uri,
        "/sap/bc/adt/repository/informationsystem/search?operation=quickSearch&query=ZFM&maxResults=10&objectType=FUGR%2FFF"
    );
    assert!(
        body.contains("/sap/bc/adt/functions/groups/zfg/fmodules/zfm"),
        "{body}"
    );
    assert_eq!(
        outcome.stdout,
        [
            "E row 3: bad",
            "ERROR zfg.fugr.other.abap",
            "SUMMARY: 1 files, 1 with errors, 0 unchecked",
        ]
        .join("\n")
    );
    assert_eq!(outcome.exit, 1);
}

#[test]
fn a_function_group_file_the_system_does_not_confirm_is_unchecked_and_the_run_goes_on() {
    let empty = r#"<adtcore:objectReferences xmlns:adtcore="http://www.sap.com/adt/core"/>"#;
    let (outcome, transport) = run_dir(
        &[
            (
                "zother.fugr.zfm_a.abap",
                "FUNCTION zfm_a.\n  WRITE 'x'.\nENDFUNCTION.\n",
            ),
            (
                "zfg.fugr.zfm_b.abap",
                "FUNCTION zfm_b.\n  WRITE 'x'.\nENDFUNCTION.\n",
            ),
            (
                "zfg.fugr.zfm_c.abap",
                "FUNCTION zfm_c.\n  WRITE 'x'.\nENDFUNCTION.\n",
            ),
            (
                "#ns#zfg.fugr.zfm_d.abap",
                "FUNCTION zfm_d.\n  WRITE 'x'.\nENDFUNCTION.\n",
            ),
        ],
        vec![
            reply(search("zfg", "zfm_a")),
            reply(empty),
            reply(search("zfg", "zfm_c")),
            reply(report("processed", "", "")),
            reply(search("%2fns%2fzfg", "zfm_d")),
            reply(report("processed", "", "")),
        ],
    );

    assert_eq!(transport.calls.len(), 6);
    for (index, name) in [(0, "ZFM_A"), (1, "ZFM_B"), (2, "ZFM_C"), (4, "ZFM_D")] {
        assert!(
            transport.calls[index]
                .uri
                .contains(&format!("query={name}&")),
            "{}",
            transport.calls[index].uri
        );
    }
    let body = String::from_utf8(transport.calls[5].body.clone()).unwrap();
    assert!(
        body.contains("/sap/bc/adt/functions/groups/%2fns%2fzfg/fmodules/zfm_d"),
        "{body}"
    );
    assert_eq!(
        outcome.stdout,
        [
            "OK #ns#zfg.fugr.zfm_d.abap",
            "UNCHECKED zfg.fugr.zfm_b.abap: cannot resolve the function group of ZFM_B: the search returned no reference",
            "OK zfg.fugr.zfm_c.abap",
            "UNCHECKED zother.fugr.zfm_a.abap: the file name says function group ZOTHER, but ZFM_A is in ZFG",
            "SUMMARY: 4 files, 0 with errors, 2 unchecked",
        ]
        .join("\n")
    );
    assert_eq!(outcome.exit, 2);
    assert_eq!(outcome.stderr, "");
}

#[test]
fn function_group_files_without_a_function_declaration_stay_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let reason = "cannot tell the object from the source; a class include or an include program \
                  needs --map";

    write(dir.path(), "zfg.fugr.sapl.abap", "INCLUDE zfg_top.\n");
    write(dir.path(), "zfg.fugr.pool.abap", "FUNCTION-POOL zfg.\n");
    write(dir.path(), "zfg.fugr.rep.abap", "REPORT zr_a.\n");
    write(
        dir.path(),
        "zfg.fugr.two.abap",
        "FUNCTION zfm_a.\nFUNCTION zfm_b.\n",
    );
    fs::write(dir.path().join("zfg.fugr.bad.abap"), [0xff, 0xfe]).unwrap();

    let plan = check::plan(dir.path()).unwrap();

    assert!(plan.objects.is_empty());
    for path in [
        "zfg.fugr.sapl.abap",
        "zfg.fugr.pool.abap",
        "zfg.fugr.rep.abap",
    ] {
        assert_eq!(
            line(&plan, path),
            (Verdict::Skipped, format!("SKIPPED {path}: {reason}"))
        );
    }
    assert_eq!(
        line(&plan, "zfg.fugr.two.abap"),
        (
            Verdict::Skipped,
            "SKIPPED zfg.fugr.two.abap: the source declares more than one object".to_owned()
        )
    );
    assert!(
        line(&plan, "zfg.fugr.bad.abap")
            .1
            .starts_with("SKIPPED zfg.fugr.bad.abap: cannot read: "),
        "{}",
        line(&plan, "zfg.fugr.bad.abap").1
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
            (ObjectKind::Func, "ZFM", vec!["src/zfg.fugr.zfm.abap"]),
            (ObjectKind::Prog, "ZR_A", vec!["src/zr_a.prog.abap"]),
        ]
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
    assert_eq!(plan.settled.len(), 2);
    assert!(check::plan(&dir.path().join("missing")).is_err());
}

#[test]
fn an_object_with_an_unchecked_or_duplicate_file_is_not_checked_in_part() {
    let dir = tempfile::tempdir().unwrap();

    write(dir.path(), "a/zcl_b.clas.abap", "CLASS zcl_b DEFINITION.\n");
    let too_long = "x".repeat(256);
    write(dir.path(), "a/zcl_b.clas.locals_def.abap", &too_long);
    write(dir.path(), "a/zcl_c.clas.abap", "CLASS zcl_c DEFINITION.\n");
    write(dir.path(), "a/zcl_c.clas.macros.abap", "* macros\n");
    write(dir.path(), "b/zcl_c.clas.abap", "CLASS zcl_c DEFINITION.\n");
    write(dir.path(), "c/zcl_d.clas.abap", "CLASS zcl_d DEFINITION.\n");
    write(dir.path(), "d/zcl_d.clas.abap", "");

    let plan = check::plan(dir.path()).unwrap();

    assert!(plan.objects.is_empty());
    assert_eq!(
        line(&plan, "a/zcl_b.clas.locals_def.abap").1,
        "UNCHECKED a/zcl_b.clas.locals_def.abap: line 1 length 256 > 255 characters (no \
         automatic wrap)"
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

#[test]
fn an_empty_class_include_is_checked_as_one_comment_line() {
    let by_name = tempfile::tempdir().unwrap();
    write(
        by_name.path(),
        "zcl_n.clas.abap",
        "CLASS zcl_n DEFINITION.\n",
    );
    write(by_name.path(), "zcl_n.clas.locals_def.abap", "");

    let by_map = tempfile::tempdir().unwrap();
    write(
        by_map.path(),
        "zcl_m.clas.abap",
        "CLASS zcl_m DEFINITION.\n",
    );
    write(by_map.path(), "zcl_m.clas.locals_def.abap", "");
    let map = by_map.path().join("map.txt");
    fs::write(&map, "zcl_m.clas.locals_def.abap CLAS ZCL_M CCDEF\n").unwrap();

    let cases = [
        (
            check::plan(by_name.path()).unwrap(),
            by_name.path().join("zcl_n.clas.locals_def.abap"),
        ),
        (
            check::plan_with_map(by_map.path(), &map).unwrap(),
            by_map.path().join("zcl_m.clas.locals_def.abap"),
        ),
    ];

    for (plan, include_file) in cases {
        assert_eq!(plan.objects.len(), 1);
        let include = plan.objects[0]
            .files
            .iter()
            .find(|file| file.include.is_some())
            .unwrap();

        assert_eq!(include.lines, vec!["*".to_owned()]);
        assert_eq!(fs::read_to_string(&include_file).unwrap(), "");

        let mut transport = ScriptedTransport::replies(vec![reply(report("processed", "", ""))]);
        let outcome = check::run(&mut transport, &plan).unwrap();

        transport.assert_finished();
        assert_eq!(transport.calls.len(), 1);
        let body = String::from_utf8(transport.calls[0].body.clone()).unwrap();
        assert!(
            body.contains("<chkrun:content>Kgo=</chkrun:content>"),
            "{body}"
        );
        assert_eq!(outcome.exit, 0);
        assert!(
            outcome
                .stdout
                .contains("SUMMARY: 2 files, 0 with errors, 0 unchecked"),
            "{}",
            outcome.stdout
        );
    }
}

#[test]
fn an_empty_class_main_source_stays_unchecked() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "zcl_a.clas.abap", "");

    let plan = check::plan(dir.path()).unwrap();
    let mut transport = ScriptedTransport::replies(Vec::new());
    let outcome = check::run(&mut transport, &plan).unwrap();

    transport.assert_finished();
    assert!(plan.objects.is_empty());
    assert_eq!(
        line(&plan, "zcl_a.clas.abap"),
        (
            Verdict::Unchecked,
            "UNCHECKED zcl_a.clas.abap: source file is empty".to_owned()
        )
    );
    assert!(transport.calls.is_empty());
    assert_eq!(outcome.exit, 2);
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

#[test]
fn a_class_is_one_checkrun_and_each_message_goes_to_its_file() {
    let class = report(
        "processed",
        "",
        concat!(
            r#"<chkrun:checkMessage chkrun:uri="/sap/bc/adt/oo/classes/zcl_a/includes/implementations#start=4,2" "#,
            r#"chkrun:type="E" chkrun:shortText="bad&#10;row"/>"#,
            r#"<chkrun:checkMessage chkrun:line="1" "#,
            r#"chkrun:type="W" chkrun:shortText="care&#x2028;ful"/>"#,
        ),
    );
    let (outcome, transport) = run_dir(
        &[
            ("zcl_a.clas.abap", "CLASS zcl_a DEFINITION.\n"),
            ("zcl_a.clas.locals_imp.abap", "* local\n"),
            ("zcl_a.clas.zz.abap", "* other\n"),
            ("zr_a.prog.abap", "REPORT zr_a.\n"),
            ("#ui5#cl_x.clas.abap", "CLASS c.\n"),
        ],
        vec![reply(class), reply(report("processed", "", ""))],
    );
    let body = String::from_utf8(transport.calls[0].body.clone()).unwrap();

    assert_eq!(transport.calls.len(), 2);
    assert_eq!(transport.calls[0].method.as_str(), "POST");
    assert_eq!(
        transport.calls[0].uri,
        "/sap/bc/adt/checkruns?reporters=abapCheckRun"
    );
    for header in ["Content-Type", "Accept"] {
        assert_eq!(transport.calls[0].headers[header], "application/*");
    }
    assert_eq!(body.matches("<chkrun:checkObject ").count(), 1, "{body}");
    assert_eq!(body.matches("<chkrun:artifact ").count(), 2, "{body}");
    assert!(body.find("source/main").unwrap() < body.find("includes/implementations").unwrap());
    for part in [
        r#"adtcore:uri="/sap/bc/adt/oo/classes/zcl_a""#,
        r#"zcl_a/source/main"><chkrun:content>Q0xBU1MgemNsX2EgREVGSU5JVElPTi4KCg==<"#,
        r#"zcl_a/includes/implementations"><chkrun:content>KiBsb2NhbAoK<"#,
    ] {
        assert!(body.contains(part), "{body}");
    }
    assert_eq!(
        outcome.stdout,
        [
            "UNCHECKED #ui5#cl_x.clas.abap: a namespaced CLAS name has no verified source path yet: /UI5/CL_X",
            "W row 1: care ful",
            "OK zcl_a.clas.abap",
            "E row 4: bad row",
            "ERROR zcl_a.clas.locals_imp.abap",
            "SKIPPED zcl_a.clas.zz.abap: cannot tell the object from the source; a class include or an include program needs --map",
            "OK zr_a.prog.abap",
            "SUMMARY: 5 files, 1 with errors, 1 unchecked",
        ]
        .join("\n")
    );
    assert_eq!(outcome.exit, 1);
}

#[test]
fn a_class_the_server_does_not_have_or_did_not_process_stays_unchecked() {
    let missing = "Resource CLASS ZCL_NEW does not exist.";
    let (outcome, _) = run_dir(
        &[
            ("zcl_new.clas.abap", "CLASS c.\n"),
            ("zcl_old.clas.abap", "CLASS c.\n"),
            ("#ui5#cl_x.clas.abap", "CLASS c.\n"),
        ],
        vec![
            reply(report("notProcessed", missing, "")),
            reply(report("notProcessed", "Object&#10;is locked", "")),
        ],
    );

    assert_eq!(
        outcome.stdout,
        [
            "UNCHECKED #ui5#cl_x.clas.abap: a namespaced CLAS name has no verified source path yet: /UI5/CL_X",
            "UNCHECKED zcl_new.clas.abap: object does not exist",
            "UNCHECKED zcl_old.clas.abap: not processed: Object is locked",
            "SUMMARY: 3 files, 0 with errors, 3 unchecked",
        ]
        .join("\n")
    );
    assert_eq!(outcome.exit, 2);
}

#[test]
fn a_reply_that_is_not_trusted_or_too_large_or_not_200_is_never_a_pass() {
    let sized = |len: usize| {
        let mut body = report("processed", "", "").into_bytes();

        // Whitespace after the root is allowed, so only the size of the reply differs.
        body.resize(len, b' ');
        reply(body)
    };
    let (outcome, _) = run_dir(
        &[
            ("z00.prog.abap", "REPORT r.\n"),
            ("z01.prog.abap", "REPORT r.\n"),
            ("z02.prog.abap", "REPORT r.\n"),
            ("z03.prog.abap", "REPORT r.\n"),
            ("z04.prog.abap", "REPORT r.\n"),
        ],
        vec![
            reply("<other/>"),
            Ok(Response::text(500, report("processed", "", ""))),
            sized(4 << 20),
            sized((4 << 20) + 1),
            reply(report("processed", "", "")),
        ],
    );

    assert_eq!(
        outcome.stdout,
        [
            "UNCHECKED z00.prog.abap: unreadable reply",
            "UNCHECKED z01.prog.abap: the check answered HTTP 500",
            "OK z02.prog.abap",
            "UNCHECKED z03.prog.abap: the reply is larger than 4194304 bytes",
            "OK z04.prog.abap",
            "SUMMARY: 5 files, 0 with errors, 3 unchecked",
        ]
        .join("\n")
    );
    assert_eq!(outcome.exit, 2);
}

#[test]
fn a_plan_without_a_request_is_settled_offline_and_no_file_is_exit_zero() {
    let empty = check::offline(&check::Plan::default()).unwrap();

    assert_eq!(
        (empty.exit, empty.stdout.as_str()),
        (0, "SUMMARY: 0 files, 0 with errors, 0 unchecked")
    );

    let dir = tempfile::tempdir().unwrap();

    write(
        dir.path(),
        "#ui5#cl_x.clas.abap",
        "CLASS /ui5/cl_x DEFINITION.\n",
    );

    let outcome = check::offline(&check::plan(dir.path()).unwrap()).unwrap();

    assert_eq!(
        outcome.stdout,
        concat!(
            "UNCHECKED #ui5#cl_x.clas.abap: a namespaced CLAS name has no verified source path yet: /UI5/CL_X\n",
            "SUMMARY: 1 files, 0 with errors, 1 unchecked"
        )
    );
    assert_eq!(outcome.exit, 2);

    write(dir.path(), "zr_a.prog.abap", "REPORT zr_a.\n");
    assert!(check::offline(&check::plan(dir.path()).unwrap()).is_none());
}

#[test]
fn a_namespaced_include_is_unchecked_without_a_request() {
    let dir = tempfile::tempdir().unwrap();
    let map = dir.path().join("map.txt");

    write(dir.path(), "zn.prog.abap", "DATA a TYPE i.\n");
    write(dir.path(), "#ns#inc2.prog.abap", "DATA a TYPE i.\n");
    fs::write(&map, "zn.prog.abap PROG /NS/INC\n").unwrap();

    let plan = check::plan_with_map(dir.path(), &map).unwrap();
    let outcome = check::offline(&plan).unwrap();

    assert_eq!(
        outcome.stdout,
        [
            "UNCHECKED #ns#inc2.prog.abap: a namespaced include has no verified source path yet: /NS/INC2",
            "UNCHECKED zn.prog.abap: a namespaced include has no verified source path yet: /NS/INC",
            "SUMMARY: 2 files, 0 with errors, 2 unchecked",
        ]
        .join("\n")
    );
    assert_eq!(outcome.exit, 2);

    write(dir.path(), "zr_a.prog.abap", "REPORT zr_a.\n");
    let plan = check::plan_with_map(dir.path(), &map).unwrap();
    let mut transport = ScriptedTransport::replies(vec![reply(report("processed", "", ""))]);
    let outcome = check::run(&mut transport, &plan).unwrap();

    transport.assert_finished();
    assert_eq!(transport.calls.len(), 1);
    assert_eq!(
        outcome.stdout,
        [
            "UNCHECKED #ns#inc2.prog.abap: a namespaced include has no verified source path yet: /NS/INC2",
            "UNCHECKED zn.prog.abap: a namespaced include has no verified source path yet: /NS/INC",
            "OK zr_a.prog.abap",
            "SUMMARY: 3 files, 0 with errors, 2 unchecked",
        ]
        .join("\n")
    );
    assert_eq!(outcome.exit, 2);

    let dir = tempfile::tempdir().unwrap();
    let map = dir.path().join("map.txt");

    write(dir.path(), "zn.prog.abap", "DATA a TYPE i.\n");
    write(dir.path(), "#ns#inc2.prog.abap", "DATA a TYPE i.\n");
    write(
        dir.path(),
        "zcl_a.clas.abap",
        "CLASS zcl_a DEFINITION PUBLIC.\n",
    );
    fs::write(&map, "zn.prog.abap PROG /NS/INC\n").unwrap();

    let plan = check::plan_with_map(dir.path(), &map).unwrap();
    let sent = TransportError::PostSendUncertain("HTTP timeout after request send".to_owned());
    let mut transport = ScriptedTransport::replies(vec![Err(sent)]);
    let outcome = check::run(&mut transport, &plan).unwrap();

    transport.assert_finished();
    assert_eq!(transport.calls.len(), 1);
    assert_eq!(
        outcome.stdout,
        [
            "UNCHECKED #ns#inc2.prog.abap: a namespaced include has no verified source path yet: /NS/INC2",
            "UNCHECKED zcl_a.clas.abap: the check failed: no answer",
            "UNCHECKED zn.prog.abap: a namespaced include has no verified source path yet: /NS/INC",
            "SUMMARY: 3 files, 0 with errors, 3 unchecked",
        ]
        .join("\n")
    );
    assert_eq!(outcome.exit, 2);
}

#[test]
fn a_namespaced_program_keeps_its_request() {
    let (outcome, transport) = run_dir(
        &[("#ns#rep.prog.abap", "REPORT /ns/rep.\n")],
        vec![reply(report("processed", "", ""))],
    );

    assert_eq!(transport.calls.len(), 1);
    let body = String::from_utf8(transport.calls[0].body.clone()).unwrap();
    assert!(
        body.contains("/sap/bc/adt/programs/programs/%2fns%2frep"),
        "{body}"
    );
    assert_eq!(
        outcome.stdout,
        "OK #ns#rep.prog.abap\nSUMMARY: 1 files, 0 with errors, 0 unchecked"
    );
    assert_eq!(outcome.exit, 0);
}

#[cfg(unix)]
#[test]
fn a_control_character_in_a_path_never_splits_a_line() {
    let (outcome, _) = run_dir(
        &[
            ("a\nb/zr_a.prog.abap", "REPORT zr_a.\n"),
            ("a\nb/notes.abap", "text\n"),
        ],
        vec![reply(report("processed", "", ""))],
    );

    assert_eq!(
        outcome.stdout,
        [
            "SKIPPED a b/notes.abap: cannot tell the object from the source; a class include or an include program needs --map",
            "OK a b/zr_a.prog.abap",
            "SUMMARY: 2 files, 0 with errors, 0 unchecked",
        ]
        .join("\n")
    );
    assert_eq!(outcome.exit, 0);
}

#[test]
fn a_file_prints_at_most_100_messages_and_a_dropped_error_still_fails_it() {
    let message = |kind: &str, row: usize| {
        format!(
            r#"<chkrun:checkMessage chkrun:uri="/sap/bc/adt/programs/programs/zr_a/source/main#start={row},0" chkrun:type="{kind}" chkrun:shortText="m"/>"#
        )
    };
    let mut messages: String = (1..=100).map(|row| message("W", row)).collect();

    messages.push_str(&(message("W", 101) + &message("E", 102)));

    let (outcome, _) = run_dir(
        &[("zr_a.prog.abap", "REPORT zr_a.\n")],
        vec![reply(report("processed", "", &messages))],
    );
    let lines: Vec<&str> = outcome.stdout.lines().collect();

    assert_eq!(
        (lines.len(), lines[0], lines[99]),
        (103, "W row 1: m", "W row 100: m")
    );
    assert_eq!(
        lines[100..],
        [
            "... 2 more messages not shown",
            "ERROR zr_a.prog.abap",
            "SUMMARY: 1 files, 1 with errors, 0 unchecked",
        ]
    );
    assert_eq!(outcome.exit, 1);
}

#[test]
fn a_failure_after_sending_leaves_the_rest_unchecked_without_another_request() {
    let dir = tempfile::tempdir().unwrap();

    for name in ["z00", "z01", "z02"] {
        write(dir.path(), &format!("{name}.prog.abap"), "REPORT z.\n");
    }

    let plan = check::plan(dir.path()).unwrap();
    let late = TransportError::PreSendConnectivity("refused".to_owned());
    let mut transport =
        ScriptedTransport::replies(vec![reply(report("processed", "", "")), Err(late)]);
    let outcome = check::run(&mut transport, &plan).unwrap();

    assert_eq!(transport.calls.len(), 2);
    assert_eq!(
        outcome.stdout,
        [
            "OK z00.prog.abap",
            "UNCHECKED z01.prog.abap: the check failed: request failed",
            "UNCHECKED z02.prog.abap: not checked: the connection failed",
            "SUMMARY: 3 files, 0 with errors, 2 unchecked",
        ]
        .join("\n")
    );
    assert_eq!(outcome.exit, 2);

    let sent = TransportError::PostSendUncertain("HTTP timeout after request send".to_owned());
    let mut transport = ScriptedTransport::replies(vec![Err(sent)]);
    let outcome = check::run(&mut transport, &plan).unwrap();

    assert_eq!(transport.calls.len(), 1);
    assert!(
        outcome
            .stdout
            .starts_with("UNCHECKED z00.prog.abap: the check failed: no answer\n")
    );

    let first = TransportError::PreSendConnectivity("refused".to_owned());
    let mut transport = ScriptedTransport::replies(vec![Err(first)]);

    assert!(check::run(&mut transport, &plan).is_err());
}

/// Hands out the scripted ADT and RFC sessions and records which was opened; any other open
/// fails the test.
#[derive(Default)]
struct Sessions {
    adt: VecDeque<ScriptedTransport>,
    rfc: VecDeque<ScriptedTransport>,
    opened: Vec<&'static str>,
    /// The connection answers over insecure TLS, so every command prints a warning line first.
    insecure: bool,
}

impl Factories for Sessions {
    fn adt(&mut self, _: &Connection) -> Opened {
        self.opened.push("adt");
        Ok(Box::new(
            self.adt.pop_front().expect("no ADT session scripted"),
        ))
    }

    fn rfc(&mut self, _: &Connection) -> Opened {
        self.opened.push("rfc");
        Ok(Box::new(
            self.rfc.pop_front().expect("no RFC session scripted"),
        ))
    }

    fn rfc_library(&mut self, _: &Connection) -> Result<RfcLibraryInfo, String> {
        panic!("check probes no library")
    }

    fn rfc_ping(&mut self, _: &Connection) -> Result<(), TransportError> {
        panic!("check pings nothing")
    }
}

/// Runs `abapreach check --conn DEV_100 <dir> <extra>` (a connection with ADT and RFC) and returns the
/// exit code, stdout and stderr.
fn check_command(
    dir: &std::path::Path,
    extra: &[&str],
    sessions: &mut Sessions,
) -> (i32, String, String) {
    let config = dir.join("connections.json");

    let adt = if sessions.insecure {
        r#","adt":{"insecure":true}"#
    } else {
        ""
    };

    fs::write(
        &config,
        format!(
            r#"{{"servers":[{{"systemId":"DEV","host":"example.com","port":443,"clients":["100"],"rfc":{{"ashost":"example.com","sysnr":"00"}}{adt}}}]}}"#
        ),
    )
    .unwrap();

    let env = BTreeMap::from([
        ("ABAP_CONNECTIONS".to_owned(), config.display().to_string()),
        ("DEV_100_USER".to_owned(), "user".to_owned()),
        ("DEV_100_PASS".to_owned(), "secret-pw".to_owned()),
    ]);
    let args = ["abapreach", "check", "--conn", "DEV_100"]
        .into_iter()
        .map(str::to_owned)
        .chain([dir.join("src").display().to_string()])
        .chain(extra.iter().map(|arg| (*arg).to_owned()))
        .collect();
    let exit = run(args, env, sessions);

    (exit.code, exit.stdout, exit.stderr)
}

#[test]
fn the_command_checks_over_adt_and_falls_back_to_rfc_only_before_anything_was_sent() {
    let dir = tempfile::tempdir().unwrap();
    let error = r#"<chkrun:checkMessage chkrun:uri="/sap/bc/adt/programs/programs/zr_a/source/main#start=3,8" chkrun:type="E" chkrun:shortText="bad"/>"#;

    write(dir.path(), "src/zr_a.prog.abap", "REPORT zr_a.\n");

    let mut sessions = Sessions::default();

    sessions
        .adt
        .push_back(ScriptedTransport::replies(vec![reply(report(
            "processed",
            "",
            error,
        ))]));

    let (code, stdout, stderr) = check_command(dir.path(), &[], &mut sessions);

    assert_eq!(
        (
            code,
            stdout.as_str(),
            stderr.as_str(),
            sessions.opened.as_slice()
        ),
        (
            1,
            "E row 3: bad\nERROR zr_a.prog.abap\nSUMMARY: 1 files, 1 with errors, 0 unchecked",
            "",
            ["adt"].as_slice()
        )
    );

    // The second error is what a CSRF refresh that times out after the checkrun POST gives: the
    // checkrun saves nothing, so the RFC run is a second read-only check and its result is printed.
    for refused in [
        TransportError::PreSendConnectivity("refused".to_owned()),
        TransportError::NoResponse("the token refresh timed out".to_owned()),
    ] {
        let mut sessions = Sessions::default();

        sessions
            .adt
            .push_back(ScriptedTransport::replies(vec![Err(refused)]));
        sessions
            .rfc
            .push_back(ScriptedTransport::replies(vec![reply(report(
                "processed",
                "",
                "",
            ))]));

        let (code, stdout, stderr) = check_command(dir.path(), &[], &mut sessions);

        assert_eq!(
            (code, stdout.as_str(), sessions.opened.as_slice()),
            (
                0,
                "OK zr_a.prog.abap\nSUMMARY: 1 files, 0 with errors, 0 unchecked",
                ["adt", "rfc"].as_slice()
            )
        );
        assert!(
            stderr.contains(
                "NOTE: ADT HTTP failed before anything was written; falling back to RFC SADT"
            ),
            "{stderr}"
        );
    }

    let mut sessions = Sessions::default();

    sessions
        .rfc
        .push_back(ScriptedTransport::replies(vec![reply(report(
            "processed",
            "",
            "",
        ))]));
    check_command(dir.path(), &["--backend", "rfc"], &mut sessions);

    assert_eq!(sessions.opened, ["rfc"]);
}

#[test]
fn a_plan_that_needs_no_request_opens_no_connection() {
    let dir = tempfile::tempdir().unwrap();

    write(
        dir.path(),
        "src/#ui5#cl_x.clas.abap",
        "CLASS /ui5/cl_x DEFINITION.\n",
    );

    let mut sessions = Sessions::default();
    let (code, stdout, stderr) = check_command(dir.path(), &[], &mut sessions);

    assert_eq!(
        (
            code,
            stdout.as_str(),
            stderr.as_str(),
            sessions.opened.len()
        ),
        (
            2,
            concat!(
                "UNCHECKED #ui5#cl_x.clas.abap: a namespaced CLAS name has no verified source path yet: /UI5/CL_X\n",
                "SUMMARY: 1 files, 0 with errors, 1 unchecked"
            ),
            "",
            0
        )
    );
}

#[test]
fn a_directory_that_cannot_be_read_is_a_refusal() {
    let dir = tempfile::tempdir().unwrap();
    let mut sessions = Sessions::default();
    let (code, stdout, stderr) = check_command(dir.path(), &[], &mut sessions);

    assert_eq!((code, stdout.as_str(), sessions.opened.len()), (2, "", 0));
    assert!(stderr.starts_with("STOP: cannot read "), "{stderr}");
}

#[test]
fn a_route_that_ends_without_a_check_result_is_a_refusal_with_exit_2() {
    let dir = tempfile::tempdir().unwrap();

    write(dir.path(), "src/zr_a.prog.abap", "REPORT zr_a.\n");

    let fail = || {
        ScriptedTransport::replies(vec![Err(TransportError::PreSendConnectivity(
            "refused".to_owned(),
        ))])
    };
    let mut sessions = Sessions::default();

    sessions.adt.push_back(fail());
    sessions.rfc.push_back(fail());

    let (code, stdout, stderr) = check_command(dir.path(), &[], &mut sessions);

    assert_eq!(
        (code, stdout.as_str(), sessions.opened.as_slice()),
        (2, "", ["adt", "rfc"].as_slice())
    );
    assert!(
        stderr.contains("ERROR: pre-send connectivity failure: refused"),
        "{stderr}"
    );

    let mut sessions = Sessions::default();

    sessions.adt.push_back(fail());

    let (code, stdout, stderr) = check_command(dir.path(), &["--backend", "adt"], &mut sessions);

    assert_eq!(
        (code, stdout.as_str(), sessions.opened.as_slice()),
        (2, "", ["adt"].as_slice())
    );
    assert!(!stderr.contains("SUMMARY"), "{stderr}");
}

#[test]
fn an_insecure_connection_prints_its_warning_first_on_stdout_even_offline() {
    let dir = tempfile::tempdir().unwrap();

    write(
        dir.path(),
        "src/#ui5#cl_x.clas.abap",
        "CLASS /ui5/cl_x DEFINITION.\n",
    );

    let mut sessions = Sessions {
        insecure: true,
        ..Sessions::default()
    };
    let (code, stdout, stderr) = check_command(dir.path(), &[], &mut sessions);

    assert_eq!(
        (
            code,
            stdout.as_str(),
            stderr.as_str(),
            sessions.opened.len()
        ),
        (
            2,
            concat!(
                "WARNING: connection DEV_100 uses insecure TLS or HTTP.\n",
                "UNCHECKED #ui5#cl_x.clas.abap: a namespaced CLAS name has no verified source path yet: /UI5/CL_X\n",
                "SUMMARY: 1 files, 0 with errors, 1 unchecked"
            ),
            "",
            0
        )
    );
}

#[test]
fn a_mapped_file_is_the_object_the_map_names_and_other_files_keep_their_rule() {
    let dir = tempfile::tempdir().unwrap();

    write(
        dir.path(),
        "zcl_a.clas.abap",
        "CLASS zcl_a DEFINITION PUBLIC.\n",
    );
    write(dir.path(), "my include.abap", "* local include\n");
    write(dir.path(), "zr_a.prog.abap", "REPORT zr_a.\n");
    write(
        dir.path(),
        "fm.abap",
        "FUNCTION zfm_a.\n  WRITE 'x'.\nENDFUNCTION.\n",
    );
    write(dir.path(), "zr_c.prog.abap", "REPORT zr_c.\n");
    write(dir.path(), "notes.abap", "DATA a TYPE i.\n");
    write(dir.path(), "if.abap", "INTERFACE zif_a PUBLIC.\n");
    write(
        dir.path(),
        "zother.fugr.zfm_b.abap",
        "FUNCTION zfm_b.\n  WRITE 'x'.\nENDFUNCTION.\n",
    );

    let map = dir.path().join("map.txt");
    fs::write(
        &map,
        concat!(
            "\u{feff}my include.abap CLAS zcl_a CCIMP\n",
            "\n",
            "zr_a.prog.abap PROG ZR_B\n",
            "fm.abap FUNC zfm_a\n",
            "if.abap INTF zif_m\n",
            "zother.fugr.zfm_b.abap FUNC zfm_b\n",
        ),
    )
    .unwrap();

    let plan = check::plan_with_map(dir.path(), &map).unwrap();
    type Shape<'a> = (ObjectKind, &'a str, Vec<(&'a str, Option<IncludeKind>)>);
    let objects: Vec<Shape> = plan
        .objects
        .iter()
        .map(|object| {
            (
                object.kind,
                object.name.as_str(),
                object
                    .files
                    .iter()
                    .map(|file| (file.path.as_str(), file.include))
                    .collect(),
            )
        })
        .collect();

    assert_eq!(
        objects,
        [
            (
                ObjectKind::Clas,
                "ZCL_A",
                vec![
                    ("my include.abap", Some(IncludeKind::Ccimp)),
                    ("zcl_a.clas.abap", None),
                ]
            ),
            (ObjectKind::Func, "ZFM_A", vec![("fm.abap", None)]),
            (
                ObjectKind::Func,
                "ZFM_B",
                vec![("zother.fugr.zfm_b.abap", None)]
            ),
            (ObjectKind::Intf, "ZIF_M", vec![("if.abap", None)]),
            (ObjectKind::Prog, "ZR_B", vec![("zr_a.prog.abap", None)]),
            (ObjectKind::Prog, "ZR_C", vec![("zr_c.prog.abap", None)]),
        ]
    );

    assert_eq!(
        line(&plan, "notes.abap"),
        (
            Verdict::Skipped,
            "SKIPPED notes.abap: cannot tell the object from the source; a class include or an \
             include program needs --map"
                .to_owned()
        )
    );

    let mut transport = ScriptedTransport::replies(vec![
        reply(report("processed", "", "")),
        reply(search("zfg", "zfm_a")),
        reply(report("processed", "", "")),
        reply(search("zfg", "zfm_b")),
        reply(report("processed", "", "")),
        reply(report("processed", "", "")),
        reply(report("processed", "", "")),
    ]);
    let outcome = check::run(&mut transport, &plan).unwrap();

    transport.assert_finished();
    assert_eq!(transport.calls.len(), 7);
    let body = |index: usize| String::from_utf8(transport.calls[index].body.clone()).unwrap();
    assert!(
        body(0).contains("/sap/bc/adt/oo/classes/zcl_a/includes/implementations")
            && body(0).contains("/sap/bc/adt/oo/classes/zcl_a/source/main"),
        "{}",
        body(0)
    );
    assert!(
        body(2).contains("/sap/bc/adt/functions/groups/zfg/fmodules/zfm_a"),
        "{}",
        body(2)
    );
    assert!(
        body(4).contains("/sap/bc/adt/oo/interfaces/zif_m"),
        "{}",
        body(4)
    );
    assert!(
        body(5).contains("/sap/bc/adt/programs/programs/zr_b"),
        "{}",
        body(5)
    );
    assert_eq!(
        outcome.stdout,
        [
            "OK fm.abap",
            "OK if.abap",
            "OK my include.abap",
            "SKIPPED notes.abap: cannot tell the object from the source; a class include or an \
             include program needs --map",
            "OK zcl_a.clas.abap",
            "UNCHECKED zother.fugr.zfm_b.abap: the file name says function group ZOTHER, but \
             ZFM_B is in ZFG",
            "OK zr_a.prog.abap",
            "OK zr_c.prog.abap",
            "SUMMARY: 8 files, 0 with errors, 1 unchecked",
        ]
        .join("\n")
    );
    assert_eq!(outcome.exit, 2);

    let empty = dir.path().join("empty.map");
    fs::write(&empty, "").unwrap();
    let plain = check::plan(dir.path()).unwrap();
    let with_empty = check::plan_with_map(dir.path(), &empty).unwrap();

    assert_eq!(format!("{with_empty:?}"), format!("{plain:?}"));
}

#[test]
fn a_map_path_that_names_no_checkable_file_is_a_refusal() {
    let dir = tempfile::tempdir().unwrap();

    write(dir.path(), "zr_a.prog.abap", "REPORT zr_a.\n");
    write(dir.path(), "notes.txt", "not a source\n");
    write(dir.path(), ".hidden/zr_b.prog.abap", "REPORT zr_b.\n");

    let map = dir.path().join("map.txt");
    let refuse = |text: &str| {
        fs::write(&map, text).unwrap();
        check::plan_with_map(dir.path(), &map).unwrap_err()
    };

    assert_eq!(
        refuse("missing.abap PROG zr_a\n"),
        format!(
            "map line 1: no such file below {}: missing.abap",
            dir.path().display()
        )
    );
    assert_eq!(
        refuse("notes.txt PROG zr_a\n"),
        "map line 1: expected <path>.abap <KIND> <NAME> [<include>]"
    );
    assert_eq!(
        refuse(".hidden/zr_b.prog.abap PROG zr_b\n"),
        "map line 1: .hidden/zr_b.prog.abap lies under a hidden directory"
    );
    assert_eq!(
        refuse("zr_a.prog.abap PROG zr_a\nzr_a.prog.abap PROG zr_b\n"),
        "map line 2: zr_a.prog.abap is already mapped on line 1"
    );
    assert_eq!(
        refuse("absent\rpath.abap PROG zr_a\n"),
        format!(
            "map line 1: no such file below {}: absent path.abap",
            dir.path().display()
        )
    );

    let absent = dir.path().join("no\nsuch");
    let stop = check::plan_with_map(&absent, &map).unwrap_err();

    assert!(!stop.contains('\n'), "{stop}");
}

#[test]
fn an_invalid_map_line_is_a_refusal() {
    let dir = tempfile::tempdir().unwrap();

    write(dir.path(), "zr_a.prog.abap", "REPORT zr_a.\n");
    write(
        dir.path(),
        "zcl_a.clas.abap",
        "CLASS zcl_a DEFINITION PUBLIC.\n",
    );

    let map = dir.path().join("map.txt");
    let refuse = |text: &str| {
        fs::write(&map, text).unwrap();
        check::plan_with_map(dir.path(), &map).unwrap_err()
    };

    assert_eq!(
        refuse("zr_a.prog.abap PROG\n"),
        "map line 1: expected <path>.abap <KIND> <NAME> [<include>]"
    );
    assert_eq!(
        refuse("zr_a.prog.abap prog zr_a\n"),
        "map line 1: unknown KIND prog; use PROG, CLAS, INTF or FUNC"
    );
    assert_eq!(
        refuse("zr_a.prog.abap pr\u{1b}og zr_a\n"),
        "map line 1: unknown KIND pr og; use PROG, CLAS, INTF or FUNC"
    );
    assert_eq!(
        refuse("zr_a.prog.abap PROG zr_a CCIMP\n"),
        "map line 1: only a CLAS line takes an include"
    );
    assert_eq!(
        refuse("zcl_a.clas.abap CLAS zcl_a LOCALS\n"),
        "map line 1: unknown include LOCALS; use CCDEF, CCIMP, CCMAC or CCAU"
    );
    let long = "Z".repeat(31);
    assert_eq!(
        refuse(&format!("zcl_a.clas.abap CLAS {long}\n")),
        format!("map line 1: object name > 30 characters: {long}")
    );
    assert_eq!(
        refuse("zr_a.prog.abap PROG zr_a CCIMP extra\n"),
        "map line 1: expected <path>.abap <KIND> <NAME> [<include>]"
    );

    let absent = dir.path().join("absent.map");
    assert!(
        check::plan_with_map(dir.path(), &absent)
            .unwrap_err()
            .starts_with("cannot read ")
    );
}

#[test]
fn the_command_takes_a_map_and_refuses_a_bad_one_before_any_connection() {
    let dir = tempfile::tempdir().unwrap();

    write(dir.path(), "src/free.abap", "REPORT r.\n");

    let map = dir.path().join("map.txt");
    let map_arg = map.display().to_string();

    fs::write(&map, "free.abap PROG zr_m\n").unwrap();

    let mut sessions = Sessions::default();
    sessions
        .adt
        .push_back(ScriptedTransport::replies(vec![reply(report(
            "processed",
            "",
            "",
        ))]));

    let (code, stdout, stderr) =
        check_command(dir.path(), &["--map", map_arg.as_str()], &mut sessions);

    assert_eq!(
        (
            code,
            stdout.as_str(),
            stderr.as_str(),
            sessions.opened.as_slice()
        ),
        (
            0,
            "OK free.abap\nSUMMARY: 1 files, 0 with errors, 0 unchecked",
            "",
            ["adt"].as_slice()
        )
    );

    fs::write(&map, "free.abap PROG\n").unwrap();
    let mut sessions = Sessions::default();
    let (code, stdout, stderr) =
        check_command(dir.path(), &["--map", map_arg.as_str()], &mut sessions);

    assert_eq!(
        (
            code,
            stdout.as_str(),
            stderr.as_str(),
            sessions.opened.as_slice()
        ),
        (
            2,
            "",
            "STOP: map line 1: expected <path>.abap <KIND> <NAME> [<include>]",
            [].as_slice()
        )
    );
}
