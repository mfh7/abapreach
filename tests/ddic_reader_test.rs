//! The RFC DDIC reader: the rows and hash against the DDIC XML fixtures, the calls it sends and
//! the reasons of an unavailable read.

use abapreach::app::RfcProbe;
use abapreach::operation::ddic_reader::{
    DdicSource, RfcRead, read_doma, read_dtel, read_from_probe, read_tabl, read_ttyp,
};
use abapreach::operation::payload::Kind;
use abapreach::transport::TransportError;
use abapreach::transport::rfc::{
    AbapType, Direction, FieldType, FunctionApi, FunctionCall, FunctionInfo, FunctionResult,
    TypedCall, TypedFunction, TypedParameter, TypedResult, TypedValue,
};
use serde_json::Value;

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
const DTEL_DTDOM_JSON: &str = include_str!("fixtures/ddic_xml/dtel_dtdom.json");
const DTEL_DTDOM_XML: &str = include_str!("fixtures/ddic_xml/dtel_dtdom.xml");
const DTEL_DTDOM_HASH: &str = "57587788b40288fe9e14ba5eaaa91f61937ad5ee9a3e1a9b3ab95f5ec080cd6d";
const DTEL_DTBI_JSON: &str = include_str!("fixtures/ddic_xml/dtel_dtbi.json");
const DTEL_DTBI_XML: &str = include_str!("fixtures/ddic_xml/dtel_dtbi.xml");
const DTEL_DTBI_HASH: &str = "a5446ec4f52c1ecc0ad2d5774664d20cb24c8fe2f2aa9ce1078e8d045286e445";

const TABL_FUNCTION: &str = "RS_ABAP_GET_DDIF_TABL_E";
const DOMA_FUNCTION: &str = "DD_DOMA_GET";
const TTYP_FUNCTION: &str = "SCI_GET_TTYP";
const DTEL_FUNCTION: &str = "SRTT_GET_REMOTE_DTEL_DEF";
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
    release: String,
    got_state: String,
    masterlang: String,
    module_missing: bool,
    call_error: Option<TransportError>,
}

impl FakeApi {
    fn new(parts: Vec<(TypedParameter, TypedValue)>) -> Self {
        Self {
            parts,
            recorded: Vec::new(),
            release: "758".to_owned(),
            got_state: "A".to_owned(),
            masterlang: "E".to_owned(),
            module_missing: false,
            call_error: None,
        }
    }

    fn with_release(mut self, release: &str) -> Self {
        self.release = release.to_owned();
        self
    }

    fn with_got_state(mut self, got_state: &str) -> Self {
        self.got_state = got_state.to_owned();
        self
    }

    fn with_masterlang(mut self, masterlang: &str) -> Self {
        self.masterlang = masterlang.to_owned();
        self
    }

    fn with_missing_module(mut self) -> Self {
        self.module_missing = true;
        self
    }

    fn with_call_error(mut self, error: TransportError) -> Self {
        self.call_error = Some(error);
        self
    }

    fn table_description(&self) -> TypedFunction {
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

    fn domain_description(&self) -> TypedFunction {
        let mut parameters = vec![
            scalar("DOMAIN_NAME", Direction::Import),
            state_structure("GET_STATE", Direction::Import),
            scalar("LANGU", Direction::Import),
            scalar("WITHTEXT", Direction::Import),
        ];
        parameters.extend(self.parts.iter().map(|(parameter, _)| parameter.clone()));
        let dd07v_fields = self
            .parts
            .iter()
            .find(|(parameter, _)| parameter.name == "DD07V_TAB_A")
            .map(|(parameter, _)| parameter.fields.clone())
            .unwrap_or_default();
        parameters.push(TypedParameter {
            name: "DD07V_TAB_N".to_owned(),
            direction: Direction::Tables,
            abap_type: AbapType::Table,
            length: 0,
            decimals: 0,
            optional: false,
            fields: dd07v_fields,
        });
        parameters.push(state_structure("GOT_STATE", Direction::Export));

        TypedFunction {
            name: DOMA_FUNCTION.to_owned(),
            parameters,
        }
    }

    fn table_type_description(&self) -> TypedFunction {
        let mut parameters = vec![
            scalar("NAME", Direction::Import),
            scalar("STATE", Direction::Import),
            scalar("LANGU", Direction::Import),
        ];
        parameters.extend(self.parts.iter().map(|(parameter, _)| parameter.clone()));
        parameters.push(scalar("GOTSTATE", Direction::Export));

        TypedFunction {
            name: TTYP_FUNCTION.to_owned(),
            parameters,
        }
    }

    fn data_element_description(&self) -> TypedFunction {
        let mut parameters = vec![scalar("IV_DTEL_NAME", Direction::Import)];
        parameters.extend(self.parts.iter().map(|(parameter, _)| parameter.clone()));
        parameters.push(TypedParameter {
            name: "ET_TADIR".to_owned(),
            direction: Direction::Export,
            abap_type: AbapType::Structure,
            length: 0,
            decimals: 0,
            optional: false,
            fields: vec![FieldType {
                name: "MASTERLANG".to_owned(),
                abap_type: AbapType::Char,
                length: 1,
                decimals: 0,
            }],
        });
        parameters.push(scalar("EV_GOTSTATE", Direction::Export));

        TypedFunction {
            name: DTEL_FUNCTION.to_owned(),
            parameters,
        }
    }

    fn module_reply(&self, function: &str) -> TypedResult {
        let mut outputs: Vec<(String, TypedValue)> = self
            .parts
            .iter()
            .map(|(parameter, value)| (parameter.name.clone(), value.clone()))
            .collect();
        match function {
            TABL_FUNCTION => outputs.push((
                "P_GOTSTATE".to_owned(),
                TypedValue::Text(self.got_state.clone()),
            )),
            DOMA_FUNCTION => outputs.push((
                "GOT_STATE".to_owned(),
                TypedValue::Structure(vec![(
                    "DOMA".to_owned(),
                    TypedValue::Text(self.got_state.clone()),
                )]),
            )),
            TTYP_FUNCTION => outputs.push((
                "GOTSTATE".to_owned(),
                TypedValue::Text(self.got_state.clone()),
            )),
            DTEL_FUNCTION => {
                outputs.push((
                    "ET_TADIR".to_owned(),
                    TypedValue::Structure(vec![(
                        "MASTERLANG".to_owned(),
                        TypedValue::Text(self.masterlang.clone()),
                    )]),
                ));
                outputs.push((
                    "EV_GOTSTATE".to_owned(),
                    TypedValue::Text(self.got_state.clone()),
                ));
            }
            other => panic!("the reader called an unexpected module {other}"),
        }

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

fn state_structure(name: &str, direction: Direction) -> TypedParameter {
    TypedParameter {
        name: name.to_owned(),
        direction,
        abap_type: AbapType::Structure,
        length: 0,
        decimals: 0,
        optional: false,
        fields: vec![FieldType {
            name: "DOMA".to_owned(),
            abap_type: AbapType::Char,
            length: 1,
            decimals: 0,
        }],
    }
}

impl FunctionApi for FakeApi {
    fn describe_function(&mut self, _: &str) -> Result<Option<FunctionInfo>, TransportError> {
        panic!("the DDIC reader does not call describe_function")
    }

    fn describe_function_types(
        &mut self,
        name: &str,
    ) -> Result<Option<TypedFunction>, TransportError> {
        self.recorded.push(Recorded::Describe(name.to_owned()));
        if self.module_missing {
            return Ok(None);
        }
        match name {
            TABL_FUNCTION => Ok(Some(self.table_description())),
            DOMA_FUNCTION => Ok(Some(self.domain_description())),
            TTYP_FUNCTION => Ok(Some(self.table_type_description())),
            DTEL_FUNCTION => Ok(Some(self.data_element_description())),
            other => panic!("the reader described an unexpected module {other}"),
        }
    }

    fn call_function(&mut self, _: &FunctionCall) -> Result<FunctionResult, TransportError> {
        panic!("the DDIC reader does not call call_function")
    }

    fn call_function_typed(&mut self, call: &TypedCall) -> Result<TypedResult, TransportError> {
        self.recorded.push(Recorded::Call(call.clone()));

        if call.function == SYSTEM_INFO_FUNCTION {
            return Ok(TypedResult {
                outputs: vec![(
                    SYSTEM_INFO_STRUCTURE.to_owned(),
                    TypedValue::Structure(vec![(
                        "RFCSAPRL".to_owned(),
                        TypedValue::Text(self.release.clone()),
                    )]),
                )],
            });
        }
        if let Some(error) = &self.call_error {
            return Err(error.clone());
        }
        Ok(self.module_reply(&call.function))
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

/// Replaces one field of a structure part of a reply.
fn set_field(parts: &mut [(TypedParameter, TypedValue)], part: &str, field: &str, text: &str) {
    let (_, value) = parts
        .iter_mut()
        .find(|(parameter, _)| parameter.name == part)
        .unwrap_or_else(|| panic!("no part {part}"));
    let TypedValue::Structure(entries) = value else {
        panic!("{part} is not a structure");
    };
    let (_, value) = entries
        .iter_mut()
        .find(|(name, _)| name == field)
        .unwrap_or_else(|| panic!("{part} has no field {field}"));
    *value = TypedValue::Text(text.to_owned());
}

fn passed_probe(api: FakeApi) -> RfcProbe {
    RfcProbe {
        ping: Ok(()),
        function: Some(Ok(Box::new(api))),
    }
}

#[test]
fn a_passed_probe_reads_a_domain_and_a_table() {
    let cases = [
        (
            Kind::Doma,
            DOMA_JSON,
            DOMA_XML,
            DOMA_HASH,
            "YTEST_AR47_DOMA",
        ),
        (
            Kind::Tabl,
            TABL_ST_JSON,
            TABL_ST_XML,
            TABL_ST_HASH,
            "YTEST_AR47_ST",
        ),
    ];

    for (kind, json, xml, hash, name) in cases {
        let probe = passed_probe(FakeApi::new(fixture(json)));
        let RfcRead::Read(source) = read_from_probe(probe, kind, name, "EN") else {
            panic!("the passed probe is not a read");
        };

        assert_eq!(source.rows.join("\n") + "\n", xml);
        assert_eq!(source.hash, hash);
    }
}

#[test]
fn a_refused_logon_is_refused() {
    const DENIED: &str = "sentinel_authorization_token";

    let probes = [
        RfcProbe {
            ping: Err(TransportError::Authorization(DENIED.to_owned())),
            function: None,
        },
        RfcProbe {
            ping: Ok(()),
            function: Some(Err(TransportError::Authorization(DENIED.to_owned()))),
        },
    ];

    for probe in probes {
        let RfcRead::Refused(error) = read_from_probe(probe, Kind::Doma, "YTEST_AR47_DOMA", "EN")
        else {
            panic!("the authorization refusal is not a refused logon");
        };

        assert_eq!(error, TransportError::Authorization(DENIED.to_owned()));
    }
}

#[test]
fn an_unavailable_probe_or_read_gives_a_reason() {
    const ERROR_TEXT: &str = "sentinel_error_token";

    let probes = [
        RfcProbe {
            ping: Err(TransportError::PreSendConnectivity(ERROR_TEXT.to_owned())),
            function: None,
        },
        passed_probe(FakeApi::new(fixture(DOMA_JSON)).with_release("740")),
        passed_probe(
            FakeApi::new(fixture(DOMA_JSON))
                .with_call_error(TransportError::Authorization(ERROR_TEXT.to_owned())),
        ),
    ];

    for probe in probes {
        let RfcRead::Unavailable(reason) =
            read_from_probe(probe, Kind::Doma, "YTEST_AR47_DOMA", "EN")
        else {
            panic!("the unavailable probe or read is not unavailable");
        };

        assert!(!reason.is_empty());
        assert!(!reason.chars().any(char::is_control), "{reason}");
        assert!(!reason.contains(ERROR_TEXT), "{reason} holds {ERROR_TEXT}");
    }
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

#[test]
fn the_table_type_rows_and_hash_over_rfc_equal_the_fixtures() {
    let cases = [
        (
            Kind::Ttyp,
            TTYP_AR47_JSON,
            TTYP_AR47_XML,
            TTYP_AR47_HASH,
            "YTEST_AR47_TTYP",
        ),
        (
            Kind::Ttyp,
            TTYP_SDBP_JSON,
            TTYP_SDBP_XML,
            TTYP_SDBP_HASH,
            "SDBP_T_ROOT",
        ),
    ];

    for (kind, json, xml, hash, name) in cases {
        let probe = passed_probe(FakeApi::new(fixture(json)));
        let RfcRead::Read(source) = read_from_probe(probe, kind, name, "EN") else {
            panic!("the passed probe is not a read");
        };

        assert_eq!(source.rows.join("\n") + "\n", xml);
        assert_eq!(source.hash, hash);
    }
}

#[test]
fn the_table_type_read_sends_exactly_these_calls() {
    let mut api = FakeApi::new(fixture(TTYP_AR47_JSON));
    read_ttyp(&mut api, "YTEST_AR47_TTYP", "EN").expect("the table type read");

    let text = |value: &str| TypedValue::Text(value.to_owned());
    let empty = TypedValue::Table(Vec::new());

    assert_eq!(
        api.recorded,
        vec![
            Recorded::Call(TypedCall {
                function: SYSTEM_INFO_FUNCTION.to_owned(),
                inputs: Vec::new(),
                outputs: vec![SYSTEM_INFO_STRUCTURE.to_owned()],
            }),
            Recorded::Describe(TTYP_FUNCTION.to_owned()),
            Recorded::Call(TypedCall {
                function: TTYP_FUNCTION.to_owned(),
                inputs: vec![
                    ("NAME".to_owned(), text("YTEST_AR47_TTYP")),
                    ("STATE".to_owned(), text("A")),
                    ("LANGU".to_owned(), text("E")),
                    ("DD42V_TAB".to_owned(), empty.clone()),
                    ("DD43V_TAB".to_owned(), empty),
                ],
                outputs: vec![
                    "DD40V_WA".to_owned(),
                    "GOTSTATE".to_owned(),
                    "DD42V_TAB".to_owned(),
                    "DD43V_TAB".to_owned(),
                ],
            }),
        ]
    );
}

#[test]
fn the_data_element_rows_and_hash_over_rfc_equal_the_fixtures() {
    let cases = [
        (
            Kind::Dtel,
            DTEL_DTDOM_JSON,
            DTEL_DTDOM_XML,
            DTEL_DTDOM_HASH,
            "YTEST_AR47_DTDOM",
        ),
        (
            Kind::Dtel,
            DTEL_DTBI_JSON,
            DTEL_DTBI_XML,
            DTEL_DTBI_HASH,
            "YTEST_AR47_DTBI",
        ),
    ];

    for (kind, json, xml, hash, name) in cases {
        let probe = passed_probe(FakeApi::new(fixture(json)));
        let RfcRead::Read(source) = read_from_probe(probe, kind, name, "EN") else {
            panic!("the passed probe is not a read");
        };

        assert_eq!(source.rows.join("\n") + "\n", xml);
        assert_eq!(source.hash, hash);
    }
}

#[test]
fn the_data_element_read_sends_exactly_these_calls() {
    let mut api = FakeApi::new(fixture(DTEL_DTDOM_JSON));
    read_dtel(&mut api, "YTEST_AR47_DTDOM", "EN").expect("the data element read");

    let text = |value: &str| TypedValue::Text(value.to_owned());

    assert_eq!(
        api.recorded,
        vec![
            Recorded::Call(TypedCall {
                function: SYSTEM_INFO_FUNCTION.to_owned(),
                inputs: Vec::new(),
                outputs: vec![SYSTEM_INFO_STRUCTURE.to_owned()],
            }),
            Recorded::Describe(DTEL_FUNCTION.to_owned()),
            Recorded::Call(TypedCall {
                function: DTEL_FUNCTION.to_owned(),
                inputs: vec![("IV_DTEL_NAME".to_owned(), text("YTEST_AR47_DTDOM"))],
                outputs: vec![
                    "ET_TADIR".to_owned(),
                    "EV_DD04V".to_owned(),
                    "EV_GOTSTATE".to_owned(),
                ],
            }),
        ]
    );
}

#[test]
fn a_data_element_in_another_master_language_is_unavailable() {
    let mut api = FakeApi::new(fixture(DTEL_DTDOM_JSON)).with_masterlang("D");
    let reason = read_dtel(&mut api, "YTEST_AR47_DTDOM", "EN")
        .expect_err("a data element in another master language is unavailable");

    assert!(!reason.is_empty());
    assert!(!reason.contains('D'), "{reason}");
    assert!(!reason.contains('E'), "{reason}");
}

#[test]
fn the_domain_rows_and_hash_over_rfc_equal_the_fixture() {
    let mut api = FakeApi::new(fixture(DOMA_JSON));
    let source: DdicSource = read_doma(&mut api, "YTEST_AR47_DOMA", "EN").expect("the domain read");

    assert_eq!(source.rows.join("\n") + "\n", DOMA_XML);
    assert_eq!(source.hash, DOMA_HASH);
}

#[test]
fn the_domain_read_sends_exactly_these_calls() {
    let mut api = FakeApi::new(fixture(DOMA_JSON));
    read_doma(&mut api, "YTEST_AR47_DOMA", "EN").expect("the domain read");

    let text = |value: &str| TypedValue::Text(value.to_owned());
    let empty = TypedValue::Table(Vec::new());

    assert_eq!(
        api.recorded,
        vec![
            Recorded::Call(TypedCall {
                function: SYSTEM_INFO_FUNCTION.to_owned(),
                inputs: Vec::new(),
                outputs: vec![SYSTEM_INFO_STRUCTURE.to_owned()],
            }),
            Recorded::Describe(DOMA_FUNCTION.to_owned()),
            Recorded::Call(TypedCall {
                function: DOMA_FUNCTION.to_owned(),
                inputs: vec![
                    ("DOMAIN_NAME".to_owned(), text("YTEST_AR47_DOMA")),
                    (
                        "GET_STATE".to_owned(),
                        TypedValue::Structure(vec![("DOMA".to_owned(), text("A"))]),
                    ),
                    ("LANGU".to_owned(), text("E")),
                    ("WITHTEXT".to_owned(), text("X")),
                    ("DD07V_TAB_A".to_owned(), empty.clone()),
                    ("DD07V_TAB_N".to_owned(), empty),
                ],
                outputs: vec![
                    "DD01V_WA_A".to_owned(),
                    "GOT_STATE".to_owned(),
                    "DD07V_TAB_A".to_owned(),
                ],
            }),
        ]
    );
}

#[test]
fn fixed_values_are_dropped_when_valexi_is_blank() {
    let mut parts = fixture(DOMA_JSON);
    set_field(&mut parts, "DD01V_WA_A", "VALEXI", " ");
    let mut api = FakeApi::new(parts);

    let source = read_doma(&mut api, "YTEST_AR47_DOMA", "EN").expect("the domain read");
    let output = source.rows.join("\n");

    assert!(output.contains("<DD07V_TAB/>"), "{output}");
    assert!(!output.contains("<DD07V>"), "{output}");
}

#[test]
fn an_unavailable_read_gives_a_reason_without_values() {
    const NAME: &str = "ZABSENT_PROBE";
    const ERROR_TEXT: &str = "sentinel_error_token";
    const APOSTROPHE: &str = "sentinel's_text";

    type Reader = fn(&mut dyn FunctionApi, &str, &str) -> Result<DdicSource, String>;

    #[derive(Clone, Copy)]
    enum Probe {
        Release,
        MissingModule,
        GotState,
        CallError,
        Language,
        Apostrophe,
    }

    let probes = [
        Probe::Release,
        Probe::MissingModule,
        Probe::GotState,
        Probe::CallError,
        Probe::Language,
        Probe::Apostrophe,
    ];
    let objects: [(Reader, &str, &str, &str, &str, &str); 4] = [
        (
            read_doma,
            DOMA_JSON,
            DOMA_FUNCTION,
            "DD01V_WA_A",
            "DD01V",
            "DDTEXT",
        ),
        (
            read_tabl,
            TABL_ST_JSON,
            TABL_FUNCTION,
            "P_DD02V_WA",
            "DD02V",
            "DDTEXT",
        ),
        (
            read_ttyp,
            TTYP_AR47_JSON,
            TTYP_FUNCTION,
            "DD40V_WA",
            "DD40V",
            "DDTEXT",
        ),
        (
            read_dtel,
            DTEL_DTDOM_JSON,
            DTEL_FUNCTION,
            "EV_DD04V",
            "DD04V",
            "DDTEXT",
        ),
    ];

    for (reader, json, function, part, element, field) in objects {
        for probe in probes {
            let mut parts = fixture(json);
            if matches!(probe, Probe::Apostrophe) {
                set_field(&mut parts, part, field, APOSTROPHE);
            }
            let mut api = FakeApi::new(parts);
            api = match probe {
                Probe::Release => api.with_release("740"),
                Probe::MissingModule => api.with_missing_module(),
                Probe::GotState => api.with_got_state("Q"),
                Probe::CallError => {
                    api.with_call_error(TransportError::Authorization(ERROR_TEXT.to_owned()))
                }
                Probe::Language | Probe::Apostrophe => api,
            };
            let lang = if matches!(probe, Probe::Language) {
                "ZZ"
            } else {
                "EN"
            };
            let reason = reader(&mut api, NAME, lang).expect_err("the read is unavailable");

            assert!(!reason.is_empty());
            assert!(!reason.chars().any(char::is_control), "{reason}");
            for value in [NAME, ERROR_TEXT, APOSTROPHE, "740", "Q"] {
                assert!(!reason.contains(value), "{reason} holds {value}");
            }
            if matches!(probe, Probe::Apostrophe) {
                assert!(
                    reason.contains(element) && reason.contains(field),
                    "{reason} names neither {element} nor {field}"
                );
            }

            let mut expected = Vec::new();
            match probe {
                Probe::Language => {}
                Probe::Release => expected.push(format!("call {SYSTEM_INFO_FUNCTION}")),
                Probe::MissingModule => {
                    expected.push(format!("call {SYSTEM_INFO_FUNCTION}"));
                    expected.push(format!("describe {function}"));
                }
                Probe::GotState | Probe::CallError | Probe::Apostrophe => {
                    expected.push(format!("call {SYSTEM_INFO_FUNCTION}"));
                    expected.push(format!("describe {function}"));
                    expected.push(format!("call {function}"));
                }
            }
            let steps: Vec<String> = api
                .recorded
                .iter()
                .map(|recorded| match recorded {
                    Recorded::Describe(name) => format!("describe {name}"),
                    Recorded::Call(call) => format!("call {}", call.function),
                })
                .collect();
            assert_eq!(steps, expected, "{reason}");
        }
    }
}
