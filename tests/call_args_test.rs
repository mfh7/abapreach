//! `operation::call_args` on hand-built descriptions and argument bytes: the typed call it builds
//! and every refusal. No transport, no disk.

use AbapType::{Char, Int4, Other as OtherType, Packed, Raw, Structure, Table, XString};
use Direction::{Changing, Export, Import, Tables};
use abapreach::operation::call_args::typed_call;
use abapreach::transport::rfc::{
    AbapType, Direction, FieldType, MAX_CALL_ROWS, TypedFunction, TypedParameter, TypedValue,
};

fn f(name: &str, abap_type: AbapType, length: u32) -> FieldType {
    FieldType {
        name: name.to_owned(),
        abap_type,
        length,
        decimals: 0,
    }
}

fn p(
    name: &str,
    direction: Direction,
    abap_type: AbapType,
    length: u32,
    fields: Vec<FieldType>,
) -> TypedParameter {
    TypedParameter {
        name: name.to_owned(),
        direction,
        abap_type,
        length,
        decimals: 0,
        optional: true,
        fields,
    }
}

fn req(parameter: TypedParameter) -> TypedParameter {
    TypedParameter {
        optional: false,
        ..parameter
    }
}

fn func(parameters: Vec<TypedParameter>) -> TypedFunction {
    TypedFunction {
        name: "YTEST".to_owned(),
        parameters,
    }
}

fn text(value: &str) -> TypedValue {
    TypedValue::Text(value.to_owned())
}

fn refuse(desc: &TypedFunction, arguments: &[u8], needle: &str) -> String {
    let error = typed_call(desc, arguments).unwrap_err();
    assert!(error.contains(needle), "{needle}: {error}");
    error
}

#[test]
fn a_filled_file_becomes_a_typed_call() {
    let mut desc = func(vec![
        req(p("IV_TEXT", Import, Char, 5, vec![])),
        p("IV_COUNT", Import, Int4, 4, vec![]),
        p("CV_CHANGE", Changing, Char, 4, vec![]),
        p(
            "IT_ITEMS",
            Tables,
            Table,
            10,
            vec![f("LINE", Char, 4), f("BIN", Raw, 2)],
        ),
        p(
            "EV_HEADER",
            Export,
            Structure,
            10,
            vec![f("NAME", Char, 5), f("COUNT", Int4, 4)],
        ),
    ]);
    desc.name = "YTEST_FILLED".to_owned();
    let arguments = br#"{
        "TABLES": {"IT_ITEMS": [{"BIN": "0aFF", "LINE": "row1"}, {"LINE": "row2"}]},
        "CHANGING": {"CV_CHANGE": "chg"},
        "IMPORTING": {"IV_COUNT": 42, "IV_TEXT": "hello"}
    }"#;
    let call = typed_call(&desc, arguments).unwrap();
    assert_eq!(call.function, "YTEST_FILLED");
    assert_eq!(call.outputs, ["CV_CHANGE", "IT_ITEMS", "EV_HEADER"]);
    assert_eq!(call.inputs[0], ("IV_TEXT".to_owned(), text("hello")));
    assert_eq!(call.inputs[1], ("IV_COUNT".to_owned(), text("42")));
    assert_eq!(call.inputs[2], ("CV_CHANGE".to_owned(), text("chg")));
    let rows = vec![
        vec![
            ("LINE".to_owned(), text("row1")),
            ("BIN".to_owned(), TypedValue::Bytes(vec![10, 255])),
        ],
        vec![("LINE".to_owned(), text("row2"))],
    ];
    assert_eq!(
        call.inputs[3],
        ("IT_ITEMS".to_owned(), TypedValue::Table(rows))
    );
    let bare = func(vec![p("IV_OPTIONAL", Import, Char, 4, vec![])]);
    let call = typed_call(&bare, b"{}").unwrap();
    assert_eq!(call.function, "YTEST");
    assert!(call.inputs.is_empty() && call.outputs.is_empty());
}

#[test]
fn a_key_other_than_the_three_sections_is_refused() {
    let desc = func(vec![p("IV_TEXT", Import, Char, 4, vec![])]);
    for key in ["EXPORTING", "importing", "OTHER"] {
        let arguments = format!(r#"{{"{key}": {{}}}}"#);
        refuse(&desc, arguments.as_bytes(), key);
    }
}

#[test]
fn a_repeated_key_is_refused() {
    let desc = func(vec![
        p("IV_TEXT", Import, Char, 4, vec![]),
        p("IV_STRUCT", Import, Structure, 8, vec![f("NAME", Char, 4)]),
    ]);
    refuse(&desc, br#"{"IMPORTING":{},"IMPORTING":{}}"#, "IMPORTING");
    refuse(
        &desc,
        br#"{"IMPORTING":{"IV_TEXT":"a","IV_TEXT":"b"}}"#,
        "IV_TEXT",
    );
    refuse(
        &desc,
        br#"{"IMPORTING":{"IV_STRUCT":{"NAME":"a","NAME":"b"}}}"#,
        "NAME",
    );
}

#[test]
fn an_unknown_or_misplaced_name_is_refused() {
    let desc = func(vec![
        p("IV_TEXT", Import, Char, 4, vec![]),
        p("CV_CHANGE", Changing, Char, 4, vec![]),
        p("EV_OUT", Export, Char, 4, vec![]),
    ]);
    refuse(&desc, br#"{"IMPORTING":{"iv_text":"x"}}"#, "iv_text");
    refuse(&desc, br#"{"CHANGING":{"IV_TEXT":"x"}}"#, "IV_TEXT");
    refuse(&desc, br#"{"IMPORTING":{"EV_OUT":"x"}}"#, "EV_OUT");
}

#[test]
fn a_missing_required_input_is_refused() {
    let desc = func(vec![
        req(p("IV_TEXT", Import, Char, 4, vec![])),
        req(p("CV_CHANGE", Changing, Char, 4, vec![])),
        req(p("IT_ITEMS", Tables, Table, 8, vec![f("LINE", Char, 4)])),
    ]);
    let only_change = br#"{"CHANGING":{"CV_CHANGE":"c"},"TABLES":{"IT_ITEMS":[]}}"#;
    refuse(&desc, only_change, "IV_TEXT");
    let no_change = br#"{"IMPORTING":{"IV_TEXT":"t"},"TABLES":{"IT_ITEMS":[]}}"#;
    refuse(&desc, no_change, "CV_CHANGE");
    let no_table = br#"{"IMPORTING":{"IV_TEXT":"t"},"CHANGING":{"CV_CHANGE":"c"}}"#;
    refuse(&desc, no_table, "IT_ITEMS");
}

#[test]
fn a_missing_table_parameter_says_how_to_give_an_empty_one() {
    let desc = func(vec![
        req(p("IV_TEXT", Import, Char, 4, vec![])),
        req(p("IT_ITEMS", Tables, Table, 8, vec![f("LINE", Char, 4)])),
    ]);
    let no_table = br#"{"IMPORTING":{"IV_TEXT":"t"}}"#;
    let error = refuse(&desc, no_table, "IT_ITEMS");
    assert!(
        error.contains("parameter IT_ITEMS is required; an empty table is []"),
        "{error}"
    );
    let no_text = br#"{"TABLES":{"IT_ITEMS":[]}}"#;
    let error = refuse(&desc, no_text, "IV_TEXT");
    assert!(error.contains("parameter IV_TEXT is required"), "{error}");
}

#[test]
fn a_value_of_the_wrong_shape_is_refused() {
    let desc = func(vec![
        p("IV_TEXT", Import, Char, 4, vec![]),
        p("IV_STRUCT", Import, Structure, 8, vec![f("NAME", Char, 4)]),
        p("IT_ITEMS", Import, Table, 8, vec![f("LINE", Char, 4)]),
    ]);
    refuse(&desc, br#"{"IMPORTING":{"IV_TEXT":true}}"#, "IV_TEXT");
    refuse(&desc, br#"{"IMPORTING":{"IV_TEXT":null}}"#, "IV_TEXT");
    refuse(
        &desc,
        br#"{"IMPORTING":{"IV_STRUCT":"scalar"}}"#,
        "IV_STRUCT",
    );
    refuse(&desc, br#"{"IMPORTING":{"IT_ITEMS":"scalar"}}"#, "IT_ITEMS");
}

#[test]
fn a_number_with_a_fraction_or_exponent_is_refused_with_the_text_hint() {
    let desc = func(vec![p("IV_NUM", Import, Packed, 8, vec![])]);
    for value in ["1.5", "2e3", "-0"] {
        let arguments = format!(r#"{{"IMPORTING":{{"IV_NUM":{value}}}}}"#);
        let error = refuse(&desc, arguments.as_bytes(), "IV_NUM");
        assert!(error.contains("text"), "{value}: {error}");
    }
}

#[test]
fn raw_and_xstring_take_hex_text() {
    let desc = func(vec![
        p("IV_RAW", Import, Raw, 4, vec![]),
        p("IV_BIN", Import, XString, 0, vec![]),
    ]);
    let arguments = br#"{"IMPORTING":{"IV_RAW":"0aFf","IV_BIN":"00ff10"}}"#;
    let call = typed_call(&desc, arguments).unwrap();
    assert_eq!(
        call.inputs[0],
        ("IV_RAW".to_owned(), TypedValue::Bytes(vec![10, 255]))
    );
    assert_eq!(
        call.inputs[1],
        ("IV_BIN".to_owned(), TypedValue::Bytes(vec![0, 255, 16]))
    );
    let odd = refuse(&desc, br#"{"IMPORTING":{"IV_RAW":"abc"}}"#, "IV_RAW");
    assert!(odd.contains("hex"), "{odd}");
    let digit = refuse(&desc, br#"{"IMPORTING":{"IV_BIN":"0g"}}"#, "IV_BIN");
    assert!(digit.contains("hex"), "{digit}");
    let number = refuse(&desc, br#"{"IMPORTING":{"IV_RAW":10}}"#, "IV_RAW");
    assert!(number.contains("hex"), "{number}");
}

#[test]
fn a_nested_or_unknown_type_is_refused_even_as_an_output() {
    let unknown = func(vec![p("CV_ODD", Changing, OtherType(99), 4, vec![])]);
    refuse(&unknown, b"{}", "CV_ODD");
    let unnamed = func(vec![p("IT_LINES", Tables, Table, 4, vec![f("", Char, 4)])]);
    let error = refuse(&unnamed, b"{}", "IT_LINES");
    assert!(error.contains("unnamed"), "{error}");
    let nested = func(vec![p(
        "EV_NESTED",
        Export,
        Structure,
        8,
        vec![f("NESTED", Structure, 8)],
    )]);
    let error = refuse(&nested, b"{}", "EV_NESTED");
    assert!(error.contains("NESTED"), "{error}");
    let optional = func(vec![p(
        "IV_NESTED",
        Import,
        Structure,
        8,
        vec![f("NESTED", Structure, 8)],
    )]);
    assert!(typed_call(&optional, b"{}").unwrap().inputs.is_empty());
}

#[test]
fn a_value_over_its_limit_is_refused() {
    let desc = func(vec![
        p("IV_CHAR", Import, Char, 3, vec![]),
        p("IV_RAW", Import, Raw, 2, vec![]),
        p("IV_NUM", Import, Int4, 4, vec![]),
    ]);
    for (arguments, refused) in [
        (r#"{"IMPORTING":{"IV_CHAR":"abcd"}}"#.to_owned(), "IV_CHAR"),
        (r#"{"IMPORTING":{"IV_RAW":"010203"}}"#.to_owned(), "IV_RAW"),
        (
            format!(r#"{{"IMPORTING":{{"IV_NUM":"{}"}}}}"#, "1".repeat(65)),
            "IV_NUM",
        ),
    ] {
        let error = refuse(&desc, arguments.as_bytes(), refused);
        assert!(error.contains("limit"), "{refused}: {error}");
    }
}

#[test]
fn a_table_over_max_call_rows_is_refused() {
    let desc = func(vec![p(
        "IT_ROWS",
        Tables,
        Table,
        4,
        vec![f("LINE", Char, 4)],
    )]);
    let rows = vec!["{}"; MAX_CALL_ROWS].join(",");
    let at_limit = format!(r#"{{"TABLES":{{"IT_ROWS":[{rows}]}}}}"#);
    assert_eq!(
        typed_call(&desc, at_limit.as_bytes()).unwrap().inputs.len(),
        1
    );
    let over = vec!["{}"; MAX_CALL_ROWS + 1].join(",");
    let arguments = format!(r#"{{"TABLES":{{"IT_ROWS":[{over}]}}}}"#);
    let error = refuse(&desc, arguments.as_bytes(), "IT_ROWS");
    assert!(error.contains("100000"), "{error}");
}

#[test]
fn no_error_prints_a_value() {
    let desc = func(vec![
        p("IV_RAW", Import, Raw, 8, vec![]),
        p("IV_CHAR", Import, Char, 3, vec![]),
        p("IV_NUM", Import, Packed, 8, vec![]),
    ]);
    let raw_error = typed_call(&desc, br#"{"IMPORTING":{"IV_RAW":"SECRETVALUE"}}"#).unwrap_err();
    assert!(!raw_error.contains("SECRETVALUE"), "{raw_error}");
    let char_error = typed_call(&desc, br#"{"IMPORTING":{"IV_CHAR":"SECRETVALUE"}}"#).unwrap_err();
    assert!(!char_error.contains("SECRETVALUE"), "{char_error}");
    let number_error = typed_call(&desc, br#"{"IMPORTING":{"IV_NUM":1.23456789}}"#).unwrap_err();
    assert!(!number_error.contains("1.2345"), "{number_error}");
    let parse_error = typed_call(&desc, br#"{"IMPORTING":"]}"#).unwrap_err();
    assert!(
        parse_error.contains("line") && parse_error.contains("column"),
        "{parse_error}"
    );
}
