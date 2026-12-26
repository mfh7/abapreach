//! `operation::call_describe` on hand-built descriptions: the lines it gives. No transport, no disk.
use AbapType::{
    Char, Date, Decf16, Float, Int4, Numc, Other as OtherType, Packed, Raw, String, Structure,
    Table, Time, XString,
};
use Direction::{Changing, Export, Import, Tables};
use abapreach::operation::call_args::typed_call;
use abapreach::operation::call_describe::describe_lines;
use abapreach::transport::rfc::{AbapType, Direction, FieldType, TypedFunction, TypedParameter};

fn field(name: &str, abap_type: AbapType, length: u32) -> FieldType {
    FieldType {
        name: name.to_owned(),
        abap_type,
        length,
        decimals: 0,
    }
}

fn packed_field(name: &str, length: u32, decimals: u32) -> FieldType {
    FieldType {
        decimals,
        ..field(name, Packed, length)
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

fn required(parameter: TypedParameter) -> TypedParameter {
    TypedParameter {
        optional: false,
        ..parameter
    }
}

fn with_decimals(parameter: TypedParameter, decimals: u32) -> TypedParameter {
    TypedParameter {
        decimals,
        ..parameter
    }
}

fn with_fields(parameter: TypedParameter, fields: Vec<FieldType>) -> TypedParameter {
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

#[test]
fn parameters_are_listed_in_description_order_under_their_section() {
    let desc = func(vec![
        required(with_decimals(p("IV_AMOUNT", Import, Packed, 8), 2)),
        p("IV_NOTE", Import, String, 80),
        with_fields(
            required(p("ES_HEADER", Export, Structure, 10)),
            vec![field("NAME", Char, 10), packed_field("TOTAL", 4, 0)],
        ),
        p("CV_FLAG", Changing, Char, 1),
        required(with_fields(
            p("IT_ROWS", Tables, Table, 8),
            vec![field("LINE", Char, 8)],
        )),
    ]);

    assert_eq!(
        describe_lines(&desc),
        [
            "IMPORTING IV_AMOUNT PACKED 8 bytes decimals 2 required",
            "IMPORTING IV_NOTE STRING optional",
            "EXPORTING ES_HEADER STRUCTURE",
            "  NAME CHAR 10 characters",
            "  TOTAL PACKED 4 bytes decimals 0",
            "CHANGING CV_FLAG CHAR 1 characters optional",
            "TABLES IT_ROWS TABLE required",
            "  LINE CHAR 8 characters",
        ]
    );
}

#[test]
fn only_a_parameter_that_takes_input_says_optional_or_required() {
    let desc = func(vec![
        required(p("IV_IN", Import, Char, 4)),
        p("IV_OPT", Import, Char, 4),
        required(p("CV_OUT", Changing, Char, 4)),
        required(p("IT_ROWS", Tables, Table, 8)),
        p("EV_OUT", Export, Char, 4),
        p("OV_OTHER", Direction::Other(3), Char, 4),
    ]);
    let lines = describe_lines(&desc);

    assert!(lines[0].ends_with(" required"), "{}", lines[0]);
    assert!(lines[1].ends_with(" optional"), "{}", lines[1]);
    assert!(lines[2].ends_with(" required"), "{}", lines[2]);
    assert!(lines[3].ends_with(" required"), "{}", lines[3]);
    for line in &lines[4..] {
        assert!(!line.contains("optional"), "{line}");
        assert!(!line.contains("required"), "{line}");
    }
}

#[test]
fn a_length_is_in_characters_or_bytes_and_absent_for_string_and_structure_types() {
    let desc = func(vec![
        p("IV_CHAR", Import, Char, 5),
        p("IV_NUMC", Import, Numc, 3),
        p("IV_DATE", Import, Date, 8),
        p("IV_TIME", Import, Time, 6),
        p("IV_RAW", Import, Raw, 4),
        p("IV_INT", Import, Int4, 4),
        p("IV_STR", Import, String, 100),
        p("IV_XSTR", Import, XString, 100),
        with_fields(
            p("ES_STRUCT", Export, Structure, 100),
            vec![field("NAME", Char, 5), field("BIN", Raw, 2)],
        ),
        with_fields(
            p("IT_ROWS", Tables, Table, 100),
            vec![field("LINE", Char, 4)],
        ),
    ]);
    let lines = describe_lines(&desc);

    assert!(lines[0].contains("CHAR 5 characters"), "{}", lines[0]);
    assert!(lines[1].contains("NUMC 3 characters"), "{}", lines[1]);
    assert!(lines[2].contains("DATE 8 characters"), "{}", lines[2]);
    assert!(lines[3].contains("TIME 6 characters"), "{}", lines[3]);
    assert!(lines[4].contains("RAW 4 bytes"), "{}", lines[4]);
    assert!(lines[5].contains("INT4 4 bytes"), "{}", lines[5]);
    for line in [&lines[6], &lines[7], &lines[8], &lines[11]] {
        assert!(!line.contains("100"), "{line}");
        assert!(
            !line.contains("characters") && !line.contains("bytes"),
            "{line}"
        );
    }
    assert!(lines[9].contains("CHAR 5 characters"), "{}", lines[9]);
    assert!(lines[10].contains("RAW 2 bytes"), "{}", lines[10]);
    assert!(lines[12].contains("CHAR 4 characters"), "{}", lines[12]);
}

#[test]
fn only_a_packed_value_shows_decimals() {
    let mut rate = field("RATE", Decf16, 8);
    rate.decimals = 2;
    let desc = func(vec![
        with_decimals(p("IV_PACKED", Import, Packed, 8), 2),
        with_decimals(p("IV_ZERO", Import, Packed, 4), 0),
        with_decimals(p("IV_FLOAT", Import, Float, 8), 3),
        with_fields(
            p("ES_STRUCT", Export, Structure, 16),
            vec![packed_field("TOTAL", 4, 0), rate],
        ),
    ]);
    let lines = describe_lines(&desc);

    assert!(
        lines[0].contains("PACKED 8 bytes decimals 2"),
        "{}",
        lines[0]
    );
    assert!(
        lines[1].contains("PACKED 4 bytes decimals 0"),
        "{}",
        lines[1]
    );
    assert!(!lines[2].contains("decimals"), "{}", lines[2]);
    assert!(
        lines[4].contains("PACKED 4 bytes decimals 0"),
        "{}",
        lines[4]
    );
    assert!(!lines[5].contains("decimals"), "{}", lines[5]);
}

#[test]
fn a_structure_or_table_lists_one_line_per_field() {
    let desc = func(vec![
        with_fields(
            p("ES_HEADER", Export, Structure, 16),
            vec![field("SECOND", Char, 4), field("FIRST", Int4, 4)],
        ),
        with_fields(
            p("IT_ITEMS", Tables, Table, 16),
            vec![field("", Char, 2), packed_field("AMOUNT", 8, 0)],
        ),
    ]);
    let lines = describe_lines(&desc);

    assert_eq!(lines.len(), 6);
    assert_eq!(lines[1], "  SECOND CHAR 4 characters");
    assert_eq!(lines[2], "  FIRST INT4 4 bytes");
    assert_eq!(lines[4], "  (unnamed) CHAR 2 characters");
    assert_eq!(lines[5], "  AMOUNT PACKED 8 bytes decimals 0");
}

#[test]
fn a_refused_type_is_marked_with_the_reason_of_call_args() {
    let unknown = func(vec![p("CV_ODD", Changing, OtherType(99), 4)]);
    let error = typed_call(&unknown, b"{}").unwrap_err();
    let lines = describe_lines(&unknown);
    assert!(
        lines[0].ends_with(&format!(" UNSUPPORTED: {error}")),
        "{}",
        lines[0]
    );

    let unnamed = func(vec![with_fields(
        p("IT_LINES", Tables, Table, 4),
        vec![field("", Char, 4)],
    )]);
    let error = typed_call(&unnamed, b"{}").unwrap_err();
    let lines = describe_lines(&unnamed);
    assert!(
        lines[0].ends_with(&format!(" UNSUPPORTED: {error}")),
        "{}",
        lines[0]
    );

    let optional = func(vec![with_fields(
        p("IV_NESTED", Import, Structure, 8),
        vec![field("NESTED", Structure, 8)],
    )]);
    assert!(typed_call(&optional, b"{}").is_ok());
    let error = typed_call(&optional, br#"{"IMPORTING":{"IV_NESTED":{}}}"#).unwrap_err();
    let lines = describe_lines(&optional);
    assert!(
        lines[0].ends_with(&format!(" UNSUPPORTED: {error}")),
        "{}",
        lines[0]
    );
}

#[test]
fn another_direction_or_type_is_shown_with_its_code() {
    let desc = func(vec![
        p("OV_OTHER", Direction::Other(9), Char, 4),
        p("IV_TYPE", Import, OtherType(42), 4),
    ]);
    let lines = describe_lines(&desc);

    assert!(
        lines[0].starts_with("OTHER(9) OV_OTHER CHAR 4 characters"),
        "{}",
        lines[0]
    );
    assert!(lines[1].contains("OTHER(42)"), "{}", lines[1]);
}

#[test]
fn a_control_character_in_a_name_is_replaced() {
    let desc = func(vec![
        p("IV_A\nB", Import, Char, 4),
        with_fields(
            p("ES_HEADER", Export, Structure, 8),
            vec![field("FI\u{0007}ELD", Char, 4)],
        ),
    ]);
    let lines = describe_lines(&desc);

    assert!(
        lines.iter().all(|line| !line.chars().any(char::is_control)),
        "{lines:?}"
    );
    assert!(lines[0].contains("IV_A?B"), "{}", lines[0]);
    assert!(lines[2].contains("FI?ELD"), "{}", lines[2]);
}
