//! `atc`: the ABAP Test Cockpit requests and reply parsers over `/sap/bc/adt/atc`.

use crate::operation::aunit::AunitTarget;
use crate::transport::Request;
use quick_xml::Reader;
use quick_xml::XmlVersion;
use quick_xml::events::Event;

const ATC_URI: &str = "/sap/bc/adt/atc";
const XML: &str = "application/xml";
const CUSTOMIZING_ACCEPT: &str = "application/xml, application/vnd.sap.atc.customizing-v1+xml";

/// The verdict limit of one run.
pub const MAXIMUM_VERDICTS: u32 = 10000;

/// The ATC customizing.
pub fn customizing_request() -> Request {
    let mut request = Request::get(format!("{ATC_URI}/customizing"));

    request
        .headers
        .insert("Accept".to_owned(), CUSTOMIZING_ACCEPT.to_owned());

    request
}

/// A worklist for one check variant. The variant goes into the query as it is.
pub fn worklist_request(variant: &str) -> Request {
    let mut request = Request::post(
        format!("{ATC_URI}/worklists?checkVariant={variant}"),
        Vec::new(),
    );

    request
        .headers
        .insert("Accept".to_owned(), "text/plain".to_owned());

    request
}

/// A run of the objects in the given order on one worklist.
pub fn run_request(worklist_id: &str, objects: &[AunitTarget]) -> Request {
    let references: String = objects
        .iter()
        .map(|target| {
            format!(
                r#"<adtcore:objectReference adtcore:uri="{}"/>"#,
                quick_xml::escape::escape(target.uri())
            )
        })
        .collect();

    let body = format!(
        concat!(
            r#"<?xml version="1.0" encoding="UTF-8"?>"#,
            r#"<atc:run maximumVerdicts="{maximum}" xmlns:atc="http://www.sap.com/adt/atc">"#,
            r#"<objectSets xmlns:adtcore="http://www.sap.com/adt/core">"#,
            r#"<objectSet kind="inclusive"><adtcore:objectReferences>{references}"#,
            r#"</adtcore:objectReferences></objectSet></objectSets></atc:run>"#,
        ),
        maximum = MAXIMUM_VERDICTS,
        references = references,
    );

    let mut request = Request::post(
        format!("{ATC_URI}/runs?worklistId={worklist_id}"),
        body.into_bytes(),
    );

    request.headers.insert("Accept".to_owned(), XML.to_owned());
    request
        .headers
        .insert("Content-Type".to_owned(), XML.to_owned());

    request
}

/// The result worklist of a finished run.
pub fn worklist_read_request(worklist_id: &str) -> Request {
    let mut request = Request::get(format!(
        "{ATC_URI}/worklists/{worklist_id}?includeExemptedFindings=false"
    ));

    request.headers.insert(
        "Accept".to_owned(),
        "application/atc.worklist.v1+xml".to_owned(),
    );

    request
}

/// The worklist id of a plain-text reply: 32 ASCII letters or digits, surrounding white space
/// trimmed.
pub fn parse_worklist_id(body: &str) -> Result<String, String> {
    let id = body.trim();

    if id.len() != 32 || !id.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        return Err(format!("not a 32 character worklist id: {id:?}"));
    }

    Ok(id.to_owned())
}

/// The `systemCheckVariant` value of a customizing reply.
pub fn parse_customizing(xml: &str) -> Result<String, String> {
    let mut variant = None;

    read_xml(xml, |event, depth| {
        let element = match event {
            Event::Start(element) | Event::Empty(element) => element,
            _ => return Ok(()),
        };

        if depth == 0 {
            let root = element.local_name().into_inner();

            return if root == "customizing" {
                Ok(())
            } else {
                Err(format!("not a customizing reply: root {root}"))
            };
        }

        if element.local_name().into_inner() != "property" {
            return Ok(());
        }

        let (mut name, mut value) = (None, None);

        for attribute in element.attributes() {
            let attribute = attribute.map_err(|error| error.to_string())?;
            let text = attribute
                .normalized_value(XmlVersion::Implicit1_0)
                .map_err(|error| error.to_string())?
                .into_owned();

            match attribute.key.local_name().into_inner() {
                "name" => name = Some(text),
                "value" => value = Some(text),
                _ => {}
            }
        }

        if name.as_deref() == Some("systemCheckVariant") {
            variant = value;
        }

        Ok(())
    })?;

    variant
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "the customizing reply has no systemCheckVariant".to_owned())
}

/// Reads `xml` event by event and rejects a second root element, a missing root element and an
/// end of input inside an open element. `handle` gets the open-element depth before the event.
fn read_xml(
    xml: &str,
    mut handle: impl FnMut(&Event<'_>, usize) -> Result<(), String>,
) -> Result<(), String> {
    let mut reader = Reader::from_str(xml);
    let (mut depth, mut opened, mut closed) = (0usize, false, false);

    loop {
        let event = reader
            .read_event()
            .map_err(|error| format!("XML error: {error}"))?;

        match &event {
            Event::Start(_) | Event::Empty(_) if depth == 0 && closed => {
                return Err("an element after the root element".to_owned());
            }
            Event::Eof if opened && closed && depth == 0 => return Ok(()),
            Event::Eof if opened => {
                return Err("the reply ends inside an open element".to_owned());
            }
            Event::Eof => return Err("the reply has no root element".to_owned()),
            _ => {}
        }

        handle(&event, depth)?;

        match event {
            Event::Start(_) => {
                opened = true;
                depth += 1;
            }
            Event::End(_) => {
                depth = depth
                    .checked_sub(1)
                    .ok_or_else(|| "an end element without a start".to_owned())?;
                closed = depth == 0;
            }
            Event::Empty(_) if depth == 0 => {
                opened = true;
                closed = true;
            }
            _ => {}
        }
    }
}
