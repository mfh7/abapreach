mod common;

use abapreach::adt::{
    AdtMessage, Caller, check_reply, discovery_collections, format_messages, function_group_of,
    function_group_search_uri, parse_callers, parse_inactive_feed_refs, parse_messages,
    parse_object_refs, parse_search_refs, parse_usage_objects, usage_references_uri,
};
use common::Fixture;
use std::fs;

fn exchange_response_body(fixture: &str, uri_part: &str, nth: usize) -> String {
    let path = if fixture.starts_with("dev-750-http-where-used") {
        common::fixture_path_in("m3", fixture)
    } else {
        common::fixture_path(fixture)
    };
    let text = fs::read_to_string(path).unwrap();
    let fixture: Fixture = serde_json::from_str(&text).unwrap();

    fixture
        .exchanges
        .into_iter()
        .filter(|exchange| exchange.request.uri.contains(uri_part))
        .nth(nth)
        .unwrap()
        .response
        .body
}

const ERROR_TEXT: &str = "E row 3: Field \"NO_SUCH_VAR\" is unknown.";

#[test]
fn recorded_checkrun_message_unescapes_entities() {
    let valid = exchange_response_body("dev-750-rfc.json", "checkruns", 0);
    let invalid = exchange_response_body("dev-750-rfc.json", "checkruns", 1);

    assert!(invalid.contains("&quot;NO_SUCH_VAR&quot;"));
    assert_eq!(format_messages(&valid), Vec::<String>::new());
    assert_eq!(format_messages(&invalid), vec![ERROR_TEXT]);
}

#[test]
fn recorded_activation_message_is_printed_like_a_checkrun_message() {
    let rejected = exchange_response_body("dev-750-rfc.json", "activation", 2);
    let accepted = exchange_response_body("dev-750-rfc.json", "activation", 0);

    assert_eq!(format_messages(&rejected), vec![ERROR_TEXT]);
    assert_eq!(format_messages(&accepted), Vec::<String>::new());
    assert!(parse_messages(&rejected).unwrap()[0].is_error());
}

#[test]
fn checkrun_fragment_with_several_messages() {
    let xml = concat!(
        r#"<chkrun:checkMessage chkrun:type="E" chkrun:uri="x#start=3,8" "#,
        r#"chkrun:shortText="bad"/>"#,
        r#"<chkrun:checkMessage chkrun:type="W" chkrun:uri="x#start=0,0" "#,
        r#"chkrun:shortText="warn"/>"#,
    );

    assert_eq!(format_messages(xml), vec!["E row 3: bad", "W row 0: warn"]);
}

#[test]
fn activation_message_uses_line_when_the_href_has_no_position() {
    let xml = concat!(
        r#"<chkl:messages xmlns:chkl="http://www.sap.com/abapxml/checklist">"#,
        r#"<msg type="W" line="7" href="x"><shortText><txt>a &amp; b &lt;c&gt;</txt>"#,
        r#"</shortText></msg><msg type="I"/></chkl:messages>"#,
    );

    assert_eq!(
        parse_messages(xml).unwrap(),
        vec![
            AdtMessage {
                kind: "W".to_owned(),
                row: 7,
                text: "a & b <c>".to_owned()
            },
            AdtMessage {
                kind: "I".to_owned(),
                row: 0,
                text: String::new()
            },
        ]
    );
    assert_eq!(
        format_messages(xml),
        vec!["W row 7: a & b <c>", "I row 0: "]
    );
}

#[test]
fn empty_and_malformed_bodies() {
    assert_eq!(parse_messages("").unwrap(), Vec::new());
    assert!(parse_messages("<a><b></a>").is_err());
    assert_eq!(format_messages("<a><b></a>"), Vec::<String>::new());
    assert!(
        !AdtMessage {
            kind: "W".to_owned(),
            row: 1,
            text: String::new()
        }
        .is_error()
    );
}

// ---- function-group resolution from a quickSearch result ------------------------------

const SEARCH_RESULT: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"utf-8\"?><adtcore:objectReferences ",
    "xmlns:adtcore=\"http://www.sap.com/adt/core\"><adtcore:objectReference ",
    "adtcore:uri=\"/sap/bc/adt/functions/groups/ytest_abapreach_fg3/fmodules/",
    "ytest_abapreach_fm3\" adtcore:type=\"FUGR/FF\" ",
    "adtcore:name=\"YTEST_ABAPREACH_FM3\"/></adtcore:objectReferences>"
);

#[test]
fn the_group_resolution_query_is_typed_to_the_function_module() {
    assert_eq!(
        function_group_search_uri("YTEST_ABAPREACH_FM3"),
        concat!(
            "/sap/bc/adt/repository/informationsystem/search?operation=quickSearch",
            "&query=YTEST_ABAPREACH_FM3&maxResults=10&objectType=FUGR%2FFF"
        )
    );
}

#[test]
fn a_typed_search_result_yields_the_group_of_the_module() {
    assert_eq!(
        function_group_of(SEARCH_RESULT, "YTEST_ABAPREACH_FM3").unwrap(),
        Some("YTEST_ABAPREACH_FG3".to_owned())
    );
    assert_eq!(
        function_group_of(SEARCH_RESULT, "ytest_abapreach_fm3").unwrap(),
        Some("YTEST_ABAPREACH_FG3".to_owned())
    );
}

#[test]
fn an_empty_result_or_another_object_has_no_group() {
    let empty = concat!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><adtcore:objectReferences ",
        "xmlns:adtcore=\"http://www.sap.com/adt/core\"/>"
    );

    assert_eq!(function_group_of(empty, "ZFM").unwrap(), None);
    assert_eq!(function_group_of(SEARCH_RESULT, "ZOTHER").unwrap(), None);
}

#[test]
fn a_reference_that_is_not_a_function_module_uri_has_no_group() {
    let cases = [
        concat!(
            "<adtcore:objectReferences xmlns:adtcore=\"http://www.sap.com/adt/core\">",
            "<adtcore:objectReference adtcore:uri=\"/sap/bc/adt/functions/groups/zfg\" ",
            "adtcore:type=\"FUGR/F\" adtcore:name=\"ZFM\"/></adtcore:objectReferences>"
        ),
        concat!(
            "<adtcore:objectReferences xmlns:adtcore=\"http://www.sap.com/adt/core\">",
            "<adtcore:objectReference adtcore:uri=\"/sap/bc/adt/oo/classes/zcl_x\" ",
            "adtcore:type=\"CLAS/OC\" adtcore:name=\"ZFM\"/></adtcore:objectReferences>"
        ),
        concat!(
            "<adtcore:objectReferences xmlns:adtcore=\"http://www.sap.com/adt/core\">",
            "<adtcore:objectReference ",
            "adtcore:uri=\"/sap/bc/adt/functions/groups//fmodules/zfm\" ",
            "adtcore:type=\"FUGR/FF\" adtcore:name=\"ZFM\"/></adtcore:objectReferences>"
        ),
        concat!(
            "<adtcore:objectReferences xmlns:adtcore=\"http://www.sap.com/adt/core\">",
            "<adtcore:objectReference ",
            "adtcore:uri=\"/sap/bc/adt/functions/groups/zfg/fmodules/zfm/extra\" ",
            "adtcore:type=\"FUGR/FF\" adtcore:name=\"ZFM\"/></adtcore:objectReferences>"
        ),
    ];

    for xml in cases {
        assert_eq!(function_group_of(xml, "ZFM").unwrap(), None, "{xml}");
    }
}

#[test]
fn malformed_xml_is_an_error_not_an_empty_result() {
    assert!(function_group_of("<a><b></a>", "ZFM").is_err());
}

#[test]
fn recorded_where_used_lists_the_caller_and_drops_the_package_entry() {
    let found = exchange_response_body("dev-750-http-where-used.json", "usageReferences", 0);

    assert!(found.contains(r#"adtcore:type="DEVC/K""#));
    assert_eq!(
        parse_callers(&found),
        Ok(vec![Caller {
            kind: "PROG/P".to_owned(),
            name: "YTEST_ABAPREACH_P3".to_owned(),
        }])
    );
}

#[test]
fn recorded_empty_where_used_has_no_callers() {
    let empty = exchange_response_body("dev-750-http-where-used.json", "usageReferences", 1);

    assert_eq!(parse_callers(&empty), Ok(Vec::new()));
}

#[test]
fn where_used_counts_a_repeated_caller_once_and_rejects_broken_xml() {
    let twice = r#"<r:result xmlns:r="x" xmlns:adtcore="y"><r:o><r:adtObject adtcore:name="ZA" adtcore:type="PROG/P"/></r:o><r:o><r:adtObject adtcore:name="ZA" adtcore:type="PROG/P"/></r:o><r:o><r:adtObject adtcore:name="ZB" adtcore:type="CLAS/OC"/></r:o><r:o><r:adtObject adtcore:name="" adtcore:type="PROG/P"/></r:o></r:result>"#;
    let names: Vec<String> = parse_callers(twice)
        .unwrap()
        .into_iter()
        .map(|caller| caller.name)
        .collect();

    assert_eq!(names, ["ZA", "ZB"]);
    assert!(parse_callers("<a><b></a>").is_err());
}

#[test]
fn the_where_used_uri_keeps_slashes_literal_and_encodes_the_rest() {
    assert_eq!(
        usage_references_uri("/sap/bc/adt/functions/groups/yfg/fmodules/yfm"),
        "/sap/bc/adt/repository/informationsystem/usageReferences?uri=/sap/bc/adt/functions/groups/yfg/fmodules/yfm"
    );
    assert_eq!(
        usage_references_uri("/sap/bc/adt/x/a b&c=d?e#f"),
        "/sap/bc/adt/repository/informationsystem/usageReferences?uri=/sap/bc/adt/x/a%20b%26c%3Dd%3Fe%23f"
    );
}

#[test]
fn only_references_inside_an_object_element_are_listed_as_objects() {
    let xml = concat!(
        r#"<ioc:inactiveObjects xmlns:ioc="i" xmlns:adtcore="a">"#,
        // A reference that has a body, as `Start` and `End` events rather than one empty element.
        r#"<ioc:entry><ioc:object><ioc:ref adtcore:uri="/a"></ioc:ref>"#,
        // An unrelated element closing inside the object does not end it.
        r#"<ioc:note></ioc:note><ioc:ref adtcore:uri="/b"/><ioc:ref adtcore:uri="/c"></ioc:ref>"#,
        r#"</ioc:object>"#,
        // After the object closes, a reference is the transport request, not an object.
        r#"<ioc:transport><ioc:ref adtcore:uri="/request"></ioc:ref>"#,
        r#"<ioc:ref adtcore:uri="/request2"/></ioc:transport></ioc:entry>"#,
        r#"<ioc:ref adtcore:uri="/outside"></ioc:ref><ioc:ref adtcore:uri="/outside2"/>"#,
        r#"</ioc:inactiveObjects>"#,
    );
    let uris: Vec<String> = parse_object_refs(xml)
        .unwrap()
        .into_iter()
        .map(|object| object.uri)
        .collect();

    assert_eq!(uris, ["/a", "/b", "/c"]);
}

const FLAT_740: &str = include_str!("fixtures/m3/fed-740-inactive-flat.xml");

#[test]
fn flat_740_feed_lists_objects_only_in_the_inactive_feed_mode() {
    let names = |refs: Vec<abapreach::adt::ObjectRef>| -> Vec<String> {
        refs.into_iter().map(|object| object.name).collect()
    };

    // Empty elements (the fixture) and Start/End elements.
    assert_eq!(
        names(parse_inactive_feed_refs(FLAT_740).unwrap()),
        ["YTEST_ABAPREACH_RCAG", "YTEST_ABAPREACH_RCAF2"]
    );
    let with_body = r#"<adtcore:objectReferences xmlns:adtcore="a"><adtcore:objectReference adtcore:name="A"></adtcore:objectReference></adtcore:objectReferences>"#;
    assert_eq!(names(parse_inactive_feed_refs(with_body).unwrap()), ["A"]);

    // The 750 reader and its callers (RFC admission, activation worklist) still see nothing.
    assert!(parse_object_refs(FLAT_740).unwrap().is_empty());
    assert!(parse_object_refs(with_body).unwrap().is_empty());
}

/// Only the search reader fills the package and the description: the activation resend check
/// compares whole references, so the other readers leave both empty.
#[test]
fn only_the_search_reader_fills_the_package_and_the_description() {
    let xml = r#"<adtcore:objectReferences xmlns:adtcore="a"><adtcore:objectReference adtcore:uri="/a" adtcore:type="PROG/P" adtcore:name="A" adtcore:packageName="ZPACK" adtcore:description="text"/></adtcore:objectReferences>"#;

    for refs in [
        parse_inactive_feed_refs(xml).unwrap(),
        parse_object_refs(xml).unwrap(),
    ] {
        assert!(refs.iter().all(|object| object.package.is_none()));
        assert!(refs.iter().all(|object| object.description.is_none()));
    }

    let found = parse_search_refs(xml).unwrap();

    assert_eq!(found.len(), 1);
    assert_eq!(found[0].package.as_deref(), Some("ZPACK"));
    assert_eq!(found[0].description.as_deref(), Some("text"));
}

#[test]
fn inactive_feed_mode_keeps_the_750_shape_and_the_transport_exclusion() {
    let xml = r#"<ioc:inactiveObjects xmlns:ioc="i" xmlns:adtcore="a"><ioc:entry><ioc:object><ioc:ref adtcore:uri="/a"/></ioc:object><ioc:transport><ioc:ref adtcore:uri="/r"/></ioc:transport></ioc:entry></ioc:inactiveObjects>"#;

    assert_eq!(
        parse_inactive_feed_refs(xml).unwrap(),
        parse_object_refs(xml).unwrap()
    );
    assert_eq!(parse_object_refs(xml).unwrap().len(), 1);
}

#[test]
fn a_usage_result_lists_the_main_objects_and_not_their_parts_or_packages() {
    let xml = r#"<u:usageReferenceResult xmlns:u="u" xmlns:adtcore="c" numberOfResults="9"><u:referencedObjects>
        <u:referencedObject uri="/pk" isResult="false"><u:adtObject adtcore:name="ZPK" adtcore:type="DEVC/K"><adtcore:packageRef adtcore:name="ZPK"/></u:adtObject></u:referencedObject>
        <u:referencedObject uri="/fg" parentUri="/pk" isResult="false"><u:adtObject adtcore:name="ZFG" adtcore:type="FUGR/F"><adtcore:packageRef adtcore:name="ZPK"/></u:adtObject></u:referencedObject>
        <u:referencedObject uri="/fg/fm" parentUri="/fg" usageInformation="gradeDirect"><u:adtObject adtcore:name="ZFM" adtcore:type="FUGR/FF"><adtcore:packageRef adtcore:name="ZPK"/></u:adtObject></u:referencedObject>
        <u:referencedObject uri="/fg/inc" parentUri="/fg"><u:adtObject adtcore:name="LZFGU01" adtcore:type="PROG/I"/></u:referencedObject>
        <u:referencedObject uri="/cl/m" parentUri="/cl-not-listed"><u:adtObject adtcore:name="GET" adtcore:type=""/></u:referencedObject>
        <u:referencedObject uri="/x" parentUri="/pk"><u:adtObject adtcore:name="" adtcore:type="WEBI/3I"/></u:referencedObject>
        <u:referencedObject uri="/pr" parentUri="/pk"><u:adtObject adtcore:name="ZPROG" adtcore:type="PROG/P"><adtcore:packageRef adtcore:name="ZPK"/></u:adtObject></u:referencedObject>
        <u:referencedObject uri="/inc" parentUri="/pk"><u:adtObject adtcore:name="ZINC" adtcore:type="PROG/I"/></u:referencedObject>
        </u:referencedObjects></u:usageReferenceResult>"#;
    let objects: Vec<(String, String, Option<String>)> = parse_usage_objects(xml)
        .unwrap()
        .into_iter()
        .map(|object| (object.kind, object.name, object.package))
        .collect();

    assert_eq!(
        objects,
        [
            (
                "FUGR/F".to_owned(),
                "ZFG".to_owned(),
                Some("ZPK".to_owned())
            ),
            (
                "PROG/P".to_owned(),
                "ZPROG".to_owned(),
                Some("ZPK".to_owned())
            ),
            ("PROG/I".to_owned(), "ZINC".to_owned(), None),
        ]
    );
    assert_eq!(
        parse_usage_objects(
            "<u:usageReferenceResult xmlns:u=\"u\"><u:referencedObjects/></u:usageReferenceResult>"
        ),
        Ok(Vec::new())
    );
    assert!(parse_usage_objects("<a><b></a>").is_err());
}

#[test]
fn a_discovery_lists_the_href_of_every_collection() {
    let xml = r#"<app:service xmlns:app="a" xmlns:atom="t"><app:workspace><atom:title>w</atom:title>
        <app:collection href="/sap/bc/adt/ddic/domains"><atom:title>Domains</atom:title></app:collection>
        <app:collection href="/sap/bc/adt/ddic/tables"/>
        <app:collection><atom:title>no href</atom:title></app:collection></app:workspace></app:service>"#;

    assert_eq!(
        discovery_collections(xml),
        Ok(vec![
            "/sap/bc/adt/ddic/domains".to_owned(),
            "/sap/bc/adt/ddic/tables".to_owned()
        ])
    );
    assert_eq!(discovery_collections(""), Ok(Vec::new()));
    assert!(discovery_collections("<a><b></a>").is_err());
}

/// A typed part (a method) whose object the reply does not list is kept as it is, with its ADT
/// type; a part whose object is listed goes, whatever its type.
#[test]
fn a_typed_part_whose_object_is_not_listed_is_kept_and_one_whose_object_is_listed_is_dropped() {
    let xml = r#"<u:usageReferenceResult xmlns:u="u" xmlns:adtcore="c"><u:referencedObjects>
        <u:referencedObject uri="/cl/m" parentUri="/cl-not-listed"><u:adtObject adtcore:name="GET" adtcore:type="CLAS/OM"/></u:referencedObject>
        <u:referencedObject uri="/cl2"><u:adtObject adtcore:name="ZCL_B" adtcore:type="CLAS/OC"/></u:referencedObject>
        <u:referencedObject uri="/cl2/m" parentUri="/cl2"><u:adtObject adtcore:name="SET" adtcore:type="CLAS/OM"/></u:referencedObject>
        </u:referencedObjects></u:usageReferenceResult>"#;
    let kept: Vec<(String, String)> = parse_usage_objects(xml)
        .unwrap()
        .into_iter()
        .map(|object| (object.kind, object.name))
        .collect();

    assert_eq!(
        kept,
        [
            ("CLAS/OM".to_owned(), "GET".to_owned()),
            ("CLAS/OC".to_owned(), "ZCL_B".to_owned())
        ]
    );
}

const DECL: &str = r#"<?xml version="1.0" encoding="utf-8"?>"#;
const NAMESPACE: &str = "xmlns:chkrun=\"http://www.sap.com/adt/checkrun\"";

fn report(status: &str, text: &str, messages: &str) -> String {
    format!(
        concat!(
            "<chkrun:checkRunReports {}>",
            r#"<chkrun:checkReport chkrun:status="{}" chkrun:statusText="{}">"#,
            "<chkrun:checkMessageList>{}</chkrun:checkMessageList>",
            "</chkrun:checkReport></chkrun:checkRunReports>"
        ),
        NAMESPACE, status, text, messages
    )
}

fn message(kind: &str, uri: &str, text: &str) -> String {
    format!(
        r#"<chkrun:checkMessage chkrun:type="{kind}" chkrun:uri="{uri}" chkrun:shortText="{text}"/>"#
    )
}

#[test]
fn check_reply_rejects_what_is_not_one_complete_report() {
    let ok = report("processed", "", "");
    let root = |attributes: &str| ok.replacen(NAMESPACE, &format!("{NAMESPACE}{attributes}"), 1);
    let typed = |kind: &str| report("processed", "", &message(kind, "/x", "t"));
    let untyped = report(
        "processed",
        "",
        r#"<chkrun:checkMessage chkrun:uri="/x" chkrun:shortText="t"/>"#,
    );
    let (head, tail) = ok.split_once("statusText=\"").unwrap();
    let invalid = [head.as_bytes(), b"statusText=\"\xff", tail.as_bytes()].concat();
    let cut = &ok.as_bytes()[..ok.find("<chkrun:checkMessageList>").unwrap() + 25];
    let rows: Vec<(&str, Vec<u8>, &str)> = vec![
        ("invalid UTF-8", invalid, "not valid UTF-8"),
        ("XML error", b"<a><b></a>".to_vec(), "XML error"),
        ("empty", vec![], "no root element"),
        ("declaration only", DECL.into(), "no root element"),
        (
            "second root",
            format!("{ok}<a/>").into(),
            "after the root element",
        ),
        ("text after root", format!("{ok}x").into(), "text outside"),
        (
            "U+00A0 after root",
            format!("{ok}\u{a0}").into(),
            "text outside",
        ),
        (
            "reference after root",
            format!("{ok}&amp;").into(),
            "text outside",
        ),
        (
            "two declarations",
            format!("{DECL}{DECL}{ok}").into(),
            "declaration that is not first",
        ),
        (
            "declaration after blank",
            format!("\n{DECL}{ok}").into(),
            "declaration that is not first",
        ),
        ("doctype", format!("<!DOCTYPE a>{ok}").into(), "doctype"),
        (
            "comment a--b after root",
            format!("{ok}<!--a--b-->").into(),
            "XML error",
        ),
        (
            "unquoted attribute",
            root(" a=b").into(),
            "malformed attribute",
        ),
        ("raw < in a value", root(" label=\"a<b\"").into(), "raw <"),
        (
            "attributes without space",
            root(" a=\"1\"b=\"2\"").into(),
            "without a separating space",
        ),
        ("truncated", cut.to_vec(), "ends inside an open element"),
        (
            "reference to U+0000 in text",
            b"<checkReport status='processed'>&#0;</checkReport>".to_vec(),
            "XML error: a reference to the character U+0000, which XML does not allow",
        ),
        (
            "reference to a surrogate in text",
            b"<checkReport status='processed'>&#xD800;</checkReport>".to_vec(),
            "XML error: a reference to the character U+D800, which XML does not allow",
        ),
        (
            "reference to U+0001 under 1.0",
            b"<?xml version='1.0'?><checkReport status='processed'>&#1;</checkReport>".to_vec(),
            "a reference to the character U+0001",
        ),
        (
            "XML 1.1 declaration",
            b"<?xml version='1.1'?><checkReport status='processed'>&#1;</checkReport>".to_vec(),
            "XML error: unsupported XML version 1.1",
        ),
        (
            "declaration with an encoding before the version",
            format!("<?xml encoding=\"utf-8\"?>{ok}").into(),
            "XML error: ill-formed document: an XML declaration must start with `version` attribute, but in starts with `encoding`",
        ),
        (
            "declaration without a version",
            format!("<?xml?>{ok}").into(),
            "XML error: ill-formed document: an XML declaration does not contain `version` attribute",
        ),
        (
            "reference to U+0001 in statusText",
            report("processed", "&#1;", "").into(),
            "XML error: a reference to the character U+0001, which XML does not allow",
        ),
        (
            "reference to U+0000 in statusText",
            report("processed", "&#x0;", "").into(),
            "XML error: a reference to the character U+0000, which XML does not allow",
        ),
        (
            "an uppercase X is not a character reference",
            b"<checkReport status='processed'>&#X0;</checkReport>".to_vec(),
            "XML error: invalid character reference: invalid digit found in string",
        ),
        (
            "NUL digits followed by text in a reference in text",
            b"<checkReport status='processed'>&#0oops;</checkReport>".to_vec(),
            "XML error: invalid character reference: invalid digit found in string",
        ),
        (
            "NUL digits followed by text in statusText",
            report("processed", "&#0oops;", "").into(),
            "malformed attribute: invalid character reference: invalid digit found in string",
        ),
        (
            "a NUL reference after a malformed reference in statusText",
            report("processed", "&#0oops&#0;", "").into(),
            "malformed attribute: invalid character reference: invalid digit found in string",
        ),
        (
            "a NUL reference after a closed malformed reference in statusText",
            report("processed", "&#0oops;&#0;", "").into(),
            "malformed attribute: invalid character reference: invalid digit found in string",
        ),
        (
            "a NUL reference after an overflowing reference in statusText",
            report("processed", "&#4294967296;&#0;", "").into(),
            "malformed attribute: invalid character reference: number too large to fit in target type",
        ),
        (
            "a number too large for u32 in text",
            b"<checkReport status='processed'>&#4294967296;</checkReport>".to_vec(),
            "XML error: invalid character reference: number too large to fit in target type",
        ),
        (
            "a number too large for u32 in statusText",
            report("processed", "&#4294967296;", "").into(),
            "malformed attribute: invalid character reference: number too large to fit in target type",
        ),
        (
            "reference to U+0008 in a message attribute",
            report("processed", "", &message("E", "/x", "a&#8;b")).into(),
            "XML error: a reference to the character U+0008, which XML does not allow",
        ),
        (
            "quote in an attribute name",
            root(" a''b=\"1\"").into(),
            "malformed attribute: a quote",
        ),
        ("LF in a reader error", "<a></b\nc></a>".into(), "b\\nc>"),
        (
            "LF in an attribute error",
            "<a x=\"&bad\nname;\"/>".into(),
            "bad\\nname",
        ),
        (
            "LF in a reference error",
            "<a>&bad\nname;</a>".into(),
            "XML error: unknown entity &bad\\nname;",
        ),
        (
            "U+2028 in a reference error",
            "<a>&bad\u{2028}name;</a>".into(),
            "bad\\u{2028}name",
        ),
        ("no report", b"<other/>".to_vec(), "no checkReport"),
        (
            "unknown status",
            report("unknown", "", "").into(),
            "status \"unknown\"",
        ),
        ("message without type", untyped.into(), "type \"\""),
        ("message of type X", typed("X").into(), "type \"X\""),
    ];

    for (name, body, reason) in rows {
        let error = check_reply(&body).unwrap_err();

        assert!(error.contains(reason), "{name}: {error}");
        assert!(
            !error.contains(|c: char| c.is_control() || c == '\u{2028}' || c == '\u{2029}'),
            "{name}: {error}"
        );
    }
}

#[test]
fn check_reply_returns_the_reports_and_the_messages_of_a_valid_reply() {
    let text = |kind: &str, row: u32, text: &str| AdtMessage {
        kind: kind.to_owned(),
        row,
        text: text.to_owned(),
    };
    let located = format!(
        "{}{}{}",
        message("E", "/x/main#start=4,2", "bad&#10;row"),
        message("W", "/x/include#start=1,0", "careful"),
        r#"<chkrun:checkMessage chkrun:type="I" chkrun:line="7"/>"#,
    );
    let processed = check_reply(report("processed", "", &located).as_bytes()).unwrap();

    assert_eq!(processed.reports, [("processed".to_owned(), String::new())]);
    assert_eq!(
        processed.messages,
        [
            ("/x/main#start=4,2".to_owned(), text("E", 4, "bad\nrow")),
            ("/x/include#start=1,0".to_owned(), text("W", 1, "careful")),
            (String::new(), text("I", 7, "")),
        ]
    );

    let missing = "Resource CLASS ZCL_X does not exist.";
    let not_processed = check_reply(report("notProcessed", missing, "").as_bytes()).unwrap();

    assert_eq!(
        not_processed.reports,
        [("notProcessed".to_owned(), missing.to_owned())]
    );
    assert!(not_processed.messages.is_empty());

    let wrapped = format!("{DECL}\n{}\n \t\r\n<!--ok-->", report("processed", "", ""));

    assert_eq!(check_reply(wrapped.as_bytes()).unwrap().reports.len(), 1);

    let allowed = check_reply(report("processed", "a&#x41;&#9;b", "").as_bytes()).unwrap();

    assert_eq!(
        allowed.reports,
        [("processed".to_owned(), "aA\tb".to_owned())]
    );

    let named = r#"<checkReport status="processed" other&#0;="x"/>"#;

    assert_eq!(check_reply(named.as_bytes()).unwrap().reports.len(), 1);

    let single = "<?xml version='1.0'?><checkReport status='processed'>&#9;</checkReport>";

    assert_eq!(check_reply(single.as_bytes()).unwrap().reports.len(), 1);

    let attributes = format!("{NAMESPACE} a = '1'\tb=\"x>y&amp;\"\n");
    let spaced = report("processed", "", "").replacen(NAMESPACE, &attributes, 1);

    assert_eq!(check_reply(spaced.as_bytes()).unwrap().reports.len(), 1);
}
