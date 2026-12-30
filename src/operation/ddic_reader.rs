//! Reads a table, structure, table type, data element, domain definition or text pool over RFC,
//! without the temporary runner class.

use crate::app::RfcProbe;
use crate::backend::Failure;
use crate::cli::Owner;
use crate::hash::{source_hash, validate_name_within};
use crate::operation::ddic_xml::{Part, doma_xml, dtel_xml, tabl_xml, text_xml, ttyp_xml};
use crate::operation::export::fatal;
use crate::operation::language::sap_language;
use crate::operation::payload::Kind;
use crate::operation::read::ReadError;
use crate::operation::read_ddic::RunnerRead;
use crate::operation::read_table::{ReadTableError, fetch};
use crate::operation::transport_check::sapl_program;
use crate::transport::rfc::{
    FunctionApi, SYSTEM_INFO_FUNCTION, SYSTEM_INFO_STRUCTURE, TypedCall, TypedFunction,
    TypedParameter, TypedResult, TypedValue,
};
use crate::transport::{SadtTransport, TransportError};

/// The standard function module that returns the definition of a table or structure.
const TABL_FUNCTION: &str = "RS_ABAP_GET_DDIF_TABL_E";
/// The standard function module that returns the definition of a domain and its fixed values.
const DOMA_FUNCTION: &str = "DD_DOMA_GET";
/// The standard function module that returns the definition of a table type.
const TTYP_FUNCTION: &str = "SCI_GET_TTYP";
/// The standard function module that returns the definition of a data element.
const DTEL_FUNCTION: &str = "SRTT_GET_REMOTE_DTEL_DEF";
/// The standard function module that returns the text pool of a program.
const TEXT_FUNCTION: &str = "RPY_PROGRAM_READ";
/// The system release whose reply layout the reader knows.
pub(crate) const RELEASE: &str = "758";
/// The `RFCSI_EXPORT` field that holds the release.
const RELEASE_FIELD: &str = "RFCSAPRL";
const P_NAME: &str = "P_NAME";
const P_STATE: &str = "P_STATE";
const P_LANGU: &str = "P_LANGU";
/// The table output that reports which state of the definition was read.
const GOTSTATE: &str = "P_GOTSTATE";
/// The table type input that names the object to read.
const TTYP_NAME: &str = "NAME";
/// The table type input whose value is the state to read.
const TTYP_STATE: &str = "STATE";
/// The table type input that carries the language key.
const TTYP_LANGU: &str = "LANGU";
/// The text pool input that names the program whose pool is read.
const TEXT_PROGRAM_NAME: &str = "PROGRAM_NAME";
/// The text pool input that carries the language key.
const TEXT_LANGUAGE: &str = "LANGUAGE";
/// The text pool input that limits the read to the text elements.
const TEXT_ONLY_TEXTS: &str = "ONLY_TEXTS";
/// The value that asks the text pool module for the text elements only.
const ONLY_TEXTS: &str = "X";
/// The text pool table, requested empty and read back.
const TEXTELEMENTS: &str = "TEXTELEMENTS";
/// The table type output that reports which state of the definition was read.
const TTYP_GOTSTATE: &str = "GOTSTATE";
/// The table type output that holds the header of the table type.
const DD40V_WA: &str = "DD40V_WA";
/// The table type table that holds the key fields, requested empty and read back.
const DD42V_TAB: &str = "DD42V_TAB";
/// The table type table that holds the secondary key descriptions, requested empty and read back.
const DD43V_TAB: &str = "DD43V_TAB";
/// The data element input that names the object to read.
const DTEL_NAME: &str = "IV_DTEL_NAME";
/// The data element output that holds the TADIR entry of the object.
const ET_TADIR: &str = "ET_TADIR";
/// The data element output that holds the header of the data element.
const EV_DD04V: &str = "EV_DD04V";
/// The data element output that reports which state of the definition was read.
const EV_GOTSTATE: &str = "EV_GOTSTATE";
/// The TADIR field that carries the master language of the object.
const MASTERLANG: &str = "MASTERLANG";
/// The domain input that names the object to read.
const DOMAIN_NAME: &str = "DOMAIN_NAME";
/// The domain input whose structure holds the state to read.
const GET_STATE: &str = "GET_STATE";
/// The structure field that carries the state of the definition.
const DOMA_FIELD: &str = "DOMA";
/// The domain input that carries the language key.
const LANGU: &str = "LANGU";
/// The domain input that selects reading the texts of the fixed values too.
const WITHTEXT: &str = "WITHTEXT";
/// The value that asks the domain module for the texts of the fixed values.
const WITH_TEXT: &str = "X";
/// The domain output that holds the header of the domain.
const DD01V_WA: &str = "DD01V_WA_A";
/// The domain output that holds the state of the definition.
const GOT_STATE: &str = "GOT_STATE";
/// The domain table that holds the fixed values, requested empty and read back.
const DD07V_TAB_A: &str = "DD07V_TAB_A";
/// The domain table the module reads the texts of the fixed values into, requested empty.
const DD07V_TAB_N: &str = "DD07V_TAB_N";
/// The `DD01V` field whose blank value means the domain has no fixed values.
const VALEXI: &str = "VALEXI";
/// The state the reader asks for and the one the module must report.
const ACTIVE: &str = "A";
/// The inputs of the table module call, in order.
const TABL_INPUTS: [&str; 3] = [P_NAME, P_STATE, P_LANGU];
/// The seven outputs `tabl_xml` takes, in its order.
const PARTS: [&str; 7] = [
    "P_DD02V_WA",
    "P_DD09L_WA",
    "P_DD03P_TAB",
    "P_DD05M_TAB",
    "P_DD08V_TAB",
    "P_DD35V_TAB",
    "P_DD36M_TAB",
];
/// Every output the table module call asks for, in order.
const TABL_OUTPUTS: [&str; 8] = [
    "P_DD02V_WA",
    "P_DD09L_WA",
    "P_GOTSTATE",
    "P_DD03P_TAB",
    "P_DD05M_TAB",
    "P_DD08V_TAB",
    "P_DD35V_TAB",
    "P_DD36M_TAB",
];
/// The inputs of the domain module call, in order.
const DOMA_INPUTS: [&str; 6] = [
    DOMAIN_NAME,
    GET_STATE,
    LANGU,
    WITHTEXT,
    DD07V_TAB_A,
    DD07V_TAB_N,
];
/// Every output the domain module call asks for, in order.
const DOMA_OUTPUTS: [&str; 3] = [DD01V_WA, GOT_STATE, DD07V_TAB_A];
/// The inputs of the table type module call, in order.
const TTYP_INPUTS: [&str; 5] = [TTYP_NAME, TTYP_STATE, TTYP_LANGU, DD42V_TAB, DD43V_TAB];
/// Every output the table type module call asks for, in order.
const TTYP_OUTPUTS: [&str; 4] = [DD40V_WA, TTYP_GOTSTATE, DD42V_TAB, DD43V_TAB];
/// The inputs of the data element module call, in order.
const DTEL_INPUTS: [&str; 1] = [DTEL_NAME];
/// Every output the data element module call asks for, in order.
const DTEL_OUTPUTS: [&str; 3] = [ET_TADIR, EV_DD04V, EV_GOTSTATE];
/// The inputs of the text pool module call, in order.
const TEXT_INPUTS: [&str; 4] = [
    TEXT_PROGRAM_NAME,
    TEXT_LANGUAGE,
    TEXT_ONLY_TEXTS,
    TEXTELEMENTS,
];
/// Every output the text pool module call asks for, in order.
const TEXT_OUTPUTS: [&str; 1] = [TEXTELEMENTS];

/// The outcome of the text pool lookup: the program that holds the pool, a name or owner without
/// one program, an inactive text pool, or a failed preview.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TextProgram {
    Program(String),
    Unavailable(String),
    Failed { failure: Failure, message: String },
}

/// The XML rows of a table, structure, table type, data element, domain or text pool read over
/// RFC and their source hash.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DdicSource {
    pub rows: Vec<String>,
    pub hash: String,
}

/// The outcome of a DDIC read from an RFC probe.
#[derive(Debug)]
pub enum RfcRead {
    Read(DdicSource),
    Refused(TransportError),
    Unavailable(String),
}

/// Reads many DDIC objects over RFC with one probe and one handle. The first read runs the probe
/// and checks the connection language and release once; a failure is kept for every later read. A
/// read that fails leaves the next read working.
pub struct ExportReader<'a> {
    lang: String,
    probe: Option<Box<dyn FnOnce() -> RfcProbe + 'a>>,
    stopped: Option<String>,
    key: Option<String>,
    api: Option<Box<dyn FunctionApi>>,
}

impl<'a> ExportReader<'a> {
    /// Builds a reader for the connection language `lang`, whose probe runs at the first read.
    pub fn new(lang: &str, probe: impl FnOnce() -> RfcProbe + 'a) -> Self {
        Self {
            lang: lang.to_owned(),
            probe: Some(Box::new(probe)),
            stopped: None,
            key: None,
            api: None,
        }
    }

    /// Reads one `DTEL`, `DOMA`, `TABL` or `TTYP` over the one handle. A stored failure answers
    /// `Unavailable` without sending anything; a failed object leaves the next read working.
    pub fn read(&mut self, kind: Kind, name: &str) -> RunnerRead {
        if let Some(reason) = &self.stopped {
            return RunnerRead::Unavailable(reason.clone());
        }
        if self.api.is_none()
            && let Err(reason) = self.start()
        {
            self.stopped = Some(reason.clone());
            return RunnerRead::Unavailable(reason);
        }
        let key = self.key.as_deref().expect("a started reader has a key");
        let api = self
            .api
            .as_deref_mut()
            .expect("a started reader has a handle");
        match read_described(api, kind, name, key) {
            Ok(source) => RunnerRead::Read {
                lines: source.rows,
                hash: source.hash,
            },
            Err(reason) => RunnerRead::Unavailable(reason),
        }
    }

    /// Reads the text pool of `name` whose owner program is looked up on `transport`, then reads
    /// that program's pool over the one handle. A stored failure answers `Unavailable` without a
    /// request on `transport`; a fatal owner lookup failure ends the run.
    pub fn read_text_of(
        &mut self,
        transport: &mut dyn SadtTransport,
        name: &str,
        owner: Option<Owner>,
    ) -> RunnerRead {
        if let Some(reason) = &self.stopped {
            return RunnerRead::Unavailable(reason.clone());
        }
        if self.api.is_none()
            && let Err(reason) = self.start()
        {
            self.stopped = Some(reason.clone());
            return RunnerRead::Unavailable(reason);
        }
        match text_program(transport, name, owner) {
            TextProgram::Program(program) => {
                let key = self.key.as_deref().expect("a started reader has a key");
                let api = self
                    .api
                    .as_deref_mut()
                    .expect("a started reader has a handle");
                let outcome = describe(api, TEXT_FUNCTION).and_then(|description| {
                    read_text_prepared(api, &program, key.to_owned(), description)
                });
                match outcome {
                    Ok(source) => RunnerRead::Read {
                        lines: source.rows,
                        hash: source.hash,
                    },
                    Err(reason) => RunnerRead::Unavailable(reason),
                }
            }
            TextProgram::Unavailable(reason) => RunnerRead::Unavailable(reason),
            TextProgram::Failed { failure, message } => {
                let error = ReadError {
                    failure,
                    message,
                    stop: false,
                };
                if fatal(&error) {
                    RunnerRead::End(error)
                } else {
                    RunnerRead::Failed(error.message)
                }
            }
        }
    }

    /// Runs the probe once, then checks the connection language key and release. `Err` is the
    /// reason every read answers.
    fn start(&mut self) -> Result<(), String> {
        let probe = self.probe.take().expect("the probe runs once");
        let RfcProbe { ping, function } = probe();
        if let Err(error) = ping {
            return Err(logon_reason(error, "the RFC logon failed"));
        }
        let Some(function) = function else {
            return Err("the RFC logon returned no function handle".to_owned());
        };
        let mut api = function
            .map_err(|error| logon_reason(error, "the RFC function handle could not be opened"))?;
        let key = sap_language(&self.lang)
            .ok_or_else(|| "the connection language has no SAP language key".to_owned())?;
        check_release(api.as_mut())?;
        self.key = Some(key.to_string());
        self.api = Some(api);
        Ok(())
    }
}

/// A refused logon gives its error text; any other failure gives `fallback`.
fn logon_reason(error: TransportError, fallback: &str) -> String {
    if matches!(error, TransportError::Authorization(_)) {
        error.to_string()
    } else {
        fallback.to_owned()
    }
}

/// Turns one probe into a DDIC read, a refused logon, or an unavailable reason. `probe` is taken
/// by value, so its handle is dropped when this returns. `name` goes to the reader as given and
/// `lang` is the connection's ISO language code. For `TEXT`, `name` is the program that holds the
/// pool, not the object name.
pub fn read_from_probe(probe: RfcProbe, kind: Kind, name: &str, lang: &str) -> RfcRead {
    let RfcProbe { ping, function } = probe;

    if let Err(error) = ping {
        return if matches!(error, TransportError::Authorization(_)) {
            RfcRead::Refused(error)
        } else {
            RfcRead::Unavailable("the RFC logon failed".to_owned())
        };
    }

    let Some(function) = function else {
        return RfcRead::Unavailable("the RFC logon returned no function handle".to_owned());
    };
    let mut api = match function {
        Ok(api) => api,
        Err(error) => {
            return if matches!(error, TransportError::Authorization(_)) {
                RfcRead::Refused(error)
            } else {
                RfcRead::Unavailable("the RFC function handle could not be opened".to_owned())
            };
        }
    };

    let read = match kind {
        Kind::Doma => read_doma(api.as_mut(), name, lang),
        Kind::Tabl => read_tabl(api.as_mut(), name, lang),
        Kind::Ttyp => read_ttyp(api.as_mut(), name, lang),
        Kind::Dtel => read_dtel(api.as_mut(), name, lang),
        Kind::Text => read_text(api.as_mut(), name, lang),
        _ => return RfcRead::Unavailable("this DDIC type has no RFC reader".to_owned()),
    };
    match read {
        Ok(source) => RfcRead::Read(source),
        Err(reason) => RfcRead::Unavailable(reason),
    }
}

/// Reads the active definition of the table or structure `name` over one `FunctionApi` handle.
/// `lang` is the connection's ISO language code. `Err` is the reason the read is unavailable; it
/// holds no reply value.
pub fn read_tabl(api: &mut dyn FunctionApi, name: &str, lang: &str) -> Result<DdicSource, String> {
    let (key, description) = described_module(api, lang, TABL_FUNCTION)?;
    read_tabl_prepared(api, name, key, description)
}

/// Reads the active table or structure through a described `TABL_FUNCTION` module and its
/// connection language `key`.
fn read_tabl_prepared(
    api: &mut dyn FunctionApi,
    name: &str,
    key: String,
    description: TypedFunction,
) -> Result<DdicSource, String> {
    require_parameters(&description, TABL_FUNCTION, &TABL_INPUTS, &TABL_OUTPUTS)?;

    let call = TypedCall {
        function: TABL_FUNCTION.to_owned(),
        inputs: vec![
            (P_NAME.to_owned(), TypedValue::Text(name.to_owned())),
            (P_STATE.to_owned(), TypedValue::Text(ACTIVE.to_owned())),
            (P_LANGU.to_owned(), TypedValue::Text(key)),
        ],
        outputs: TABL_OUTPUTS
            .iter()
            .map(|output| (*output).to_owned())
            .collect(),
    };
    let result = call_module(api, &call)?;

    check_gotstate(&result, TABL_FUNCTION, GOTSTATE, None)?;

    let parts = [
        part(&description, &result, TABL_FUNCTION, PARTS[0])?,
        part(&description, &result, TABL_FUNCTION, PARTS[1])?,
        part(&description, &result, TABL_FUNCTION, PARTS[2])?,
        part(&description, &result, TABL_FUNCTION, PARTS[3])?,
        part(&description, &result, TABL_FUNCTION, PARTS[4])?,
        part(&description, &result, TABL_FUNCTION, PARTS[5])?,
        part(&description, &result, TABL_FUNCTION, PARTS[6])?,
    ];
    let rows = tabl_xml(parts).map_err(|message| format!("the table XML: {message}"))?;
    let hash = source_hash(&rows);

    Ok(DdicSource { rows, hash })
}

/// Reads the active definition of the data element `name` over one `FunctionApi` handle. `lang`
/// is the connection's ISO language code. `Err` is the reason the read is unavailable; it holds
/// no reply value. The module reads in the master language of the object, so a read in another
/// master language is unavailable.
pub fn read_dtel(api: &mut dyn FunctionApi, name: &str, lang: &str) -> Result<DdicSource, String> {
    let (key, description) = described_module(api, lang, DTEL_FUNCTION)?;
    read_dtel_prepared(api, name, key, description)
}

/// Reads the active data element through a described `DTEL_FUNCTION` module and its connection
/// language `key`.
fn read_dtel_prepared(
    api: &mut dyn FunctionApi,
    name: &str,
    key: String,
    description: TypedFunction,
) -> Result<DdicSource, String> {
    require_parameters(&description, DTEL_FUNCTION, &DTEL_INPUTS, &DTEL_OUTPUTS)?;

    let call = TypedCall {
        function: DTEL_FUNCTION.to_owned(),
        inputs: vec![(DTEL_NAME.to_owned(), TypedValue::Text(name.to_owned()))],
        outputs: DTEL_OUTPUTS
            .iter()
            .map(|output| (*output).to_owned())
            .collect(),
    };
    let result = call_module(api, &call)?;

    check_gotstate(&result, DTEL_FUNCTION, EV_GOTSTATE, None)?;
    let (_, tadir) = part(&description, &result, DTEL_FUNCTION, ET_TADIR)?;
    check_masterlang(tadir, DTEL_FUNCTION, ET_TADIR, MASTERLANG, &key)?;

    let dd04v = part(&description, &result, DTEL_FUNCTION, EV_DD04V)?;
    let rows = dtel_xml(dd04v).map_err(|message| format!("the data element XML: {message}"))?;
    let hash = source_hash(&rows);

    Ok(DdicSource { rows, hash })
}

/// Reads the active definition of the table type `name` over one `FunctionApi` handle. `lang` is
/// the connection's ISO language code. `Err` is the reason the read is unavailable; it holds no
/// reply value.
pub fn read_ttyp(api: &mut dyn FunctionApi, name: &str, lang: &str) -> Result<DdicSource, String> {
    let (key, description) = described_module(api, lang, TTYP_FUNCTION)?;
    read_ttyp_prepared(api, name, key, description)
}

/// Reads the active table type through a described `TTYP_FUNCTION` module and its connection
/// language `key`.
fn read_ttyp_prepared(
    api: &mut dyn FunctionApi,
    name: &str,
    key: String,
    description: TypedFunction,
) -> Result<DdicSource, String> {
    require_parameters(&description, TTYP_FUNCTION, &TTYP_INPUTS, &TTYP_OUTPUTS)?;

    let call = TypedCall {
        function: TTYP_FUNCTION.to_owned(),
        inputs: vec![
            (TTYP_NAME.to_owned(), TypedValue::Text(name.to_owned())),
            (TTYP_STATE.to_owned(), TypedValue::Text(ACTIVE.to_owned())),
            (TTYP_LANGU.to_owned(), TypedValue::Text(key)),
            (DD42V_TAB.to_owned(), TypedValue::Table(Vec::new())),
            (DD43V_TAB.to_owned(), TypedValue::Table(Vec::new())),
        ],
        outputs: TTYP_OUTPUTS
            .iter()
            .map(|output| (*output).to_owned())
            .collect(),
    };
    let result = call_module(api, &call)?;

    check_gotstate(&result, TTYP_FUNCTION, TTYP_GOTSTATE, None)?;

    let dd40v = part(&description, &result, TTYP_FUNCTION, DD40V_WA)?;
    let dd42v = part(&description, &result, TTYP_FUNCTION, DD42V_TAB)?;
    let dd43v = part(&description, &result, TTYP_FUNCTION, DD43V_TAB)?;
    let rows = ttyp_xml(dd40v, dd42v, dd43v)
        .map_err(|message| format!("the table type XML: {message}"))?;
    let hash = source_hash(&rows);

    Ok(DdicSource { rows, hash })
}

/// Reads the active text pool of the program `program` over one `FunctionApi` handle. `lang` is
/// the connection's ISO language code. `Err` is the reason the read is unavailable; it holds no
/// reply value.
pub fn read_text(
    api: &mut dyn FunctionApi,
    program: &str,
    lang: &str,
) -> Result<DdicSource, String> {
    let (key, description) = described_module(api, lang, TEXT_FUNCTION)?;
    read_text_prepared(api, program, key, description)
}

/// Reads the active text pool of `program` through a described `TEXT_FUNCTION` module and its
/// connection language `key`.
fn read_text_prepared(
    api: &mut dyn FunctionApi,
    program: &str,
    key: String,
    description: TypedFunction,
) -> Result<DdicSource, String> {
    require_parameters(&description, TEXT_FUNCTION, &TEXT_INPUTS, &TEXT_OUTPUTS)?;

    let call = TypedCall {
        function: TEXT_FUNCTION.to_owned(),
        inputs: vec![
            (
                TEXT_PROGRAM_NAME.to_owned(),
                TypedValue::Text(program.to_owned()),
            ),
            (TEXT_LANGUAGE.to_owned(), TypedValue::Text(key)),
            (
                TEXT_ONLY_TEXTS.to_owned(),
                TypedValue::Text(ONLY_TEXTS.to_owned()),
            ),
            (TEXTELEMENTS.to_owned(), TypedValue::Table(Vec::new())),
        ],
        outputs: TEXT_OUTPUTS
            .iter()
            .map(|output| (*output).to_owned())
            .collect(),
    };
    let result = call_module(api, &call)?;

    let textelements = part(&description, &result, TEXT_FUNCTION, TEXTELEMENTS)?;
    let rows = text_xml(textelements).map_err(|message| format!("the text pool XML: {message}"))?;
    let hash = source_hash(&rows);

    Ok(DdicSource { rows, hash })
}

/// Reads the active definition of the domain `name` and its fixed values over one `FunctionApi`
/// handle. `lang` is the connection's ISO language code. `Err` is the reason the read is
/// unavailable; it holds no reply value.
pub fn read_doma(api: &mut dyn FunctionApi, name: &str, lang: &str) -> Result<DdicSource, String> {
    let (key, description) = described_module(api, lang, DOMA_FUNCTION)?;
    read_doma_prepared(api, name, key, description)
}

/// Reads the active domain through a described `DOMA_FUNCTION` module and its connection
/// language `key`.
fn read_doma_prepared(
    api: &mut dyn FunctionApi,
    name: &str,
    key: String,
    description: TypedFunction,
) -> Result<DdicSource, String> {
    require_parameters(&description, DOMA_FUNCTION, &DOMA_INPUTS, &DOMA_OUTPUTS)?;

    let call = TypedCall {
        function: DOMA_FUNCTION.to_owned(),
        inputs: vec![
            (DOMAIN_NAME.to_owned(), TypedValue::Text(name.to_owned())),
            (
                GET_STATE.to_owned(),
                TypedValue::Structure(vec![(
                    DOMA_FIELD.to_owned(),
                    TypedValue::Text(ACTIVE.to_owned()),
                )]),
            ),
            (LANGU.to_owned(), TypedValue::Text(key)),
            (WITHTEXT.to_owned(), TypedValue::Text(WITH_TEXT.to_owned())),
            (DD07V_TAB_A.to_owned(), TypedValue::Table(Vec::new())),
            (DD07V_TAB_N.to_owned(), TypedValue::Table(Vec::new())),
        ],
        outputs: DOMA_OUTPUTS
            .iter()
            .map(|output| (*output).to_owned())
            .collect(),
    };
    let result = call_module(api, &call)?;

    check_gotstate(&result, DOMA_FUNCTION, GOT_STATE, Some(DOMA_FIELD))?;

    let dd01v = part(&description, &result, DOMA_FUNCTION, DD01V_WA)?;
    let dd07v = part(&description, &result, DOMA_FUNCTION, DD07V_TAB_A)?;
    let dropped = TypedValue::Table(Vec::new());
    let dd07v = if fixed_values_present(dd01v)? {
        dd07v
    } else {
        (dd07v.0, &dropped)
    };
    let rows = doma_xml(dd01v, dd07v).map_err(|message| format!("the domain XML: {message}"))?;
    let hash = source_hash(&rows);

    Ok(DdicSource { rows, hash })
}

/// The program that carries the text pool of `name`, found by the owner rule of the class read.
/// A program whose text pool has an inactive version is unavailable. The caller passes `name`
/// upper case.
pub fn text_program(
    transport: &mut dyn SadtTransport,
    name: &str,
    owner: Option<Owner>,
) -> TextProgram {
    if validate_name_within(name, 40).is_err() {
        return TextProgram::Unavailable(
            "the object name is not valid for a data preview".to_owned(),
        );
    }

    let mut owners = Vec::new();
    if matches!(owner, None | Some(Owner::Prog))
        && let Some(result) = push_owner(&mut owners, transport, "TRDIR", "NAME", name, Owner::Prog)
    {
        return result;
    }
    if matches!(owner, None | Some(Owner::Clas))
        && name.len() <= 30
        && let Some(result) = push_owner(
            &mut owners,
            transport,
            "SEOCLASS",
            "CLSNAME",
            name,
            Owner::Clas,
        )
    {
        return result;
    }
    if matches!(owner, None | Some(Owner::Fugr))
        && name.len() <= 26
        && let Some(result) = push_owner(&mut owners, transport, "TLIBG", "AREA", name, Owner::Fugr)
    {
        return result;
    }

    match owners.as_slice() {
        [] => {
            TextProgram::Unavailable("no program, class or function group of that name".to_owned())
        }
        [Owner::Prog] => program_result(transport, name.to_owned()),
        [owner] => {
            let program = match owner {
                Owner::Clas => format!("{name:=<30}CP"),
                Owner::Fugr => sapl_program(name),
                Owner::Prog => unreachable!("the program owner returned above"),
            };
            match owner_row(transport, "TRDIR", "NAME", &program) {
                Ok(true) => program_result(transport, program),
                Ok(false) => {
                    TextProgram::Unavailable("the program of the owner does not exist".to_owned())
                }
                Err(result) => result,
            }
        }
        _ => TextProgram::Unavailable("more than one owner of that name".to_owned()),
    }
}

/// Records `kind` in `owners` when the candidate owner has a row. `Some` is the failed lookup.
fn push_owner(
    owners: &mut Vec<Owner>,
    transport: &mut dyn SadtTransport,
    entity: &str,
    column: &str,
    name: &str,
    kind: Owner,
) -> Option<TextProgram> {
    match owner_row(transport, entity, column, name) {
        Ok(true) => {
            owners.push(kind);
            None
        }
        Ok(false) => None,
        Err(result) => Some(result),
    }
}

/// Answers `Program` unless the text pool of `program` has an inactive version.
fn program_result(transport: &mut dyn SadtTransport, program: String) -> TextProgram {
    let body =
        format!("SELECT PROGNAME FROM REPOTEXT WHERE PROGNAME = '{program}' AND R3STATE = 'I'");
    match preview_rows(transport, "REPOTEXT", &body) {
        Ok(true) => TextProgram::Unavailable("the text pool has an inactive version".to_owned()),
        Ok(false) => TextProgram::Program(program),
        Err(result) => result,
    }
}

/// Whether `entity` has a row for `name` in `column`. A rejection or validation failure is
/// unavailable; every other failure is a failed read.
fn owner_row(
    transport: &mut dyn SadtTransport,
    entity: &str,
    column: &str,
    name: &str,
) -> Result<bool, TextProgram> {
    let body = format!("SELECT {column} FROM {entity} WHERE {column} = '{name}'");
    preview_rows(transport, entity, &body)
}

/// Whether the preview of `entity` for `body` returns a row. A rejection or validation failure is
/// unavailable; every other failure is a failed read.
fn preview_rows(
    transport: &mut dyn SadtTransport,
    entity: &str,
    body: &str,
) -> Result<bool, TextProgram> {
    let data = match fetch(transport, entity, body, 1) {
        Ok(data) => data,
        Err(ReadTableError::Rejected(message)) => return Err(TextProgram::Unavailable(message)),
        Err(ReadTableError::Failed {
            failure: Failure::Validation,
            message,
        }) => return Err(TextProgram::Unavailable(message)),
        Err(ReadTableError::Failed { failure, message }) => {
            return Err(TextProgram::Failed { failure, message });
        }
    };

    Ok(!data.rows.is_empty())
}

/// Reads `kind` through one described module on a connection whose language key and release the
/// caller already checked.
fn read_described(
    api: &mut dyn FunctionApi,
    kind: Kind,
    name: &str,
    key: &str,
) -> Result<DdicSource, String> {
    type Read = fn(&mut dyn FunctionApi, &str, String, TypedFunction) -> Result<DdicSource, String>;
    let (function, read): (&str, Read) = match kind {
        Kind::Doma => (DOMA_FUNCTION, read_doma_prepared),
        Kind::Tabl => (TABL_FUNCTION, read_tabl_prepared),
        Kind::Ttyp => (TTYP_FUNCTION, read_ttyp_prepared),
        Kind::Dtel => (DTEL_FUNCTION, read_dtel_prepared),
        _ => return Err("this DDIC type has no RFC reader".to_owned()),
    };
    let description = describe(api, function)?;
    read(api, name, key.to_owned(), description)
}

/// Checks the connection language key and the system release, then describes `function`. The
/// returned key is the SAP language key of the module call.
fn described_module(
    api: &mut dyn FunctionApi,
    lang: &str,
    function: &str,
) -> Result<(String, TypedFunction), String> {
    let Some(key) = sap_language(lang) else {
        return Err("the connection language has no SAP language key".to_owned());
    };

    check_release(api)?;

    Ok((key.to_string(), describe(api, function)?))
}

/// Describes `function`; a failed description or a missing module is a reason without values.
fn describe(api: &mut dyn FunctionApi, function: &str) -> Result<TypedFunction, String> {
    api.describe_function_types(function)
        .map_err(|_| format!("the description of {function} failed"))?
        .ok_or_else(|| format!("function module {function} is missing"))
}

/// Calls one described module. Every failure, an authorization refusal included, is unavailable
/// with a fixed sentence that holds no text of the transport.
fn call_module(api: &mut dyn FunctionApi, call: &TypedCall) -> Result<TypedResult, String> {
    api.call_function_typed(call)
        .map_err(|_| format!("the call of {} failed", call.function))
}

/// Whether `DD01V_WA_A` says the domain has fixed values. A missing `VALEXI` field is unavailable.
fn fixed_values_present(part: Part<'_>) -> Result<bool, String> {
    let (_, value) = part;
    let TypedValue::Structure(entries) = value else {
        return Err(format!("{DOMA_FUNCTION}: {DD01V_WA} is not a structure"));
    };
    let Some((_, value)) = entries.iter().find(|(field, _)| field == VALEXI) else {
        return Err(format!("{DOMA_FUNCTION}: {DD01V_WA} {VALEXI} is missing"));
    };
    let TypedValue::Text(text) = value else {
        return Err(format!(
            "{DOMA_FUNCTION}: {DD01V_WA} {VALEXI} is not a text value"
        ));
    };

    Ok(!text.trim_end_matches(' ').is_empty())
}

/// Asks `RFC_SYSTEM_INFO` for `RFCSI_EXPORT` and accepts only release `758`.
fn check_release(api: &mut dyn FunctionApi) -> Result<(), String> {
    let call = TypedCall {
        function: SYSTEM_INFO_FUNCTION.to_owned(),
        inputs: Vec::new(),
        outputs: vec![SYSTEM_INFO_STRUCTURE.to_owned()],
    };
    let result = api
        .call_function_typed(&call)
        .map_err(|_| format!("the call of {SYSTEM_INFO_FUNCTION} failed"))?;
    let Some((_, value)) = result
        .outputs
        .iter()
        .find(|(output, _)| output == SYSTEM_INFO_STRUCTURE)
    else {
        return Err(format!(
            "{SYSTEM_INFO_STRUCTURE} is missing from the reply of {SYSTEM_INFO_FUNCTION}"
        ));
    };
    let TypedValue::Structure(entries) = value else {
        return Err(format!("{SYSTEM_INFO_STRUCTURE} is not a structure"));
    };
    let Some((_, value)) = entries.iter().find(|(field, _)| field == RELEASE_FIELD) else {
        return Err(format!(
            "{SYSTEM_INFO_STRUCTURE} {RELEASE_FIELD} is missing"
        ));
    };
    let TypedValue::Text(text) = value else {
        return Err(format!(
            "{SYSTEM_INFO_STRUCTURE} {RELEASE_FIELD} is not a text value"
        ));
    };
    if text.trim_end_matches(' ') != RELEASE {
        return Err(format!(
            "the system release is not {RELEASE}: the DDIC read is unavailable"
        ));
    }
    Ok(())
}

/// Checks that the module describes every input and output the call names.
fn require_parameters(
    description: &TypedFunction,
    function: &str,
    inputs: &[&str],
    outputs: &[&str],
) -> Result<(), String> {
    for name in inputs.iter().chain(outputs.iter()).copied() {
        if !description
            .parameters
            .iter()
            .any(|parameter| parameter.name == name)
        {
            return Err(format!("{function}: parameter {name} is missing"));
        }
    }
    Ok(())
}

/// Accepts only the active state as the module's got-state. `field` is the field of a structure
/// output that holds the state, or `None` when the output holds the state as a text.
fn check_gotstate(
    result: &TypedResult,
    function: &str,
    output: &str,
    field: Option<&str>,
) -> Result<(), String> {
    let Some((_, value)) = result.outputs.iter().find(|(name, _)| name == output) else {
        return Err(format!("{function}: output {output} is missing"));
    };
    let (label, value) = match field {
        Some(field) => {
            let TypedValue::Structure(entries) = value else {
                return Err(format!("{function}: {output} is not a structure"));
            };
            let Some((_, value)) = entries.iter().find(|(name, _)| name == field) else {
                return Err(format!("{function}: {output} {field} is missing"));
            };
            (format!("{output} {field}"), value)
        }
        None => (output.to_owned(), value),
    };
    let TypedValue::Text(text) = value else {
        return Err(format!("{function}: {label} is not a text value"));
    };
    if text != ACTIVE {
        return Err(format!("{function}: did not return the active definition"));
    }
    Ok(())
}

/// Accepts only a `MASTERLANG` field equal to the connection language key. A missing, blank or
/// other value is unavailable with one fixed sentence that holds no reply value.
fn check_masterlang(
    tadir: &TypedValue,
    function: &str,
    output: &str,
    field: &str,
    key: &str,
) -> Result<(), String> {
    let TypedValue::Structure(entries) = tadir else {
        return Err(format!("{function}: {output} is not a structure"));
    };
    let matches = entries.iter().any(|(name, value)| {
        name == field && matches!(value, TypedValue::Text(text) if text == key)
    });
    if !matches {
        return Err("the data element master language is not the connection language".to_owned());
    }
    Ok(())
}

/// One `tabl_xml`, `doma_xml`, `ttyp_xml`, `dtel_xml` or `text_xml` part: its parameter from the
/// description and its value from the reply.
fn part<'a>(
    description: &'a TypedFunction,
    result: &'a TypedResult,
    function: &str,
    name: &str,
) -> Result<(&'a TypedParameter, &'a TypedValue), String> {
    let parameter = description
        .parameters
        .iter()
        .find(|parameter| parameter.name == name)
        .ok_or_else(|| format!("{function}: parameter {name} is missing"))?;
    let value = result
        .outputs
        .iter()
        .find(|(output, _)| output == name)
        .map(|(_, value)| value)
        .ok_or_else(|| format!("{function}: output {name} is missing"))?;

    Ok((parameter, value))
}
