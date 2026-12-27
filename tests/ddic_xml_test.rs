//! The DDIC XML writer's text pool and the shared value and shape rules.

use abapreach::hash::source_hash;
use abapreach::operation::ddic_xml::{doma_xml, dtel_xml, tabl_xml, text_xml, ttyp_xml};
use abapreach::transport::rfc::{AbapType, Direction, FieldType, TypedParameter, TypedValue};
use serde_json::Value;

const TEXT_JSON: &str = include_str!("fixtures/ddic_xml/text.json");
const TEXT_XML: &str = include_str!("fixtures/ddic_xml/text.xml");
const TEXT_HASH: &str = "e9d0e40e728edf84c58c26eb7252e7bcc21e3224d3b3bd068f2915cffb130c2b";
const DTEL_DTDOM_JSON: &str = include_str!("fixtures/ddic_xml/dtel_dtdom.json");
const DTEL_DTDOM_XML: &str = include_str!("fixtures/ddic_xml/dtel_dtdom.xml");
const DTEL_DTDOM_HASH: &str = "57587788b40288fe9e14ba5eaaa91f61937ad5ee9a3e1a9b3ab95f5ec080cd6d";
const DTEL_DTBI_JSON: &str = include_str!("fixtures/ddic_xml/dtel_dtbi.json");
const DTEL_DTBI_XML: &str = include_str!("fixtures/ddic_xml/dtel_dtbi.xml");
const DTEL_DTBI_HASH: &str = "a5446ec4f52c1ecc0ad2d5774664d20cb24c8fe2f2aa9ce1078e8d045286e445";
const DOMA_JSON: &str = include_str!("fixtures/ddic_xml/doma.json");
const DOMA_XML: &str = include_str!("fixtures/ddic_xml/doma.xml");
const DOMA_HASH: &str = "ae68f8bac3df49e013631ea772c566842226932a223f5ecc8c5c94b0f867dc71";
const TABL_ST_JSON: &str = include_str!("fixtures/ddic_xml/tabl_st.json");
const TABL_ST_XML: &str = include_str!("fixtures/ddic_xml/tabl_st.xml");
const TABL_ST_HASH: &str = "10357a2311b41fc4c3fa49bd4a8e7c7c60c20fda69462147f995ad5f7a063425";
const TABL_TB_JSON: &str = include_str!("fixtures/ddic_xml/tabl_tb.json");
const TABL_TB_XML: &str = include_str!("fixtures/ddic_xml/tabl_tb.xml");
const TABL_TB_HASH: &str = "74c02f8ecd06a038874f4bbbf0229e71a62f48e3572d42fcba8603c94d6c565c";

const TTYP_AR47_JSON: &str = include_str!("fixtures/ddic_xml/ttyp_ar47.json");
const TTYP_AR47_XML: &str = include_str!("fixtures/ddic_xml/ttyp_ar47.xml");
const TTYP_AR47_HASH: &str = "f909e129e4dbd4a34cf57789ec395fbfe69b8f40d3e787ba1ac4b8ff975285c1";
const TTYP_SDBP_JSON: &str = include_str!("fixtures/ddic_xml/ttyp_sdbp.json");
const TTYP_SDBP_XML: &str = include_str!("fixtures/ddic_xml/ttyp_sdbp.xml");
const TTYP_SDBP_HASH: &str = "dbaa9c42c7a5d9c5f1055ad14e2e16a9da69076201b3f1c43e6a4e9fc8a7cd59";

fn abap_type(name: &str) -> AbapType {
    match name {
        "CHAR" => AbapType::Char,
        "NUMC" => AbapType::Numc,
        "INT4" => AbapType::Int4,
        "DATE" => AbapType::Date,
        "TIME" => AbapType::Time,
        other => panic!("unknown fixture type {other}"),
    }
}

fn parameter(
    fields: Vec<FieldType>,
    rows: Vec<Vec<(String, TypedValue)>>,
) -> (TypedParameter, TypedValue) {
    (
        TypedParameter {
            name: "TEXTELEMENTS".to_owned(),
            direction: Direction::Tables,
            abap_type: AbapType::Table,
            length: 0,
            decimals: 0,
            optional: false,
            fields,
        },
        TypedValue::Table(rows),
    )
}

/// Reads a fixture in the corpus layout: output names, kinds, fields and text rows.
fn fixture(json: &str) -> Vec<(TypedParameter, TypedValue)> {
    let root: Value = serde_json::from_str(json).unwrap();
    root.as_object()
        .unwrap()
        .iter()
        .map(|(output, body)| part(output, body))
        .collect()
}

fn part(output: &str, body: &Value) -> (TypedParameter, TypedValue) {
    let fields: Vec<FieldType> = body["fields"]
        .as_str()
        .unwrap()
        .split_whitespace()
        .map(|spec| {
            let (name, kind) = spec.split_once(':').unwrap();
            FieldType {
                name: name.to_owned(),
                abap_type: abap_type(kind),
                length: 0,
                decimals: 0,
            }
        })
        .collect();
    let rows = body["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            let cells = row.as_array().unwrap();
            assert_eq!(cells.len(), fields.len());
            fields
                .iter()
                .zip(cells)
                .map(|(field, cell)| {
                    (
                        field.name.clone(),
                        TypedValue::Text(cell.as_str().unwrap().to_owned()),
                    )
                })
                .collect()
        })
        .collect();
    let (abap_type, direction, value) = match body["kind"].as_str().unwrap() {
        "table" => (AbapType::Table, Direction::Tables, TypedValue::Table(rows)),
        "structure" => {
            assert_eq!(rows.len(), 1);
            (
                AbapType::Structure,
                Direction::Export,
                TypedValue::Structure(rows.into_iter().next().unwrap()),
            )
        }
        other => panic!("unknown fixture kind {other}"),
    };
    let parameter = TypedParameter {
        name: output.to_owned(),
        direction,
        abap_type,
        length: 0,
        decimals: 0,
        optional: false,
        fields,
    };
    (parameter, value)
}

fn table(
    fields: &[(&str, AbapType)],
    rows: Vec<Vec<(&str, TypedValue)>>,
) -> (TypedParameter, TypedValue) {
    let fields = fields
        .iter()
        .map(|(name, abap_type)| FieldType {
            name: (*name).to_owned(),
            abap_type: *abap_type,
            length: 0,
            decimals: 0,
        })
        .collect();
    let rows = rows
        .into_iter()
        .map(|row| {
            row.into_iter()
                .map(|(name, value)| (name.to_owned(), value))
                .collect()
        })
        .collect();
    parameter(fields, rows)
}

fn named<'a>(
    parts: &'a [(TypedParameter, TypedValue)],
    name: &str,
) -> (&'a TypedParameter, &'a TypedValue) {
    let (parameter, value) = parts
        .iter()
        .find(|(parameter, _)| parameter.name == name)
        .unwrap();
    (parameter, value)
}

fn structure(
    fields: &[(&str, AbapType)],
    row: Vec<(&str, TypedValue)>,
) -> (TypedParameter, TypedValue) {
    let fields = fields
        .iter()
        .map(|(name, abap_type)| FieldType {
            name: (*name).to_owned(),
            abap_type: *abap_type,
            length: 0,
            decimals: 0,
        })
        .collect();
    let row = row
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value))
        .collect();
    (
        TypedParameter {
            name: "STRUCTURE".to_owned(),
            direction: Direction::Export,
            abap_type: AbapType::Structure,
            length: 0,
            decimals: 0,
            optional: false,
            fields,
        },
        TypedValue::Structure(row),
    )
}

fn text(value: &str) -> TypedValue {
    TypedValue::Text(value.to_owned())
}

fn error(fields: &[(&str, AbapType)], row: Vec<(&str, TypedValue)>) -> String {
    let (parameter, value) = table(fields, vec![row]);
    text_xml((&parameter, &value)).unwrap_err()
}

fn entry_error(fields: &[(&str, AbapType)], name: &str, value: TypedValue) -> String {
    error(
        fields,
        vec![("ID", text("I")), ("KEY", text("001")), (name, value)],
    )
}

#[test]
fn the_text_pool_xml_and_hash_equal_todays_read() {
    let mut parts = fixture(TEXT_JSON);
    assert_eq!(parts.len(), 1);
    let (parameter, value) = parts.pop().unwrap();
    let TypedValue::Table(mut rows) = value else {
        panic!("the fixture value is not a table");
    };
    rows.reverse();
    let lines = text_xml((&parameter, &TypedValue::Table(rows))).unwrap();

    assert_eq!(lines.join("\n") + "\n", TEXT_XML);
    assert_eq!(source_hash(&lines), TEXT_HASH);
}

#[test]
fn the_data_element_xml_and_hash_equal_todays_read() {
    let cases = [
        (fixture(DTEL_DTDOM_JSON), DTEL_DTDOM_XML, DTEL_DTDOM_HASH),
        (fixture(DTEL_DTBI_JSON), DTEL_DTBI_XML, DTEL_DTBI_HASH),
    ];
    for (mut parts, xml, hash) in cases {
        assert_eq!(parts.len(), 1);
        let (parameter, value) = parts.pop().unwrap();
        let lines = dtel_xml((&parameter, &value)).unwrap();

        assert_eq!(lines.join("\n") + "\n", xml);
        assert_eq!(source_hash(&lines), hash);
    }
}

#[test]
fn the_domain_xml_and_hash_equal_todays_read() {
    let mut structure = None;
    let mut table = None;
    for (parameter, value) in fixture(DOMA_JSON) {
        match parameter.abap_type {
            AbapType::Structure => structure = Some((parameter, value)),
            AbapType::Table => table = Some((parameter, value)),
            other => panic!("unexpected fixture type {other:?}"),
        }
    }
    let (dd01v, dd07v) = (structure.unwrap(), table.unwrap());
    let lines = doma_xml((&dd01v.0, &dd01v.1), (&dd07v.0, &dd07v.1)).unwrap();

    assert_eq!(lines.join("\n") + "\n", DOMA_XML);
    assert_eq!(source_hash(&lines), DOMA_HASH);
}

#[test]
fn the_structure_xml_and_hash_equal_todays_read() {
    let parts = fixture(TABL_ST_JSON);
    let lines = tabl_xml([
        named(&parts, "P_DD02V_WA"),
        named(&parts, "P_DD09L_WA"),
        named(&parts, "P_DD03P_TAB"),
        named(&parts, "P_DD05M_TAB"),
        named(&parts, "P_DD08V_TAB"),
        named(&parts, "P_DD35V_TAB"),
        named(&parts, "P_DD36M_TAB"),
    ])
    .unwrap();

    assert_eq!(lines.join("\n") + "\n", TABL_ST_XML);
    assert_eq!(source_hash(&lines), TABL_ST_HASH);
}

#[test]
fn the_transparent_table_xml_and_hash_equal_todays_read() {
    let parts = fixture(TABL_TB_JSON);
    let lines = tabl_xml([
        named(&parts, "P_DD02V_WA"),
        named(&parts, "P_DD09L_WA"),
        named(&parts, "P_DD03P_TAB"),
        named(&parts, "P_DD05M_TAB"),
        named(&parts, "P_DD08V_TAB"),
        named(&parts, "P_DD35V_TAB"),
        named(&parts, "P_DD36M_TAB"),
    ])
    .unwrap();

    assert_eq!(lines.join("\n") + "\n", TABL_TB_XML);
    assert_eq!(source_hash(&lines), TABL_TB_HASH);
}

#[test]
fn the_table_type_xml_and_hash_equal_todays_read() {
    let cases = [
        (fixture(TTYP_AR47_JSON), TTYP_AR47_XML, TTYP_AR47_HASH),
        (fixture(TTYP_SDBP_JSON), TTYP_SDBP_XML, TTYP_SDBP_HASH),
    ];
    for (parts, xml, hash) in cases {
        let lines = ttyp_xml(
            named(&parts, "DD40V_WA"),
            named(&parts, "DD42V_TAB"),
            named(&parts, "DD43V_TAB"),
        )
        .unwrap();

        assert_eq!(lines.join("\n") + "\n", xml);
        assert_eq!(source_hash(&lines), hash);
    }
}

#[test]
fn a_changed_typelen_and_stamp_do_not_change_the_table_type_xml() {
    let mut parts = fixture(TTYP_AR47_JSON);
    let (_, value) = parts
        .iter_mut()
        .find(|(parameter, _)| parameter.name == "DD40V_WA")
        .unwrap();
    let TypedValue::Structure(entries) = value else {
        panic!("the DD40V fixture value is not a structure");
    };
    for (name, replacement) in [
        ("AS4USER", "OTHERUSER"),
        ("AS4DATE", "20250101"),
        ("AS4TIME", "120000"),
        ("TYPELEN", "000999"),
    ] {
        let (_, value) = entries.iter_mut().find(|(field, _)| field == name).unwrap();
        *value = text(replacement);
    }
    let lines = ttyp_xml(
        named(&parts, "DD40V_WA"),
        named(&parts, "DD42V_TAB"),
        named(&parts, "DD43V_TAB"),
    )
    .unwrap();

    assert_eq!(lines.join("\n") + "\n", TTYP_AR47_XML);
}

#[test]
fn field_rows_are_dropped_and_cleared_as_the_class_does() {
    let fields = [
        ("FIELDNAME", AbapType::Char),
        ("POSITION", AbapType::Numc),
        ("ADMINFIELD", AbapType::Char),
        ("ROLLNAME", AbapType::Char),
        ("COMPTYPE", AbapType::Char),
        ("LENG", AbapType::Numc),
        ("DOMNAME3L", AbapType::Char),
    ];
    let dd03p = table(
        &fields,
        vec![
            vec![
                ("FIELDNAME", text("K1")),
                ("POSITION", text("0001")),
                ("ADMINFIELD", text("1")),
                ("ROLLNAME", text("")),
                ("COMPTYPE", text("E")),
                ("LENG", text("000003")),
                ("DOMNAME3L", text("DOM3")),
            ],
            vec![
                ("FIELDNAME", text("K2")),
                ("POSITION", text("0002")),
                ("ADMINFIELD", text(" ")),
                ("ROLLNAME", text("")),
                ("COMPTYPE", text("E")),
                ("LENG", text("000003")),
                ("DOMNAME3L", text("DOM3")),
            ],
            vec![
                ("FIELDNAME", text("K3")),
                ("POSITION", text("0003")),
                ("ADMINFIELD", text("0")),
                ("ROLLNAME", text("XFELD")),
                ("COMPTYPE", text("E")),
                ("LENG", text("000003")),
                ("DOMNAME3L", text("DOM3")),
            ],
            vec![
                ("FIELDNAME", text("K4")),
                ("POSITION", text("0004")),
                ("ADMINFIELD", text("0")),
                ("ROLLNAME", text("XFELD")),
                ("COMPTYPE", text("R")),
                ("LENG", text("000002")),
                ("DOMNAME3L", text("DOM3")),
            ],
        ],
    );
    let dd02v = structure(&[], vec![]);
    let dd09l = structure(&[], vec![]);
    let empty = table(&[], vec![]);
    let lines = tabl_xml([
        (&dd02v.0, &dd02v.1),
        (&dd09l.0, &dd09l.1),
        (&dd03p.0, &dd03p.1),
        (&empty.0, &empty.1),
        (&empty.0, &empty.1),
        (&empty.0, &empty.1),
        (&empty.0, &empty.1),
    ])
    .unwrap();
    let xml = lines.join("\n");

    assert!(!xml.contains("<FIELDNAME>K1</FIELDNAME>"));
    assert!(!xml.contains("<FIELDNAME>K2</FIELDNAME>"));
    let rows: Vec<&str> = xml.split("<DD03P>").skip(1).collect();
    assert_eq!(rows.len(), 2);
    let e_row = rows
        .iter()
        .find(|row| row.contains("<FIELDNAME>K3</FIELDNAME>"))
        .unwrap();
    assert!(e_row.contains("<COMPTYPE>E</COMPTYPE>"));
    assert!(!e_row.contains("<LENG>") && !e_row.contains("<DOMNAME3L>"));
    let r_row = rows
        .iter()
        .find(|row| row.contains("<FIELDNAME>K4</FIELDNAME>"))
        .unwrap();
    assert!(r_row.contains("<COMPTYPE>R</COMPTYPE>"));
    assert!(r_row.contains("<LENG>000002</LENG>"));
    assert!(!r_row.contains("<DOMNAME3L>"));
}

#[test]
fn a_value_is_left_out_by_its_abap_type() {
    let fields = [
        ("ID", AbapType::Char),
        ("KEY", AbapType::Char),
        ("ENTRY", AbapType::Char),
        ("NUM", AbapType::Numc),
        ("LEN", AbapType::Int4),
    ];
    let (parameter, value) = table(
        &fields,
        vec![vec![
            ("ID", text("I")),
            ("KEY", text("001")),
            ("ENTRY", text("0")),
            ("NUM", text("000")),
            ("LEN", text("0")),
        ]],
    );
    let body = text_xml((&parameter, &value)).unwrap().join("\n");

    assert!(body.contains("<ENTRY>0</ENTRY>"));
    assert!(!body.contains("<NUM>") && !body.contains("<LEN>"));
}

#[test]
fn an_unproven_value_is_an_error() {
    let fields = [
        ("ID", AbapType::Char),
        ("KEY", AbapType::Char),
        ("ENTRY", AbapType::Char),
    ];
    let long = "a".repeat(256 - "     <ENTRY></ENTRY>".len());
    let cases = [
        ("a quote", "a\"b".to_owned()),
        ("a tab", "a\tb".to_owned()),
        ("a row of 256 units", long),
    ];
    for (label, entry) in cases {
        let message = entry_error(&fields, "ENTRY", TypedValue::Text(entry.clone()));
        assert!(message.contains("TEXTPOOL ENTRY"), "{label}: {message}");
        assert!(!message.contains(&entry), "{label}: {message}");
    }
}

#[test]
fn an_unproven_shape_is_an_error() {
    let date = entry_error(
        &[
            ("ID", AbapType::Char),
            ("KEY", AbapType::Char),
            ("ENTRY", AbapType::Date),
        ],
        "ENTRY",
        text("20240101"),
    );
    assert!(date.contains("TEXTPOOL ENTRY"), "{date}");

    let raw = entry_error(
        &[
            ("ID", AbapType::Char),
            ("KEY", AbapType::Char),
            ("RAW", AbapType::Raw),
        ],
        "RAW",
        TypedValue::Bytes(vec![0xab]),
    );
    assert!(raw.contains("TEXTPOOL RAW"), "{raw}");

    let missing = error(
        &[
            ("ID", AbapType::Char),
            ("KEY", AbapType::Char),
            ("ENTRY", AbapType::Char),
        ],
        vec![("ID", text("I")), ("KEY", text("001"))],
    );
    assert!(missing.contains("TEXTPOOL ENTRY"), "{missing}");
}
