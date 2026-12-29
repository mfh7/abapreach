//! `atc`: the ABAP Test Cockpit requests and reply parsers over `/sap/bc/adt/atc`.

use crate::adt::reference_text;
use crate::backend::Failure;
use crate::domain::{Outcome, Status};
use crate::operation::aunit::{
    AunitTarget, Scope, clean, columns, object_exists, preview, resolve_scope,
};
use crate::operation::quality::{QualityError, check_client};
use crate::transport::{Request, Response, SadtTransport, TransportError};
use quick_xml::Reader;
use quick_xml::XmlVersion;
use quick_xml::events::Event;
use std::time::Duration;

const ATC_URI: &str = "/sap/bc/adt/atc";
const XML: &str = "application/xml";
const CUSTOMIZING_ACCEPT: &str = "application/xml, application/vnd.sap.atc.customizing-v1+xml";
const RUN_TIMEOUT: Duration = Duration::from_secs(600);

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

/// The check variant to run: `given`, or the system variant of the customizing. The name is
/// upper-cased, checked locally and proved to have a global row in `SCICHKV_HD`.
pub fn check_variant(
    transport: &mut dyn SadtTransport,
    given: Option<&str>,
) -> Result<String, QualityError> {
    let name = match given {
        Some(name) => name.to_owned(),
        None => {
            let sent = transport.request(customizing_request());
            let body = reply_body(sent, "reading the ATC customizing")?;

            parse_customizing(&body).map_err(|error| {
                QualityError::rejected(format!("cannot read the ATC customizing: {error}"))
            })?
        }
    };
    let name = name.to_ascii_uppercase();

    if name.is_empty()
        || name.len() > 30
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_/".contains(&byte))
    {
        return Err(QualityError::rejected(format!(
            "invalid ATC check variant name: {name:?}"
        )));
    }

    let condition = format!("CHECKVNAME = '{name}' AND CIUSER = ' '");
    let data = preview(
        transport,
        "SCICHKV_HD",
        &["CHECKVNAME", "CIUSER"],
        &condition,
        1,
    )?;
    let rows = columns(&data, &["CHECKVNAME", "CIUSER"])?;

    if rows.iter().any(|row| row[0] == name && row[1].is_empty()) {
        Ok(name)
    } else {
        Err(QualityError::rejected(format!(
            "the ATC check variant {name} has no global row in SCICHKV_HD; nothing was run"
        )))
    }
}

fn reply_body(sent: Result<Response, TransportError>, what: &str) -> Result<String, QualityError> {
    let response = sent.map_err(|error| QualityError::from_transport(&error))?;

    if let Some(error) = response.authorization_failure() {
        return Err(QualityError::from_transport(&error));
    }

    if response.status != 200 {
        return Err(QualityError::rejected(format!(
            "{what} answered HTTP {}",
            response.status
        )));
    }

    Ok(String::from_utf8_lossy(&response.body).into_owned())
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

/// Runs ATC once over objects that were already resolved (and, for MCP, approved): the client
/// check, the existence reads, the variant, the worklist, the run and its findings.
pub fn run_resolved(
    transport: &mut dyn SadtTransport,
    targets: &[AunitTarget],
    client: &str,
    batch: bool,
    variant: Option<&str>,
    notes: &[String],
) -> Result<Outcome, QualityError> {
    check_client(transport, client)?;

    run_targets(transport, targets, batch, variant, notes)
}

/// Runs ATC once over `scope`: the client check, the scope, the variant, the worklist, the run
/// and its findings.
pub fn run(
    transport: &mut dyn SadtTransport,
    scope: &Scope,
    variant: Option<&str>,
    client: &str,
) -> Result<Outcome, QualityError> {
    check_client(transport, client)?;

    let (targets, notes) = resolve_scope(transport, scope)?;

    run_targets(
        transport,
        &targets,
        !matches!(scope, Scope::Object(_)),
        variant,
        &notes,
    )
}

fn run_targets(
    transport: &mut dyn SadtTransport,
    targets: &[AunitTarget],
    batch: bool,
    variant: Option<&str>,
    notes: &[String],
) -> Result<Outcome, QualityError> {
    let mut notes = notes.to_vec();
    let mut kept = Vec::new();
    let mut missing = Vec::new();

    for target in targets {
        if object_exists(transport, target)? {
            kept.push(target.clone());
        } else if !batch {
            return Err(QualityError::rejected(format!("{target} does not exist")));
        } else {
            missing.push(format!("NOT-CHECKED {target}"));
        }
    }

    notes.extend(missing);

    if kept.is_empty() {
        let mut lines = notes;

        lines.push("W: no PROG, CLAS or FUGR object (Z/Y) to check".to_owned());

        return Ok(Outcome {
            status: Some(Status::Rejected),
            exit: 1,
            stdout: lines.join("\n"),
            stderr: String::new(),
        });
    }

    let variant = check_variant(transport, variant)?;

    run_checked(transport, &kept, &variant, &notes)
}

/// Runs one checked variant over `targets`: one worklist, one run, one worklist read and the
/// report. The caller has already checked the variant and read the objects.
pub(crate) fn run_checked(
    transport: &mut dyn SadtTransport,
    targets: &[AunitTarget],
    variant: &str,
    notes: &[String],
) -> Result<Outcome, QualityError> {
    let sent = transport.request(worklist_request(variant));
    let body = reply_body(sent, "creating the ATC worklist")?;
    let id = parse_worklist_id(&body).map_err(|error| {
        QualityError::rejected(format!("cannot read the ATC worklist id: {error}"))
    })?;
    let sent = transport.request_within(run_request(&id, targets), RUN_TIMEOUT);
    let body = reply_body(sent, "the ATC run")?;
    let reply = parse_run_reply(&body).map_err(|error| {
        QualityError::rejected(format!("cannot read the ATC run reply: {error}"))
    })?;

    if reply.worklist_id != id {
        return Err(QualityError::rejected(
            "the ATC run answered for another worklist; its findings were not read",
        ));
    }

    let sent = transport.request(worklist_read_request(&id));
    let body = reply_body(sent, "reading the ATC worklist").map_err(|error| match error {
        QualityError::Failed {
            failure: Failure::PreSendConnectivity,
            message,
        } => QualityError::Failed {
            failure: Failure::PostSendUncertain,
            message: format!(
                "the ATC run may have finished; its findings were not read: {message}"
            ),
        },
        other => other,
    })?;
    let worklist = parse_worklist(&body).map_err(|error| {
        QualityError::rejected(format!("cannot read the ATC worklist: {error}"))
    })?;

    Ok(report(&reply, &worklist, notes))
}

/// The worklist id of a plain-text reply: 32 ASCII letters or digits, surrounding white space
/// trimmed.
pub fn parse_worklist_id(body: &str) -> Result<String, String> {
    let id = body.trim();

    if id.len() != 32 || !id.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        return Err(format!(
            "not a 32 character worklist id: length {}",
            id.len()
        ));
    }

    Ok(id.to_owned())
}

/// What a finished run reply carries: the worklist id, its info entries and the finding counts.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RunReply {
    pub worklist_id: String,
    pub infos: Vec<(String, String)>,
    pub stats: Option<[u32; 3]>,
}

#[derive(Clone, Copy, PartialEq)]
enum Field {
    WorklistId,
    Type,
    Description,
}

/// The worklist id, info entries and finding counts of a run reply (root `worklistRun`).
pub fn parse_run_reply(xml: &str) -> Result<RunReply, String> {
    let mut worklist_id = None;
    let mut infos = Vec::new();
    let mut stats = None;
    let mut stats_decided = false;
    let mut info: Option<(Option<String>, Option<String>)> = None;
    let mut field = None;
    let mut buffer = String::new();
    let mut path: Vec<String> = Vec::new();

    read_xml(xml, |event, depth| {
        let element = match event {
            Event::Start(element) | Event::Empty(element) => Some(element),
            _ => None,
        };

        if let Some(element) = element {
            let name = element.local_name().into_inner();
            let empty = matches!(event, Event::Empty(_));

            if depth == 0 {
                if name != "worklistRun" {
                    return Err(format!("not a run reply: root {name}"));
                }

                if !empty {
                    path.push(name.to_owned());
                }

                return Ok(());
            }

            let parent = path.last().map(String::as_str);

            match name {
                "worklistId" if parent == Some("worklistRun") => {
                    if empty {
                        worklist_id = Some(String::new());
                    } else {
                        buffer.clear();
                        field = Some(Field::WorklistId);
                    }
                }
                "info" if parent == Some("infos") => {
                    if empty {
                        push_info(&mut infos, &mut stats, &mut stats_decided, (None, None));
                    } else {
                        info = Some((None, None));
                    }
                }
                "type" if parent == Some("info") && info.is_some() => {
                    if empty {
                        if let Some((kind, _)) = info.as_mut() {
                            *kind = Some(String::new());
                        }
                    } else {
                        buffer.clear();
                        field = Some(Field::Type);
                    }
                }
                "description" if parent == Some("info") && info.is_some() => {
                    if empty {
                        if let Some((_, description)) = info.as_mut() {
                            *description = Some(String::new());
                        }
                    } else {
                        buffer.clear();
                        field = Some(Field::Description);
                    }
                }
                _ => {}
            }

            if !empty {
                path.push(name.to_owned());
            }

            return Ok(());
        }

        match event {
            Event::Text(chunk) if field.is_some() => {
                buffer.push_str(&chunk.xml_content(XmlVersion::Implicit1_0));
            }
            Event::CData(chunk) if field.is_some() => {
                buffer.push_str(chunk);
            }
            Event::GeneralRef(reference) if field.is_some() => {
                buffer.push_str(&reference_text(reference)?);
            }
            Event::End(element) => {
                match element.local_name().into_inner() {
                    "worklistId" if field == Some(Field::WorklistId) => {
                        worklist_id = Some(std::mem::take(&mut buffer));
                        field = None;
                    }
                    "type" if field == Some(Field::Type) => {
                        if let Some((kind, _)) = info.as_mut() {
                            *kind = Some(std::mem::take(&mut buffer));
                        }
                        field = None;
                    }
                    "description" if field == Some(Field::Description) => {
                        if let Some((_, description)) = info.as_mut() {
                            *description = Some(std::mem::take(&mut buffer));
                        }
                        field = None;
                    }
                    "info" => {
                        if let Some(current) = info.take() {
                            push_info(&mut infos, &mut stats, &mut stats_decided, current);
                        }
                    }
                    _ => {}
                }

                path.pop();
            }
            _ => {}
        }

        Ok(())
    })?;

    let worklist_id = worklist_id.ok_or_else(|| "the run reply has no worklistId".to_owned())?;

    Ok(RunReply {
        worklist_id: parse_worklist_id(&worklist_id)?,
        infos,
        stats,
    })
}

fn push_info(
    infos: &mut Vec<(String, String)>,
    stats: &mut Option<[u32; 3]>,
    stats_decided: &mut bool,
    info: (Option<String>, Option<String>),
) {
    let (kind, description) = (info.0.unwrap_or_default(), info.1.unwrap_or_default());

    if kind == "FINDING_STATS" && !*stats_decided {
        *stats_decided = true;
        *stats = finding_stats(&description);
    }

    infos.push((kind, description));
}

fn finding_stats(description: &str) -> Option<[u32; 3]> {
    let mut parts = description.split(',');
    let counts = [
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    ];

    if parts.next().is_some() {
        return None;
    }

    Some(counts)
}

/// A finding of a worklist.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Finding {
    pub priority: u32,
    pub object_type: String,
    pub object_name: String,
    pub check_title: String,
    pub message_title: String,
    pub location: String,
}

/// A finished worklist: whether its object set is complete and its findings in reply order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Worklist {
    pub complete: bool,
    pub findings: Vec<Finding>,
}

/// Turns a run reply and its worklist into the lines, exit code and status of the command.
pub fn report(reply: &RunReply, worklist: &Worklist, notes: &[String]) -> Outcome {
    let mut lines: Vec<String> = notes.to_vec();
    let findings = &worklist.findings;

    for finding in findings {
        lines.push(clean(&format!(
            "{} {} {} {} {}: {}",
            finding.priority,
            finding.object_type,
            finding.object_name,
            finding.location,
            finding.check_title,
            finding.message_title,
        )));
    }

    for (kind, description) in &reply.infos {
        if kind != "FINDING_STATS" {
            lines.push(clean(&format!("W: {kind}: {description}")));
        }
    }

    let listed = findings.len();

    match reply.stats {
        Some([one, two, three]) => {
            let sum = u64::from(one) + u64::from(two) + u64::from(three);

            if sum != listed as u64 {
                lines.push(clean(&format!(
                    "W: SAP counts {sum} findings, {listed} are listed"
                )));
            }
        }
        None => lines.push(clean("W: SAP sent no finding counts")),
    }
    let at_limit = listed >= MAXIMUM_VERDICTS as usize;

    if at_limit {
        lines.push(clean(&format!(
            "W: the run reached the limit of {MAXIMUM_VERDICTS} findings; the list may be cut"
        )));
    }

    if !worklist.complete {
        lines.push(clean(
            "W: SAP did not mark the worklist complete; findings may be missing",
        ));
    }

    let mut counts = [0usize; 3];

    for finding in findings {
        if (1..=3).contains(&finding.priority) {
            counts[finding.priority as usize - 1] += 1;
        }
    }

    lines.push(format!(
        "ATC: {listed} findings ({} priority 1, {} priority 2, {} priority 3)",
        counts[0], counts[1], counts[2],
    ));

    let rejected = counts[0] > 0 || at_limit || !worklist.complete;

    Outcome {
        status: Some(if rejected {
            Status::Rejected
        } else {
            Status::Active
        }),
        exit: if rejected { 1 } else { 0 },
        stdout: lines.join("\n"),
        stderr: String::new(),
    }
}

/// The findings and completeness of a worklist reply (root `worklist`).
pub fn parse_worklist(xml: &str) -> Result<Worklist, String> {
    let mut complete = false;
    let mut findings = Vec::new();
    let mut object: Option<(Option<String>, Option<String>)> = None;
    let mut path: Vec<String> = Vec::new();

    read_xml(xml, |event, depth| {
        let element = match event {
            Event::Start(element) | Event::Empty(element) => Some(element),
            _ => None,
        };

        if let Some(element) = element {
            let attribute = |wanted: &str| -> Result<Option<String>, String> {
                for attribute in element.attributes() {
                    let attribute = attribute.map_err(|error| error.to_string())?;

                    if attribute.key.local_name().into_inner() == wanted {
                        return attribute
                            .normalized_value(XmlVersion::Implicit1_0)
                            .map(|value| Some(value.into_owned()))
                            .map_err(|error| error.to_string());
                    }
                }

                Ok(None)
            };
            let name = element.local_name().into_inner();
            let empty = matches!(event, Event::Empty(_));

            if depth == 0 {
                if name != "worklist" {
                    return Err(format!("not a worklist reply: root {name}"));
                }

                complete = attribute("objectSetIsComplete")?.as_deref() == Some("true");

                if !empty {
                    path.push(name.to_owned());
                }

                return Ok(());
            }

            let parent = path.last().map(String::as_str);

            match name {
                "object" if parent == Some("objects") => {
                    let kind = attribute("type")?;
                    let object_name = attribute("name")?;

                    if !empty {
                        object = Some((kind, object_name));
                    }
                }
                "finding" if parent == Some("findings") => {
                    let priority_text = attribute("priority")?
                        .ok_or_else(|| "a worklist finding has no priority".to_owned())?;
                    let priority = priority_text.parse::<u32>().map_err(|_| {
                        format!("a worklist finding has a non-numeric priority {priority_text:?}")
                    })?;
                    let (kind, object_name) = object
                        .as_ref()
                        .ok_or_else(|| "a worklist finding is outside an object".to_owned())?;
                    let object_type = kind.clone().ok_or_else(|| {
                        "a worklist finding belongs to an object without a type".to_owned()
                    })?;
                    let object_name = object_name.clone().ok_or_else(|| {
                        "a worklist finding belongs to an object without a name".to_owned()
                    })?;
                    let location = attribute("location")?;

                    findings.push(Finding {
                        priority,
                        object_type,
                        object_name,
                        check_title: attribute("checkTitle")?.unwrap_or_default(),
                        message_title: attribute("messageTitle")?.unwrap_or_default(),
                        location: finding_location(location.as_deref()),
                    });
                }
                _ => {}
            }

            if !empty {
                path.push(name.to_owned());
            }

            return Ok(());
        }

        if let Event::End(element) = event {
            if element.local_name().into_inner() == "object" {
                object = None;
            }

            path.pop();
        }

        Ok(())
    })?;

    Ok(Worklist { complete, findings })
}

/// The `<name>:<start>` part of a finding location, or `-` when it has neither.
fn finding_location(location: Option<&str>) -> String {
    let Some((_, fragment)) = location.and_then(|location| location.split_once('#')) else {
        return "-".to_owned();
    };
    let (mut name, mut start) = (None, None);

    for part in fragment.split(';') {
        if let Some(value) = part.strip_prefix("name=")
            && !value.is_empty()
        {
            name = Some(value);
        } else if let Some(value) = part.strip_prefix("start=")
            && !value.is_empty()
        {
            start = Some(value);
        }
    }

    match (name, start) {
        (Some(name), Some(start)) => format!("{name}:{start}"),
        (Some(name), None) => name.to_owned(),
        (None, Some(start)) => start.to_owned(),
        (None, None) => "-".to_owned(),
    }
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
