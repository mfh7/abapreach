//! The RFC DDIC reader: the rows and hash against the DDIC XML fixtures, the calls it sends and
//! the reasons of an unavailable read.

mod common;

use abapreach::app::RfcProbe;
use abapreach::backend::{BackendKind, Failure};
use abapreach::cli::Owner;
use abapreach::config::Connection;
use abapreach::hash::{local_source_lines, source_hash};
use abapreach::operation::ddic_reader::{
    DdicSource, ExportReader, RfcRead, TextProgram, read_doma, read_dtel, read_from_probe,
    read_tabl, read_text, read_ttyp, text_program,
};
use abapreach::operation::delete_adt::Opener;
use abapreach::operation::deploy::CancelFlag;
use abapreach::operation::drift::{Compared, Status, compare_with_reader, report};
use abapreach::operation::export::{CollectError, LanguageOpener, MasterLogon};
use abapreach::operation::manifest::{self, Entry, FILE, Manifest};
use abapreach::operation::payload::Kind;
use abapreach::operation::read_ddic::RunnerRead;
use abapreach::operation::session_renewal::RenewingSession;
use abapreach::policy::Policies;
use abapreach::transport::rfc::{
    AbapType, Direction, FieldType, FunctionApi, FunctionCall, FunctionInfo, FunctionResult,
    TypedCall, TypedFunction, TypedParameter, TypedResult, TypedValue,
};
use abapreach::transport::{Request, Response, SadtTransport, TransportError};
use abapreach::{Exit, Factories, RfcLibraryInfo, run};
use common::{ScriptedTransport, preview};
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::path::Path;
use std::rc::Rc;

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
const TEXT_JSON: &str = include_str!("fixtures/ddic_xml/text.json");
const TEXT_XML: &str = include_str!("fixtures/ddic_xml/text.xml");
const TEXT_HASH: &str = "e9d0e40e728edf84c58c26eb7252e7bcc21e3224d3b3bd068f2915cffb130c2b";

const TABL_FUNCTION: &str = "RS_ABAP_GET_DDIF_TABL_E";
const DOMA_FUNCTION: &str = "DD_DOMA_GET";
const TTYP_FUNCTION: &str = "SCI_GET_TTYP";
const DTEL_FUNCTION: &str = "SRTT_GET_REMOTE_DTEL_DEF";
const TEXT_FUNCTION: &str = "RPY_PROGRAM_READ";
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
    calls: Option<Rc<Cell<usize>>>,
    shared: Option<Rc<RefCell<Vec<Recorded>>>>,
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
            calls: None,
            shared: None,
        }
    }

    fn with_calls(mut self, calls: Rc<Cell<usize>>) -> Self {
        self.calls = Some(calls);
        self
    }

    fn with_shared(mut self, shared: Rc<RefCell<Vec<Recorded>>>) -> Self {
        self.shared = Some(shared);
        self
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

    fn text_description(&self) -> TypedFunction {
        let mut parameters = vec![
            scalar("PROGRAM_NAME", Direction::Import),
            scalar("LANGUAGE", Direction::Import),
            scalar("ONLY_TEXTS", Direction::Import),
        ];
        parameters[0].length = 40;
        parameters.extend(self.parts.iter().map(|(parameter, _)| parameter.clone()));

        TypedFunction {
            name: TEXT_FUNCTION.to_owned(),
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
            TEXT_FUNCTION => {}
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
        let recorded = Recorded::Describe(name.to_owned());
        self.recorded.push(recorded.clone());
        if let Some(shared) = &self.shared {
            shared.borrow_mut().push(recorded);
        }
        if self.module_missing {
            return Ok(None);
        }
        match name {
            TABL_FUNCTION => Ok(Some(self.table_description())),
            DOMA_FUNCTION => Ok(Some(self.domain_description())),
            TTYP_FUNCTION => Ok(Some(self.table_type_description())),
            DTEL_FUNCTION => Ok(Some(self.data_element_description())),
            TEXT_FUNCTION => Ok(Some(self.text_description())),
            other => panic!("the reader described an unexpected module {other}"),
        }
    }

    fn call_function(&mut self, _: &FunctionCall) -> Result<FunctionResult, TransportError> {
        panic!("the DDIC reader does not call call_function")
    }

    fn call_function_typed(&mut self, call: &TypedCall) -> Result<TypedResult, TransportError> {
        let recorded = Recorded::Call(call.clone());
        self.recorded.push(recorded.clone());
        if let Some(shared) = &self.shared {
            shared.borrow_mut().push(recorded);
        }
        if let Some(calls) = &self.calls {
            calls.set(calls.get() + 1);
        }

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
        "INT4" => AbapType::Int4,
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

/// Replaces one field of one row of a table part of a reply.
fn set_table_field(
    parts: &mut [(TypedParameter, TypedValue)],
    part: &str,
    row: usize,
    field: &str,
    text: &str,
) {
    let (_, value) = parts
        .iter_mut()
        .find(|(parameter, _)| parameter.name == part)
        .unwrap_or_else(|| panic!("no part {part}"));
    let TypedValue::Table(rows) = value else {
        panic!("{part} is not a table");
    };
    let (_, value) = rows[row]
        .iter_mut()
        .find(|(name, _)| name == field)
        .unwrap_or_else(|| panic!("{part} row {row} has no field {field}"));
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
        (
            RfcProbe {
                ping: Err(TransportError::PreSendConnectivity(ERROR_TEXT.to_owned())),
                function: None,
            },
            "the RFC logon failed",
        ),
        (
            passed_probe(FakeApi::new(fixture(DOMA_JSON)).with_release("740")),
            "the system release is not 758: the DDIC read is unavailable",
        ),
        (
            passed_probe(
                FakeApi::new(fixture(DOMA_JSON))
                    .with_call_error(TransportError::Authorization(ERROR_TEXT.to_owned())),
            ),
            "the call of DD_DOMA_GET failed",
        ),
    ];

    for (probe, expected) in probes {
        let RfcRead::Unavailable(reason) =
            read_from_probe(probe, Kind::Doma, "YTEST_AR47_DOMA", "EN")
        else {
            panic!("the unavailable probe or read is not unavailable");
        };

        assert_eq!(reason, expected);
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

#[test]
fn a_text_pool_is_read_over_rfc_with_one_module_call() {
    let probe = passed_probe(FakeApi::new(fixture(TEXT_JSON)));
    let RfcRead::Read(source) = read_from_probe(probe, Kind::Text, "YTEST_AR47_TEXT", "EN") else {
        panic!("the passed probe is not a read");
    };

    assert_eq!(source.rows.join("\n") + "\n", TEXT_XML);
    assert_eq!(source.hash, TEXT_HASH);

    let text = |value: &str| TypedValue::Text(value.to_owned());
    let mut api = FakeApi::new(fixture(TEXT_JSON));
    read_text(&mut api, "YTEST_AR47_TEXT", "EN").expect("the text pool read");
    assert_eq!(
        api.recorded,
        vec![
            Recorded::Call(TypedCall {
                function: SYSTEM_INFO_FUNCTION.to_owned(),
                inputs: Vec::new(),
                outputs: vec![SYSTEM_INFO_STRUCTURE.to_owned()],
            }),
            Recorded::Describe(TEXT_FUNCTION.to_owned()),
            Recorded::Call(TypedCall {
                function: TEXT_FUNCTION.to_owned(),
                inputs: vec![
                    ("PROGRAM_NAME".to_owned(), text("YTEST_AR47_TEXT")),
                    ("LANGUAGE".to_owned(), text("E")),
                    ("ONLY_TEXTS".to_owned(), text("X")),
                    ("TEXTELEMENTS".to_owned(), TypedValue::Table(Vec::new())),
                ],
                outputs: vec!["TEXTELEMENTS".to_owned()],
            }),
        ]
    );

    let mut parts = fixture(TEXT_JSON);
    let (_, value) = parts
        .iter_mut()
        .find(|(parameter, _)| parameter.name == "TEXTELEMENTS")
        .expect("the text elements part");
    *value = TypedValue::Table(Vec::new());
    let probe = passed_probe(FakeApi::new(parts));
    let RfcRead::Read(source) = read_from_probe(probe, Kind::Text, "YTEST_AR47_TEXT", "EN") else {
        panic!("the empty text pool is not a read");
    };

    let xml = source.rows.join("\n") + "\n";
    assert!(xml.lines().any(|line| line == "   <TPOOL/>"), "{xml}");
    assert!(!xml.contains("TEXTPOOL"), "{xml}");
}

#[test]
fn an_untrusted_text_pool_read_is_unavailable() {
    let mut api = FakeApi::new(fixture(TEXT_JSON)).with_release("740");
    assert_eq!(
        read_text(&mut api, "YTEST_AR47_TEXT", "EN"),
        Err("the system release is not 758: the DDIC read is unavailable".to_owned())
    );

    let mut api = FakeApi::new(fixture(TEXT_JSON))
        .with_call_error(TransportError::Authorization("sentinel".to_owned()));
    assert_eq!(
        read_text(&mut api, "YTEST_AR47_TEXT", "EN"),
        Err("the call of RPY_PROGRAM_READ failed".to_owned())
    );

    let mut parts = fixture(TEXT_JSON);
    set_table_field(&mut parts, "TEXTELEMENTS", 0, "ENTRY", "sentinel's_text");
    let mut api = FakeApi::new(parts);
    assert_eq!(
        read_text(&mut api, "YTEST_AR47_TEXT", "EN"),
        Err("the text pool XML: TEXTPOOL ENTRY: holds a forbidden character".to_owned())
    );
}

#[test]
fn the_program_of_a_text_pool_is_found_by_its_one_owner() {
    let mut transport = PreviewTransport::new(vec![
        row_reply("NAME", Some("ZPROG")),
        row_reply("CLSNAME", None),
        row_reply("AREA", None),
        row_reply("PROGNAME", None),
    ]);
    assert_eq!(
        text_program(&mut transport, "ZPROG", None),
        TextProgram::Program("ZPROG".to_owned())
    );
    assert_eq!(
        transport.statements,
        vec![
            "SELECT NAME FROM TRDIR WHERE NAME = 'ZPROG'",
            "SELECT CLSNAME FROM SEOCLASS WHERE CLSNAME = 'ZPROG'",
            "SELECT AREA FROM TLIBG WHERE AREA = 'ZPROG'",
            "SELECT PROGNAME FROM REPOTEXT WHERE PROGNAME = 'ZPROG' AND R3STATE = 'I'",
        ]
    );

    let mut transport = PreviewTransport::new(vec![
        row_reply("CLSNAME", Some("ZCL_DEMO")),
        row_reply("NAME", Some("ZCL_DEMO======================CP")),
        row_reply("PROGNAME", None),
    ]);
    assert_eq!(
        text_program(&mut transport, "ZCL_DEMO", Some(Owner::Clas)),
        TextProgram::Program("ZCL_DEMO======================CP".to_owned())
    );
    assert_eq!(
        transport.statements,
        vec![
            "SELECT CLSNAME FROM SEOCLASS WHERE CLSNAME = 'ZCL_DEMO'",
            "SELECT NAME FROM TRDIR WHERE NAME = 'ZCL_DEMO======================CP'",
            "SELECT PROGNAME FROM REPOTEXT WHERE PROGNAME = 'ZCL_DEMO======================CP' AND R3STATE = 'I'",
        ]
    );

    let mut transport = PreviewTransport::new(vec![
        row_reply("AREA", Some("/NS/GRP")),
        row_reply("NAME", Some("/NS/SAPLGRP")),
        row_reply("PROGNAME", None),
    ]);
    assert_eq!(
        text_program(&mut transport, "/NS/GRP", Some(Owner::Fugr)),
        TextProgram::Program("/NS/SAPLGRP".to_owned())
    );
    assert_eq!(
        transport.statements,
        vec![
            "SELECT AREA FROM TLIBG WHERE AREA = '/NS/GRP'",
            "SELECT NAME FROM TRDIR WHERE NAME = '/NS/SAPLGRP'",
            "SELECT PROGNAME FROM REPOTEXT WHERE PROGNAME = '/NS/SAPLGRP' AND R3STATE = 'I'",
        ]
    );
}

#[test]
fn a_program_with_an_inactive_text_pool_has_no_text_program() {
    let mut transport = PreviewTransport::new(vec![
        row_reply("NAME", Some("ZPROG")),
        row_reply("PROGNAME", Some("ZPROG")),
    ]);
    assert_eq!(
        text_program(&mut transport, "ZPROG", Some(Owner::Prog)),
        TextProgram::Unavailable("the text pool has an inactive version".to_owned())
    );
    assert_eq!(
        transport.statements,
        vec![
            "SELECT NAME FROM TRDIR WHERE NAME = 'ZPROG'",
            "SELECT PROGNAME FROM REPOTEXT WHERE PROGNAME = 'ZPROG' AND R3STATE = 'I'",
        ]
    );

    let mut transport = PreviewTransport::new(vec![
        row_reply("CLSNAME", Some("ZCL_DEMO")),
        row_reply("NAME", Some("ZCL_DEMO======================CP")),
        row_reply("PROGNAME", Some("ZCL_DEMO======================CP")),
    ]);
    assert_eq!(
        text_program(&mut transport, "ZCL_DEMO", Some(Owner::Clas)),
        TextProgram::Unavailable("the text pool has an inactive version".to_owned())
    );
    assert_eq!(
        transport.statements,
        vec![
            "SELECT CLSNAME FROM SEOCLASS WHERE CLSNAME = 'ZCL_DEMO'",
            "SELECT NAME FROM TRDIR WHERE NAME = 'ZCL_DEMO======================CP'",
            "SELECT PROGNAME FROM REPOTEXT WHERE PROGNAME = 'ZCL_DEMO======================CP' AND R3STATE = 'I'",
        ]
    );
}

#[test]
fn a_failed_inactive_pool_preview_says_whether_the_class_may_still_read() {
    let mut transport = PreviewTransport::new(vec![
        row_reply("NAME", Some("ZPROG")),
        Ok(Response::text(403, "")),
    ]);
    let result = text_program(&mut transport, "ZPROG", Some(Owner::Prog));
    let TextProgram::Unavailable(message) = result else {
        panic!("the HTTP 403 preview is not unavailable");
    };
    assert!(message.contains("HTTP 403"), "{message}");
    assert_eq!(transport.statements.len(), 2);

    let mut transport = PreviewTransport::new(vec![
        row_reply("NAME", Some("ZPROG")),
        Ok(Response::text(401, "")),
    ]);
    let result = text_program(&mut transport, "ZPROG", Some(Owner::Prog));
    assert!(
        matches!(
            result,
            TextProgram::Failed {
                failure: Failure::Authorization,
                ..
            }
        ),
        "the HTTP 401 preview is not an authorization failure: {result:?}"
    );
    assert_eq!(transport.statements.len(), 2);
}

#[test]
fn a_name_without_one_owner_program_has_no_text_program() {
    let mut transport = PreviewTransport::new(vec![
        row_reply("NAME", None),
        row_reply("CLSNAME", None),
        row_reply("AREA", None),
    ]);
    assert_eq!(
        text_program(&mut transport, "ZGHOST", None),
        TextProgram::Unavailable("no program, class or function group of that name".to_owned())
    );
    assert_eq!(transport.statements.len(), 3);

    let mut transport = PreviewTransport::new(vec![
        row_reply("NAME", Some("ZBOTH")),
        row_reply("CLSNAME", None),
        row_reply("AREA", Some("ZBOTH")),
    ]);
    assert_eq!(
        text_program(&mut transport, "ZBOTH", None),
        TextProgram::Unavailable("more than one owner of that name".to_owned())
    );
    assert_eq!(
        transport.statements,
        vec![
            "SELECT NAME FROM TRDIR WHERE NAME = 'ZBOTH'",
            "SELECT CLSNAME FROM SEOCLASS WHERE CLSNAME = 'ZBOTH'",
            "SELECT AREA FROM TLIBG WHERE AREA = 'ZBOTH'",
        ]
    );

    let mut transport = PreviewTransport::new(vec![
        row_reply("NAME", None),
        row_reply("CLSNAME", None),
        row_reply("AREA", Some("ZGRP")),
        row_reply("NAME", None),
    ]);
    assert_eq!(
        text_program(&mut transport, "ZGRP", None),
        TextProgram::Unavailable("the program of the owner does not exist".to_owned())
    );
    assert_eq!(
        transport.statements,
        vec![
            "SELECT NAME FROM TRDIR WHERE NAME = 'ZGRP'",
            "SELECT CLSNAME FROM SEOCLASS WHERE CLSNAME = 'ZGRP'",
            "SELECT AREA FROM TLIBG WHERE AREA = 'ZGRP'",
            "SELECT NAME FROM TRDIR WHERE NAME = 'SAPLZGRP'",
        ]
    );
}

#[test]
fn a_failed_owner_preview_says_whether_the_class_may_still_read() {
    let mut transport = PreviewTransport::new(vec![Ok(Response::text(403, ""))]);
    let result = text_program(&mut transport, "ZPROG", Some(Owner::Prog));
    let TextProgram::Unavailable(message) = result else {
        panic!("the HTTP 403 preview is not unavailable");
    };
    assert!(message.contains("HTTP 403"), "{message}");
    assert_eq!(transport.statements.len(), 1);

    let mut transport = PreviewTransport::new(vec![Ok(Response::text(401, ""))]);
    let result = text_program(&mut transport, "ZPROG", Some(Owner::Prog));
    assert!(
        matches!(
            result,
            TextProgram::Failed {
                failure: Failure::Authorization,
                ..
            }
        ),
        "the HTTP 401 preview is not an authorization failure: {result:?}"
    );
    assert_eq!(transport.statements.len(), 1);

    let mut transport = PreviewTransport::new(Vec::new());
    assert_eq!(
        text_program(&mut transport, "ZPROG'X", None),
        TextProgram::Unavailable("the object name is not valid for a data preview".to_owned())
    );
    assert!(transport.statements.is_empty());
}

#[test]
fn export_reader_reads_two_objects_on_one_probe() {
    let probes = Rc::new(Cell::new(0));
    let calls = Rc::new(Cell::new(0));
    let (probe_count, call_count) = (Rc::clone(&probes), Rc::clone(&calls));
    let mut reader = ExportReader::new("EN", move || {
        probe_count.set(probe_count.get() + 1);
        passed_probe(FakeApi::new(fixture(DTEL_DTDOM_JSON)).with_calls(call_count))
    });
    for name in ["YTEST_AR47_DTDOM", "YTEST_AR47_DTBI"] {
        let RunnerRead::Read { lines, hash } = reader.read(Kind::Dtel, name) else {
            panic!("{name} is not a read");
        };
        assert_eq!(lines.join("\n") + "\n", DTEL_DTDOM_XML);
        assert_eq!(hash, DTEL_DTDOM_HASH);
    }
    assert_eq!(probes.get(), 1);
    assert_eq!(calls.get(), 3);
}

#[test]
fn export_reader_reads_the_pool_of_the_owner_program() {
    let recorded = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&recorded);
    let mut reader = ExportReader::new("EN", move || {
        passed_probe(FakeApi::new(fixture(TEXT_JSON)).with_shared(sink))
    });
    let mut transport = PreviewTransport::new(vec![
        row_reply("CLSNAME", Some("ZCL_DEMO")),
        row_reply("NAME", Some("ZCL_DEMO======================CP")),
        row_reply("PROGNAME", None),
    ]);

    let RunnerRead::Read { lines, hash } =
        reader.read_text_of(&mut transport, "ZCL_DEMO", Some(Owner::Clas))
    else {
        panic!("the class text pool is not a read");
    };

    assert_eq!(lines.join("\n") + "\n", TEXT_XML);
    assert_eq!(hash, TEXT_HASH);
    assert_eq!(
        transport.statements,
        vec![
            "SELECT CLSNAME FROM SEOCLASS WHERE CLSNAME = 'ZCL_DEMO'",
            "SELECT NAME FROM TRDIR WHERE NAME = 'ZCL_DEMO======================CP'",
            "SELECT PROGNAME FROM REPOTEXT WHERE PROGNAME = 'ZCL_DEMO======================CP' AND R3STATE = 'I'",
        ]
    );
    let recorded = recorded.borrow();
    assert!(
        recorded.iter().any(|entry| {
            matches!(
                entry,
                Recorded::Call(call)
                    if call.function == TEXT_FUNCTION
                        && call.inputs.iter().any(|(name, value)| {
                            name == "PROGRAM_NAME"
                                && matches!(value, TypedValue::Text(program)
                                    if program == "ZCL_DEMO======================CP")
                        })
            )
        }),
        "the text module call has no class pool program: {recorded:?}"
    );
}

#[test]
fn export_reader_text_lookup_failure_is_failed_or_ends_the_run() {
    let mut transport = PreviewTransport::new(vec![Ok(Response::text(500, ""))]);
    let mut reader = ExportReader::new("EN", || passed_probe(FakeApi::new(fixture(TEXT_JSON))));
    let result = reader.read_text_of(&mut transport, "ZPROG", Some(Owner::Prog));
    assert!(
        matches!(&result, RunnerRead::Unavailable(reason) if reason.contains("HTTP 500")),
        "the HTTP 500 lookup is not unavailable: {result:?}"
    );

    let mut transport = PreviewTransport::new(vec![Ok(Response::text(409, ""))]);
    let mut reader = ExportReader::new("EN", || passed_probe(FakeApi::new(fixture(TEXT_JSON))));
    let result = reader.read_text_of(&mut transport, "ZPROG", Some(Owner::Prog));
    assert!(
        matches!(&result, RunnerRead::Failed(message) if message.contains("HTTP 409")),
        "the HTTP 409 lookup is not failed: {result:?}"
    );

    let mut transport = PreviewTransport::new(vec![Ok(Response::text(401, ""))]);
    let mut reader = ExportReader::new("EN", || passed_probe(FakeApi::new(fixture(TEXT_JSON))));
    let result = reader.read_text_of(&mut transport, "ZPROG", Some(Owner::Prog));
    assert!(
        matches!(
            &result,
            RunnerRead::End(error)
                if error.failure == Failure::Authorization && error.message.contains("HTTP 401")
        ),
        "the HTTP 401 lookup does not end the run: {result:?}"
    );
}

#[test]
fn export_reader_stores_a_failed_release_check() {
    let probes = Rc::new(Cell::new(0));
    let calls = Rc::new(Cell::new(0));
    let (probe_count, call_count) = (Rc::clone(&probes), Rc::clone(&calls));
    let mut reader = ExportReader::new("EN", move || {
        probe_count.set(probe_count.get() + 1);
        passed_probe(
            FakeApi::new(fixture(DTEL_DTDOM_JSON))
                .with_release("740")
                .with_calls(call_count),
        )
    });
    let reason = RunnerRead::Unavailable(
        "the system release is not 758: the DDIC read is unavailable".to_owned(),
    );
    assert_eq!(reader.read(Kind::Dtel, "YTEST_AR47_DTDOM"), reason);
    assert_eq!(reader.read(Kind::Dtel, "YTEST_AR47_DTBI"), reason);
    assert_eq!(probes.get(), 1);
    assert_eq!(calls.get(), 1);
}

#[test]
fn export_reader_stores_a_failed_language_check() {
    let probes = Rc::new(Cell::new(0));
    let calls = Rc::new(Cell::new(0));
    let (probe_count, call_count) = (Rc::clone(&probes), Rc::clone(&calls));
    let mut reader = ExportReader::new("ZZ", move || {
        probe_count.set(probe_count.get() + 1);
        passed_probe(FakeApi::new(fixture(DTEL_DTDOM_JSON)).with_calls(call_count))
    });
    let reason =
        RunnerRead::Unavailable("the connection language has no SAP language key".to_owned());
    assert_eq!(reader.read(Kind::Dtel, "YTEST_A"), reason);
    assert_eq!(reader.read(Kind::Dtel, "YTEST_B"), reason);
    assert_eq!(probes.get(), 1);
    assert_eq!(calls.get(), 0);
}

#[test]
fn export_reader_keeps_reading_after_an_unavailable_object() {
    let probes = Rc::new(Cell::new(0));
    let probe_count = Rc::clone(&probes);
    let mut reader = ExportReader::new("EN", move || {
        probe_count.set(probe_count.get() + 1);
        passed_probe(FakeApi::new(fixture(DOMA_JSON)))
    });
    assert!(matches!(
        reader.read(Kind::Doma, "ZDOMA_A"),
        RunnerRead::Read { .. }
    ));
    assert_eq!(
        reader.read(Kind::Tabl, "ZTABL"),
        RunnerRead::Unavailable(
            "RS_ABAP_GET_DDIF_TABL_E: parameter P_DD02V_WA is missing".to_owned()
        )
    );
    assert!(matches!(
        reader.read(Kind::Doma, "ZDOMA_B"),
        RunnerRead::Read { .. }
    ));
    assert_eq!(probes.get(), 1);
}

struct PreviewTransport {
    replies: VecDeque<Result<Response, TransportError>>,
    statements: Vec<String>,
}

impl PreviewTransport {
    fn new(replies: Vec<Result<Response, TransportError>>) -> Self {
        Self {
            replies: replies.into(),
            statements: Vec::new(),
        }
    }
}

impl SadtTransport for PreviewTransport {
    fn request(&mut self, request: Request) -> Result<Response, TransportError> {
        self.statements
            .push(String::from_utf8(request.body).expect("the statement is text"));
        self.replies.pop_front().expect("no scripted preview reply")
    }

    fn close(&mut self) -> Result<(), TransportError> {
        Ok(())
    }
}

fn row_reply(column: &str, value: Option<&str>) -> Result<Response, TransportError> {
    let values: Vec<Option<&str>> = value.into_iter().map(Some).collect();
    Ok(Response::text(200, preview(&[(column, &values)])))
}

type Reply = Result<Response, TransportError>;

fn ok(body: impl AsRef<str>) -> Reply {
    Ok(Response::text(200, body.as_ref()))
}

fn dd02l(table: &str) -> Reply {
    ok(preview(&[
        ("TABNAME", &[Some(table)]),
        ("TABCLASS", &[Some("TRANSP")]),
        ("VIEWCLASS", &[None]),
    ]))
}

fn package_replies(tail: Vec<Reply>) -> ScriptedTransport {
    let mut replies = vec![
        dd02l("TDEVC"),
        ok(preview(&[
            ("DEVCLASS", &[Some("ZPKG")]),
            ("PARENTCL", &[Some("")]),
        ])),
        dd02l("TADIR"),
    ];
    replies.extend(tail);
    ScriptedTransport::replies(replies)
}

fn tadir(rows: &[(&str, &str)]) -> Reply {
    let objects: Vec<Option<&str>> = rows.iter().map(|row| Some(row.0)).collect();
    let names: Vec<Option<&str>> = rows.iter().map(|row| Some(row.1)).collect();
    ok(preview(&[("OBJECT", &objects), ("OBJ_NAME", &names)]))
}

fn drift_manifest(objects: BTreeMap<String, Entry>) -> Manifest {
    Manifest {
        format: 1,
        conn: "DEV_100".to_owned(),
        package: "ZPKG".to_owned(),
        exported_at: "2026-01-01T00:00:00Z".to_owned(),
        runner: false,
        text: true,
        objects,
        failed: BTreeMap::new(),
        skipped: BTreeMap::new(),
    }
}

fn drift_entry(file: &str, hash: &str) -> Entry {
    Entry {
        file: file.to_owned(),
        hash: hash.to_owned(),
    }
}

fn run_compare_with_reader(
    transport: &mut ScriptedTransport,
    folder: &Path,
    manifest: Manifest,
    reader: &mut ExportReader<'_>,
) -> Result<Compared, CollectError> {
    let mut open: Box<Opener<'_>> =
        Box::new(|| Err(TransportError::Protocol("not used".to_owned())));
    let mut session = RenewingSession::new(transport, &mut *open);
    let mut language: Box<LanguageOpener<'_>> =
        Box::new(|_| Err(TransportError::Protocol("not used".to_owned())));
    let mut logon = MasterLogon {
        backend: BackendKind::AdtHttp,
        language: "EN",
        open: &mut *language,
    };

    compare_with_reader(
        &mut session,
        folder,
        manifest,
        &mut logon,
        &Policies::default(),
        reader,
    )
}

fn drift_status(compared: &Compared, key: &str) -> Status {
    compared
        .rows
        .iter()
        .find(|row| row.key == key)
        .unwrap_or_else(|| panic!("no row for {key}"))
        .status
}

#[test]
fn drift_with_a_reader_compares_listed_ddic_and_text_entries() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("zpkg");
    fs::create_dir(&folder).unwrap();
    let old = "OLD\n";
    fs::write(folder.join("zdtel.dtel.xml"), old).unwrap();
    fs::write(folder.join("zprog.prog.text.xml"), TEXT_XML).unwrap();
    let manifest = drift_manifest(BTreeMap::from([
        (
            "DTEL ZDTEL".to_owned(),
            drift_entry("zdtel.dtel.xml", &source_hash(&local_source_lines(old))),
        ),
        (
            "TEXT ZPROG PROG".to_owned(),
            drift_entry("zprog.prog.text.xml", TEXT_HASH),
        ),
    ]));
    let probes = Rc::new(Cell::new(0));
    let probe_count = Rc::clone(&probes);
    let mut parts = fixture(DTEL_DTDOM_JSON);
    parts.extend(fixture(TEXT_JSON));
    let mut reader = ExportReader::new("EN", move || {
        probe_count.set(probe_count.get() + 1);
        passed_probe(FakeApi::new(parts))
    });
    let mut transport = package_replies(vec![
        tadir(&[("DTEL", "ZDTEL"), ("PROG", "ZNEVER"), ("PROG", "ZPROG")]),
        ok("REPORT znever.\n"),
        ok("REPORT zprog.\n"),
        row_reply("NAME", Some("ZPROG")),
        row_reply("PROGNAME", None),
    ]);

    let compared = run_compare_with_reader(&mut transport, &folder, manifest, &mut reader).unwrap();

    assert_eq!(probes.get(), 1);
    assert_eq!(drift_status(&compared, "DTEL ZDTEL"), Status::Sap);
    assert!(compared.live.files.contains(&(
        "zdtel.dtel.xml".to_owned(),
        DTEL_DTDOM_XML.as_bytes().to_vec(),
    )));
    assert_eq!(drift_status(&compared, "TEXT ZPROG PROG"), Status::Ok);
    assert!(
        compared
            .rows
            .iter()
            .all(|row| row.key != "TEXT ZNEVER PROG")
    );
    transport.assert_finished();
}

#[test]
fn drift_with_a_reader_that_cannot_log_on_leaves_entries_unchecked() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("zpkg");
    fs::create_dir(&folder).unwrap();
    let old_dtel = "OLD\n";
    let old_text = "OLD POOL\n";
    fs::write(folder.join("zdtel.dtel.xml"), old_dtel).unwrap();
    fs::write(folder.join("zprog.prog.text.xml"), old_text).unwrap();
    let manifest = drift_manifest(BTreeMap::from([
        (
            "DTEL ZDTEL".to_owned(),
            drift_entry(
                "zdtel.dtel.xml",
                &source_hash(&local_source_lines(old_dtel)),
            ),
        ),
        (
            "TEXT ZPROG PROG".to_owned(),
            drift_entry(
                "zprog.prog.text.xml",
                &source_hash(&local_source_lines(old_text)),
            ),
        ),
    ]));
    let probes = Rc::new(Cell::new(0));
    let probe_count = Rc::clone(&probes);
    let mut reader = ExportReader::new("EN", move || {
        probe_count.set(probe_count.get() + 1);
        RfcProbe {
            ping: Err(TransportError::Authorization("refused logon".to_owned())),
            function: None,
        }
    });
    let mut transport = package_replies(vec![
        tadir(&[("DTEL", "ZDTEL"), ("PROG", "ZPROG")]),
        ok("REPORT zprog.\n"),
    ]);

    let compared = run_compare_with_reader(&mut transport, &folder, manifest, &mut reader).unwrap();

    assert_eq!(probes.get(), 1);
    assert_eq!(drift_status(&compared, "DTEL ZDTEL"), Status::Unchecked);
    assert_eq!(
        drift_status(&compared, "TEXT ZPROG PROG"),
        Status::Unchecked
    );
    assert_eq!(transport.calls.len(), 5);
    let report = report(
        &compared.manifest,
        &compared.rows,
        &compared.live.other,
        compared.live.groups,
    );
    assert!(!report.passed);
    transport.assert_finished();
}

#[test]
fn drift_with_a_reader_text_lookup_failure_is_an_error_row_or_ends_the_compare() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("zpkg");
    fs::create_dir(&folder).unwrap();
    let old_text = "OLD POOL\n";
    fs::write(folder.join("zprog.prog.text.xml"), old_text).unwrap();
    let manifest = || {
        drift_manifest(BTreeMap::from([(
            "TEXT ZPROG PROG".to_owned(),
            drift_entry(
                "zprog.prog.text.xml",
                &source_hash(&local_source_lines(old_text)),
            ),
        )]))
    };

    let mut transport = package_replies(vec![
        tadir(&[("PROG", "ZPROG")]),
        ok("REPORT zprog.\n"),
        Ok(Response::text(409, "")),
    ]);
    let mut reader = ExportReader::new("EN", || passed_probe(FakeApi::new(fixture(TEXT_JSON))));
    let compared =
        run_compare_with_reader(&mut transport, &folder, manifest(), &mut reader).unwrap();
    let row = compared
        .rows
        .iter()
        .find(|row| row.key == "TEXT ZPROG PROG")
        .expect("the text row");
    assert_eq!(row.status, Status::Error);
    assert!(
        row.detail
            .as_deref()
            .is_some_and(|detail| detail.contains("HTTP 409")),
        "{:?}",
        row.detail
    );
    transport.assert_finished();

    let mut transport = package_replies(vec![
        tadir(&[("PROG", "ZPROG")]),
        ok("REPORT zprog.\n"),
        Ok(Response::text(401, "")),
    ]);
    let mut reader = ExportReader::new("EN", || passed_probe(FakeApi::new(fixture(TEXT_JSON))));
    let error = run_compare_with_reader(&mut transport, &folder, manifest(), &mut reader)
        .expect_err("the HTTP 401 lookup ends the compare");
    assert!(
        matches!(&error, CollectError::Read(read) if read.failure == Failure::Authorization),
        "{error:?}"
    );
    transport.assert_finished();
}

const CONFIG_WRITE_OFF: &str = r#"{"policies":{"write":"off"},"servers":[{"systemId":"DEV","host":"example.com","port":443,"clients":["100"],"rfc":{"ashost":"example.com","sysnr":"00"}}]}"#;
const CONFIG_ADT_RFC: &str = r#"{"servers":[{"systemId":"DEV","host":"example.com","port":443,"clients":["100"],"rfc":{"ashost":"example.com","sysnr":"00"}}]}"#;

struct CommandFake {
    adt: VecDeque<ScriptedTransport>,
    rfc: VecDeque<ScriptedTransport>,
    parts: Vec<(TypedParameter, TypedValue)>,
    refused_probe: Option<String>,
    probes: usize,
    adt_opened: usize,
    rfc_opened: usize,
}

impl CommandFake {
    fn new(parts: Vec<(TypedParameter, TypedValue)>) -> Self {
        Self {
            adt: VecDeque::new(),
            rfc: VecDeque::new(),
            parts,
            refused_probe: None,
            probes: 0,
            adt_opened: 0,
            rfc_opened: 0,
        }
    }
}

impl Factories for CommandFake {
    fn adt(&mut self, _: &Connection) -> abapreach::Opened {
        self.adt_opened += 1;
        self.adt
            .pop_front()
            .map(|transport| Box::new(transport) as Box<dyn SadtTransport>)
            .ok_or_else(|| TransportError::PreSendConnectivity("unexpected ADT open".to_owned()))
    }

    fn rfc(&mut self, _: &Connection) -> abapreach::Opened {
        self.rfc_opened += 1;
        self.rfc
            .pop_front()
            .map(|transport| Box::new(transport) as Box<dyn SadtTransport>)
            .ok_or_else(|| TransportError::PreSendConnectivity("unexpected RFC open".to_owned()))
    }

    fn rfc_library(&mut self, _: &Connection) -> Result<RfcLibraryInfo, String> {
        panic!("unexpected RFC library probe")
    }

    fn rfc_ping(&mut self, _: &Connection) -> Result<(), TransportError> {
        panic!("unexpected RFC ping")
    }

    fn rfc_probe(&mut self, _: &Connection) -> RfcProbe {
        self.probes += 1;
        if let Some(reason) = &self.refused_probe {
            return RfcProbe {
                ping: Err(TransportError::Authorization(reason.clone())),
                function: None,
            };
        }
        passed_probe(FakeApi::new(self.parts.clone()))
    }

    fn cancel(&self) -> CancelFlag {
        CancelFlag::default()
    }
}

fn go(
    command: &str,
    rest: &[&str],
    config: &str,
    directory: &Path,
    fake: &mut CommandFake,
) -> Exit {
    let path = directory.join("connections.json");
    fs::write(&path, config).unwrap();
    let env = BTreeMap::from([
        ("ABAP_CONNECTIONS".to_owned(), path.display().to_string()),
        ("DEV_100_USER".to_owned(), "user".to_owned()),
        ("DEV_100_PASS".to_owned(), "secret-pw".to_owned()),
    ]);
    let mut args: Vec<String> = ["abapreach", command]
        .iter()
        .map(|arg| (*arg).to_owned())
        .collect();
    args.extend(rest.iter().map(|arg| (*arg).to_owned()));
    args.extend(["--conn".to_owned(), "dev_100".to_owned()]);

    run(args, env, fake)
}

fn dtel_and_text_parts() -> Vec<(TypedParameter, TypedValue)> {
    let mut parts = fixture(DTEL_DTDOM_JSON);
    parts.extend(fixture(TEXT_JSON));
    parts
}

#[test]
fn export_command_reads_ddic_and_text_over_rfc_without_a_runner() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out");
    fs::create_dir(&out).unwrap();
    let adt = package_replies(vec![
        tadir(&[("DTEL", "ZDTEL"), ("PROG", "ZPROG")]),
        ok("REPORT zprog.\n"),
        row_reply("NAME", Some("ZPROG")),
        row_reply("PROGNAME", None),
    ]);
    let mut fake = CommandFake::new(dtel_and_text_parts());
    fake.adt.push_back(adt);

    let exit = go(
        "export",
        &["--package", "ZPKG", out.to_str().unwrap()],
        CONFIG_WRITE_OFF,
        directory.path(),
        &mut fake,
    );

    let folder = out.join("zpkg");
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(fake.probes, 1);
    assert_eq!(fake.adt_opened, 1);
    assert_eq!(fake.rfc_opened, 0);
    assert_eq!(
        fs::read(folder.join("zdtel.dtel.xml")).unwrap(),
        DTEL_DTDOM_XML.as_bytes()
    );
    assert_eq!(
        fs::read(folder.join("zprog.prog.text.xml")).unwrap(),
        TEXT_XML.as_bytes()
    );
    let manifest = manifest::parse(&fs::read(folder.join(FILE)).unwrap()).unwrap();
    assert!(!manifest.runner);
    assert!(manifest.text);
    assert_eq!(
        manifest.objects["DTEL ZDTEL"].file, "zdtel.dtel.xml",
        "{:?}",
        manifest.objects
    );
    assert_eq!(
        manifest.objects["TEXT ZPROG PROG"].file, "zprog.prog.text.xml",
        "{:?}",
        manifest.objects
    );
    assert!(manifest.skipped.is_empty(), "{:?}", manifest.skipped);
}

#[test]
fn export_command_keeps_one_reader_across_the_backend_retry() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out");
    fs::create_dir(&out).unwrap();
    let adt = package_replies(vec![
        tadir(&[("DTEL", "ZDTEL"), ("PROG", "ZPROG")]),
        ok("REPORT zprog.\n"),
        Err(TransportError::PreSendConnectivity("no route".to_owned())),
    ]);
    let rfc = package_replies(vec![
        tadir(&[("DTEL", "ZDTEL"), ("PROG", "ZPROG")]),
        ok("REPORT zprog.\n"),
        row_reply("NAME", Some("ZPROG")),
        row_reply("PROGNAME", None),
    ]);
    let mut fake = CommandFake::new(dtel_and_text_parts());
    fake.adt.push_back(adt);
    fake.rfc.push_back(rfc);

    let exit = go(
        "export",
        &["--package", "ZPKG", out.to_str().unwrap()],
        CONFIG_ADT_RFC,
        directory.path(),
        &mut fake,
    );

    let folder = out.join("zpkg");
    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(fake.probes, 1);
    assert_eq!(fake.adt_opened, 1);
    assert_eq!(fake.rfc_opened, 1);
    assert_eq!(
        fs::read(folder.join("zdtel.dtel.xml")).unwrap(),
        DTEL_DTDOM_XML.as_bytes()
    );
    assert_eq!(
        fs::read(folder.join("zprog.prog.text.xml")).unwrap(),
        TEXT_XML.as_bytes()
    );
    let manifest = manifest::parse(&fs::read(folder.join(FILE)).unwrap()).unwrap();
    assert!(!manifest.runner);
    assert!(manifest.objects.contains_key("DTEL ZDTEL"));
    assert!(manifest.objects.contains_key("TEXT ZPROG PROG"));
}

fn drift_entry_file(folder: &Path, file: &str, content: &str) -> Entry {
    fs::write(folder.join(file), content).unwrap();
    drift_entry(file, &source_hash(&local_source_lines(content)))
}

fn drift_command_folder(directory: &Path) -> std::path::PathBuf {
    let folder = directory.join("zpkg");
    fs::create_dir(&folder).unwrap();
    let manifest = drift_manifest(BTreeMap::from([
        (
            "DTEL ZDTEL".to_owned(),
            drift_entry_file(&folder, "zdtel.dtel.xml", "OLD DTEL\n"),
        ),
        (
            "PROG ZPROG".to_owned(),
            drift_entry_file(&folder, "zprog.prog.abap", "REPORT zprog.\n"),
        ),
        (
            "TEXT ZPROG PROG".to_owned(),
            drift_entry_file(&folder, "zprog.prog.text.xml", "OLD POOL\n"),
        ),
    ]));
    manifest::save(&folder, &manifest).unwrap();
    folder
}

#[test]
fn drift_command_pulls_ddic_and_text_over_rfc_without_a_runner() {
    let directory = tempfile::tempdir().unwrap();
    let folder = drift_command_folder(directory.path());
    let adt = package_replies(vec![
        tadir(&[("DTEL", "ZDTEL"), ("PROG", "ZPROG")]),
        ok("REPORT zprog.\n"),
        row_reply("NAME", Some("ZPROG")),
        row_reply("PROGNAME", None),
    ]);
    let mut fake = CommandFake::new(dtel_and_text_parts());
    fake.adt.push_back(adt);

    let exit = go(
        "drift",
        &[folder.to_str().unwrap(), "--pull"],
        CONFIG_WRITE_OFF,
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(exit.stderr, "");
    assert_eq!(
        exit.stdout,
        "PULLED DTEL ZDTEL\nPULLED TEXT ZPROG PROG\nDRIFT: 1 OK, 2 PULLED"
    );
    assert_eq!(fake.probes, 1);
    assert_eq!(fake.adt_opened, 1);
    assert_eq!(fake.rfc_opened, 0);
    assert_eq!(
        fs::read(folder.join("zdtel.dtel.xml")).unwrap(),
        DTEL_DTDOM_XML.as_bytes()
    );
    assert_eq!(
        fs::read(folder.join("zprog.prog.text.xml")).unwrap(),
        TEXT_XML.as_bytes()
    );
    let saved = manifest::parse(&fs::read(folder.join(FILE)).unwrap()).unwrap();
    assert_eq!(saved.objects["DTEL ZDTEL"].hash, DTEL_DTDOM_HASH);
    assert_eq!(saved.objects["TEXT ZPROG PROG"].hash, TEXT_HASH);
}

#[test]
fn drift_command_notes_why_entries_stay_unchecked() {
    let directory = tempfile::tempdir().unwrap();
    let folder = drift_command_folder(directory.path());
    let adt = package_replies(vec![
        tadir(&[("DTEL", "ZDTEL"), ("PROG", "ZPROG")]),
        ok("REPORT zprog.\n"),
    ]);
    let mut fake = CommandFake::new(dtel_and_text_parts());
    fake.refused_probe = Some("refused logon".to_owned());
    fake.adt.push_back(adt);

    let exit = go(
        "drift",
        &[folder.to_str().unwrap()],
        CONFIG_WRITE_OFF,
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 1);
    assert_eq!(
        exit.stdout,
        "UNCHECKED DTEL ZDTEL\nUNCHECKED TEXT ZPROG PROG\nDRIFT: 1 OK, 2 UNCHECKED"
    );
    assert_eq!(
        exit.stderr,
        "NOTE: 2 entries not read over RFC without --runner (authorization failed: refused logon)"
    );
    assert_eq!(fake.probes, 1);
    assert_eq!(fake.adt_opened, 1);
    assert_eq!(fake.rfc_opened, 0);
}

#[test]
fn drift_command_keeps_one_reader_across_the_backend_retry() {
    let directory = tempfile::tempdir().unwrap();
    let folder = drift_command_folder(directory.path());
    let adt = package_replies(vec![
        tadir(&[("DTEL", "ZDTEL"), ("PROG", "ZPROG")]),
        ok("REPORT zprog.\n"),
        Err(TransportError::PreSendConnectivity("no route".to_owned())),
    ]);
    let rfc = package_replies(vec![
        tadir(&[("DTEL", "ZDTEL"), ("PROG", "ZPROG")]),
        ok("REPORT zprog.\n"),
        row_reply("NAME", Some("ZPROG")),
        row_reply("PROGNAME", None),
    ]);
    let mut fake = CommandFake::new(dtel_and_text_parts());
    fake.adt.push_back(adt);
    fake.rfc.push_back(rfc);

    let exit = go(
        "drift",
        &[folder.to_str().unwrap(), "--pull"],
        CONFIG_ADT_RFC,
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 0, "{}", exit.stderr);
    assert_eq!(fake.probes, 1);
    assert_eq!(fake.adt_opened, 1);
    assert_eq!(fake.rfc_opened, 1);
    assert_eq!(
        fs::read(folder.join("zdtel.dtel.xml")).unwrap(),
        DTEL_DTDOM_XML.as_bytes()
    );
    assert_eq!(
        fs::read(folder.join("zprog.prog.text.xml")).unwrap(),
        TEXT_XML.as_bytes()
    );
}

#[test]
fn drift_command_with_backend_adt_opens_no_reader() {
    let directory = tempfile::tempdir().unwrap();
    let folder = directory.path().join("zpkg");
    fs::create_dir(&folder).unwrap();
    let manifest = drift_manifest(BTreeMap::from([(
        "DTEL ZDTEL".to_owned(),
        drift_entry_file(&folder, "zdtel.dtel.xml", "OLD DTEL\n"),
    )]));
    manifest::save(&folder, &manifest).unwrap();
    let adt = package_replies(vec![tadir(&[("DTEL", "ZDTEL")])]);
    let mut fake = CommandFake::new(dtel_and_text_parts());
    fake.adt.push_back(adt);

    let exit = go(
        "drift",
        &[folder.to_str().unwrap(), "--backend", "adt"],
        CONFIG_ADT_RFC,
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 1);
    assert_eq!(
        exit.stdout,
        "UNCHECKED DTEL ZDTEL\nDRIFT: 0 OK, 1 UNCHECKED"
    );
    assert_eq!(exit.stderr, "");
    assert_eq!(fake.probes, 0);
    assert_eq!(fake.adt_opened, 1);
    assert_eq!(fake.rfc_opened, 0);
}
