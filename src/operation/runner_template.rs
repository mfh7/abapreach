//! The source generator of the temporary runner class.
//!
//! The class is constant code plus data. Constant code is the shared core (payload decode, value
//! re-validation, the output protocol, the system and client guards, and the helpers that every
//! type needs) and the part of one type template. The only variable token inside code is the
//! validated class name, which stands on exactly two lines: `CLASS <name> DEFINITION` and
//! `CLASS <name> IMPLEMENTATION.` The payload (see `payload.rs`) is base64 and goes into one
//! method as literal lines; no user value is ever spliced into code. `template_hash` pins the
//! constant part, and `runner_scan` checks it against the allow-list of standard SAP objects.

use sha2::{Digest, Sha256};

/// Stands in for the class name wherever the constant part is shown, hashed, or scanned.
pub const NAME_PLACEHOLDER: &str = "<NAME>";

const CORE_DECLARATIONS: &str = include_str!("runner_template/core_decl.abap");
const CORE_METHODS: &str = include_str!("runner_template/core_impl.abap");

/// The ABAP type of the `OUT` parameter of `IF_OO_ADT_CLASSRUN~MAIN`. It differs between
/// releases, so the runner declares its output reference with the type the system reports.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum OutType {
    /// `IF_OO_ADT_INTRNL_CLASSRUN`: the 7.40 and 7.50 systems, and the text of the template.
    #[default]
    Internal,
    /// `IF_OO_ADT_CLASSRUN_OUT`: newer releases.
    Out,
}

impl OutType {
    /// The type found in `SEOSUBCODF`; any other value, including none, is an error that names it.
    pub fn from_found(found: &str) -> Result<Self, String> {
        match found {
            "IF_OO_ADT_INTRNL_CLASSRUN" => Ok(Self::Internal),
            "IF_OO_ADT_CLASSRUN_OUT" => Ok(Self::Out),
            other => Err(format!(
                "the classrun OUT parameter has the type {other:?}; known types are \
                 IF_OO_ADT_INTRNL_CLASSRUN and IF_OO_ADT_CLASSRUN_OUT"
            )),
        }
    }

    /// The upper-case interface name.
    pub fn interface(self) -> &'static str {
        match self {
            Self::Internal => "IF_OO_ADT_INTRNL_CLASSRUN",
            Self::Out => "IF_OO_ADT_CLASSRUN_OUT",
        }
    }
}

/// The interface the core declaration of the template names.
const TEMPLATE_OUT_TYPE: &str = "if_oo_adt_intrnl_classrun";

/// A class name is at most 30 characters and starts with `Y` or `Z`.
const MAX_NAME: usize = 30;
/// The widest payload line the encoder writes.
const MAX_PAYLOAD_LITERAL: usize = 200;
const PAYLOAD_PREFIX: &str = "    lv_b64 = lv_b64 && '";
const PAYLOAD_SUFFIX: &str = "'.";

const PAYLOAD_HEAD: [&str; 4] = ["", "", "  METHOD payload.", "    DATA lv_b64 TYPE string."];
const PAYLOAD_TAIL: [&str; 3] = ["    rv_b64 = lv_b64.", "  ENDMETHOD.", "ENDCLASS."];

/// The part of the class that belongs to one object type. `declarations` are private-section
/// lines after the core's own; `methods` are method implementations and must include
/// `run_type`, which the core calls once the guards passed.
pub struct TypeTemplate {
    pub name: &'static str,
    pub declarations: &'static str,
    pub methods: &'static str,
}

/// The core with a `run_type` that refuses every request. It pins the shared part; the type
/// templates each add their own entry to `TEMPLATES`.
pub static CORE_ONLY: TypeTemplate = TypeTemplate {
    name: "CORE",
    declarations: "",
    methods: include_str!("runner_template/core_only.abap"),
};

/// The `TRAN` template: read, create, and delete of a report transaction.
pub static TRAN_TEMPLATE: TypeTemplate = TypeTemplate {
    name: "TRAN",
    declarations: include_str!("runner_template/tran_decl.abap"),
    methods: include_str!("runner_template/tran_impl.abap"),
};

/// The DDIC templates. The four types share one body (the payload names the type), and each has
/// its own entry so that a run selects its template by type and the pins stay per type.
pub static DTEL_TEMPLATE: TypeTemplate = ddic_template("DTEL");
pub static DOMA_TEMPLATE: TypeTemplate = ddic_template("DOMA");
pub static TABL_TEMPLATE: TypeTemplate = ddic_template("TABL");
pub static TTYP_TEMPLATE: TypeTemplate = ddic_template("TTYP");

const fn ddic_template(name: &'static str) -> TypeTemplate {
    TypeTemplate {
        name,
        declarations: include_str!("runner_template/ddic_decl.abap"),
        methods: include_str!("runner_template/ddic_impl.abap"),
    }
}

/// The `RUN_PROG` template: `run PROG` submits a report inside the runner and prints its list and
/// the ALV grid it showed. Only this template may hold the generated `SUBMIT` (see `runner_scan`).
pub static RUN_PROG_TEMPLATE: TypeTemplate = TypeTemplate {
    name: "RUN_PROG",
    declarations: include_str!("runner_template/run_prog_decl.abap"),
    methods: include_str!("runner_template/run_prog_impl.abap"),
};

/// The `SNIPPET` template: `run SNIPPET` puts the user's statements into the body of the method
/// `run_snippet`, at [`SNIPPET_MARKER`].
pub static SNIPPET_TEMPLATE: TypeTemplate = TypeTemplate {
    name: "SNIPPET",
    declarations: include_str!("runner_template/snippet_decl.abap"),
    methods: include_str!("runner_template/snippet_impl.abap"),
};

/// The `MSAG` template: `MODE=MSAG` writes the text of each existing message of a message class.
pub static MSAG_TEMPLATE: TypeTemplate = TypeTemplate {
    name: "MSAG",
    declarations: include_str!("runner_template/msag_decl.abap"),
    methods: include_str!("runner_template/msag_impl.abap"),
};

pub static TEMPLATES: [&TypeTemplate; 9] = [
    &CORE_ONLY,
    &TRAN_TEMPLATE,
    &DTEL_TEMPLATE,
    &DOMA_TEMPLATE,
    &TABL_TEMPLATE,
    &TTYP_TEMPLATE,
    &RUN_PROG_TEMPLATE,
    &SNIPPET_TEMPLATE,
    &MSAG_TEMPLATE,
];

/// The one line of the `SNIPPET` template that the snippet replaces. It is a comment, so the
/// constant part stays valid ABAP and keeps its hash.
pub const SNIPPET_MARKER: &str = "    \" ABAPREACH SNIPPET BODY";

/// A class source made for a snippet, and where the snippet stands in it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SnippetSource {
    pub source: String,
    /// The line of the class source (from 1) where the first snippet line stands.
    pub first_line: usize,
    /// How many lines the snippet has.
    pub line_count: usize,
}

/// The constant lines of a template, with the placeholder where the class name goes and without
/// payload lines.
pub fn template_lines(template: &TypeTemplate) -> Vec<String> {
    assemble(template, NAME_PLACEHOLDER, &[])
}

/// SHA-256 over the constant lines. The name and the payload cannot reach it, so a change of the
/// hash means a change of code.
pub fn template_hash(template: &TypeTemplate) -> String {
    let digest = Sha256::digest(template_lines(template).join("\n").as_bytes());

    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The class source: the constant lines, the class name on its two lines, and the payload lines.
/// The name and every payload line are checked here, so nothing outside the safe set can reach
/// the source.
pub fn generate(template: &TypeTemplate, name: &str, payload: &[String]) -> Result<String, String> {
    generate_for(template, name, payload, OutType::default())
}

/// [`generate`] for a system whose classrun `OUT` parameter has the type `out`. The type is one of
/// two fixed interface names, so it adds no user value to the code. The default type gives the
/// output of [`generate`], byte for byte.
pub fn generate_for(
    template: &TypeTemplate,
    name: &str,
    payload: &[String],
    out: OutType,
) -> Result<String, String> {
    check_name(name)?;

    if payload.is_empty() {
        return Err("the runner payload is empty".to_owned());
    }

    for line in payload {
        if payload_literal(&payload_line(line)).is_none() {
            return Err(format!(
                "a runner payload line must be 1 to {MAX_PAYLOAD_LITERAL} base64 characters: {line:?}"
            ));
        }
    }

    let mut source = assemble(template, name, payload).join("\n");

    if out != OutType::Internal {
        source = source.replacen(TEMPLATE_OUT_TYPE, &out.interface().to_ascii_lowercase(), 1);
    }

    source.push('\n');

    Ok(source)
}

/// [`generate_for`] for the `SNIPPET` template: the snippet lines go in place of the marker. The
/// snippet is the user's own code and the one place where user text reaches the class source, so
/// it is checked here against `run_snippet::check` and nothing else can enter.
pub fn generate_snippet(
    name: &str,
    payload: &[String],
    snippet: &str,
    out: OutType,
) -> Result<SnippetSource, String> {
    let lines = crate::operation::run_snippet::check(snippet)?;

    if lines.is_empty() {
        return Err("the snippet is empty".to_owned());
    }

    check_name(name)?;

    if payload.is_empty() {
        return Err("the runner payload is empty".to_owned());
    }

    for line in payload {
        if payload_literal(&payload_line(line)).is_none() {
            return Err(format!(
                "a runner payload line must be 1 to {MAX_PAYLOAD_LITERAL} base64 characters: {line:?}"
            ));
        }
    }

    let frame = assemble(&SNIPPET_TEMPLATE, name, payload);
    let at = frame
        .iter()
        .position(|line| line == SNIPPET_MARKER)
        .ok_or("the snippet template has no snippet marker")?;
    let mut all: Vec<String> = frame[..at].to_vec();

    all.extend(lines.iter().cloned());
    all.extend_from_slice(&frame[at + 1..]);

    let mut source = all.join("\n");

    if out != OutType::Internal {
        source = source.replacen(TEMPLATE_OUT_TYPE, &out.interface().to_ascii_lowercase(), 1);
    }

    source.push('\n');

    Ok(SnippetSource {
        source,
        first_line: at + 1,
        line_count: lines.len(),
    })
}

/// The source line that carries one payload literal.
fn payload_line(literal: &str) -> String {
    format!("{PAYLOAD_PREFIX}{literal}{PAYLOAD_SUFFIX}")
}

/// The literal of a payload line, or nothing when the line is any other line. The scanner skips
/// exactly these lines.
pub fn payload_literal(line: &str) -> Option<&str> {
    let literal = line
        .strip_prefix(PAYLOAD_PREFIX)?
        .strip_suffix(PAYLOAD_SUFFIX)?;
    let base64 = literal
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'='));

    (!literal.is_empty() && literal.len() <= MAX_PAYLOAD_LITERAL && base64).then_some(literal)
}

fn check_name(name: &str) -> Result<(), String> {
    let valid = name.starts_with(['Y', 'Z'])
        && name.len() <= MAX_NAME
        && name
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_');

    if valid {
        Ok(())
    } else {
        Err(format!(
            "a runner class name starts with Y or Z, has at most {MAX_NAME} characters of A-Z 0-9 _: {name:?}"
        ))
    }
}

fn assemble(template: &TypeTemplate, name: &str, payload: &[String]) -> Vec<String> {
    let mut lines = vec![format!("CLASS {name} DEFINITION")];

    lines.extend(text_lines(CORE_DECLARATIONS));
    lines.extend(text_lines(template.declarations));
    lines.extend(["ENDCLASS.".to_owned(), String::new(), String::new()]);
    lines.push(format!("CLASS {name} IMPLEMENTATION."));
    lines.extend(text_lines(CORE_METHODS));
    lines.extend(text_lines(template.methods));
    lines.extend(PAYLOAD_HEAD.map(str::to_owned));
    lines.extend(payload.iter().map(|literal| payload_line(literal)));
    lines.extend(PAYLOAD_TAIL.map(str::to_owned));

    lines
}

/// Splits on line ends only, so a checkout with CRLF gives the same lines.
fn text_lines(text: &str) -> impl Iterator<Item = String> {
    text.lines().map(str::to_owned)
}
