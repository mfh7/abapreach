//! `atc` request builders and parsers. The customizing reply is the anonymised live probe of
//! 2026-12-27.

use abapreach::domain::Status;
use abapreach::operation::atc::{
    Finding, MAXIMUM_VERDICTS, RunReply, Worklist, customizing_request, parse_customizing,
    parse_run_reply, parse_worklist, parse_worklist_id, report, run_request, worklist_read_request,
    worklist_request,
};
use abapreach::operation::aunit::{AunitKind, AunitTarget};

const CUSTOMIZING: &str = include_str!("fixtures/m7/atc-customizing.xml");
const RUN_REPLY: &str = include_str!("fixtures/m7/atc-run.xml");
const WORKLIST: &str = include_str!("fixtures/m7/atc-worklist.xml");
const WORKLIST_EMPTY: &str = include_str!("fixtures/m7/atc-worklist-empty.xml");
const WORKLIST_ID: &str = "0123456789ABCDEF0123456789abcdef";

fn target(kind: AunitKind, name: &str) -> AunitTarget {
    AunitTarget {
        kind,
        name: name.to_owned(),
    }
}

fn worklist_with_location(location: Option<&str>) -> String {
    let attribute = r#"atcfinding:location="/sap/bc/adt/oo/classes/ytest_abapreach_atc/source/main#type=CLAS%2FOM;name=PROBE;start=3""#;

    match location {
        Some(location) => {
            WORKLIST.replace(attribute, &format!(r#"atcfinding:location="{location}""#))
        }
        None => WORKLIST.replace(&format!(" {attribute}"), ""),
    }
}

fn worklist_with_complete(value: Option<&str>) -> String {
    let attribute = r#"atcworklist:objectSetIsComplete="true""#;

    match value {
        Some(value) => WORKLIST.replace(
            attribute,
            &format!(r#"atcworklist:objectSetIsComplete="{value}""#),
        ),
        None => WORKLIST.replace(&format!(" {attribute}"), ""),
    }
}

fn worklist_with_priority(value: Option<&str>) -> String {
    let attribute = r#"atcfinding:priority="2""#;

    match value {
        Some(value) => WORKLIST.replace(attribute, &format!(r#"atcfinding:priority="{value}""#)),
        None => WORKLIST.replace(&format!(" {attribute}"), ""),
    }
}

fn object_xml() -> &'static str {
    let start = WORKLIST.find("<atcobject:object ").unwrap();
    let end = WORKLIST.find("</atcobject:object>").unwrap() + "</atcobject:object>".len();

    &WORKLIST[start..end]
}

fn finding_xml() -> &'static str {
    let start = WORKLIST.find("<atcfinding:finding ").unwrap();
    let end = WORKLIST.find("</atcfinding:finding>").unwrap() + "</atcfinding:finding>".len();

    &WORKLIST[start..end]
}

#[test]
fn the_four_atc_requests_have_the_probed_shapes() {
    let customizing = customizing_request();
    assert_eq!(customizing.method, "GET");
    assert_eq!(customizing.uri, "/sap/bc/adt/atc/customizing");
    assert_eq!(customizing.headers.len(), 1);
    assert_eq!(
        customizing.headers["Accept"],
        "application/xml, application/vnd.sap.atc.customizing-v1+xml"
    );
    assert!(customizing.body.is_empty());

    let worklist = worklist_request("/ABC/DEFAULT");
    assert_eq!(worklist.method, "POST");
    assert_eq!(
        worklist.uri,
        "/sap/bc/adt/atc/worklists?checkVariant=/ABC/DEFAULT"
    );
    assert_eq!(worklist.headers.len(), 1);
    assert_eq!(worklist.headers["Accept"], "text/plain");
    assert!(worklist.body.is_empty());

    let run = run_request(
        WORKLIST_ID,
        &[
            target(AunitKind::Prog, "Z&P"),
            target(AunitKind::Clas, "ZCL_A"),
        ],
    );
    assert_eq!(run.method, "POST");
    assert_eq!(
        run.uri,
        format!("/sap/bc/adt/atc/runs?worklistId={WORKLIST_ID}")
    );
    assert_eq!(run.headers.len(), 2);
    assert_eq!(run.headers["Accept"], "application/xml");
    assert_eq!(run.headers["Content-Type"], "application/xml");
    assert_eq!(
        String::from_utf8(run.body).unwrap(),
        concat!(
            r#"<?xml version="1.0" encoding="UTF-8"?>"#,
            r#"<atc:run maximumVerdicts="10000" xmlns:atc="http://www.sap.com/adt/atc">"#,
            r#"<objectSets xmlns:adtcore="http://www.sap.com/adt/core">"#,
            r#"<objectSet kind="inclusive"><adtcore:objectReferences>"#,
            r#"<adtcore:objectReference adtcore:uri="/sap/bc/adt/programs/programs/z&amp;p"/>"#,
            r#"<adtcore:objectReference adtcore:uri="/sap/bc/adt/oo/classes/zcl_a"/>"#,
            r#"</adtcore:objectReferences></objectSet></objectSets></atc:run>"#,
        )
    );
    assert_eq!(MAXIMUM_VERDICTS, 10000);

    let read = worklist_read_request(WORKLIST_ID);
    assert_eq!(read.method, "GET");
    assert_eq!(
        read.uri,
        format!("/sap/bc/adt/atc/worklists/{WORKLIST_ID}?includeExemptedFindings=false")
    );
    assert_eq!(read.headers.len(), 1);
    assert_eq!(read.headers["Accept"], "application/atc.worklist.v1+xml");
    assert!(read.body.is_empty());
}

#[test]
fn the_probed_customizing_reply_gives_the_system_check_variant() {
    assert_eq!(parse_customizing(CUSTOMIZING).unwrap(), "DEFAULT");
}

#[test]
fn the_worklist_id_is_32_letters_or_digits_with_white_space_trimmed() {
    let padded = format!(" \r\n\t{WORKLIST_ID}\n ");
    assert_eq!(parse_worklist_id(&padded).unwrap(), WORKLIST_ID);
    assert!(parse_worklist_id(&"A".repeat(31)).is_err());
    assert!(parse_worklist_id(&"A".repeat(33)).is_err());
    assert!(parse_worklist_id(&format!("{}_", "A".repeat(31))).is_err());
}

#[test]
fn a_customizing_reply_without_a_variant_value_is_an_error() {
    let absent = CUSTOMIZING.replace(
        r#"<property name="systemCheckVariant" value="DEFAULT"/>"#,
        "",
    );
    assert!(parse_customizing(&absent).is_err());

    let empty = CUSTOMIZING.replace(r#"value="DEFAULT""#, r#"value="""#);
    assert!(parse_customizing(&empty).is_err());
}

#[test]
fn a_customizing_reply_that_is_not_the_expected_one_is_an_error() {
    let renamed = CUSTOMIZING
        .replace("<atc:customizing ", "<atc:customized ")
        .replace("</atc:customizing>", "</atc:customized>");
    assert!(parse_customizing(&renamed).is_err());

    let declaration = CUSTOMIZING.split_once("<atc:customizing").unwrap().0;
    assert!(parse_customizing(declaration).is_err());

    let mark = r#"<property name="systemCheckVariant" value="DEFAULT"/>"#;
    let end = CUSTOMIZING.find(mark).unwrap() + mark.len();
    assert!(parse_customizing(&CUSTOMIZING[..end]).is_err());
}

#[test]
fn the_probed_run_reply_parses_to_id_and_stats() {
    let reply = parse_run_reply(RUN_REPLY).unwrap();

    assert_eq!(reply.worklist_id, "00000000000000000000000000000001");
    assert_eq!(
        reply.infos,
        vec![("FINDING_STATS".to_owned(), "0,1,0".to_owned())]
    );
    assert_eq!(reply.stats, Some([0, 1, 0]));
}

#[test]
fn a_run_reply_without_three_counts_has_no_stats() {
    let other_type = RUN_REPLY.replace("FINDING_STATS", "OTHER");
    let two_counts = RUN_REPLY.replace(">0,1,0<", ">0,1<");
    let bad_count = RUN_REPLY.replace(">0,1,0<", ">0,x,0<");
    let no_type = RUN_REPLY.replace(
        "<atcinfo:type>FINDING_STATS</atcinfo:type><atcinfo:description>0,1,0</atcinfo:description>",
        "<atcinfo:description>a &amp; b</atcinfo:description>",
    );

    for xml in [&other_type, &two_counts, &bad_count, &no_type] {
        let reply = parse_run_reply(xml).unwrap();
        assert_eq!(reply.stats, None);
    }

    let reply = parse_run_reply(&no_type).unwrap();
    assert_eq!(reply.infos, vec![(String::new(), "a & b".to_owned())]);

    let extra = |description: &str| {
        format!(
            r#"<atcinfo:info xmlns:atcinfo="http://www.sap.com/adt/atc/info"><atcinfo:type>FINDING_STATS</atcinfo:type><atcinfo:description>{description}</atcinfo:description></atcinfo:info>"#
        )
    };

    let first_wins = RUN_REPLY.replace(
        "</atcworklist:infos>",
        &format!("{}</atcworklist:infos>", extra("1,0,0")),
    );
    let reply = parse_run_reply(&first_wins).unwrap();
    assert_eq!(reply.stats, Some([0, 1, 0]));
    assert_eq!(reply.infos.len(), 2);

    let invalid_first = RUN_REPLY.replace(">0,1,0<", ">0,1<").replace(
        "</atcworklist:infos>",
        &format!("{}</atcworklist:infos>", extra("0,1,0")),
    );
    let reply = parse_run_reply(&invalid_first).unwrap();
    assert_eq!(reply.stats, None);
    assert_eq!(reply.infos.len(), 2);
}

#[test]
fn a_run_reply_without_a_valid_worklist_id_is_an_error() {
    let absent = RUN_REPLY.replace(
        "<atcworklist:worklistId>00000000000000000000000000000001</atcworklist:worklistId>",
        "",
    );
    assert!(parse_run_reply(&absent).is_err());

    let short = RUN_REPLY.replace("00000000000000000000000000000001", &"0".repeat(31));
    assert_eq!(
        parse_run_reply(&short).unwrap_err(),
        "not a 32 character worklist id: length 31"
    );
}

#[test]
fn the_probed_worklists_parse_to_their_findings() {
    let worklist = parse_worklist(WORKLIST).unwrap();
    assert!(worklist.complete);
    assert_eq!(
        worklist.findings,
        vec![Finding {
            priority: 2,
            object_type: "CLAS".to_owned(),
            object_name: "YTEST_ABAPREACH_ATC".to_owned(),
            check_title: "Extended Program Check (SLIN)".to_owned(),
            message_title: "The line contains a BREAK-POINT statement.".to_owned(),
            location: "PROBE:3".to_owned(),
        }]
    );

    let empty = parse_worklist(WORKLIST_EMPTY).unwrap();
    assert!(empty.complete);
    assert!(empty.findings.is_empty());
}

#[test]
fn a_location_without_both_name_and_start_shows_what_it_has() {
    let cases = [
        (Some("/x#start=3"), "3"),
        (Some("/x#name=PROBE"), "PROBE"),
        (Some("/x"), "-"),
        (Some("/x#type=CLAS%2FOM"), "-"),
        (Some("/x#name=%2FABC%2FPROBE;start=3"), "%2FABC%2FPROBE:3"),
        (Some("/x#name=PROBE;start="), "PROBE"),
        (Some("/x#name=;start=3"), "3"),
        (Some("/x#start="), "-"),
        (None, "-"),
    ];

    for (location, expected) in cases {
        let xml = worklist_with_location(location);
        let worklist = parse_worklist(&xml).unwrap();
        assert_eq!(worklist.findings[0].location, expected);
    }
}

#[test]
fn a_worklist_not_marked_complete_is_incomplete() {
    for value in [None, Some("false")] {
        let xml = worklist_with_complete(value);
        let worklist = parse_worklist(&xml).unwrap();
        assert!(!worklist.complete);
        assert_eq!(worklist.findings.len(), 1);
    }
}

#[test]
fn a_finding_without_a_numeric_priority_is_an_error() {
    for value in [None, Some("x")] {
        assert!(parse_worklist(&worklist_with_priority(value)).is_err());
    }
}

#[test]
fn a_finding_without_an_object_type_or_name_is_an_error() {
    let object = object_xml();
    let no_type = object.replace(r#" adtcore:type="CLAS""#, "");
    let no_name = object.replace(r#" adtcore:name="YTEST_ABAPREACH_ATC""#, "");

    for second in [&no_type, &no_name] {
        let xml = WORKLIST.replace(
            "</atcworklist:objects>",
            &format!("{second}</atcworklist:objects>"),
        );
        assert!(parse_worklist(&xml).is_err());
    }
}

#[test]
fn a_missing_finding_title_is_an_empty_text() {
    let finding = finding_xml();
    let untitled = finding
        .replace(
            r#" atcfinding:checkTitle="Extended Program Check (SLIN)""#,
            "",
        )
        .replace(
            r#" atcfinding:messageTitle="The line contains a BREAK-POINT statement.""#,
            "",
        );
    let xml = WORKLIST.replace(
        "</atcobject:findings>",
        &format!("{untitled}</atcobject:findings>"),
    );
    let worklist = parse_worklist(&xml).unwrap();

    assert_eq!(worklist.findings.len(), 2);
    assert_eq!(
        worklist.findings[0].check_title,
        "Extended Program Check (SLIN)"
    );
    assert_eq!(
        worklist.findings[0].message_title,
        "The line contains a BREAK-POINT statement."
    );
    assert_eq!(worklist.findings[1].check_title, "");
    assert_eq!(worklist.findings[1].message_title, "");
    assert_eq!(worklist.findings[1].priority, 2);
    assert_eq!(worklist.findings[1].location, "PROBE:3");
}

#[test]
fn a_worklist_that_is_not_the_expected_one_is_an_error() {
    let renamed = WORKLIST
        .replace("<atcworklist:worklist ", "<atcworklist:worklistX ")
        .replace("</atcworklist:worklist>", "</atcworklist:worklistX>");
    assert!(parse_worklist(&renamed).is_err());

    let declaration = WORKLIST.split_once("<atcworklist:worklist").unwrap().0;
    assert!(parse_worklist(declaration).is_err());

    let mark = "</atcobject:findings>";
    let end = WORKLIST.find(mark).unwrap() + mark.len();
    assert!(parse_worklist(&WORKLIST[..end]).is_err());
}

#[test]
fn a_run_reply_that_is_not_the_expected_one_is_an_error() {
    let renamed = RUN_REPLY
        .replace("<atcworklist:worklistRun ", "<atcworklist:worklistRunX ")
        .replace("</atcworklist:worklistRun>", "</atcworklist:worklistRunX>");
    assert!(parse_run_reply(&renamed).is_err());

    let declaration = RUN_REPLY.split_once("<atcworklist:worklistRun").unwrap().0;
    assert!(parse_run_reply(declaration).is_err());

    let mark = "</atcworklist:worklistId>";
    let end = RUN_REPLY.find(mark).unwrap() + mark.len();
    assert!(parse_run_reply(&RUN_REPLY[..end]).is_err());
}

fn finding(priority: u32) -> Finding {
    Finding {
        priority,
        object_type: "CLAS".to_owned(),
        object_name: "ZCL_PROBE".to_owned(),
        check_title: "Check".to_owned(),
        message_title: "Message".to_owned(),
        location: "PROBE:3".to_owned(),
    }
}

fn reply(infos: Vec<(String, String)>, stats: Option<[u32; 3]>) -> RunReply {
    RunReply {
        worklist_id: WORKLIST_ID.to_owned(),
        infos,
        stats,
    }
}

#[test]
fn findings_print_one_squeezed_line_each_and_the_count_line_is_last() {
    let mut one = finding(1);
    one.message_title = "Line one\nline two".to_owned();
    one.location = "-".to_owned();

    let mut two = finding(2);
    two.check_title = "  Double\t  space  ".to_owned();

    let three = finding(3);
    let four = finding(4);
    let worklist = Worklist {
        complete: true,
        findings: vec![one, two, three, four],
    };
    let outcome = report(
        &reply(Vec::new(), Some([2, 1, 1])),
        &worklist,
        &["note one".to_owned(), "note two".to_owned()],
    );

    assert_eq!(
        outcome.stdout,
        concat!(
            "note one\n",
            "note two\n",
            "1 CLAS ZCL_PROBE - Check: Line one line two\n",
            "2 CLAS ZCL_PROBE PROBE:3 Double space : Message\n",
            "3 CLAS ZCL_PROBE PROBE:3 Check: Message\n",
            "4 CLAS ZCL_PROBE PROBE:3 Check: Message\n",
            "ATC: 4 findings (1 priority 1, 1 priority 2, 1 priority 3)",
        )
    );
    assert_eq!(outcome.stderr, "");
    assert_eq!(outcome.exit, 1);
    assert_eq!(outcome.status, Some(Status::Rejected));
}

#[test]
fn the_exit_is_1_only_for_priority_1_a_cut_list_or_an_incomplete_worklist() {
    struct Case {
        name: &'static str,
        complete: bool,
        findings: Vec<Finding>,
        stats: Option<[u32; 3]>,
        exit: i32,
        status: Status,
        warning: Option<&'static str>,
    }

    let cases = vec![
        Case {
            name: "no finding",
            complete: true,
            findings: Vec::new(),
            stats: Some([0, 0, 0]),
            exit: 0,
            status: Status::Active,
            warning: None,
        },
        Case {
            name: "priority 2 and 3 only",
            complete: true,
            findings: vec![finding(2), finding(3)],
            stats: Some([0, 1, 1]),
            exit: 0,
            status: Status::Active,
            warning: None,
        },
        Case {
            name: "priority 1",
            complete: true,
            findings: vec![finding(1)],
            stats: Some([1, 0, 0]),
            exit: 1,
            status: Status::Rejected,
            warning: None,
        },
        Case {
            name: "limit reached",
            complete: true,
            findings: vec![finding(3); MAXIMUM_VERDICTS as usize],
            stats: Some([0, 0, MAXIMUM_VERDICTS]),
            exit: 1,
            status: Status::Rejected,
            warning: Some("W: the run reached the limit of 10000 findings; the list may be cut"),
        },
        Case {
            name: "one below the limit",
            complete: true,
            findings: vec![finding(3); MAXIMUM_VERDICTS as usize - 1],
            stats: Some([0, 0, MAXIMUM_VERDICTS - 1]),
            exit: 0,
            status: Status::Active,
            warning: None,
        },
        Case {
            name: "incomplete worklist with no finding",
            complete: false,
            findings: Vec::new(),
            stats: Some([0, 0, 0]),
            exit: 1,
            status: Status::Rejected,
            warning: Some("W: SAP did not mark the worklist complete; findings may be missing"),
        },
    ];

    for case in cases {
        let worklist = Worklist {
            complete: case.complete,
            findings: case.findings,
        };
        let outcome = report(&reply(Vec::new(), case.stats), &worklist, &[]);

        assert_eq!(outcome.exit, case.exit, "{}", case.name);
        assert_eq!(outcome.status, Some(case.status), "{}", case.name);
        assert_eq!(outcome.stderr, "", "{}", case.name);

        if let Some(warning) = case.warning {
            assert!(
                outcome.stdout.contains(warning),
                "{}: {}",
                case.name,
                outcome.stdout
            );
        }
    }
}

#[test]
fn finding_counts_that_differ_or_are_missing_only_warn() {
    let worklist = Worklist {
        complete: true,
        findings: vec![finding(2)],
    };

    let equal = report(&reply(Vec::new(), Some([0, 1, 0])), &worklist, &[]);
    assert!(
        equal
            .stdout
            .contains("ATC: 1 findings (0 priority 1, 1 priority 2, 0 priority 3)")
    );
    assert!(!equal.stdout.contains("W: "));
    assert_eq!(equal.exit, 0);
    assert_eq!(equal.status, Some(Status::Active));

    let different = report(&reply(Vec::new(), Some([1, 1, 0])), &worklist, &[]);
    assert!(
        different
            .stdout
            .contains("W: SAP counts 2 findings, 1 are listed")
    );
    assert_eq!(different.exit, 0);
    assert_eq!(different.status, Some(Status::Active));

    let missing = report(&reply(Vec::new(), None), &worklist, &[]);
    assert!(missing.stdout.contains("W: SAP sent no finding counts"));
    assert_eq!(missing.exit, 0);
    assert_eq!(missing.status, Some(Status::Active));
}

#[test]
fn other_run_infos_print_as_warnings() {
    let worklist = Worklist {
        complete: true,
        findings: vec![finding(2)],
    };
    let infos = vec![
        ("FINDING_STATS".to_owned(), "0,1,0".to_owned()),
        ("FIRST".to_owned(), "first\ninfo".to_owned()),
        ("SECOND".to_owned(), "second\tinfo".to_owned()),
    ];
    let outcome = report(&reply(infos, Some([0, 1, 0])), &worklist, &[]);

    assert_eq!(
        outcome.stdout,
        concat!(
            "2 CLAS ZCL_PROBE PROBE:3 Check: Message\n",
            "W: FIRST: first info\n",
            "W: SECOND: second info\n",
            "ATC: 1 findings (0 priority 1, 1 priority 2, 0 priority 3)",
        )
    );
    assert_eq!(outcome.stderr, "");
    assert_eq!(outcome.exit, 0);
    assert_eq!(outcome.status, Some(Status::Active));
}
