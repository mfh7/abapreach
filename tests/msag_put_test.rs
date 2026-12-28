//! The PUT body of a message class deploy: the class shape, the message groups, the order of a
//! changed message without a `T100U` row, escaping and the missing package refusal.

use abapreach::adt::{MessageClass, MessageClassMessage, parse_message_class};
use abapreach::operation::msag_plan::Plan;
use abapreach::operation::msag_put::{create_body, put_body};
use std::collections::BTreeSet;

fn message(
    number: &str,
    text: &str,
    self_explainatory: &str,
    documented: Option<&str>,
) -> MessageClassMessage {
    MessageClassMessage {
        number: number.to_owned(),
        text: Some(text.to_owned()),
        self_explainatory: Some(self_explainatory.to_owned()),
        documented: documented.map(str::to_owned),
    }
}

fn live(
    package: Option<&str>,
    description: &str,
    messages: Vec<MessageClassMessage>,
) -> MessageClass {
    MessageClass {
        name: "ZMSG".to_owned(),
        description: description.to_owned(),
        language: "DE".to_owned(),
        master_language: "EN".to_owned(),
        package: package.map(str::to_owned),
        messages,
    }
}

#[test]
fn the_create_body_is_an_empty_class_in_its_package() {
    let body = create_body("zmsg", "A & B \"C\"", " de", "zpkg").unwrap();
    let parsed = parse_message_class(&body).unwrap();

    assert!(body.contains(r#"adtcore:type="MSAG/N""#), "{body}");
    assert_eq!(parsed.name, "ZMSG");
    assert_eq!(parsed.description, "A & B \"C\"");
    assert_eq!(parsed.language, "DE");
    assert_eq!(parsed.master_language, "DE");
    assert_eq!(parsed.package.as_deref(), Some("ZPKG"));
    assert!(parsed.messages.is_empty(), "{body}");
    assert!(!body.contains("responsible"), "{body}");
}

#[test]
fn the_create_body_refuses_a_bad_name_description_or_language() {
    for (name, expected) in [
        (
            "/NS/ZMSG",
            "a namespaced MSAG name is not supported yet: /NS/ZMSG",
        ),
        ("SMSG", "write and delete accept only Z and Y names: SMSG"),
        (
            "Z12345678901234567890",
            "a MSAG name has 1 to 20 characters",
        ),
    ] {
        let error = create_body(name, "A description", "EN", "ZPKG").unwrap_err();

        assert_eq!(error, expected);
    }

    let blank = create_body("ZMSG", "   ", "EN", "ZPKG").unwrap_err();
    assert_eq!(blank, "the description is empty");

    let full = create_body("ZMSG", &"a".repeat(60), "EN", "ZPKG").unwrap();
    assert!(parse_message_class(&full).is_ok());

    let too_long = create_body("ZMSG", &format!("{}😀", "a".repeat(59)), "EN", "ZPKG").unwrap_err();
    assert_eq!(too_long, "description over 60 UTF-16 units");

    let line_break = create_body("ZMSG", "line\nbreak", "EN", "ZPKG").unwrap_err();
    assert_eq!(
        line_break,
        "the description holds a line break or a character XML 1.0 does not allow: U+000A"
    );

    let language = create_body("ZMSG", "A description", "XX", "ZPKG").unwrap_err();
    assert_eq!(language, "language \"XX\" is not a known SAP language code");
}

#[test]
fn the_put_body_names_the_class_and_carries_only_the_new_changed_and_deleted_messages() {
    let live = live(
        Some("ZPKG"),
        "Old description",
        vec![
            message("001", "Unchanged", "false", None),
            message("002", "Old two", "true", Some("false")),
            message("003", "Old three", "false", None),
            message("004", "To delete", "false", None),
        ],
    );
    let plan = Plan {
        description: Some(("Old description".to_owned(), "New description".to_owned())),
        added: vec![("005".to_owned(), "New five".to_owned())],
        changed: vec![
            (
                "002".to_owned(),
                "Old two".to_owned(),
                "New two".to_owned(),
                "true".to_owned(),
            ),
            (
                "003".to_owned(),
                "Old three".to_owned(),
                "New three".to_owned(),
                "false".to_owned(),
            ),
        ],
        deleted: vec![("004".to_owned(), "To delete".to_owned())],
    };

    let body = put_body(&live, &plan, &BTreeSet::new()).unwrap();
    let parsed = parse_message_class(&body).unwrap();

    assert!(body.contains(r#"adtcore:type="MSAG/N""#), "{body}");
    assert_eq!(parsed.name, "ZMSG");
    assert_eq!(parsed.description, "New description");
    assert_eq!(parsed.language, "EN");
    assert_eq!(parsed.master_language, "EN");
    assert_eq!(parsed.package.as_deref(), Some("ZPKG"));
    assert_eq!(
        parsed.messages,
        vec![
            message("002", "New two", "true", Some("false")),
            message("003", "New three", "false", None),
            message("005", "New five", "false", Some("false")),
        ]
    );
    assert!(
        body.contains(r#"<mc:deletedmessages mc:msgno="004"/>"#),
        "{body}"
    );
    assert!(!body.contains(r#"mc:msgno="001""#), "{body}");
    assert!(!body.contains("Unchanged"), "{body}");
}

#[test]
fn the_put_body_lists_changed_messages_without_a_t100u_row_first() {
    let live = live(
        Some("ZPKG"),
        "Class text",
        vec![
            message("001", "One", "false", None),
            message("002", "Two", "false", None),
            message("003", "Three", "false", None),
        ],
    );
    let plan = Plan {
        description: None,
        added: vec![("004".to_owned(), "Four".to_owned())],
        changed: vec![
            (
                "002".to_owned(),
                "Two".to_owned(),
                "New two".to_owned(),
                "false".to_owned(),
            ),
            (
                "003".to_owned(),
                "Three".to_owned(),
                "New three".to_owned(),
                "false".to_owned(),
            ),
            (
                "001".to_owned(),
                "One".to_owned(),
                "New one".to_owned(),
                "false".to_owned(),
            ),
        ],
        deleted: Vec::new(),
    };
    let without_t100u = BTreeSet::from(["003".to_owned()]);

    let body = put_body(&live, &plan, &without_t100u).unwrap();
    let parsed = parse_message_class(&body).unwrap();
    let numbers: Vec<&str> = parsed
        .messages
        .iter()
        .map(|message| message.number.as_str())
        .collect();

    assert_eq!(numbers, ["003", "001", "002", "004"]);
}

#[test]
fn the_put_body_escapes_markup_quotes_and_a_tab() {
    let description = "A & B <C> \"D\" 'E'";
    let changed_text = "Tab\there & <tag> \"quotes\" 'single'";
    let added_text = "New & <added>";
    let live = live(
        Some("ZPKG"),
        description,
        vec![message("001", "Old", "false", Some("false"))],
    );
    let plan = Plan {
        description: None,
        added: vec![("002".to_owned(), added_text.to_owned())],
        changed: vec![(
            "001".to_owned(),
            "Old".to_owned(),
            changed_text.to_owned(),
            "false".to_owned(),
        )],
        deleted: Vec::new(),
    };

    let body = put_body(&live, &plan, &BTreeSet::new()).unwrap();
    let parsed = parse_message_class(&body).unwrap();

    assert!(body.contains("&#9;"), "{body}");
    assert!(!body.contains('\t'), "{body}");
    assert_eq!(parsed.description, description);
    assert_eq!(parsed.messages[0].text.as_deref(), Some(changed_text));
    assert_eq!(parsed.messages[1].text.as_deref(), Some(added_text));
}

#[test]
fn a_put_body_without_a_package_name_is_refused() {
    for package in [None, Some("")] {
        let live = live(package, "Class text", Vec::new());
        let error = put_body(&live, &Plan::default(), &BTreeSet::new()).unwrap_err();

        assert!(error.contains("ZMSG"), "{error}");
        assert!(error.contains("the read reply names no package"), "{error}");
    }
}
