//! The RFC table reader: the rows and hash against the DDIC XML fixtures, and the calls it sends.

use abapreach::operation::ddic_reader::{DdicSource, read_tabl};
use abapreach::transport::TransportError;
use abapreach::transport::rfc::{
    AbapType, Direction, FieldType, FunctionApi, FunctionCall, FunctionInfo, FunctionResult,
    TypedCall, TypedFunction, TypedParameter, TypedResult, TypedValue,
};
use serde_json::Value;

const TABL_ST_JSON: &str = include_str!("fixtures/ddic_xml/tabl_st.json");
const TABL_ST_XML: &str = include_str!("fixtures/ddic_xml/tabl_st.xml");
const TABL_ST_HASH: &str = "10357a2311b41fc4c3fa49bd4a8e7c7c60c20fda69462147f995ad5f7a063425";
const TABL_TB_JSON: &str = include_str!("fixtures/ddic_xml/tabl_tb.json");
const TABL_TB_XML: &str = include_str!("fixtures/ddic_xml/tabl_tb.xml");
const TABL_TB_HASH: &str = "74c02f8ecd06a038874f4bbbf0229e71a62f48e3572d42fcba8603c94d6c565c";

const TABL_FUNCTION: &str = "RS_ABAP_GET_DDIF_TABL_E";
const SYSTEM_INFO_FUNCTION: &str = "RFC_SYSTEM_INFO";
const SYSTEM_INFO_STRUCTURE: &str = "RFCSI_EXPORT";

#[derive(Clone, Debug, Eq, PartialEq)]
enum Recorded {
    Describe(String),
    Call(TypedCall),
}

struct FakeApi {
    parts: Vec<(TypedParameter, TypedValue)>,
    recorded: Vec<Recorded>,
}

impl FakeApi {
    fn new(parts: Vec<(TypedParameter, TypedValue)>) -> Self {
        Self {
            parts,
            recorded: Vec::new(),
        }
    }

    fn description(&self) -> TypedFunction {
        let mut parameters = vec![
            scalar("P_NAME", Direction::Import),
            scalar("P_STATE", Direction::Import),
            scalar("P_LANGU", Direction::Import),
        ];
        parameters.extend(self.parts.iter().map(|(parameter, _)| parameter.clone()));
        parameters.push(scalar("P_GOTSTATE", Direction::Export));

        TypedFunction {
            name: TABL_FUNCTION.to_owned(),
            parameters,
        }
    }

    fn module_reply(&self) -> TypedResult {
        let mut outputs: Vec<(String, TypedValue)> = self
            .parts
            .iter()
            .map(|(parameter, value)| (parameter.name.clone(), value.clone()))
            .collect();
        outputs.push(("P_GOTSTATE".to_owned(), TypedValue::Text("A".to_owned())));

        TypedResult { outputs }
    }
}

fn scalar(name: &str, direction: Direction) -> TypedParameter {
    TypedParameter {
        name: name.to_owned(),
        direction,
        abap_type: AbapType::Char,
        length: 1,
        decimals: 0,
        optional: false,
        fields: Vec::new(),
    }
}

impl FunctionApi for FakeApi {
    fn describe_function(&mut self, _: &str) -> Result<Option<FunctionInfo>, TransportError> {
        panic!("the table reader does not call describe_function")
    }

    fn describe_function_types(
        &mut self,
        name: &str,
    ) -> Result<Option<TypedFunction>, TransportError> {
        self.recorded.push(Recorded::Describe(name.to_owned()));

        Ok(Some(self.description()))
    }

    fn call_function(&mut self, _: &FunctionCall) -> Result<FunctionResult, TransportError> {
        panic!("the table reader does not call call_function")
    }

    fn call_function_typed(&mut self, call: &TypedCall) -> Result<TypedResult, TransportError> {
        self.recorded.push(Recorded::Call(call.clone()));

        if call.function == SYSTEM_INFO_FUNCTION {
            return Ok(TypedResult {
                outputs: vec![(
                    SYSTEM_INFO_STRUCTURE.to_owned(),
                    TypedValue::Structure(vec![(
                        "RFCSAPRL".to_owned(),
                        TypedValue::Text("758".to_owned()),
                    )]),
                )],
            });
        }
        Ok(self.module_reply())
    }
}

fn abap_type(name: &str) -> AbapType {
    match name {
        "CHAR" => AbapType::Char,
        "NUMC" => AbapType::Numc,
        "DATE" => AbapType::Date,
        "TIME" => AbapType::Time,
        other => panic!("unknown fixture type {other}"),
    }
}

/// Reads one DDIC XML fixture: its output name, kind, fields and rows.
fn fixture(json: &str) -> Vec<(TypedParameter, TypedValue)> {
    let root: Value = serde_json::from_str(json).unwrap();
    root.as_object()
        .unwrap()
        .iter()
        .map(|(name, body)| {
            let fields: Vec<FieldType> = body["fields"]
                .as_str()
                .unwrap()
                .split_whitespace()
                .map(|spec| {
                    let (field, kind) = spec.split_once(':').unwrap();
                    FieldType {
                        name: field.to_owned(),
                        abap_type: abap_type(kind),
                        length: 0,
                        decimals: 0,
                    }
                })
                .collect();
            let rows: Vec<Vec<(String, TypedValue)>> = body["rows"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| {
                    fields
                        .iter()
                        .zip(row.as_array().unwrap())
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
                "structure" => (
                    AbapType::Structure,
                    Direction::Export,
                    TypedValue::Structure(rows.into_iter().next().unwrap()),
                ),
                other => panic!("unknown fixture kind {other}"),
            };
            (
                TypedParameter {
                    name: name.clone(),
                    direction,
                    abap_type,
                    length: 0,
                    decimals: 0,
                    optional: false,
                    fields,
                },
                value,
            )
        })
        .collect()
}

#[test]
fn the_table_rows_and_hash_over_rfc_equal_the_fixtures() {
    let cases = [
        (TABL_ST_JSON, TABL_ST_XML, TABL_ST_HASH, "YTEST_AR47_ST"),
        (TABL_TB_JSON, TABL_TB_XML, TABL_TB_HASH, "YTEST_AR47_TB"),
    ];

    for (json, xml, hash, name) in cases {
        let mut api = FakeApi::new(fixture(json));
        let source: DdicSource = read_tabl(&mut api, name, "EN").expect("the table read");

        assert_eq!(source.rows.join("\n") + "\n", xml);
        assert_eq!(source.hash, hash);
    }
}

#[test]
fn the_table_read_sends_exactly_these_calls() {
    let mut api = FakeApi::new(fixture(TABL_ST_JSON));
    read_tabl(&mut api, "YTEST_AR47_ST", "EN").expect("the table read");

    let text = |value: &str| TypedValue::Text(value.to_owned());
    let outputs: Vec<String> = [
        "P_DD02V_WA",
        "P_DD09L_WA",
        "P_GOTSTATE",
        "P_DD03P_TAB",
        "P_DD05M_TAB",
        "P_DD08V_TAB",
        "P_DD35V_TAB",
        "P_DD36M_TAB",
    ]
    .map(str::to_owned)
    .to_vec();

    assert_eq!(
        api.recorded,
        vec![
            Recorded::Call(TypedCall {
                function: SYSTEM_INFO_FUNCTION.to_owned(),
                inputs: Vec::new(),
                outputs: vec![SYSTEM_INFO_STRUCTURE.to_owned()],
            }),
            Recorded::Describe(TABL_FUNCTION.to_owned()),
            Recorded::Call(TypedCall {
                function: TABL_FUNCTION.to_owned(),
                inputs: vec![
                    ("P_NAME".to_owned(), text("YTEST_AR47_ST")),
                    ("P_STATE".to_owned(), text("A")),
                    ("P_LANGU".to_owned(), text("E")),
                ],
                outputs,
            }),
        ]
    );
}
