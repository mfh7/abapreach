//! Message class deploy plan: checks an abapGit MSAG file and compares it with the live class.

use crate::adt::{MessageClass, MessageClassMessage, reference_text};
use crate::operation::language::sap_language;
use crate::operation::msag::{check_text, is_three_digits, render};
use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion};
use std::collections::{BTreeMap, BTreeSet};
const TEXT_LIMIT: usize = 73;
const STEXT_LIMIT: usize = 60;
const HEAD_FIELDS: [&str; 3] = ["ARBGB", "MASTERLANG", "STEXT"];
const ROW_FIELDS: [&str; 4] = ["SPRSL", "ARBGB", "MSGNR", "TEXT"];
/// One message of the file: its three-digit number and its text (empty without `TEXT`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileMessage(pub String, pub String);
/// A checked abapGit MSAG file: the master language key, description and messages.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParsedFile {
    pub master_language: String,
    pub description: String,
    pub messages: Vec<FileMessage>,
}
/// What a deploy would change: the old and new description, added messages `(number, text)`,
/// changed messages `(number, old text, new text, live selfexplainatory)`, deleted messages
/// `(number, old text)`, each list sorted by number.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Plan {
    pub description: Option<(String, String)>,
    pub added: Vec<(String, String)>,
    pub changed: Vec<(String, String, String, String)>,
    pub deleted: Vec<(String, String)>,
}
#[derive(Clone, Copy, PartialEq, Debug)]
enum Place {
    Root,
    Abap,
    Values,
    Head,
    Rows,
    Row,
    Field(usize),
}
#[derive(Default)]
struct Parser<'a> {
    name: &'a str,
    stack: Vec<Place>,
    seen: BTreeSet<String>,
    row_id: usize,
    fields: [Option<String>; 7],
    rows: Vec<(String, FileMessage)>,
    numbers: BTreeSet<String>,
    open: Option<String>,
}
fn field_of(fields: &[&str], name: &str) -> Option<usize> {
    fields.iter().position(|field| *field == name)
}
fn place(parent: Option<Place>, name: &str) -> Option<Place> {
    use Place::*;
    Some(match (parent, name) {
        (None, "abapGit") => Root,
        (Some(Root), "abap") => Abap,
        (Some(Abap), "values") => Values,
        (Some(Values), "T100A") => Head,
        (Some(Values), "T100") => Rows,
        (Some(Rows), "T100") => Row,
        (Some(Head), _) => Field(field_of(&HEAD_FIELDS, name)?),
        (Some(Row), _) => Field(3 + field_of(&ROW_FIELDS, name)?),
        _ => return None,
    })
}
fn non_empty(value: Option<String>, reason: &str) -> Result<String, String> {
    value
        .filter(|value| !value.is_empty())
        .ok_or_else(|| reason.to_owned())
}
impl Parser<'_> {
    fn enter(&mut self, element: &BytesStart<'_>, empty: bool) -> Result<(), String> {
        let name = element.local_name().into_inner();
        if self.open.is_some() {
            return Err(format!("element <{name}> inside a text field"));
        }
        let parent = self.stack.last().copied();
        let place = place(parent, name).ok_or_else(|| format!("unexpected element <{name}>"))?;
        let row = (parent == Some(Place::Row)) as usize;
        let key = format!("{parent:?}/{}/{name}", self.row_id * row);
        if place != Place::Row && !self.seen.insert(key) {
            return Err(format!("a repeated <{name}>"));
        }
        if place == Place::Root {
            check_serializer(element)?;
        }
        if place == Place::Row {
            self.row_id += 1;
            self.fields[3..].fill(None);
        }
        if empty {
            match place {
                Place::Field(index) => self.fields[index] = Some(String::new()),
                Place::Row => return Err("a row has no SPRSL".to_owned()),
                _ => {}
            }
            return Ok(());
        }
        self.stack.push(place);
        self.open = matches!(place, Place::Field(_)).then(String::new);
        Ok(())
    }
    fn leave(&mut self) -> Result<(), String> {
        let place = self.stack.pop();
        let place = place.ok_or("an end tag without an open element")?;
        if let Place::Field(index) = place {
            let value = self.open.take().ok_or("a field without text")?;
            self.fields[index] = Some(value);
        }
        if place == Place::Row {
            self.finish_row()?;
        }
        Ok(())
    }
    fn finish_row(&mut self) -> Result<(), String> {
        let [sprsl, arbgb, msgnr, text] = std::array::from_fn(|i| self.fields[3 + i].take());
        let sprsl = non_empty(sprsl, "a row has no SPRSL")?;
        let arbgb = non_empty(arbgb, "a row has no ARBGB")?;
        let msgnr = non_empty(msgnr, "a row has no MSGNR")?;
        if arbgb != self.name {
            return Err(format!("row ARBGB {arbgb:?} is not {}", self.name));
        }
        if !is_three_digits(&msgnr) {
            return Err(format!("message number {msgnr:?} is not 3 digits"));
        }
        if !self.numbers.insert(msgnr.clone()) {
            return Err(format!("message number {msgnr} appears more than once"));
        }
        let text = text.unwrap_or_default();
        check_text(&format!("message {msgnr}"), &text)?;
        if text.encode_utf16().count() > TEXT_LIMIT {
            return Err(format!("message {msgnr} is over {TEXT_LIMIT} UTF-16 units"));
        }
        self.rows.push((sprsl, FileMessage(msgnr, text)));
        Ok(())
    }
    fn text(&mut self, value: &str) -> Result<(), String> {
        match self.open.as_mut() {
            Some(buffer) => buffer.push_str(value),
            None if value.chars().all(|c| matches!(c, ' ' | '\t' | '\n' | '\r')) => {}
            None => return Err("text outside a text field".to_owned()),
        }
        Ok(())
    }
}
fn check_serializer(element: &BytesStart<'_>) -> Result<(), String> {
    let attr = element.try_get_attribute("serializer");
    let attr = attr.map_err(|error| error.to_string())?;
    let attr = attr.ok_or("the root has no serializer attribute")?;
    let value = attr.normalized_value(XmlVersion::Implicit1_0);
    let value = value.map_err(|error| error.to_string())?;
    match value.as_ref() {
        "LCL_OBJECT_MSAG" => Ok(()),
        _ => Err(format!("root serializer {value:?} is not LCL_OBJECT_MSAG")),
    }
}
/// Checks an abapGit MSAG file on its own and returns its master language key, description and
/// messages. `name` is the asked upper-case class name.
pub fn parse_file(text: &str, name: &str) -> Result<ParsedFile, String> {
    let mut reader = Reader::from_str(text);
    reader.config_mut().check_comments = true;
    let mut parser = Parser {
        name,
        ..Default::default()
    };
    loop {
        match reader.read_event().map_err(|e| format!("XML error: {e}"))? {
            Event::Start(element) => parser.enter(&element, false)?,
            Event::Empty(element) => parser.enter(&element, true)?,
            Event::End(_) => parser.leave()?,
            Event::Text(content) => parser.text(&content.xml_content(XmlVersion::Implicit1_0))?,
            Event::CData(content) => parser.text(&content.into_inner())?,
            Event::GeneralRef(reference) => {
                parser.text(&reference_text(&reference)?)?;
            }
            Event::Comment(_) | Event::Decl(_) | Event::PI(_) => {}
            Event::DocType(_) => return Err("a document type is not read".to_owned()),
            Event::Eof => break,
        }
    }
    if !parser.stack.is_empty() {
        return Err("the root element is not closed".to_owned());
    }
    let [arbgb, masterlang, stext] = std::array::from_fn(|i| parser.fields[i].take());
    let arbgb = non_empty(arbgb, "no T100A ARBGB")?;
    let master = non_empty(masterlang, "no T100A MASTERLANG")?;
    if arbgb != name {
        return Err(format!("T100A ARBGB {arbgb:?} is not {name}"));
    }
    let description = stext.unwrap_or_default();
    check_text("the description", &description)?;
    if description.encode_utf16().count() > STEXT_LIMIT {
        return Err(format!("description over {STEXT_LIMIT} UTF-16 units"));
    }
    let mut messages = Vec::with_capacity(parser.rows.len());
    for (sprsl, message) in parser.rows {
        if sprsl != master {
            return Err(format!("row {} SPRSL is not {master:?}", message.0));
        }
        messages.push(message);
    }
    Ok(ParsedFile {
        master_language: master,
        description,
        messages,
    })
}
/// Compares a checked file with the live class and returns what a deploy would change.
pub fn plan(file: &ParsedFile, live: &MessageClass) -> Result<Plan, String> {
    render(live)?;
    for message in &live.messages {
        if message.self_explainatory.as_deref() == Some("true")
            && message.documented.as_deref() == Some("true")
        {
            return Err(format!("message {} has both flags true", message.number));
        }
    }
    let key = sap_language(&live.master_language)
        .ok_or_else(|| format!("live master language {:?} is unknown", live.master_language))?;
    if file.master_language != key.to_string() {
        return Err(format!(
            "MASTERLANG {:?} does not match the live master language {:?} (key {key})",
            file.master_language, live.master_language
        ));
    }
    let mut file_by_number: BTreeMap<&str, &str> = BTreeMap::new();
    for m in &file.messages {
        file_by_number.insert(m.0.as_str(), m.1.as_str());
    }
    let mut live_by_number: BTreeMap<&str, &MessageClassMessage> = BTreeMap::new();
    for m in &live.messages {
        live_by_number.insert(m.number.as_str(), m);
    }
    let mut plan = Plan::default();
    for (number, text) in &file_by_number {
        let Some(live_message) = live_by_number.get(number) else {
            check_new_text("added", number, text)?;
            plan.added.push((number.to_string(), text.to_string()));
            continue;
        };
        let old_text = live_message.text.as_deref().unwrap_or_default();
        if old_text == *text {
            continue;
        }
        check_new_text("changed", number, text)?;
        let flag = match live_message.self_explainatory.as_deref() {
            Some(flag @ ("true" | "false")) => flag.to_owned(),
            Some(other) => {
                return Err(format!(
                    "live message {number}: selfexplainatory is {other:?}, not \"true\" or \"false\""
                ));
            }
            None => {
                return Err(format!(
                    "live message {number}: selfexplainatory is missing, not \"true\" or \"false\""
                ));
            }
        };
        let entry = (
            number.to_string(),
            old_text.to_owned(),
            text.to_string(),
            flag,
        );
        plan.changed.push(entry);
    }
    for (number, message) in &live_by_number {
        if !file_by_number.contains_key(number) {
            let entry = (number.to_string(), message.text.clone().unwrap_or_default());
            plan.deleted.push(entry);
        }
    }
    if file.description != live.description {
        if file.description.ends_with(' ') {
            return Err("the changed description ends with a blank".to_owned());
        }
        plan.description = Some((live.description.clone(), file.description.clone()));
    }
    Ok(plan)
}
fn check_new_text(label: &str, number: &str, text: &str) -> Result<(), String> {
    if text.is_empty() {
        return Err(format!("{label} {number} has an empty text"));
    }
    if text.ends_with(' ') {
        return Err(format!(
            "{label} {number} has a text that ends with a blank"
        ));
    }
    Ok(())
}
