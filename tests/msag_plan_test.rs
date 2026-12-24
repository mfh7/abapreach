//! The message class deploy plan: the file parser, its refusals and the diff against the live
//! class.

use abapreach::adt::{MessageClass, MessageClassMessage, parse_message_class};
use abapreach::operation::msag::render;
use abapreach::operation::msag_plan::{Plan, parse_file, plan};
fn message(number: &str, text: &str, self_explainatory: Option<&str>) -> MessageClassMessage {
    MessageClassMessage {
        number: number.to_owned(),
        text: (!text.is_empty()).then(|| text.to_owned()),
        self_explainatory: self_explainatory.map(str::to_owned),
        documented: None,
    }
}
fn class(description: &str, messages: Vec<MessageClassMessage>) -> MessageClass {
    MessageClass {
        name: "ZMSG".to_owned(),
        description: description.to_owned(),
        language: "EN".to_owned(),
        master_language: "EN".to_owned(),
        package: None,
        messages,
    }
}
fn rendered(description: &str, rows: &[(&str, &str)]) -> String {
    let messages: Vec<_> = rows
        .iter()
        .map(|(n, t)| message(n, t, Some("false")))
        .collect();
    render(&class(description, messages))
        .unwrap()
        .lines
        .join("\n")
}
fn raw(head: &str, rows: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<abapGit version="v1.0.0" serializer="LCL_OBJECT_MSAG" serializer_version="v1.0.0">
 <asx:abap xmlns:asx="http://www.sap.com/abapxml" version="1.0">
  <asx:values>
   <T100A>
{head}   </T100A>
   <T100>
{rows}   </T100>
  </asx:values>
 </asx:abap>
</abapGit>
"#
    )
}
fn head(arbgb: &str, masterlang: &str, stext: &str) -> String {
    format!(
        "    <ARBGB>{arbgb}</ARBGB>\n    <MASTERLANG>{masterlang}</MASTERLANG>\n    <STEXT>{stext}</STEXT>\n"
    )
}
fn row(sprsl: &str, arbgb: &str, msgnr: &str, text: &str) -> String {
    format!(
        "    <T100>\n     <SPRSL>{sprsl}</SPRSL>\n     <ARBGB>{arbgb}</ARBGB>\n     <MSGNR>{msgnr}</MSGNR>\n     <TEXT>{text}</TEXT>\n    </T100>\n"
    )
}
#[test]
fn a_rendered_file_parses_back_to_an_empty_plan() {
    let live = class(
        "A & B",
        vec![
            message("001", "1 & 2 ä", Some("false")),
            message("002", "Second", Some("true")),
        ],
    );
    let text = render(&live).unwrap().lines.join("\n");
    let file = parse_file(&text, "ZMSG").unwrap();
    assert_eq!(file.master_language, "E");
    assert_eq!(file.description, "A & B");
    assert_eq!(file.messages[0].0, "001");
    assert_eq!(file.messages[0].1, "1 & 2 ä");
    assert_eq!(plan(&file, &live).unwrap(), Plan::default());
    let decorated = "\u{feff}<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<abapGit version=\"v1.0.0\" serializer=\"LCL_OBJECT_MSAG\" serializer_version=\"v1.0.0\">\n <asx:abap xmlns:asx=\"http://www.sap.com/abapxml\" version=\"1.0\">\n  <asx:values>\n   <T100A>\n    <!-- a comment -->\n    <STEXT><![CDATA[A & B]]></STEXT>\n    <MASTERLANG>E</MASTERLANG>\n    <ARBGB>ZMSG</ARBGB>\n   </T100A>\n   <T100>\n    <T100>\n     <TEXT>Second</TEXT>\n     <MSGNR>002</MSGNR>\n     <ARBGB>ZMSG</ARBGB>\n     <SPRSL>E</SPRSL>\n    </T100>\n    <T100>\n     <SPRSL>E</SPRSL>\n     <ARBGB>ZMSG</ARBGB>\n     <MSGNR>001</MSGNR>\n     <TEXT>1 &amp; 2 &#228;</TEXT>\n    </T100>\n   </T100>\n  </asx:values>\n </asx:abap>\n</abapGit>\n";
    let file = parse_file(decorated, "ZMSG").unwrap();
    assert_eq!(file.description, "A & B");
    assert_eq!(file.messages[0].0, "002");
    assert_eq!(file.messages[0].1, "Second");
    assert_eq!(file.messages[1].0, "001");
    assert_eq!(file.messages[1].1, "1 & 2 ä");
    assert_eq!(plan(&file, &live).unwrap(), Plan::default());
    let bare = "<?xml version=\"1.0\"?>\n<abapGit serializer=\"LCL_OBJECT_MSAG\">\n <asx:abap xmlns:asx=\"http://www.sap.com/abapxml\">\n  <asx:values>\n   <T100A>\n    <ARBGB>ZMSG</ARBGB>\n    <MASTERLANG>E</MASTERLANG>\n   </T100A>\n  </asx:values>\n </asx:abap>\n</abapGit>\n";
    let file = parse_file(bare, "ZMSG").unwrap();
    assert_eq!(file.description, "");
    assert!(file.messages.is_empty());
}
#[test]
fn a_file_with_content_the_tool_cannot_hold_is_refused() {
    let good_head = head("ZMSG", "E", "Class text");
    let good_row = row("E", "ZMSG", "001", "First");
    let text = raw(&good_head, &good_row);
    let cuts = [
        "<abapGit serializer=\"LCL_OBJECT_MSAG\"><asx:abap".to_owned(),
        text.replace("</abapGit>", ""),
        text.replace("abapGit", "other"),
        text.replace("LCL_OBJECT_MSAG", "LCL_OBJECT_PROG"),
        text.replace("serializer=\"LCL_OBJECT_MSAG\" ", ""),
        text.replace(
            "<STEXT>Class text</STEXT>",
            "<STEXT>Class text</STEXT><OWNER>x</OWNER>",
        ),
        text.replace("<TEXT>First</TEXT>", "<TEXT>First</TEXT><EXTRA>x</EXTRA>"),
        text.replace(
            "<STEXT>Class text</STEXT>",
            "<STEXT>Class text</STEXT><STEXT>x</STEXT>",
        ),
        text.replace("<TEXT>First</TEXT>", "<TEXT>First</TEXT><TEXT>Again</TEXT>"),
        text.replace("  </asx:values>", "   <T100A/>\n  </asx:values>"),
        text.replace("  </asx:values>", "   <T100/>\n  </asx:values>"),
        raw(&head("ZMSG", "E", "Line&#10;break"), &good_row),
        raw(&good_head, &row("E", "ZMSG", "001", "Line&#13;break")),
        raw(&good_head, &row("E", "ZMSG", "001", "Forbidden&#1;char")),
    ];
    for case in cuts {
        assert!(parse_file(&case, "ZMSG").is_err(), "{case}");
    }
    assert!(parse_file(&text, "ZMSG").is_ok());
}
#[test]
fn a_row_for_another_class_or_language_or_a_bad_number_is_refused() {
    let master = head("ZMSG", "D", "Class text");
    let first = row("D", "ZMSG", "001", "First");
    let cases = [
        raw(&head("ZOTHER", "D", "Class text"), &first),
        raw(&master, &row("D", "ZOTHER", "001", "First")),
        raw(&master, &row("E", "ZMSG", "001", "First")),
        raw(&master, &row("D", "ZMSG", "12", "First")),
        raw(&master, &row("D", "ZMSG", "0001", "First")),
        raw(&master, &format!("{first}{first}")),
        raw(&master, &row("", "ZMSG", "001", "First")),
        raw(&master, &row("D", "ZMSG", "", "First")),
        raw(&master, &row("D", "", "001", "First")),
        raw(&master.replace("<MASTERLANG>D</MASTERLANG>", ""), &first),
        raw(&master.replace("<ARBGB>ZMSG</ARBGB>", ""), &first),
    ];
    for case in cases {
        assert!(parse_file(&case, "ZMSG").is_err(), "{case}");
    }
    assert!(parse_file(&raw(&master, &first), "ZMSG").is_ok());
}
#[test]
fn text_over_73_and_description_over_60_utf16_units_are_refused() {
    let head_text = head("ZMSG", "E", "Class text");
    let at_text = "a".repeat(73);
    let astral_at = "😀".repeat(36);
    let okay = [
        raw(&head_text, &row("E", "ZMSG", "001", &at_text)),
        raw(&head_text, &row("E", "ZMSG", "001", &astral_at)),
        raw(
            &head("ZMSG", "E", &"d".repeat(60)),
            &row("E", "ZMSG", "001", "First"),
        ),
    ];
    for case in okay {
        assert!(parse_file(&case, "ZMSG").is_ok(), "{case}");
    }
    let cases = [
        raw(&head_text, &row("E", "ZMSG", "001", &"a".repeat(74))),
        raw(&head_text, &row("E", "ZMSG", "001", &"😀".repeat(37))),
        raw(
            &head("ZMSG", "E", &"d".repeat(61)),
            &row("E", "ZMSG", "001", "First"),
        ),
        raw(
            &head("ZMSG", "E", &"😀".repeat(31)),
            &row("E", "ZMSG", "001", "First"),
        ),
    ];
    for (index, case) in cases.iter().enumerate() {
        assert!(parse_file(case, "ZMSG").is_err(), "case {index}");
    }
}
#[test]
fn the_plan_lists_added_changed_and_deleted_messages_with_old_texts() {
    let live = class(
        "Old text",
        vec![
            message("003", "Third", Some("false")),
            message("001", "First", Some("false")),
            message("002", "Second", Some("true")),
        ],
    );
    let rows = format!(
        "{}{}{}{}",
        row("E", "ZMSG", "005", "Fifth"),
        row("E", "ZMSG", "002", "Second changed"),
        row("E", "ZMSG", "001", "First"),
        row("E", "ZMSG", "004", "Fourth"),
    );
    let file = parse_file(&raw(&head("ZMSG", "E", "New text"), &rows), "ZMSG").unwrap();
    let plan = plan(&file, &live).unwrap();
    assert_eq!(
        plan.description,
        Some(("Old text".to_owned(), "New text".to_owned()))
    );
    assert_eq!(
        plan.added,
        vec![
            ("004".to_owned(), "Fourth".to_owned()),
            ("005".to_owned(), "Fifth".to_owned()),
        ]
    );
    assert_eq!(
        plan.changed,
        vec![(
            "002".to_owned(),
            "Second".to_owned(),
            "Second changed".to_owned(),
            "true".to_owned(),
        )]
    );
    assert_eq!(plan.deleted, vec![("003".to_owned(), "Third".to_owned())]);
}
#[test]
fn an_empty_text_is_refused_only_on_an_added_or_changed_message() {
    let live = class("Class text", vec![message("001", "First", Some("false"))]);
    let added = rendered("Class text", &[("001", "First"), ("002", "")]);
    let added = parse_file(&added, "ZMSG").unwrap();
    assert!(plan(&added, &live).is_err());
    let changed = rendered("Class text", &[("001", "")]);
    let changed = parse_file(&changed, "ZMSG").unwrap();
    assert!(plan(&changed, &live).is_err());
    let empty = class("Class text", vec![message("001", "", Some("false"))]);
    let same = rendered("Class text", &[("001", "")]);
    let same = parse_file(&same, "ZMSG").unwrap();
    assert_eq!(plan(&same, &empty).unwrap(), Plan::default());
}
#[test]
fn a_file_in_another_master_language_is_refused() {
    let live = class("Class text", vec![message("001", "First", Some("false"))]);
    let file = raw(
        &head("ZMSG", "D", "Class text"),
        &row("D", "ZMSG", "001", "First"),
    );
    let file = parse_file(&file, "ZMSG").unwrap();
    let error = plan(&file, &live).unwrap_err();
    assert!(error.contains("MASTERLANG"), "{error}");
    let mut german = live.clone();
    german.master_language = "DE".to_owned();
    assert_eq!(plan(&file, &german).unwrap(), Plan::default());
    let mut unknown = live;
    unknown.master_language = "XX".to_owned();
    assert!(plan(&file, &unknown).is_err());
}
#[test]
fn a_changed_message_without_selfexplainatory_is_refused() {
    let file = rendered("Class text", &[("001", "Changed")]);
    let file = parse_file(&file, "ZMSG").unwrap();
    let flags: [Option<&str>; 2] = [None, Some("yes")];
    for flag in flags {
        let live = class("Class text", vec![message("001", "First", flag)]);
        assert!(plan(&file, &live).is_err(), "{flag:?}");
    }
    let live = class("Class text", vec![message("001", "First", Some("false"))]);
    assert_eq!(plan(&file, &live).unwrap().changed[0].3, "false");
    let same = rendered("Class text", &[("001", "First")]);
    let same = parse_file(&same, "ZMSG").unwrap();
    let live = class("Class text", vec![message("001", "First", None)]);
    assert_eq!(plan(&same, &live).unwrap(), Plan::default());
}
#[test]
fn a_reply_with_selfexplainatory_and_documented_both_true_is_refused() {
    let reply = r#"<mc:messageClass xmlns:mc="http://www.sap.com/adt/MessageClass" xmlns:adtcore="http://www.sap.com/adt/core" adtcore:name="ZMSG" adtcore:description="Class text" adtcore:language="EN" adtcore:masterLanguage="EN"><mc:messages mc:msgno="001" mc:msgtext="First" mc:selfexplainatory="true" mc:documented="true"/></mc:messageClass>"#;
    let live = parse_message_class(reply).unwrap();
    assert_eq!(live.messages[0].self_explainatory.as_deref(), Some("true"));
    assert_eq!(live.messages[0].documented.as_deref(), Some("true"));
    let file = rendered("Class text", &[("001", "First")]);
    let file = parse_file(&file, "ZMSG").unwrap();
    let error = plan(&file, &live).unwrap_err();
    assert!(error.contains("both flags"), "{error}");
    let allowed = reply.replace(
        "mc:selfexplainatory=\"true\"",
        "mc:selfexplainatory=\"false\"",
    );
    let live = parse_message_class(&allowed).unwrap();
    assert_eq!(plan(&file, &live).unwrap(), Plan::default());
}
#[test]
fn a_trailing_blank_is_refused_only_on_an_added_or_changed_text() {
    let live = class("Class ", vec![message("001", "Text ", Some("false"))]);
    let unchanged = rendered("Class ", &[("001", "Text ")]);
    let unchanged = parse_file(&unchanged, "ZMSG").unwrap();
    assert_eq!(plan(&unchanged, &live).unwrap(), Plan::default());
    let added = rendered("Class ", &[("001", "Text "), ("002", "New ")]);
    let added = parse_file(&added, "ZMSG").unwrap();
    assert!(plan(&added, &live).is_err());
    let blanks = rendered("Class ", &[("001", "Text "), ("002", "   ")]);
    let blanks = parse_file(&blanks, "ZMSG").unwrap();
    assert!(plan(&blanks, &live).is_err());
    let changed = rendered("Class ", &[("001", "Other ")]);
    let changed = parse_file(&changed, "ZMSG").unwrap();
    assert!(plan(&changed, &live).is_err());
    let description = rendered("Other ", &[("001", "Text ")]);
    let description = parse_file(&description, "ZMSG").unwrap();
    assert!(plan(&description, &live).is_err());
    let trimmed = rendered("Class ", &[("001", "Text")]);
    let trimmed = parse_file(&trimmed, "ZMSG").unwrap();
    assert_eq!(plan(&trimmed, &live).unwrap().changed.len(), 1);
}
#[test]
fn a_live_class_that_does_not_render_stops_the_plan() {
    let file = rendered("Class text", &[("001", "First")]);
    let file = parse_file(&file, "ZMSG").unwrap();
    let cases = [
        (
            class("Class text", vec![message("12", "Short", Some("false"))]),
            "3 digits",
        ),
        (
            class(
                "Class text",
                vec![
                    message("001", "First", Some("false")),
                    message("001", "Again", Some("false")),
                ],
            ),
            "more than once",
        ),
    ];
    for (live, fragment) in cases {
        let error = plan(&file, &live).unwrap_err();
        assert!(error.contains(fragment), "{fragment}: {error}");
    }
}
#[test]
fn plan_errors_name_the_blank_the_flag_and_both_languages() {
    let live = class("Class text", vec![message("002", "Old", Some("false"))]);
    let file = parse_file(
        &rendered("Class text", &[("002", "Old"), ("003", "")]),
        "ZMSG",
    )
    .unwrap();
    assert_eq!(
        plan(&file, &live).unwrap_err(),
        "added 003 has an empty text"
    );
    let file = parse_file(&rendered("Class text", &[("002", "")]), "ZMSG").unwrap();
    assert_eq!(
        plan(&file, &live).unwrap_err(),
        "changed 002 has an empty text"
    );
    let file = parse_file(
        &rendered("Class text", &[("002", "Old"), ("003", "New ")]),
        "ZMSG",
    )
    .unwrap();
    assert_eq!(
        plan(&file, &live).unwrap_err(),
        "added 003 has a text that ends with a blank"
    );
    let file = parse_file(&rendered("Class text", &[("002", "New ")]), "ZMSG").unwrap();
    assert_eq!(
        plan(&file, &live).unwrap_err(),
        "changed 002 has a text that ends with a blank"
    );
    let changed = rendered("Class text", &[("002", "New")]);
    let file = parse_file(&changed, "ZMSG").unwrap();
    let live = class("Class text", vec![message("002", "Old", Some("yes"))]);
    assert_eq!(
        plan(&file, &live).unwrap_err(),
        "live message 002: selfexplainatory is \"yes\", not \"true\" or \"false\""
    );
    let live = class("Class text", vec![message("002", "Old", None)]);
    assert_eq!(
        plan(&file, &live).unwrap_err(),
        "live message 002: selfexplainatory is missing, not \"true\" or \"false\""
    );
    let live = class("Class text", vec![message("002", "Old", Some("false"))]);
    let file = parse_file(
        &raw(
            &head("ZMSG", "D", "Class text"),
            &row("D", "ZMSG", "002", "Old"),
        ),
        "ZMSG",
    )
    .unwrap();
    assert_eq!(
        plan(&file, &live).unwrap_err(),
        "MASTERLANG \"D\" does not match the live master language \"EN\" (key E)"
    );
}
