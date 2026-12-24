//! The message class reply parser and the abapGit file renderer: the file shape, the one-character
//! language keys, escaping and the errors that stop a render.

use abapreach::adt::parse_message_class;
use abapreach::hash::source_hash;
use abapreach::operation::msag::render;

fn reply(language: &str, master_language: &str, description: &str, messages: &str) -> String {
    format!(
        r#"<mc:messageClass xmlns:mc="http://www.sap.com/adt/MessageClass" xmlns:adtcore="http://www.sap.com/adt/core" adtcore:name="ZMSG" adtcore:description="{description}" adtcore:language="{language}" adtcore:masterLanguage="{master_language}">{messages}</mc:messageClass>"#
    )
}

fn message(number: &str, text: Option<&str>) -> String {
    match text {
        Some(text) => format!(r#"<mc:messages mc:msgno="{number}" mc:msgtext="{text}"/>"#),
        None => format!(r#"<mc:messages mc:msgno="{number}"/>"#),
    }
}

#[test]
fn a_reply_renders_the_abapgit_file_without_bom_sorted_by_number_with_one_char_keys() {
    let messages = [
        message("003", Some("Third")),
        message("001", Some("First")),
        message("002", Some("Second")),
    ]
    .join("");
    let xml = reply("EN", "DE", "Class text", &messages);
    let class = parse_message_class(&xml).unwrap();

    assert_eq!(class.name, "ZMSG");
    assert_eq!(class.description, "Class text");
    assert_eq!(class.language, "EN");
    assert_eq!(class.master_language, "DE");
    assert_eq!(class.messages.len(), 3);

    let file = render(&class).unwrap();

    assert!(!file.lines[0].starts_with('\u{feff}'));

    let expected = [
        r#"<?xml version="1.0" encoding="utf-8"?>"#,
        r#"<abapGit version="v1.0.0" serializer="LCL_OBJECT_MSAG" serializer_version="v1.0.0">"#,
        r#" <asx:abap xmlns:asx="http://www.sap.com/abapxml" version="1.0">"#,
        "  <asx:values>",
        "   <T100A>",
        "    <ARBGB>ZMSG</ARBGB>",
        "    <MASTERLANG>D</MASTERLANG>",
        "    <STEXT>Class text</STEXT>",
        "   </T100A>",
        "   <T100>",
        "    <T100>",
        "     <SPRSL>D</SPRSL>",
        "     <ARBGB>ZMSG</ARBGB>",
        "     <MSGNR>001</MSGNR>",
        "     <TEXT>First</TEXT>",
        "    </T100>",
        "    <T100>",
        "     <SPRSL>D</SPRSL>",
        "     <ARBGB>ZMSG</ARBGB>",
        "     <MSGNR>002</MSGNR>",
        "     <TEXT>Second</TEXT>",
        "    </T100>",
        "    <T100>",
        "     <SPRSL>D</SPRSL>",
        "     <ARBGB>ZMSG</ARBGB>",
        "     <MSGNR>003</MSGNR>",
        "     <TEXT>Third</TEXT>",
        "    </T100>",
        "   </T100>",
        "  </asx:values>",
        " </asx:abap>",
        "</abapGit>",
    ];

    assert_eq!(file.lines, expected);
    assert_eq!(file.hash, source_hash(&file.lines));
    assert_eq!(file.hash, source_hash(&expected.map(str::to_owned)));
}

#[test]
fn an_omitted_text_and_a_class_without_messages_are_valid() {
    let with_message = reply("EN", "EN", "Class text", &message("000", None));
    let file = render(&parse_message_class(&with_message).unwrap()).unwrap();

    assert!(
        file.lines.contains(&"     <TEXT/>".to_owned()),
        "{:?}",
        file.lines
    );

    let without_messages = reply("EN", "EN", "Class text", "");
    let file = render(&parse_message_class(&without_messages).unwrap()).unwrap();

    assert!(
        file.lines.contains(&"   <T100/>".to_owned()),
        "{:?}",
        file.lines
    );
    assert!(!file.lines.contains(&"   <T100>".to_owned()));
}

#[test]
fn markup_characters_are_escaped_once() {
    let messages = format!(
        "{}{}",
        message("001", Some("1 &amp; 2 &lt;3&gt;")),
        message("002", Some("say &quot;hi&quot; &amp; &apos;bye&apos;")),
    );
    let xml = reply("EN", "EN", "A &amp; B &lt;C&gt;", &messages);
    let file = render(&parse_message_class(&xml).unwrap()).unwrap();

    assert!(
        file.lines
            .contains(&"    <STEXT>A &amp; B &lt;C&gt;</STEXT>".to_owned()),
        "{:?}",
        file.lines
    );
    assert!(
        file.lines
            .contains(&"     <TEXT>1 &amp; 2 &lt;3&gt;</TEXT>".to_owned()),
        "{:?}",
        file.lines
    );
    assert!(
        file.lines
            .contains(&r#"     <TEXT>say "hi" &amp; 'bye'</TEXT>"#.to_owned()),
        "{:?}",
        file.lines
    );
}

#[test]
fn a_line_break_or_forbidden_character_stops_the_render() {
    let cases = [
        reply("EN", "EN", "Line&#10;break", &message("001", Some("Text"))),
        reply(
            "EN",
            "EN",
            "Class text",
            &message("001", Some("Line&#13;break")),
        ),
        reply(
            "EN",
            "EN",
            "Class text",
            &message("001", Some("Forbidden&#1;char")),
        ),
    ];

    for xml in cases {
        let class = parse_message_class(&xml).unwrap();

        assert!(render(&class).is_err(), "{xml}");
    }
}

#[test]
fn a_duplicate_or_non_three_digit_number_stops() {
    let cases = [
        reply(
            "EN",
            "EN",
            "Class text",
            &format!(
                "{}{}",
                message("001", Some("First")),
                message("001", Some("Again"))
            ),
        ),
        reply("EN", "EN", "Class text", &message("12", Some("Short"))),
        reply("EN", "EN", "Class text", &message("0001", Some("Long"))),
    ];

    for xml in cases {
        let class = parse_message_class(&xml).unwrap();

        assert!(render(&class).is_err(), "{xml}");
    }
}

#[test]
fn an_unknown_language_code_stops_and_names_the_code() {
    for (language, master_language, code) in [("EN", "XX", "XX"), ("YY", "EN", "YY")] {
        let xml = reply(language, master_language, "Class text", "");
        let class = parse_message_class(&xml).unwrap();
        let error = render(&class).unwrap_err();

        assert!(error.contains(code), "{error}");
    }
}

#[test]
fn a_reply_cut_before_the_root_closes_is_an_error() {
    let cut = format!(
        r#"<mc:messageClass xmlns:mc="http://www.sap.com/adt/MessageClass" xmlns:adtcore="http://www.sap.com/adt/core" adtcore:name="ZMSG" adtcore:description="Class text" adtcore:language="EN" adtcore:masterLanguage="EN">{}"#,
        message("001", Some("First"))
    );
    let error = parse_message_class(&cut).unwrap_err();

    assert!(error.contains("not closed"), "{error}");

    let closed = r#"<mc:messageClass xmlns:mc="http://www.sap.com/adt/MessageClass" xmlns:adtcore="http://www.sap.com/adt/core" adtcore:name="ZMSG" adtcore:description="Class text" adtcore:language="EN" adtcore:masterLanguage="EN"/>"#;

    assert!(parse_message_class(closed).is_ok());
}
