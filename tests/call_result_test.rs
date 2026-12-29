//! `operation::call_result` on hand-built descriptions and results: the text and warnings it gives.
//! No transport, no disk.

use AbapType::{Char, Int4, Packed, Raw, Structure, Table, XString};
use Direction::{Changing, Export, Import, Tables};
use abapreach::operation::call_args::typed_call;
use abapreach::operation::call_result::call_result;
use abapreach::transport::rfc::{
    AbapType, Direction, FieldType, TypedFunction, TypedParameter, TypedResult, TypedValue,
};

fn f(name: &str, abap_type: AbapType, length: u32) -> FieldType {
    FieldType {
        name: name.to_owned(),
        abap_type,
        length,
        decimals: 0,
    }
}

fn p(name: &str, direction: Direction, abap_type: AbapType, length: u32) -> TypedParameter {
    TypedParameter {
        name: name.to_owned(),
        direction,
        abap_type,
        length,
        decimals: 0,
        optional: true,
        fields: Vec::new(),
    }
}

fn wf(parameter: TypedParameter, fields: Vec<FieldType>) -> TypedParameter {
    TypedParameter {
        fields,
        ..parameter
    }
}

fn func(parameters: Vec<TypedParameter>) -> TypedFunction {
    TypedFunction {
        name: "YTEST".to_owned(),
        parameters,
    }
}

fn entries(items: Vec<(&str, TypedValue)>) -> Vec<(String, TypedValue)> {
    items
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value))
        .collect()
}

fn typed_result(items: Vec<(&str, TypedValue)>) -> TypedResult {
    TypedResult {
        outputs: entries(items),
    }
}

fn text(value: &str) -> TypedValue {
    TypedValue::Text(value.to_owned())
}

fn bytes(value: &[u8]) -> TypedValue {
    TypedValue::Bytes(value.to_vec())
}

fn structure(items: Vec<(&str, TypedValue)>) -> TypedValue {
    TypedValue::Structure(entries(items))
}

fn rows(items: Vec<Vec<(&str, TypedValue)>>) -> TypedValue {
    TypedValue::Table(items.into_iter().map(entries).collect())
}

#[test]
fn outputs_are_written_under_their_section_in_description_order() {
    let desc = func(vec![
        p("EV_COUNT", Export, Int4, 4),
        p("IV_IN", Import, Char, 4),
        wf(
            p("CS_HEADER", Changing, Structure, 8),
            vec![f("NAME", Char, 1), f("HASH", Raw, 2)],
        ),
        p("CV_FLAG", Changing, Char, 1),
        wf(
            p("ET_ROWS", Tables, Table, 8),
            vec![f("NAME", Char, 1), f("CODE", Char, 2)],
        ),
        p("OV_OTHER", Direction::Other(1), Char, 4),
    ]);
    let result = typed_result(vec![
        (
            "ET_ROWS",
            rows(vec![
                vec![("CODE", text("01")), ("NAME", text("B"))],
                vec![("NAME", text("C")), ("CODE", text("02"))],
            ]),
        ),
        ("EV_EXTRA", text("ignored")),
        ("CV_FLAG", text("F")),
        (
            "CS_HEADER",
            structure(vec![("HASH", bytes(&[0x0a, 0xff])), ("NAME", text("A"))]),
        ),
        ("EV_COUNT", text("3")),
    ]);
    let out = call_result(&desc, &result, 10, 10_000).unwrap();
    assert_eq!(
        out.json,
        r#"{"EXPORTING":{"EV_COUNT":"3"},"CHANGING":{"CS_HEADER":{"NAME":"A","HASH":"0AFF"},"CV_FLAG":"F"},"TABLES":{"ET_ROWS":[{"NAME":"B","CODE":"01"},{"NAME":"C","CODE":"02"}]}}"#
    );
    assert!(out.warnings.is_empty());
}

#[test]
fn numbers_stay_text_and_bytes_are_hex() {
    let desc = func(vec![
        p("EV_PACKED", Export, Packed, 8),
        p("EV_RAW", Export, Raw, 2),
        p("EV_XSTRING", Export, XString, 0),
    ]);
    let result = typed_result(vec![
        ("EV_PACKED", text("12.340")),
        ("EV_RAW", bytes(&[0x0a, 0xff])),
        ("EV_XSTRING", bytes(&[0x00, 0x0f, 0xa0])),
    ]);
    let out = call_result(&desc, &result, 10, 10_000).unwrap();
    assert_eq!(
        out.json,
        r#"{"EXPORTING":{"EV_PACKED":"12.340","EV_RAW":"0AFF","EV_XSTRING":"000FA0"}}"#
    );
}

#[test]
fn a_control_character_is_escaped_and_reads_back() {
    let desc = func(vec![wf(
        p("CV_TEXT", Changing, Structure, 80),
        vec![f("FI\u{007f}ELD", Char, 80)],
    )]);
    let value = "a\u{0007}b\u{007f}\u{009b}c";
    let result = typed_result(vec![(
        "CV_TEXT",
        structure(vec![("FI\u{007f}ELD", text(value))]),
    )]);
    let out = call_result(&desc, &result, 10, 10_000).unwrap();
    assert!(!out.json.chars().any(char::is_control), "{}", out.json);
    assert!(out.json.contains("\\u007f"), "{}", out.json);
    assert!(out.json.contains("\\u009b"), "{}", out.json);
    let call = typed_call(&desc, out.json.as_bytes()).unwrap();
    assert_eq!(
        call.inputs,
        vec![(
            "CV_TEXT".to_owned(),
            structure(vec![("FI\u{007f}ELD", text(value))]),
        )]
    );
}

#[test]
fn the_changing_and_tables_members_are_accepted_as_arguments() {
    let desc = func(vec![
        wf(
            p("CS_HEADER", Changing, Structure, 8),
            vec![f("NAME", Char, 4), f("HASH", Raw, 2)],
        ),
        wf(p("ET_ROWS", Tables, Table, 8), vec![f("LINE", Char, 4)]),
    ]);
    let result = typed_result(vec![
        (
            "ET_ROWS",
            rows(vec![vec![("LINE", text("r1"))], vec![("LINE", text("r2"))]]),
        ),
        (
            "CS_HEADER",
            structure(vec![("HASH", bytes(&[0x0a, 0xff])), ("NAME", text("A"))]),
        ),
    ]);
    let out = call_result(&desc, &result, 10, 10_000).unwrap();
    let call = typed_call(&desc, out.json.as_bytes()).unwrap();
    assert_eq!(
        call.inputs,
        vec![
            (
                "CS_HEADER".to_owned(),
                structure(vec![("NAME", text("A")), ("HASH", bytes(&[0x0a, 0xff]))]),
            ),
            (
                "ET_ROWS".to_owned(),
                rows(vec![vec![("LINE", text("r1"))], vec![("LINE", text("r2"))]]),
            ),
        ]
    );
}

#[test]
fn a_table_over_the_row_limit_is_cut_with_one_warning() {
    let desc = func(vec![wf(
        p("IT_ROWS", Tables, Table, 8),
        vec![f("LINE", Char, 4)],
    )]);
    let row = |value: &str| vec![("LINE", text(value))];
    let result = typed_result(vec![("IT_ROWS", rows(vec![row("a"), row("b"), row("c")]))]);
    let out = call_result(&desc, &result, 2, 10_000).unwrap();
    assert_eq!(
        out.json,
        r#"{"TABLES":{"IT_ROWS":[{"LINE":"a"},{"LINE":"b"}]}}"#
    );
    assert_eq!(
        out.warnings.join("|"),
        "W: table IT_ROWS: 1 rows left out by the row limit"
    );
    let bad = typed_result(vec![("IT_ROWS", rows(vec![row("a"), row("b"), vec![]]))]);
    let error = call_result(&desc, &bad, 2, 10_000).unwrap_err();
    assert!(
        error.contains("IT_ROWS") && error.contains("LINE") && error.contains("row 3"),
        "{error}"
    );
}

#[test]
fn the_byte_limit_cuts_whole_rows_and_the_text_stays_valid_json() {
    let desc = func(vec![wf(
        p("ET_ROWS", Tables, Table, 8),
        vec![f("LINE", Char, 4)],
    )]);
    let row = |value: &str| vec![("LINE", text(value))];
    let result = typed_result(vec![("ET_ROWS", rows(vec![row("A"), row("B"), row("C")]))]);
    let one_row = r#"{"TABLES":{"ET_ROWS":[{"LINE":"A"}]}}"#;
    let cut = call_result(&desc, &result, 10, one_row.len()).unwrap();
    assert_eq!(cut.json, one_row);
    assert_eq!(
        cut.warnings.join("|"),
        "W: table ET_ROWS: 2 rows left out by the byte limit"
    );
    assert!(serde_json::from_str::<serde_json::Value>(&cut.json).is_ok());
    let none = call_result(&desc, &result, 10, 0).unwrap();
    assert_eq!(none.json, r#"{"TABLES":{"ET_ROWS":[]}}"#);
    assert_eq!(
        none.warnings.join("|"),
        "W: table ET_ROWS: 3 rows left out by the byte limit"
    );
    assert!(serde_json::from_str::<serde_json::Value>(&none.json).is_ok());
}

#[test]
fn a_missing_output_is_an_error() {
    let desc = func(vec![
        p("EV_COUNT", Export, Int4, 4),
        p("EV_NAME", Export, Char, 4),
    ]);
    let result = typed_result(vec![("EV_COUNT", text("3"))]);
    let error = call_result(&desc, &result, 10, 10_000).unwrap_err();
    assert!(error.contains("EV_NAME"), "{error}");
}

#[test]
fn an_output_of_another_shape_is_an_error() {
    let scalar = func(vec![p("EV_TEXT", Export, Char, 4)]);
    let error = call_result(
        &scalar,
        &typed_result(vec![("EV_TEXT", structure(vec![]))]),
        10,
        10_000,
    )
    .unwrap_err();
    assert!(error.contains("EV_TEXT"), "{error}");
    let table = func(vec![wf(
        p("ET_ROWS", Tables, Table, 8),
        vec![f("LINE", Char, 4), f("CODE", Char, 2)],
    )]);
    let missing = typed_result(vec![(
        "ET_ROWS",
        rows(vec![
            vec![("LINE", text("a")), ("CODE", text("01"))],
            vec![("LINE", text("b"))],
        ]),
    )]);
    let error = call_result(&table, &missing, 10, 10_000).unwrap_err();
    assert!(
        error.contains("ET_ROWS") && error.contains("CODE") && error.contains("row 2"),
        "{error}"
    );
    let extra = typed_result(vec![(
        "ET_ROWS",
        rows(vec![vec![
            ("LINE", text("a")),
            ("CODE", text("01")),
            ("MORE", text("x")),
        ]]),
    )]);
    let error = call_result(&table, &extra, 10, 10_000).unwrap_err();
    assert!(
        error.contains("ET_ROWS") && error.contains("MORE") && error.contains("row 1"),
        "{error}"
    );
}

#[test]
fn no_error_prints_a_value() {
    let scalar = func(vec![p("EV_RAW", Export, Raw, 8)]);
    let error = call_result(
        &scalar,
        &typed_result(vec![("EV_RAW", text("SECRETVALUE"))]),
        10,
        10_000,
    )
    .unwrap_err();
    assert!(!error.contains("SECRETVALUE"), "{error}");
    let header = func(vec![wf(
        p("ES_HEADER", Export, Structure, 16),
        vec![f("NAME", Char, 4), f("MISSING", Char, 4)],
    )]);
    let missing = typed_result(vec![(
        "ES_HEADER",
        structure(vec![("NAME", text("SECRETVALUE"))]),
    )]);
    let error = call_result(&header, &missing, 10, 10_000).unwrap_err();
    assert!(error.contains("MISSING"), "{error}");
    assert!(!error.contains("SECRETVALUE"), "{error}");
}
