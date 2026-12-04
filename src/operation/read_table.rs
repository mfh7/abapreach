//! `read-table`: rows of one DDIC table or database view through the ADT data preview.
//!
//! SAP executes the data preview body as written: a `FROM` in the body overrides
//! `ddicEntityName`, and JOINs and subqueries run. So the body is never user text. It is built
//! from tokens that passed the grammar below, `preview_request` re-checks every body against the
//! entity it names, and no request is sent for an input that fails any of it.

use crate::backend::Failure;
use crate::operation::deploy::leaf_texts;
use crate::operation::dictionary::{PreviewError, TransportDictionary, check_entities};
use crate::operation::sql::{FREESTYLE_URI, VerifiedQuery};
use crate::policy::Policies;
use crate::transport::{Request, SadtTransport, TransportError};
use quick_xml::escape::resolve_predefined_entity;
use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion};

/// The largest `--rows`: the data preview of the 740 release falls back to 100 rows above it.
pub const CLI_MAX_ROWS: u32 = 5000;
/// Rows an MCP call returns when it names none.
pub const MCP_DEFAULT_ROWS: u32 = 100;
/// The largest row count of an MCP call.
pub const MCP_MAX_ROWS: u32 = 1000;
/// Output beyond this many bytes is cut at a row boundary.
pub const MAX_OUTPUT_BYTES: usize = 1 << 20;
/// The width of one `RFC_READ_TABLE` OPTIONS line.
pub const WHERE_LINE_MAX: usize = 72;

const PREVIEW_URI: &str = "/sap/bc/adt/datapreview/ddic";
const IDENTIFIER_MAX: usize = 30;
const LITERAL_MAX: usize = 255;
const WHERE_MAX: usize = 2000;
const DEPTH_MAX: usize = 16;
/// Words that are SQL syntax, never a field of a table.
pub(super) const RESERVED: [&str; 20] = [
    "SELECT", "FROM", "JOIN", "EXISTS", "UNION", "WHERE", "AND", "OR", "NOT", "IN", "BETWEEN",
    "LIKE", "IS", "NULL", "INTO", "ON", "AS", "ORDER", "GROUP", "HAVING",
];

/// What the caller asked for, before any check.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReadTableRequest {
    pub table: String,
    pub fields: Vec<String>,
    pub where_clause: Option<String>,
    pub rows: u32,
}

/// A request that passed every local rule: the only way to reach the data preview.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Query {
    table: String,
    body: String,
    rows: u32,
}

impl Query {
    /// Validates the request and applies the direct deny list. Any `Err` is a `STOP` and no
    /// connection is opened.
    pub fn new(
        request: &ReadTableRequest,
        max_rows: u32,
        policies: &Policies,
    ) -> Result<Self, String> {
        let (table, fields, condition) = query_tokens(
            &request.table,
            &request.fields,
            request.where_clause.as_deref(),
        )?;

        if request.rows == 0 || request.rows > max_rows {
            return Err(format!("rows must be between 1 and {max_rows}"));
        }

        if policies.is_read_table_denied(&table) {
            return Err(format!("table {table} is on the read_table_denied list"));
        }

        let body = render_body(&table, &fields, condition.as_deref());

        Ok(Self {
            table,
            body,
            rows: request.rows,
        })
    }

    pub fn table(&self) -> &str {
        &self.table
    }

    pub fn body(&self) -> &str {
        &self.body
    }

    pub fn rows(&self) -> u32 {
        self.rows
    }

    /// The canonical condition of the body, without `WHERE`.
    pub fn condition(&self) -> Option<&str> {
        self.body
            .split_once(" WHERE ")
            .map(|(_, condition)| condition)
    }
}

/// The row count of an MCP call: 100 when absent, 1 to 1000 otherwise.
pub fn mcp_rows(requested: Option<u32>) -> Result<u32, String> {
    match requested {
        None => Ok(MCP_DEFAULT_ROWS),
        Some(rows) if (1..=MCP_MAX_ROWS).contains(&rows) => Ok(rows),
        Some(_) => Err(format!("rows must be between 1 and {MCP_MAX_ROWS}")),
    }
}

/// An upper-case DDIC identifier: `[A-Z0-9_]`, or `/NAMESPACE/NAME`.
pub(crate) fn identifier(what: &str, text: &str) -> Result<String, String> {
    let name = text.to_ascii_uppercase();
    let plain = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    };
    let valid = name.len() <= IDENTIFIER_MAX
        && match name.strip_prefix('/') {
            Some(rest) => rest
                .split_once('/')
                .is_some_and(|(space, local)| plain(space) && plain(local)),
            None => plain(&name),
        };

    if valid {
        Ok(name)
    } else {
        Err(format!(
            "{what} {text:?} is not a DDIC identifier (letters, digits, _ or /NAMESPACE/NAME, at most {IDENTIFIER_MAX} characters)"
        ))
    }
}

pub(crate) fn field_name(text: &str) -> Result<String, String> {
    let name = identifier("field", text)?;

    if RESERVED.contains(&name.as_str()) {
        return Err(format!("field {text:?} is an SQL keyword"));
    }

    Ok(name)
}

/// Parse the tokens shared by normal `read-table` validation and the transport boundary. The
/// caller decides separately whether the table is denied by a policy.
fn query_tokens(
    table: &str,
    fields: &[String],
    where_clause: Option<&str>,
) -> Result<(String, Vec<String>, Option<String>), String> {
    let table = identifier("table", table)?;
    let fields = fields
        .iter()
        .map(|field| field_name(field.trim_matches(' ')))
        .collect::<Result<Vec<_>, _>>()?;
    let condition = where_clause.map(canonical_where).transpose()?;

    Ok((table, fields, condition))
}

fn render_body(table: &str, fields: &[String], condition: Option<&str>) -> String {
    let list = if fields.is_empty() {
        "*".to_owned()
    } else {
        fields.join(", ")
    };
    let mut body = format!("SELECT {list} FROM {table}");

    if let Some(condition) = condition {
        body.push_str(" WHERE ");
        body.push_str(condition);
    }

    body
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum Token {
    Word(String),
    Number(String),
    Literal(String),
    Operator(&'static str),
    Open,
    Close,
    Comma,
}

/// What a tokenizer hook does with a character the shared tokenizer does not know.
pub(super) enum Scan {
    /// Ignore this many characters.
    Skip(usize),
    /// Produce a token from this many characters.
    Emit(Token, usize),
}

/// Handles the character at the index, or refuses it with the full error text.
pub(super) type Unknown = fn(&[char], usize) -> Result<Scan, String>;

fn where_unknown(chars: &[char], index: usize) -> Result<Scan, String> {
    Err(format!(
        "--where: character {:?} is not allowed (only fields, comparison operators, AND/OR/NOT, parentheses and literals)",
        chars[index]
    ))
}

fn tokenize(text: &str) -> Result<Vec<Token>, String> {
    tokenize_with(text, "--where", where_unknown)
}

/// The shared tokenizer: words, numbers, quoted literals, comparison operators, parentheses and
/// commas. `unknown` decides on every other character; `label` prefixes literal errors.
pub(super) fn tokenize_with(
    text: &str,
    label: &str,
    unknown: Unknown,
) -> Result<Vec<Token>, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut tokens = Vec::new();
    let mut index = 0;

    while index < chars.len() {
        let character = chars[index];

        match character {
            ' ' => index += 1,
            '(' => {
                tokens.push(Token::Open);
                index += 1;
            }
            ')' => {
                tokens.push(Token::Close);
                index += 1;
            }
            ',' => {
                tokens.push(Token::Comma);
                index += 1;
            }
            '=' => {
                tokens.push(Token::Operator("="));
                index += 1;
            }
            '<' | '>' => {
                let next = chars.get(index + 1).copied();
                let (operator, width) = match (character, next) {
                    ('<', Some('>')) => ("<>", 2),
                    ('<', Some('=')) => ("<=", 2),
                    ('>', Some('=')) => (">=", 2),
                    ('<', _) => ("<", 1),
                    _ => (">", 1),
                };

                tokens.push(Token::Operator(operator));
                index += width;
            }
            '\'' => {
                let (value, next) = literal(&chars, index, label)?;

                tokens.push(Token::Literal(value));
                index = next;
            }
            '-' if chars.get(index + 1).is_some_and(char::is_ascii_digit) => {
                let (number, next) = number(&chars, index + 1);

                tokens.push(Token::Number(format!("-{number}")));
                index = next;
            }
            character
                if character.is_ascii_alphanumeric() || character == '_' || character == '/' =>
            {
                let end = chars[index..]
                    .iter()
                    .position(|c| !(c.is_ascii_alphanumeric() || *c == '_' || *c == '/'))
                    .map_or(chars.len(), |offset| index + offset);
                let word: String = chars[index..end].iter().collect();

                if word.bytes().all(|byte| byte.is_ascii_digit()) {
                    let (number, next) = number(&chars, index);

                    tokens.push(Token::Number(number));
                    index = next;
                } else {
                    tokens.push(Token::Word(word));
                    index = end;
                }
            }
            _ => match unknown(&chars, index)? {
                Scan::Skip(width) => index += width,
                Scan::Emit(token, width) => {
                    tokens.push(token);
                    index += width;
                }
            },
        }
    }

    Ok(tokens)
}

/// Digits with an optional fraction, starting at `start`; returns the text and the next index.
fn number(chars: &[char], start: usize) -> (String, usize) {
    let mut end = start;

    while chars.get(end).is_some_and(char::is_ascii_digit) {
        end += 1;
    }

    if chars.get(end) == Some(&'.') && chars.get(end + 1).is_some_and(char::is_ascii_digit) {
        end += 1;

        while chars.get(end).is_some_and(char::is_ascii_digit) {
            end += 1;
        }
    }

    (chars[start..end].iter().collect(), end)
}

/// The unescaped content of the string literal that opens at `start`, and the next index.
fn literal(chars: &[char], start: usize, label: &str) -> Result<(String, usize), String> {
    let mut value = String::new();
    let mut index = start + 1;

    while let Some(&character) = chars.get(index) {
        if character == '\'' {
            if chars.get(index + 1) == Some(&'\'') {
                value.push('\'');
                index += 2;

                continue;
            }

            if value.chars().count() > LITERAL_MAX {
                return Err(format!(
                    "{label}: a literal is longer than {LITERAL_MAX} characters"
                ));
            }

            return Ok((value, index + 1));
        }

        if character.is_control() || matches!(character, '\u{2028}' | '\u{2029}') {
            return Err(format!("{label}: a literal holds a control character"));
        }

        value.push(character);
        index += 1;
    }

    Err(format!("{label}: unterminated quoted literal"))
}

/// Parses the operand on the left of a predicate and returns its canonical text.
pub(super) type Operand = fn(&mut Parser<'_>) -> Result<String, String>;

pub(super) struct Parser<'a> {
    pub(super) tokens: &'a [Token],
    pub(super) position: usize,
    out: String,
    /// Prefixes every error text.
    pub(super) label: &'static str,
    operand: Operand,
    /// Whether a number may have a fraction (`1.5`); otherwise a quoted literal is required.
    decimals: bool,
    /// The table qualifiers (`alias~field`) the operands named.
    pub(super) qualifiers: Vec<String>,
}

/// A parsed condition: its canonical text, the index of the first token after it and the
/// qualifiers it named.
pub(super) struct Condition {
    pub(super) text: String,
    pub(super) next: usize,
    pub(super) qualifiers: Vec<String>,
}

/// Parses the condition that starts at token `start`; it ends before the first token that no rule
/// of the condition grammar takes. `decimals` allows numbers with a fraction.
pub(super) fn parse_condition(
    tokens: &[Token],
    start: usize,
    label: &'static str,
    operand: Operand,
    decimals: bool,
) -> Result<Condition, String> {
    let mut parser = Parser {
        tokens,
        position: start,
        out: String::new(),
        label,
        operand,
        decimals,
        qualifiers: Vec::new(),
    };

    parser.expression(0)?;

    Ok(Condition {
        text: parser.out,
        next: parser.position,
        qualifiers: parser.qualifiers,
    })
}

fn plain_operand(parser: &mut Parser<'_>) -> Result<String, String> {
    let Some(Token::Word(word)) = parser.peek().cloned() else {
        return Err(format!("{}: expected a field name", parser.label));
    };
    let field = field_name(&word).map_err(|error| format!("{}: {error}", parser.label))?;

    parser.position += 1;

    Ok(field)
}

impl Parser<'_> {
    pub(super) fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.position)
    }

    fn keyword(&self, word: &str) -> bool {
        matches!(self.peek(), Some(Token::Word(found)) if found.eq_ignore_ascii_case(word))
    }

    fn take_keyword(&mut self, word: &str) -> bool {
        if self.keyword(word) {
            self.position += 1;
            self.put(word);

            return true;
        }

        false
    }

    fn put(&mut self, text: &str) {
        if !self.out.is_empty() && text != "," {
            self.out.push(' ');
        }

        self.out.push_str(text);
    }

    fn expect_keyword(&mut self, word: &str) -> Result<(), String> {
        if self.take_keyword(word) {
            Ok(())
        } else {
            Err(format!("{}: expected {word}", self.label))
        }
    }

    fn expect(&mut self, token: &Token, text: &str) -> Result<(), String> {
        if self.peek() == Some(token) {
            self.position += 1;
            self.put(text);

            Ok(())
        } else {
            Err(format!("{}: expected {text}", self.label))
        }
    }

    fn expression(&mut self, depth: usize) -> Result<(), String> {
        if depth > DEPTH_MAX {
            return Err(format!("{}: nested too deeply", self.label));
        }

        self.conjunction(depth)?;

        while self.take_keyword("OR") {
            self.conjunction(depth)?;
        }

        Ok(())
    }

    fn conjunction(&mut self, depth: usize) -> Result<(), String> {
        self.negation(depth)?;

        while self.take_keyword("AND") {
            self.negation(depth)?;
        }

        Ok(())
    }

    fn negation(&mut self, depth: usize) -> Result<(), String> {
        if depth > DEPTH_MAX {
            return Err(format!("{}: nested too deeply", self.label));
        }

        if self.take_keyword("NOT") {
            return self.negation(depth + 1);
        }

        if self.peek() == Some(&Token::Open) {
            self.position += 1;
            self.put("(");
            self.expression(depth + 1)?;

            return self.expect(&Token::Close, ")");
        }

        self.predicate()
    }

    fn predicate(&mut self) -> Result<(), String> {
        let operand = self.operand;
        let field = operand(self)?;

        self.put(&field);

        match self.peek().cloned() {
            Some(Token::Operator(operator @ ("=" | "<>" | "<" | "<=" | ">" | ">="))) => {
                self.position += 1;
                self.put(operator);
                self.value(false)
            }
            Some(Token::Word(_)) if self.take_keyword("LIKE") => self.value(true),
            Some(Token::Word(_)) if self.take_keyword("IN") => {
                self.expect(&Token::Open, "(")?;
                self.value(false)?;

                while self.peek() == Some(&Token::Comma) {
                    self.position += 1;
                    self.put(",");
                    self.value(false)?;
                }

                self.expect(&Token::Close, ")")
            }
            Some(Token::Word(_)) if self.take_keyword("BETWEEN") => {
                self.value(false)?;
                self.expect_keyword("AND")?;
                self.value(false)
            }
            Some(Token::Word(_)) if self.take_keyword("IS") => {
                self.take_keyword("NOT");
                self.expect_keyword("NULL")
            }
            _ => Err(format!(
                "{}: expected an operator after {field}",
                self.label
            )),
        }
    }

    /// A literal operand; a string only when `text_only`.
    fn value(&mut self, text_only: bool) -> Result<(), String> {
        match self.peek().cloned() {
            Some(Token::Literal(value)) => {
                self.position += 1;
                self.put(&format!("'{}'", value.replace('\'', "''")));

                Ok(())
            }
            Some(Token::Number(number)) if !text_only && !self.decimals && number.contains('.') => {
                Err(format!(
                    "{}: a decimal number must be a quoted literal (write '{number}')",
                    self.label
                ))
            }
            Some(Token::Number(number)) if !text_only => {
                self.position += 1;
                self.put(&number);

                Ok(())
            }
            _ => Err(if text_only {
                format!("{}: expected a quoted literal", self.label)
            } else {
                format!(
                    "{}: expected a literal (a quoted string or a number)",
                    self.label
                )
            }),
        }
    }
}

/// The condition re-written from its tokens, or the first rule it breaks.
fn canonical_where(text: &str) -> Result<String, String> {
    if text.len() > WHERE_MAX {
        return Err(format!("--where is longer than {WHERE_MAX} characters"));
    }

    let tokens = tokenize(text)?;

    if tokens.is_empty() {
        return Err("--where is empty".to_owned());
    }

    let condition = parse_condition(&tokens, 0, "--where", plain_operand, true)?;

    if condition.next != tokens.len() {
        return Err("--where: unexpected text after the condition".to_owned());
    }

    Ok(condition.text)
}

/// Whether `text` is a condition in its canonical rendering: the one rule the `RFC_READ_TABLE`
/// OPTIONS lines of the transport follow, so no line holds text this grammar would not build.
pub fn validate_condition(text: &str) -> Result<(), String> {
    match canonical_where(text) {
        Ok(canonical) if canonical == text => Ok(()),
        Ok(_) => Err("the condition is not in its canonical form".to_owned()),
        Err(message) => Err(message),
    }
}

/// Parse a data-preview body with the same grammar as `Query` and require its exact canonical
/// rendering. The transport admission boundary uses this without a deny list: policy belongs to
/// the operation layer, while all admitted SQL-like syntax must still come from these tokens.
pub fn validate_preview_body(entity: &str, body: &str) -> Result<(), String> {
    let mismatch = || format!("data preview body does not read {entity}: refusing to send it");
    let rest = body.strip_prefix("SELECT ").ok_or_else(mismatch)?;
    let (list, tail) = rest.split_once(" FROM ").ok_or_else(mismatch)?;
    let (table, where_clause) = match tail.split_once(" WHERE ") {
        Some((table, condition)) => (table, Some(condition)),
        None => (tail, None),
    };
    let fields: Vec<String> = if list == "*" {
        Vec::new()
    } else {
        list.split(", ").map(str::to_owned).collect()
    };
    let (entity, fields, condition) =
        query_tokens(entity, &fields, where_clause).map_err(|_| mismatch())?;

    if table != entity || render_body(&entity, &fields, condition.as_deref()) != body {
        return Err(mismatch());
    }

    Ok(())
}

/// The data preview POST for `body`, checked against `entity`.
pub fn preview_request(entity: &str, body: &str, rows: u32) -> Result<Request, String> {
    if rows == 0 {
        return Err("data preview needs at least one row".to_owned());
    }

    validate_preview_body(entity, body)?;

    Ok(preview_post(
        format!(
            "{PREVIEW_URI}?rowNumber={rows}&ddicEntityName={}",
            entity.replace('/', "%2F")
        ),
        body,
    ))
}

/// A data preview POST: the body as plain text, any `application/*` reply.
fn preview_post(uri: String, body: &str) -> Request {
    let mut request = Request::post(uri, body.as_bytes().to_vec());

    request
        .headers
        .insert("Accept".to_owned(), "application/*".to_owned());
    request
        .headers
        .insert("Content-Type".to_owned(), "text/plain".to_owned());

    request
}

/// Splits a condition into lines of at most 72 characters for the `RFC_READ_TABLE` fallback;
/// a quoted literal is never cut.
pub fn split_where(text: &str) -> Result<Vec<String>, String> {
    let chars: Vec<char> = text.trim().chars().collect();
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut gap = "";
    let mut index = 0;

    while index < chars.len() {
        let start = index;

        if chars[index].is_whitespace() {
            while chars.get(index).is_some_and(|c| c.is_whitespace()) {
                index += 1;
            }

            gap = " ";

            continue;
        }

        if chars[index] == '\'' {
            let mut close = index + 1;

            loop {
                match chars.get(close) {
                    None => return Err(format!("--where: unterminated quoted literal: {text}")),
                    Some('\'') if chars.get(close + 1) == Some(&'\'') => close += 2,
                    Some('\'') => break,
                    Some(_) => close += 1,
                }
            }

            index = close + 1;
        } else {
            while chars
                .get(index)
                .is_some_and(|c| !c.is_whitespace() && *c != '\'')
            {
                index += 1;
            }
        }

        let token: String = chars[start..index].iter().collect();
        let width = token.chars().count();

        if width > WHERE_LINE_MAX {
            let head: String = token.chars().take(30).collect();

            return Err(format!(
                "--where: token {width} characters > {WHERE_LINE_MAX}: {head}..."
            ));
        }

        if !current.is_empty() && current.chars().count() + gap.len() + width <= WHERE_LINE_MAX {
            current.push_str(gap);
            current.push_str(&token);
        } else {
            if !current.is_empty() {
                lines.push(std::mem::take(&mut current));
            }

            current = token;
        }

        gap = "";
    }

    if !current.is_empty() {
        lines.push(current);
    }

    Ok(lines)
}

/// The rows of one data preview: column names and row-major values.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TableData {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

impl TableData {
    /// The tab-separated table, cut at a row boundary once it would pass `max_bytes`, and the
    /// number of rows left out. Tabs and line breaks inside a value become spaces.
    pub fn render(&self, max_bytes: usize) -> (String, usize) {
        let clean = |value: &str| value.replace(['\t', '\r', '\n'], " ");
        let mut text = self
            .columns
            .iter()
            .map(|column| clean(column))
            .collect::<Vec<_>>()
            .join("\t");

        for (shown, row) in self.rows.iter().enumerate() {
            let line = row
                .iter()
                .map(|value| clean(value))
                .collect::<Vec<_>>()
                .join("\t");

            if text.len() + 1 + line.len() > max_bytes {
                return (text, self.rows.len() - shown);
            }

            text.push('\n');
            text.push_str(&line);
        }

        (text, 0)
    }

    pub(crate) fn column(&self, name: &str) -> Option<usize> {
        self.columns.iter().position(|column| column == name)
    }
}

/// Why a read stopped after its checks passed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ReadTableError {
    /// The dictionary lookup refused the table or could not vouch for it: nothing was read.
    Rejected(String),
    /// The backend failed; `failure` is the routing class.
    Failed { failure: Failure, message: String },
}

impl ReadTableError {
    fn failed(failure: Failure, message: String) -> Self {
        Self::Failed { failure, message }
    }

    fn from_transport(error: &TransportError) -> Self {
        Self::failed(Failure::from(error), error.to_string())
    }
}

pub struct ReadTable;

impl ReadTable {
    /// Classifies the table through the dictionary (DD02L, DDLDEPENDENCY and DD26S for a view),
    /// applies the deny list to it and to every base table, then reads. A refusal is
    /// [`PreviewError::Refused`] (a STOP). A connection never nears the RFC limit of 36 requests:
    /// the check is bounded by `dictionary::MAX_LOOKUPS`.
    pub fn run(
        transport: &mut dyn SadtTransport,
        query: &Query,
        policies: &Policies,
    ) -> Result<TableData, PreviewError> {
        check_entities(
            &mut TransportDictionary::new(transport),
            &[query.table().to_owned()],
            policies,
        )
        .map_err(|error| PreviewError::from_check(error, "nothing was read"))?;

        let mut data = fetch(transport, query.table(), query.body(), query.rows())?;

        // The 750 release answers one row more than asked.
        data.rows.truncate(query.rows() as usize);

        Ok(data)
    }
}

pub(crate) fn rejected(message: String) -> ReadTableError {
    ReadTableError::Rejected(format!("{message}; nothing was read"))
}

/// A dictionary lookup: only a lost connection or a refused logon stay failures that routing
/// understands; anything else the lookup cannot answer is a rejection (fail closed).
pub(crate) fn lookup(
    transport: &mut dyn SadtTransport,
    entity: &str,
    body: &str,
    rows: u32,
    subject: &str,
) -> Result<TableData, ReadTableError> {
    match fetch(transport, entity, body, rows) {
        Err(ReadTableError::Failed {
            failure: failure @ (Failure::PreSendConnectivity | Failure::Authorization),
            message,
        }) => Err(ReadTableError::failed(failure, message)),
        Err(ReadTableError::Failed { message, .. }) => Err(rejected(format!(
            "cannot resolve {subject} in the ABAP dictionary ({message})"
        ))),
        other => other,
    }
}

pub(crate) fn fetch(
    transport: &mut dyn SadtTransport,
    entity: &str,
    body: &str,
    rows: u32,
) -> Result<TableData, ReadTableError> {
    let request = preview_request(entity, body, rows)
        .map_err(|message| ReadTableError::failed(Failure::Validation, message))?;

    send_preview(transport, Preview(request))
}

/// A data preview request that was built after its checks. The field is private, so only the
/// constructors below can make one and a raw `Request` cannot go through [`send_preview`].
pub(super) struct Preview(Request);

impl Preview {
    /// The freestyle POST of a verified statement: the only way to make a freestyle preview.
    pub(super) fn freestyle(query: &VerifiedQuery) -> Self {
        Self(preview_post(
            format!("{FREESTYLE_URI}?rowNumber={}", query.rows()),
            query.body(),
        ))
    }
}

/// Sends a checked data preview request and reads the reply as a table. `fetch` (DDIC preview)
/// and `sql::run` (freestyle preview) share it.
pub(super) fn send_preview(
    transport: &mut dyn SadtTransport,
    Preview(request): Preview,
) -> Result<TableData, ReadTableError> {
    let response = transport
        .request(request)
        .map_err(|error| ReadTableError::from_transport(&error))?;

    if let Some(error) = response.authorization_failure() {
        return Err(ReadTableError::from_transport(&error));
    }

    let text = String::from_utf8_lossy(&response.body);

    if response.status != 200 {
        let detail = leaf_texts(&text)
            .ok()
            .and_then(|fields| fields.get("localizedMessage").cloned())
            .filter(|message| !message.trim().is_empty());
        let message = match detail {
            Some(detail) => format!("HTTP {}: {}", response.status, detail.trim()),
            None => format!("HTTP {}", response.status),
        };
        let error = TransportError::Http {
            status: response.status,
            message: String::new(),
        };

        return Err(ReadTableError::failed(Failure::from(&error), message));
    }

    parse_preview(&text).map_err(|message| {
        ReadTableError::failed(
            Failure::Validation,
            format!("cannot read the data preview reply: {message}"),
        )
    })
}

/// The column-major `dataPreview:tableData` reply as rows.
pub fn parse_preview(xml: &str) -> Result<TableData, String> {
    let mut reader = Reader::from_str(xml);
    let mut names: Vec<String> = Vec::new();
    let mut columns: Vec<Vec<String>> = Vec::new();
    let mut value: Option<String> = None;
    let mut root = false;
    let mut depth: usize = 0;

    loop {
        match reader.read_event().map_err(|error| error.to_string())? {
            Event::Start(element) => {
                depth += 1;

                match element.local_name().into_inner() {
                    "tableData" => root = true,
                    "columns" => {
                        names.push(String::new());
                        columns.push(Vec::new());
                    }
                    "metadata" => set_name(&element, &mut names)?,
                    "data" => value = Some(String::new()),
                    _ => {}
                }
            }
            Event::Empty(element) => match element.local_name().into_inner() {
                "metadata" => set_name(&element, &mut names)?,
                "data" => columns
                    .last_mut()
                    .ok_or("a value outside a column")?
                    .push(String::new()),
                _ => {}
            },
            Event::Text(text) => {
                if let Some(value) = value.as_mut() {
                    value.push_str(&text.xml_content(XmlVersion::Implicit1_0));
                }
            }
            Event::GeneralRef(reference) => {
                if let Some(value) = value.as_mut() {
                    let resolved = match reference
                        .resolve_char_ref()
                        .map_err(|error| error.to_string())?
                    {
                        Some(character) => character.to_string(),
                        None => resolve_predefined_entity(&reference)
                            .ok_or_else(|| format!("unknown entity &{};", &*reference))?
                            .to_owned(),
                    };

                    value.push_str(&resolved);
                }
            }
            Event::End(element) => {
                depth = depth.saturating_sub(1);

                if element.local_name().into_inner() == "data" {
                    let done = value.take().unwrap_or_default();

                    columns
                        .last_mut()
                        .ok_or("a value outside a column")?
                        .push(done);
                }
            }
            Event::Eof if depth == 0 && value.is_none() => break,
            Event::Eof => return Err("the reply ends inside an element".to_owned()),
            _ => {}
        }
    }

    if !root || columns.is_empty() || names.iter().any(String::is_empty) {
        return Err("no table columns".to_owned());
    }

    let height = columns[0].len();

    if columns.iter().any(|column| column.len() != height) {
        return Err("columns have different lengths".to_owned());
    }

    let rows = (0..height)
        .map(|row| columns.iter().map(|column| column[row].clone()).collect())
        .collect();

    Ok(TableData {
        columns: names,
        rows,
    })
}

fn set_name(element: &BytesStart<'_>, names: &mut [String]) -> Result<(), String> {
    for attribute in element.attributes() {
        let attribute = attribute.map_err(|error| error.to_string())?;

        if attribute.key.local_name().into_inner() == "name" {
            let value = attribute
                .normalized_value(XmlVersion::Implicit1_0)
                .map_err(|error| error.to_string())?
                .into_owned();

            *names.last_mut().ok_or("a column name outside a column")? = value;
        }
    }

    Ok(())
}
