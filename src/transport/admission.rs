//! The request boundary of the RFC/SADT tunnel: the one function that decides whether a request
//! may leave the process. It admits exactly the request shapes the commands send (M1 programs and
//! the M3 function module, class and interface operations) and nothing broader; every shape is
//! parsed rather than prefix-matched, so a traversal, a wrong object-kind path or an extra query
//! parameter is refused. Pure logic with no platform dependency.

use super::Request;
use crate::adt::{
    ActivationBody, ObjectRef, USAGE_REQUEST_XML, classify_activation, parse_message_class,
    parse_object_refs,
};
use crate::operation::ping::{SYSTEM_INFORMATION_ACCEPT, SYSTEM_INFORMATION_URI};
use crate::operation::read_table::validate_preview_body;
use crate::operation::runner::{RUNNER_CLASS_REFUSED, is_runner_class};
use crate::operation::search::{MAX_RESULTS, is_encoded_type, is_lookup_type, validate_pattern};
use crate::operation::sql::{FREESTYLE_URI, validate_body};
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
use std::cell::RefCell;

const DISCOVERY: &str = "/sap/bc/adt/discovery";
const INACTIVE_OBJECTS: &str = "/sap/bc/adt/activation/inactiveobjects";
const TESTRUNS: &str = "/sap/bc/adt/abapunit/testruns";
const CHECKRUNS: &str = "/sap/bc/adt/checkruns?reporters=abapCheckRun";
const ACTIVATION: &str = "/sap/bc/adt/activation?method=activate&preauditRequested=";
const SEARCH: &str = "/sap/bc/adt/repository/informationsystem/search";
const USAGE_REFERENCES: &str = "/sap/bc/adt/repository/informationsystem/usageReferences";
const NODE_STRUCTURE: &str = "/sap/bc/adt/repository/nodestructure";
const FUNCTION_VALIDATION: &str = "/sap/bc/adt/functions/validation";
const OBJECT_VALIDATION: &str = "/sap/bc/adt/oo/validation/objectname";
const GROUPS: &str = "/sap/bc/adt/functions/groups";
const DDIC: &str = "/sap/bc/adt/ddic";
const CLASSES: &str = "/sap/bc/adt/oo/classes";
const INTERFACES: &str = "/sap/bc/adt/oo/interfaces";
const PROGRAMS: &str = "/sap/bc/adt/programs/programs";
const PROGRAM_INCLUDES: &str = "/sap/bc/adt/programs/includes";
const PROGRAM_VALIDATION: &str = "/sap/bc/adt/programs/validation";
const MESSAGE_CLASS: &str = "/sap/bc/adt/messageclass";
const ATC_CUSTOMIZING: &str = "/sap/bc/adt/atc/customizing";
const ATC_WORKLISTS: &str = "/sap/bc/adt/atc/worklists";
const ATC_RUNS: &str = "/sap/bc/adt/atc/runs";
/// The most object references one ATC run may carry.
const ATC_MAX_OBJECTS: usize = 100;
/// The CTS transport request collection; only `DELETE <collection>/<request>` is admitted.
const TRANSPORT_REQUESTS: &str = "/sap/bc/adt/cts/transportrequests";
/// The `context` of an include request: the encoded URI prefix of a main program or a plain
/// function group. A checkrun and an activation carry one of the two.
const CONTEXT_PREFIX: &str = "context=%2Fsap%2Fbc%2Fadt%2Fprograms%2Fprograms%2F";
/// The encoded URI prefix of a function group, the other context a checkrun or activation body
/// may carry.
const GROUP_CONTEXT_PREFIX: &str = "context=%2Fsap%2Fbc%2Fadt%2Ffunctions%2Fgroups%2F";
const DATA_PREVIEW: &str = "/sap/bc/adt/datapreview/ddic";
/// The row limit of the 740 data preview.
const MAX_PREVIEW_ROWS: u32 = 5000;
/// A DDIC identifier is at most 30 characters, `/NAMESPACE/` included.
const MAX_ENTITY: usize = 30;
const OBJECT_STRUCTURE: &str = "version=active&withShortDescriptions=true";
const QUICK_SEARCH: &str = "operation=quickSearch&query=";
/// The classrun endpoint of ADT; only `POST <CLASSRUN>/<armed runner>` is ever admitted.
const CLASSRUN: &str = "/sap/bc/adt/oo/classrun";
/// A class name is at most 30 characters.
const MAX_CLASS_NAME: usize = 30;
const LOCK: &str = "_action=LOCK&accessMode=MODIFY";
const UNLOCK: &str = "_action=UNLOCK&lockHandle=";
/// TRKORR is a CHAR 20 field.
const MAX_REQUEST: usize = 20;
/// An SAP user name is at most 12 characters; the encoded form of one may be longer.
const MAX_USER: usize = 36;
/// The class includes that have a source of their own; `main` only exists as a version feed.
const INCLUDES: [&str; 4] = ["definitions", "implementations", "macros", "testclasses"];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Kind {
    Prog,
    Func,
    Clas,
    Intf,
    /// A program include; its activation always names a main program or a plain function group.
    Incl,
    /// A function group: readable as metadata, locked only for a delete, never written.
    Group,
}

/// What a path below an object names.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Part {
    Object,
    Source,
    SourceVersions,
    Includes,
    IncludeSource,
    IncludeVersions,
    /// `<feed>/<yyyymmddhhmmss>/<version>/content`: the source of one version, `read --version`.
    VersionContent,
    Structure,
    /// `GET <include>/mainprograms`, the master programs of an include.
    MainPrograms,
}

struct Path {
    kind: Kind,
    part: Part,
}

/// The state the boundary keeps between activation calls. A resend is only legal for the exact
/// worklist returned by the RFC endpoint after a class's first activation request.
#[derive(Debug, Default)]
pub struct Admission {
    awaiting_first_response: bool,
    expected_worklist: Option<Vec<ObjectRef>>,
}

impl Admission {
    /// Whether the request may be sent. A class first step waits for its RFC response before a
    /// resend can be admitted.
    pub fn admits(&mut self, request: &Request) -> bool {
        // Two headers that differ only in case are one header to SAP and two to the checks below.
        if has_ambiguous_headers(request) {
            return false;
        }

        let uri = request.uri.as_str();

        if uri.contains('#') {
            return false;
        }

        if let Some(verdict) = runner_verdict(request) {
            return verdict;
        }

        let (path, query) = split_query(uri);

        match request.method.as_str() {
            // The discovery is read as the `doctor` probe and `where-used` send it: nothing else.
            "GET" if uri == DISCOVERY => request.body.is_empty() && request.headers.is_empty(),
            "GET" => {
                is_read(uri, path, query)
                    || is_system_information(request)
                    || is_message_class_read(request, path, query)
                    || is_atc_read(request, path, query)
            }
            "DELETE" => request.body.is_empty() && is_delete(path, query),
            "PUT" => {
                (is_put(path, query) && has_content_type(request, "text/plain; charset=utf-8"))
                    || is_message_class_put(request, path, query)
            }
            "POST" => {
                if let Some(preaudit) = uri.strip_prefix(ACTIVATION) {
                    return has_content_type(request, "application/xml")
                        && self.admits_activation(preaudit, &request.body);
                }

                is_post(request, uri, path, query)
            }
            _ => false,
        }
    }

    fn admits_activation(&mut self, preaudit: &str, body: &[u8]) -> bool {
        match preaudit {
            "true" => self.first_step(body),
            "false" => self.resend(body),
            _ => false,
        }
    }

    /// The first step names one object. An empty body is the M1 request and activates nothing.
    fn first_step(&mut self, body: &[u8]) -> bool {
        self.clear();

        if body.is_empty() {
            return true;
        }

        let Some(references) = references(body) else {
            return false;
        };
        let [reference] = references.as_slice() else {
            return false;
        };
        let Some(parsed) = activation_target(reference) else {
            return false;
        };

        if parsed.part != Part::Object || parsed.kind == Kind::Group {
            return false;
        }

        self.awaiting_first_response = parsed.kind == Kind::Clas;

        true
    }

    /// The sole resend consumes the worklist even when it does not match, so a rejected request
    /// cannot be followed by another attempt.
    fn resend(&mut self, body: &[u8]) -> bool {
        let expected = self.expected_worklist.take();
        self.awaiting_first_response = false;

        matches!(
            (expected, references(body)),
            (Some(expected), Some(actual)) if actual == expected
        )
    }

    /// Records the first activation response the RFC transport actually received. Anything other
    /// than a non-empty worklist makes a resend unavailable.
    pub(crate) fn received_response(&mut self, status: u16, body: &[u8]) {
        if !self.awaiting_first_response {
            return;
        }

        self.awaiting_first_response = false;
        self.expected_worklist = ((200..300).contains(&status)
            && classify_activation(&String::from_utf8_lossy(body)) == ActivationBody::Worklist)
            .then(|| parse_object_refs(&String::from_utf8_lossy(body)).ok())
            .flatten()
            .filter(|entries| !entries.is_empty());
    }

    /// No error or terminal path may leave a resend capability behind.
    pub(crate) fn clear(&mut self) {
        self.awaiting_first_response = false;
        self.expected_worklist = None;
    }
}

/// Whether `request` is the create `POST` of a function group, function module, class or
/// interface, with or without its `corrNr`.
#[cfg(feature = "fault-injection")]
pub fn is_create_post(request: &Request) -> bool {
    let (path, query) = split_query(&request.uri);

    request.method == "POST" && !request.uri.contains('#') && is_create(path, query)
}

/// Whether `request` is a source `PUT` under a lock.
#[cfg(feature = "fault-injection")]
pub fn is_put_request(request: &Request) -> bool {
    let (path, query) = split_query(&request.uri);

    request.method == "PUT" && !request.uri.contains('#') && is_put(path, query)
}

/// Whether `request` is a `DELETE` of an object under its lock.
#[cfg(feature = "fault-injection")]
pub fn is_delete_request(request: &Request) -> bool {
    let (path, query) = split_query(&request.uri);

    request.method == "DELETE" && !request.uri.contains('#') && is_delete(path, query)
}

/// Whether `request` is the classrun `POST` of a runner class.
#[cfg(feature = "fault-injection")]
pub fn is_classrun_post(request: &Request) -> bool {
    request.method == "POST"
        && request
            .uri
            .strip_prefix(CLASSRUN)
            .and_then(|rest| rest.strip_prefix('/'))
            .is_some_and(|name| !name.is_empty() && !name.contains(['/', '?', '#']))
}

// The runner name the running operation armed, and whether its one POST has been spent. Per
// thread, like the operation that owns it: a request sent from another thread finds nothing
// armed and is refused.
thread_local! {
    static ARMED: RefCell<Option<(String, bool)>> = const { RefCell::new(None) };
}

/// The armed state of one runner operation. Holding it admits exactly one classrun POST for the
/// one runner name it was created with, and shapes the create of that class; dropping it ends
/// both. Create it before the runner class is created, so the create is judged too.
#[derive(Debug)]
pub struct RunnerArm(());

impl RunnerArm {
    /// Arms `name`, a runner class name the operation generated. Only one name can be armed at a
    /// time.
    pub fn arm(name: &str) -> Result<Self, String> {
        if !is_runner_name(name) {
            return Err("not a runner class name".to_owned());
        }

        Self::arm_checked(name)
    }

    /// Arms `name`, an existing class `run CLAS` executes: any upper-case class name that is not
    /// namespaced, at most 30 characters, and not a temporary runner class (it starts with
    /// `runner_prefix` or the default prefix: a leftover carries its own payload). Its one
    /// classrun POST is admitted like a runner's; no other class can be run, and a create that
    /// mentions the name stays refused.
    pub fn arm_class(name: &str, runner_prefix: &str) -> Result<Self, String> {
        if !is_class_name(name) {
            return Err("not a class name that can be run".to_owned());
        }

        if is_runner_class(name, runner_prefix) {
            return Err(RUNNER_CLASS_REFUSED.to_owned());
        }

        Self::arm_checked(name)
    }

    fn arm_checked(name: &str) -> Result<Self, String> {
        ARMED.with(|armed| {
            let mut armed = armed.borrow_mut();

            if armed.is_some() {
                return Err("a runner name is already armed".to_owned());
            }

            *armed = Some((name.to_owned(), false));

            Ok(Self(()))
        })
    }
}

impl Drop for RunnerArm {
    fn drop(&mut self) {
        let _ = ARMED.try_with(|armed| armed.borrow_mut().take());
    }
}

/// An upper-case class name of at most 30 characters that starts with `Y` or `Z`.
fn is_runner_name(name: &str) -> bool {
    name.starts_with(['Y', 'Z'])
        && name.len() <= MAX_CLASS_NAME
        && name
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
}

/// An upper-case class name of at most 30 characters that starts with a letter. A namespaced name
/// has no verified path form yet.
pub(super) fn is_class_name(name: &str) -> bool {
    name.starts_with(|first: char| first.is_ascii_uppercase())
        && name.len() <= MAX_CLASS_NAME
        && name
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
}

/// What the runner rules decide for `request`, shared by RFC-SADT admission and the ADT HTTP
/// gate: `Some(true)` admits it without further checks (the armed classrun POST), `Some(false)`
/// refuses it, and `None` leaves it to the other rules. Everything under classrun is decided
/// here; the create of the armed runner class must be in `$TMP` without a `corrNr`.
pub fn runner_verdict(request: &Request) -> Option<bool> {
    if reaches_classrun(&request.uri) {
        return Some(admits_classrun_post(request));
    }

    // While a runner is armed, nothing in this process has a reason to run a freestyle data
    // preview, so it is refused in any spelling (the 0.17 rule, kept beside the 0.18 shape).
    if is_armed() && reaches_freestyle(&request.uri) {
        return Some(false);
    }

    (request.method == "POST" && !admits_runner_create(request)).then_some(false)
}

/// Whether the URI reaches the classrun resource, or a path below it, in any spelling: case,
/// repeated percent-encoding, `.`/`..` segments, doubled slashes, matrix parameters, or a query
/// that starts early. The decision is on path segments: a class named `ZCL_X_CLASSRUN` is not it.
pub(super) fn reaches_classrun(uri: &str) -> bool {
    reaches(uri, is_classrun_window)
}

/// Whether the URI reaches the freestyle data preview, or a path below it, in any spelling.
fn reaches_freestyle(uri: &str) -> bool {
    reaches(uri, is_freestyle_window)
}

fn is_armed() -> bool {
    ARMED.with(|armed| armed.borrow().is_some())
}

fn reaches(uri: &str, window: fn(&[&str]) -> bool) -> bool {
    let mut text = uri.to_owned();

    loop {
        // The query may start at an encoded `?` or `#`, so the text is judged both with and
        // without a split at the first one.
        let path = text.split(['?', '#']).next().unwrap_or_default();

        if has_window(&text, window) || has_window(path, window) {
            return true;
        }

        let decoded = percent_decoded(&text);

        if decoded == text {
            return false;
        }

        text = decoded;
    }
}

/// Five path segments of the classrun resource. A fifth segment that begins with the word counts
/// too (`classrunx`, `classrun.NAME`): no such resource exists, and refusing it keeps the rule
/// independent of server quirks.
fn is_classrun_window(window: &[&str]) -> bool {
    window[..4] == ["sap", "bc", "adt", "oo"] && window[4].starts_with("classrun")
}

/// Five path segments of the freestyle data preview (or a segment that begins with the word).
fn is_freestyle_window(window: &[&str]) -> bool {
    window[..4] == ["sap", "bc", "adt", "datapreview"] && window[4].starts_with("freestyle")
}

/// Whether the path, as written or with its dot segments resolved, holds a five-segment window
/// that `window` accepts.
fn has_window(path: &str, window: fn(&[&str]) -> bool) -> bool {
    let lower = path.to_ascii_lowercase().replace('\\', "/");
    let written: Vec<&str> = lower
        .split('/')
        .map(|segment| segment.split(';').next().unwrap_or_default())
        .filter(|segment| !segment.is_empty() && *segment != ".")
        .collect();
    let mut resolved: Vec<&str> = Vec::with_capacity(written.len());

    for segment in &written {
        if *segment == ".." {
            resolved.pop();
        } else {
            resolved.push(segment);
        }
    }

    // The window may sit at any position, so a scheme, an authority, or a leading segment of an
    // absolute-form URI cannot hide it.
    [&written, &resolved]
        .into_iter()
        .any(|segments| segments.windows(5).any(window))
}

fn percent_decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;

    while index < bytes.len() {
        let escape = bytes
            .get(index + 1..index + 3)
            .filter(|_| bytes[index] == b'%')
            .and_then(|hex| u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok());

        match escape {
            Some(byte) => {
                decoded.push(byte);
                index += 3;
            }
            None => {
                decoded.push(bytes[index]);
                index += 1;
            }
        }
    }

    String::from_utf8_lossy(&decoded).into_owned()
}

/// The one POST: the armed name, an empty body, no query, `Accept: text/plain`. Any POST at
/// classrun spends the arm, admitted or not, so a refused attempt cannot be followed by another.
fn admits_classrun_post(request: &Request) -> bool {
    if request.method != "POST" {
        return false;
    }

    ARMED.with(|armed| {
        let mut armed = armed.borrow_mut();

        let Some((name, spent)) = armed.as_mut() else {
            return false;
        };

        if std::mem::replace(spent, true) {
            return false;
        }

        request
            .uri
            .strip_prefix(CLASSRUN)
            .and_then(|rest| rest.strip_prefix('/'))
            == Some(name.as_str())
            && request.body.is_empty()
            && has_header(request, "Accept", "text/plain")
    })
}

/// A create POST whose body mentions the armed runner name must be the runner class create:
/// `POST /oo/classes` with no query (so no `corrNr`) and a body naming the class in `$TMP`.
/// Any other create is not judged.
fn admits_runner_create(request: &Request) -> bool {
    let (path, query) = split_query(&request.uri);

    if !is_create_path(path) {
        return true;
    }

    ARMED.with(|armed| {
        let armed = armed.borrow();
        let Some((name, _)) = armed.as_ref() else {
            return true;
        };
        let body = String::from_utf8_lossy(&request.body);

        !body.to_ascii_uppercase().contains(name.as_str())
            || (path == CLASSES
                && query.is_none()
                && !request.uri.contains('#')
                && is_runner_class_body(&body, name))
    })
}

/// The create body of the runner: an `abapClass` of that name and type `CLAS/OC` with exactly one
/// package reference, `$TMP`.
fn is_runner_class_body(body: &str, name: &str) -> bool {
    let mut reader = Reader::from_str(body);
    let mut root_seen = false;
    let mut packages = Vec::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(element) | Event::Empty(element)) => {
                let local = element.local_name().into_inner();

                if !root_seen {
                    root_seen = true;

                    if local != "abapClass"
                        || attribute_of(&element, "name")
                            .is_none_or(|value| !value.eq_ignore_ascii_case(name))
                        || attribute_of(&element, "type").as_deref() != Some("CLAS/OC")
                    {
                        return false;
                    }
                } else if local == "packageRef" {
                    packages.push(attribute_of(&element, "name"));
                }
            }
            Ok(Event::Eof) => {
                return root_seen
                    && matches!(packages.as_slice(), [Some(package)] if package == "$TMP");
            }
            Ok(_) => {}
            Err(_) => return false,
        }
    }
}

/// The value of the attribute with that local name; `None` when it is absent or the element has
/// a malformed attribute.
fn attribute_of(element: &BytesStart<'_>, local_name: &str) -> Option<String> {
    let mut found = None;

    for attribute in element.attributes() {
        let attribute = attribute.ok()?;

        if attribute.key.local_name().into_inner() == local_name {
            found = Some(
                attribute
                    .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                    .ok()?
                    .into_owned(),
            );
        }
    }

    found
}

/// The object an activation reference names. An include is only ever activated with its main
/// program or its plain function group as context, so its reference carries `?context=` and
/// nothing else; every other kind has no query and no `context` anywhere in its reference.
fn activation_target(reference: &ObjectRef) -> Option<Path> {
    if reference
        .parent_uri
        .as_deref()
        .is_some_and(has_query_marker)
    {
        return None;
    }

    match split_query(&reference.uri) {
        (path, Some(query)) => {
            if is_group_include_context(path, query) && reference.parent_uri.is_none() {
                return Some(Path {
                    kind: Kind::Incl,
                    part: Part::Object,
                });
            }

            let parsed = parse_path(path)?;

            (parsed.kind == Kind::Incl
                && parsed.part == Part::Object
                && reference.parent_uri.is_none()
                && (is_context(query) || is_group_context(query)))
            .then_some(parsed)
        }
        (path, None) => parse_path(path).filter(|parsed| parsed.kind != Kind::Incl),
    }
}

/// `context=<encoded /sap/bc/adt/programs/programs/<name>>`, one of the two queries a checkrun
/// or activation reference may carry.
fn is_context(query: &str) -> bool {
    query
        .strip_prefix(CONTEXT_PREFIX)
        .is_some_and(|name| is_name(name, false))
}

/// `context=<encoded /sap/bc/adt/functions/groups/<fg>>`, the other context a checkrun or
/// activation body may carry.
fn is_group_context(query: &str) -> bool {
    query
        .strip_prefix(GROUP_CONTEXT_PREFIX)
        .is_some_and(|group| is_name(group, false))
}

/// Whether `text` holds a query or fragment delimiter, raw or percent-encoded. An object name
/// that merely contains the word "context" is not a marker.
fn has_query_marker(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();

    ["?", "#", "%3f", "%23"]
        .iter()
        .any(|mark| lower.contains(mark))
}

fn mentions_context(text: &str) -> bool {
    text.to_ascii_lowercase().contains("context")
}

/// A checkrun body names objects by URI. Its `checkObject` of an include may carry its main
/// program or its plain function group as `?context=`; no other URI of the body may carry a
/// query, a fragment or a context, whichever element holds it. A body without any such URI is
/// judged as before.
fn is_checkrun_body(body: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(body) else {
        return !mentions_context(&String::from_utf8_lossy(body));
    };

    if body.is_empty() {
        return true;
    }

    let mut reader = Reader::from_str(text);

    loop {
        match reader.read_event() {
            Ok(Event::Start(element) | Event::Empty(element)) => {
                let is_check_object = element.local_name().into_inner() == "checkObject";

                if !attributes_are_clean(&element, is_check_object) {
                    return false;
                }
            }
            Ok(Event::Eof) => return true,
            Ok(_) => {}
            Err(_) => return !mentions_context(text),
        }
    }
}

/// Whether no `uri` attribute of the element carries a query, fragment or context except the
/// contextual include URI of a `checkObject`.
fn attributes_are_clean(element: &BytesStart<'_>, is_check_object: bool) -> bool {
    for attribute in element.attributes() {
        let Ok(attribute) = attribute else {
            return false;
        };
        let Ok(value) = attribute.normalized_value(quick_xml::XmlVersion::Implicit1_0) else {
            return false;
        };
        let is_uri = attribute.key.local_name().into_inner() == "uri";

        if !has_query_marker(&value) {
            continue;
        }

        if !(is_uri && is_check_object && is_contextual_include(&value)) {
            return false;
        }
    }

    true
}

/// `<include>?context=<main program or function group>`, the URI of an include checked with
/// context.
fn is_contextual_include(uri: &str) -> bool {
    let (path, query) = split_query(uri);

    parse_path(path).is_some_and(|parsed| parsed.kind == Kind::Incl && parsed.part == Part::Object)
        && query.is_some_and(|query| is_context(query) || is_group_context(query))
        || query.is_some_and(|query| is_group_include_context(path, query))
}

/// The create body of a program or include names the endpoint's own object type and, for an
/// include, no container: the parent is bound later. The other collections are not inspected.
fn is_create_body(path: &str, body: &[u8]) -> bool {
    let (root, object_type) = match path {
        PROGRAMS => ("abapProgram", "PROG/P"),
        PROGRAM_INCLUDES => ("abapInclude", "PROG/I"),
        _ => return true,
    };
    let Ok(text) = std::str::from_utf8(body) else {
        return false;
    };
    let mut reader = Reader::from_str(text);
    let mut root_seen = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(element) | Event::Empty(element)) => {
                if root_seen {
                    if element.local_name().into_inner() == "containerRef" {
                        return false;
                    }

                    continue;
                }

                root_seen = true;

                if element.local_name().into_inner() != root || !has_type(&element, object_type) {
                    return false;
                }
            }
            Ok(Event::Eof) => return root_seen,
            Ok(_) => {}
            Err(_) => return false,
        }
    }
}

fn has_type(element: &BytesStart<'_>, expected: &str) -> bool {
    element.attributes().flatten().any(|attribute| {
        attribute.key.local_name().into_inner() == "type"
            && attribute
                .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                .is_ok_and(|value| value == expected)
    })
}

/// `objname=<n>&packagename=<p>&description=<t>&objtype=PROG/P|PROG/I`, the order and the raw
/// object type the recorded exchanges used; the answer is informational and never a guard.
fn is_program_validation(query: &str) -> bool {
    let mut parts = query.split('&');
    let (Some(name), Some(package), Some(text), Some(object_type), None) = (
        parts.next().and_then(|part| part.strip_prefix("objname=")),
        parts
            .next()
            .and_then(|part| part.strip_prefix("packagename=")),
        parts
            .next()
            .and_then(|part| part.strip_prefix("description=")),
        parts.next().and_then(|part| part.strip_prefix("objtype=")),
        parts.next(),
    ) else {
        return false;
    };

    !name.is_empty()
        && is_encoded(name)
        && !package.is_empty()
        && is_encoded(package)
        && is_encoded(text)
        && matches!(object_type, "PROG/P" | "PROG/I")
}

pub(super) fn split_query(uri: &str) -> (&str, Option<&str>) {
    match uri.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (uri, None),
    }
}

/// `GET /sap/bc/adt/system/information` with no query, no body and the one `Accept` the `ping`
/// command sends: the Atom feed of the system and instance facts. It is metadata only, so a
/// running runner does not change the verdict. `ping` over RFC calls `RFC_SYSTEM_INFO` instead
/// and never sends this request through the SADT endpoint; the shape exists for parity with the
/// RFC SADT backend, which serves every ADT read the HTTP backend can send.
fn is_system_information(request: &Request) -> bool {
    request.uri == SYSTEM_INFORMATION_URI
        && request.body.is_empty()
        && has_header(request, "Accept", SYSTEM_INFORMATION_ACCEPT)
}

fn is_read(uri: &str, path: &str, query: Option<&str>) -> bool {
    if uri == INACTIVE_OBJECTS {
        return true;
    }

    if path == INACTIVE_OBJECTS {
        return query.is_some_and(is_inactive_user);
    }

    if path == SEARCH {
        return query.is_some_and(is_pattern_search);
    }

    if let Some((_, tail)) = group_include(path) {
        return matches!(
            (tail, query),
            ("/source/main", Some("version=active" | "version=inactive"))
                | ("/source/main/versions", None)
        );
    }
    let Some(parsed) = parse_path(path) else {
        return namespaced_class_part(path).is_some_and(|part| {
            matches!(
                (part, query),
                (Part::Source | Part::IncludeSource, Some("version=active"))
                    | (Part::Structure, Some(OBJECT_STRUCTURE))
            )
        }) || is_group_source_read(path, query);
    };

    match (parsed.part, query) {
        (Part::Source | Part::IncludeSource, Some("version=active" | "version=inactive")) => true,
        (
            Part::SourceVersions
            | Part::IncludeVersions
            | Part::VersionContent
            | Part::MainPrograms,
            None,
        ) => true,
        (Part::Structure, Some(OBJECT_STRUCTURE)) => true,
        // The metadata the create reconciliation and the group package lookup read, and the
        // read that proves a delete (404 from a fresh session).
        (Part::Object, None) => true,
        _ => false,
    }
}

/// `GET /sap/bc/adt/functions/groups/<plain>/source/main?version=active`: the read that verifies
/// a function pool main program. A group has no `parse_path` part, so no write path sees it.
fn is_group_source_read(path: &str, query: Option<&str>) -> bool {
    query == Some("version=active")
        && path
            .strip_prefix(GROUPS)
            .and_then(|rest| rest.strip_prefix('/'))
            .and_then(|rest| rest.strip_suffix("/source/main"))
            .is_some_and(|group| is_name(group, false))
}

/// `GET /sap/bc/adt/messageclass/<plain name>` with no query and no body: the existence read of
/// `where-used` for a message class. It lives apart from `parse_path`, so only that read shape is
/// admitted here.
fn is_message_class_read(request: &Request, path: &str, query: Option<&str>) -> bool {
    query.is_none() && request.body.is_empty() && message_class_name(path).is_some()
}

/// The plain message class name of an ADT path, at most 20 characters.
fn message_class_name(path: &str) -> Option<&str> {
    path.strip_prefix(MESSAGE_CLASS)
        .and_then(|rest| rest.strip_prefix('/'))
        .filter(|name| is_name(name, false) && name.len() <= 20)
}

/// `GET /sap/bc/adt/atc/customizing` with no query and an empty body, or
/// `GET /sap/bc/adt/atc/worklists/<id>?includeExemptedFindings=false` with an empty body.
fn is_atc_read(request: &Request, path: &str, query: Option<&str>) -> bool {
    if !request.body.is_empty() {
        return false;
    }

    if path == ATC_CUSTOMIZING {
        return query.is_none();
    }

    atc_worklist_id(path).is_some() && query == Some("includeExemptedFindings=false")
}

/// A worklist id is exactly 32 ASCII letters or digits.
fn is_worklist_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

fn atc_worklist_id(path: &str) -> Option<&str> {
    path.strip_prefix(ATC_WORKLISTS)?
        .strip_prefix('/')
        .filter(|id| is_worklist_id(id))
}

/// `POST /sap/bc/adt/messageclass` with no query or `corrNr=<request>`, the message class
/// content type and a body naming a plain class in a package with no message.
fn is_message_class_create(request: &Request, path: &str, query: Option<&str>) -> bool {
    if path != MESSAGE_CLASS {
        return false;
    }
    let query_ok = match query {
        None => true,
        Some(query) => query.strip_prefix("corrNr=").is_some_and(is_request),
    };
    if !query_ok || !has_content_type(request, "application/vnd.sap.adt.mc.messageclass+xml") {
        return false;
    }
    let Ok(body) = std::str::from_utf8(&request.body) else {
        return false;
    };
    let Ok(class) = parse_message_class(body) else {
        return false;
    };

    is_name(&class.name, false)
        && class.name.len() <= 20
        && class.package.is_some()
        && class.messages.is_empty()
}

/// `POST /sap/bc/adt/messageclass/<name>` with the LOCK or UNLOCK query and an empty body.
fn is_message_class_post(request: &Request, path: &str, query: Option<&str>) -> bool {
    let Some(query) = query else {
        return false;
    };

    request.body.is_empty()
        && message_class_name(path).is_some()
        && (query == LOCK || query.strip_prefix(UNLOCK).is_some_and(is_encoded_handle))
}

/// `PUT /sap/bc/adt/messageclass/<name>?lockHandle=<handle>[&corrNr=<request>]` with the message
/// class content type and a body naming that class.
fn is_message_class_put(request: &Request, path: &str, query: Option<&str>) -> bool {
    let Some(name) = message_class_name(path) else {
        return false;
    };
    let Some(query) = query else {
        return false;
    };

    if !is_lock_and_request(query)
        || !has_content_type(request, "application/vnd.sap.adt.mc.messageclass+xml")
    {
        return false;
    }

    let Ok(body) = std::str::from_utf8(&request.body) else {
        return false;
    };
    let Ok(class) = parse_message_class(body) else {
        return false;
    };

    class.name.eq_ignore_ascii_case(name)
}

/// `USERNAME=<user>` or `USERNAME=*`, the user filter of the inactive-objects list.
fn is_inactive_user(query: &str) -> bool {
    query.strip_prefix("USERNAME=").is_some_and(|user| {
        user == "*" || (!user.is_empty() && user.len() <= MAX_USER && is_encoded(user))
    })
}

/// `POST /sap/bc/adt/atc/worklists?checkVariant=<name>`: the variant is 1 to 30 ASCII letters,
/// digits, `_` or `/`.
fn is_check_variant(query: &str) -> bool {
    query.strip_prefix("checkVariant=").is_some_and(|name| {
        !name.is_empty()
            && name.len() <= 30
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'/'))
    })
}

/// The `POST /sap/bc/adt/atc/runs` body: the exact text `run_request` writes, with 1 to
/// `ATC_MAX_OBJECTS` testable object references that carry no query marker. Every other byte is
/// refused.
fn is_atc_run_body(body: &[u8]) -> bool {
    const START: &str = concat!(
        r#"<?xml version="1.0" encoding="UTF-8"?>"#,
        r#"<atc:run maximumVerdicts="10000" xmlns:atc="http://www.sap.com/adt/atc">"#,
        r#"<objectSets xmlns:adtcore="http://www.sap.com/adt/core">"#,
        r#"<objectSet kind="inclusive"><adtcore:objectReferences>"#,
    );
    const REFERENCE_PREFIX: &str = r#"<adtcore:objectReference adtcore:uri=""#;
    const REFERENCE_SUFFIX: &str = r#""/>"#;
    const END: &str = "</adtcore:objectReferences></objectSet></objectSets></atc:run>";

    let Ok(text) = std::str::from_utf8(body) else {
        return false;
    };
    let Some(mut rest) = text.strip_prefix(START) else {
        return false;
    };
    let mut references = 0;

    while let Some(after_prefix) = rest.strip_prefix(REFERENCE_PREFIX) {
        let Some((uri, after_reference)) = after_prefix.split_once(REFERENCE_SUFFIX) else {
            return false;
        };

        if has_query_marker(uri) || !is_testable_object(uri) {
            return false;
        }

        references += 1;

        if references > ATC_MAX_OBJECTS {
            return false;
        }

        rest = after_reference;
    }

    references >= 1 && rest == END
}

/// The ABAP Unit run configuration the `aunit` command sends: no other element, no text, no
/// coverage, only harmless tests, a pinned selection (the object's own tests, every duration,
/// an inclusive object set), and exactly one object of the kinds that have tests (a program,
/// a class or a function group). The run executes test code on the server, so this is the one
/// body of that endpoint that leaves the process.
fn is_aunit_body(body: &[u8]) -> bool {
    const ELEMENTS: [&str; 11] = [
        "external",
        "coverage",
        "options",
        "uriType",
        "testDeterminationStrategy",
        "testRiskLevels",
        "testDurations",
        "objectSets",
        "objectSet",
        "objectReferences",
        "objectReference",
    ];

    let Ok(text) = std::str::from_utf8(body) else {
        return false;
    };
    let mut reader = Reader::from_str(text);
    let mut root_seen = false;
    let mut references = 0;
    let mut harmless = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(element) | Event::Empty(element)) => {
                let local = element.local_name().into_inner();

                if !root_seen {
                    if local != "runConfiguration" {
                        return false;
                    }

                    root_seen = true;

                    continue;
                }

                match local {
                    "coverage" if attribute_of(&element, "active").as_deref() != Some("false") => {
                        return false;
                    }
                    "testRiskLevels" => {
                        harmless = attribute_of(&element, "harmless").as_deref() == Some("true")
                            && attribute_of(&element, "dangerous").as_deref() == Some("false")
                            && attribute_of(&element, "critical").as_deref() == Some("false");

                        if !harmless {
                            return false;
                        }
                    }
                    // The selection is pinned: the tests of this object and nothing assigned to
                    // it from elsewhere, every duration, the semantic URI type.
                    "uriType" if !has_attributes(&element, &[("value", "semantic")]) => {
                        return false;
                    }
                    "testDeterminationStrategy"
                        if !has_attributes(
                            &element,
                            &[
                                ("sameProgram", "true"),
                                ("assignedTests", "false"),
                                ("appendAssignedTestsPreview", "true"),
                            ],
                        ) =>
                    {
                        return false;
                    }
                    "testDurations"
                        if !has_attributes(
                            &element,
                            &[("short", "true"), ("medium", "true"), ("long", "true")],
                        ) =>
                    {
                        return false;
                    }
                    "objectSet" if !has_attributes(&element, &[("kind", "inclusive")]) => {
                        return false;
                    }
                    "objectReference" => {
                        references += 1;

                        let Some(uri) = attribute_of(&element, "uri") else {
                            return false;
                        };

                        if has_query_marker(&uri) || !is_testable_object(&uri) {
                            return false;
                        }
                    }
                    other if ELEMENTS.contains(&other) => {}
                    _ => return false,
                }
            }
            Ok(Event::Text(text)) => {
                if !text.as_ref().trim().is_empty() {
                    return false;
                }
            }
            Ok(Event::Decl(_) | Event::End(_)) => {}
            Ok(Event::Eof) => return root_seen && harmless && references == 1,
            Ok(_) | Err(_) => return false,
        }
    }
}

/// Whether `element` carries exactly the attributes in `expected` (name and value, any order) and
/// no other. A namespace declaration counts as another attribute.
fn has_attributes(element: &BytesStart<'_>, expected: &[(&str, &str)]) -> bool {
    let mut seen = 0;

    for attribute in element.attributes() {
        let Ok(attribute) = attribute else {
            return false;
        };
        let Ok(value) = attribute.normalized_value(quick_xml::XmlVersion::Implicit1_0) else {
            return false;
        };
        let name = attribute.key.local_name().into_inner();

        if !expected
            .iter()
            .any(|(wanted, text)| *wanted == name && *text == value)
        {
            return false;
        }

        seen += 1;
    }

    seen == expected.len()
}

/// A program, a class or a function group as the object of an ABAP Unit run.
fn is_testable_object(uri: &str) -> bool {
    parse_path(uri).is_some_and(|parsed| {
        parsed.part == Part::Object && matches!(parsed.kind, Kind::Prog | Kind::Clas | Kind::Group)
    })
}

/// `search?operation=quickSearch&query=<PATTERN>&maxResults=<1..=1000>[&objectType=<TYPE>]`, the
/// `search` command, in this order and with nothing else. It is also the one shape of the function
/// group resolver (`<NAME>&maxResults=10&objectType=FUGR%2FFF`) and of the `doctor` leftover search
/// (`<PREFIX>*&maxResults=<n>&objectType=CLAS%2FOC`). The pattern is the canonical form of
/// `validate_pattern` (upper case, no encoding), and the type one of the encoded ADT types the
/// command knows, or one of the main types of its optional package lookup.
fn is_pattern_search(query: &str) -> bool {
    let Some((pattern, rest)) = query
        .strip_prefix(QUICK_SEARCH)
        .and_then(|rest| rest.split_once("&maxResults="))
    else {
        return false;
    };
    let (limit, object_type) = match rest.split_once("&objectType=") {
        Some((limit, object_type)) => (limit, Some(object_type)),
        None => (rest, None),
    };

    validate_pattern(pattern).is_ok_and(|canonical| canonical == pattern)
        && is_plain_number_in(limit, &MAX_RESULTS)
        && object_type.is_none_or(|t| is_encoded_type(t) || is_lookup_type(t))
}

/// A decimal number without a sign, a leading zero or an encoding, inside `range`.
fn is_plain_number_in(text: &str, range: &std::ops::RangeInclusive<u32>) -> bool {
    !text.starts_with('0')
        && text.bytes().all(|byte| byte.is_ascii_digit())
        && text
            .parse::<u32>()
            .is_ok_and(|number| range.contains(&number))
}

/// `nodestructure?parent_type=FUGR%2FF&parent_name=<NAME>&withShortDescriptions=false`, the
/// member listing of a function group that a delete plan reads.
fn is_group_members(query: &str) -> bool {
    query
        .strip_prefix("parent_type=FUGR%2FF&parent_name=")
        .and_then(|rest| rest.strip_suffix("&withShortDescriptions=false"))
        .is_some_and(|name| is_name(name, false))
}

fn is_put(path: &str, query: Option<&str>) -> bool {
    if let Some((_, tail)) = group_include(path) {
        return tail == "/source/main" && query.is_some_and(is_lock_and_request);
    }
    let Some(parsed) = parse_path(path) else {
        return false;
    };

    matches!(parsed.part, Part::Source | Part::IncludeSource)
        && query.is_some_and(is_lock_and_request)
}

fn is_post(request: &Request, uri: &str, path: &str, query: Option<&str>) -> bool {
    if uri == CHECKRUNS {
        return has_content_type(request, "application/*") && is_checkrun_body(&request.body);
    }

    if uri == TESTRUNS {
        return has_content_type(request, "application/xml") && is_aunit_body(&request.body);
    }

    if path == ATC_WORKLISTS {
        return request.body.is_empty() && query.is_some_and(is_check_variant);
    }

    if path == ATC_RUNS {
        return has_content_type(request, "application/xml")
            && query
                .and_then(|query| query.strip_prefix("worklistId="))
                .is_some_and(is_worklist_id)
            && is_atc_run_body(&request.body);
    }

    if path == DATA_PREVIEW {
        return has_content_type(request, "text/plain")
            && has_header(request, "Accept", "application/*")
            && query.is_some_and(|query| is_data_preview(query, &request.body));
    }

    if path == FREESTYLE_URI {
        return has_content_type(request, "text/plain")
            && has_header(request, "Accept", "application/*")
            && query.is_some_and(|query| is_freestyle(query, &request.body));
    }

    if path == USAGE_REFERENCES {
        return has_content_type(request, "application/*")
            && has_header(request, "Accept", "application/*")
            && query.is_some_and(|query| is_where_used_object(query, &request.body));
    }

    if path == NODE_STRUCTURE {
        return request.body.is_empty() && query.is_some_and(is_group_members);
    }

    if path == FUNCTION_VALIDATION || path == OBJECT_VALIDATION {
        return query.is_some_and(|query| is_validation(path, query));
    }

    if path == PROGRAM_VALIDATION {
        return request.body.is_empty() && query.is_some_and(is_program_validation);
    }

    if is_create(path, query) {
        return has_content_type(request, "application/*") && is_create_body(path, &request.body);
    }

    if is_message_class_post(request, path, query) {
        return true;
    }

    if is_message_class_create(request, path, query) {
        return true;
    }

    if let Some((_, tail)) = group_include(path) {
        return tail.is_empty()
            && request.body.is_empty()
            && query.is_some_and(|query| {
                query == LOCK || query.strip_prefix(UNLOCK).is_some_and(is_encoded_handle)
            });
    }
    let Some(parsed) = parse_path(path) else {
        return false;
    };

    match parsed.part {
        // The group lock only serves the delete of a function group.
        Part::Object => query.is_some_and(|query| {
            query == LOCK || query.strip_prefix(UNLOCK).is_some_and(is_encoded_handle)
        }),
        // The include POST runs under the class lock.
        Part::Includes => {
            query.is_some_and(is_lock_and_request) && has_content_type(request, "application/*")
        }
        _ => false,
    }
}

/// `DELETE <object>?lockHandle=<handle>[&corrNr=<request>]`: one object of the delete kinds
/// (a program include included, a message class at most 20 characters), under its lock, never a
/// part, a collection or another endpoint. Also exactly `DELETE <collection>/<request>` with a
/// 10-character `A-Z0-9` number and no query.
fn is_delete(path: &str, query: Option<&str>) -> bool {
    if let Some(request) = path
        .strip_prefix(TRANSPORT_REQUESTS)
        .and_then(|rest| rest.strip_prefix('/'))
    {
        return query.is_none()
            && request.len() == 10
            && request
                .bytes()
                .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit());
    }

    if message_class_name(path).is_some() {
        return query.is_some_and(is_lock_and_request);
    }

    parse_path(path).is_some_and(|parsed| parsed.part == Part::Object)
        && query.is_some_and(is_lock_and_request)
}

fn has_content_type(request: &Request, expected: &str) -> bool {
    has_header(request, "Content-Type", expected)
}

/// Whether two header names are equal ignoring case.
fn has_ambiguous_headers(request: &Request) -> bool {
    let mut seen = std::collections::HashSet::new();

    request
        .headers
        .keys()
        .any(|name| !seen.insert(name.to_ascii_lowercase()))
}

fn has_header(request: &Request, name: &str, expected: &str) -> bool {
    request
        .headers
        .get(name)
        .is_some_and(|value| value == expected)
}

/// `rowNumber=<1..5000>&ddicEntityName=<entity>` with one `SELECT` line that reads that entity.
/// The body is never SQL of its own choosing: a second statement or another table is refused.
fn is_data_preview(query: &str, body: &[u8]) -> bool {
    let Some((rows, entity)) = query.split_once("&ddicEntityName=") else {
        return false;
    };
    let Some(rows) = rows.strip_prefix("rowNumber=") else {
        return false;
    };
    let rows_valid = is_plain_number_in(rows, &(1..=MAX_PREVIEW_ROWS));
    // Only the `/` of a namespace is escaped, as `%2F`; a raw one is refused.
    let decoded = entity.replace("%2F", "/");

    rows_valid && !entity.contains('/') && is_entity(&decoded) && reads_entity(body, &decoded)
}

/// `rowNumber=<1..5000>` and nothing else, with a body that is the exact canonical rendering of a
/// statement of the `sql` grammar. SAP runs a freestyle body as written, so this boundary re-parses
/// it; the deny list and the dictionary check belong to the operation layer.
fn is_freestyle(query: &str, body: &[u8]) -> bool {
    let Some(rows) = query.strip_prefix("rowNumber=") else {
        return false;
    };
    let rows_valid = is_plain_number_in(rows, &(1..=MAX_PREVIEW_ROWS));

    rows_valid && std::str::from_utf8(body).is_ok_and(|text| validate_body(text).is_ok())
}

/// `NAME` or `/NAMESPACE/NAME` of letters, digits and `_`.
fn is_entity(entity: &str) -> bool {
    let plain = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    };

    entity.len() <= MAX_ENTITY
        && match entity.strip_prefix('/') {
            Some(rest) => rest
                .split_once('/')
                .is_some_and(|(space, local)| plain(space) && plain(local)),
            None => plain(entity),
        }
}

/// Only the exact canonical `read-table` rendering is admitted. SAP runs data-preview bodies as
/// is, so this boundary reuses the operation parser rather than trusting a caller's body.
fn reads_entity(body: &[u8], entity: &str) -> bool {
    let Ok(text) = std::str::from_utf8(body) else {
        return false;
    };

    validate_preview_body(entity, text).is_ok()
}

/// `lockHandle=<handle>[&corrNr=<request>]`, the query of a write under a lock. A lock itself
/// carries no `corrNr`.
fn is_lock_and_request(query: &str) -> bool {
    let Some(rest) = query.strip_prefix("lockHandle=") else {
        return false;
    };

    match rest.split_once("&corrNr=") {
        Some((handle, request)) => is_encoded_handle(handle) && is_request(request),
        None => is_encoded_handle(rest),
    }
}

/// The create `POST` collections; a transportable package adds `?corrNr=<request>`.
fn is_create(path: &str, query: Option<&str>) -> bool {
    is_create_path(path)
        && match query {
            None => true,
            Some(query) => query.strip_prefix("corrNr=").is_some_and(is_request),
        }
}

/// The collections a create `POST` goes to.
fn is_create_path(path: &str) -> bool {
    match path {
        GROUPS | CLASSES | INTERFACES | PROGRAMS | PROGRAM_INCLUDES => true,
        _ => path
            .strip_prefix(GROUPS)
            .and_then(|rest| rest.strip_prefix('/'))
            .and_then(|rest| rest.strip_suffix("/fmodules"))
            .is_some_and(|group| is_name(group, false)),
    }
}

/// The create validation: fixed key order, and the object types each path knows with the key
/// that names their scope.
fn is_validation(path: &str, query: &str) -> bool {
    let known: &[(&str, &str)] = if path == FUNCTION_VALIDATION {
        &[("FUGR%2FF", "packagename"), ("FUGR%2FFF", "fugrname")]
    } else {
        &[("CLAS%2FOC", "packagename"), ("INTF%2FOI", "packagename")]
    };
    let mut parts = query.split('&');
    let (Some(object_type), Some(name), Some(text), Some(scope), None) = (
        parts.next().and_then(|part| part.strip_prefix("objtype=")),
        parts.next().and_then(|part| part.strip_prefix("objname=")),
        parts
            .next()
            .and_then(|part| part.strip_prefix("description=")),
        parts.next(),
        parts.next(),
    ) else {
        return false;
    };

    known.iter().any(|(known_type, scope_key)| {
        *known_type == object_type
            && scope
                .strip_prefix(scope_key)
                .and_then(|rest| rest.strip_prefix('='))
                .is_some_and(|value| !value.is_empty() && is_encoded(value))
    }) && !name.is_empty()
        && is_encoded(name)
        && is_encoded(text)
}

/// The DDIC collections a where-used request may name; `where_used.rs` builds the same URIs.
const DDIC_COLLECTIONS: [&str; 5] = [
    "dataelements",
    "domains",
    "tables",
    "structures",
    "tabletypes",
];

/// `uri=<object URI>` and nothing else, with exactly `USAGE_REQUEST_XML` as the body. The object
/// is one of the kinds `usage_references_uri` emits: a program or an include, a function module,
/// a function group, a class, an interface, or a data element, domain, table or table type of the
/// DDIC collections. Each name is plain (letters, digits, `_`), because the query keeps `/` and
/// unreserved characters literal and encodes every other one: a `%`, `.`, `..` or `?` is refused.
fn is_where_used_object(query: &str, body: &[u8]) -> bool {
    let Some(uri) = query.strip_prefix("uri=") else {
        return false;
    };

    body == USAGE_REQUEST_XML.as_bytes() && is_where_used_uri(uri)
}

fn is_where_used_uri(uri: &str) -> bool {
    if let Some(name) = uri
        .strip_prefix(PROGRAMS)
        .or_else(|| uri.strip_prefix(PROGRAM_INCLUDES))
        .and_then(|rest| rest.strip_prefix('/'))
    {
        // Plain names only: the M1 program rule would admit `$`, `-`, `.` and `%2f`.
        return is_name(name, false);
    }

    if let Some(name) = uri
        .strip_prefix(DDIC)
        .and_then(|rest| rest.strip_prefix('/'))
        .and_then(|rest| {
            DDIC_COLLECTIONS
                .iter()
                .find_map(|collection| rest.strip_prefix(collection)?.strip_prefix('/'))
        })
    {
        return is_name(name, false);
    }

    if let Some(rest) = uri
        .strip_prefix(MESSAGE_CLASS)
        .and_then(|rest| rest.strip_prefix('/'))
    {
        let (name, tail) = split_segment(rest);

        if !is_name(name, false) || name.len() > 20 {
            return false;
        }

        return match tail {
            "" => true,
            tail => tail.strip_prefix("/messages/").is_some_and(|number| {
                number.len() == 3 && number.bytes().all(|byte| byte.is_ascii_digit())
            }),
        };
    }

    parse_path(uri).is_some_and(|parsed| {
        parsed.part == Part::Object
            && matches!(
                parsed.kind,
                Kind::Func | Kind::Clas | Kind::Intf | Kind::Group
            )
    })
}

/// The plain group name and tail of `<GROUPS>/<g>/includes/<i>`, apart from `parse_path`.
fn group_include(path: &str) -> Option<(&str, &str)> {
    let rest = path.strip_prefix(GROUPS)?.strip_prefix('/')?;
    let (group, rest) = rest.split_once("/includes/")?;
    let (include, tail) = split_segment(rest);

    (is_name(group, false) && is_name(include, false)).then_some((group, tail))
}

/// Whether `path` and `query` form `<gi>?context=<encoded URI of the same group>`.
fn is_group_include_context(path: &str, query: &str) -> bool {
    group_include(path).is_some_and(|(group, tail)| {
        tail.is_empty()
            && query
                .strip_prefix(GROUP_CONTEXT_PREFIX)
                .is_some_and(|name| is_name(name, false) && name.eq_ignore_ascii_case(group))
    })
}

/// Splits an ADT path into its object and the part below it. Names are checked as path segments:
/// a namespaced name has no verified path form except for a program.
fn parse_path(path: &str) -> Option<Path> {
    for (prefix, kind) in [
        (PROGRAMS, Kind::Prog),
        (PROGRAM_INCLUDES, Kind::Incl),
        (CLASSES, Kind::Clas),
        (INTERFACES, Kind::Intf),
    ] {
        let Some(rest) = path.strip_prefix(prefix).and_then(|r| r.strip_prefix('/')) else {
            continue;
        };
        let (name, tail) = split_segment(rest);

        if !is_name(name, kind == Kind::Prog) {
            return None;
        }

        return Some(Path {
            kind,
            part: part_of(kind, tail)?,
        });
    }

    let rest = path.strip_prefix(GROUPS)?.strip_prefix('/')?;
    let (group, tail) = split_segment(rest);

    if !is_name(group, false) {
        return None;
    }

    if tail.is_empty() {
        return Some(Path {
            kind: Kind::Group,
            part: Part::Object,
        });
    }

    let module_and_tail = tail.strip_prefix("/fmodules/")?;
    let (module, tail) = split_segment(module_and_tail);

    if !is_name(module, false) {
        return None;
    }

    Some(Path {
        kind: Kind::Func,
        part: part_of(Kind::Func, tail)?,
    })
}

/// `%2f<ns>%2f<name>` under the classes path; `is_read` admits only its active reads.
fn namespaced_class_part(path: &str) -> Option<Part> {
    let rest = path.strip_prefix(CLASSES)?.strip_prefix('/')?;
    let (segment, tail) = split_segment(rest);
    let (namespace, name) = segment.strip_prefix("%2f")?.split_once("%2f")?;

    if !is_name(namespace, false) || !is_name(name, false) {
        return None;
    }

    part_of(Kind::Clas, tail)
}

/// `<yyyymmddhhmmss>/<version>/content`, the tail of a version source URI in a version feed.
fn is_version_content(tail: &str) -> bool {
    let digits = |text: &str, len: usize| {
        text.len() == len && text.bytes().all(|byte| byte.is_ascii_digit())
    };
    let mut parts = tail.split('/');

    matches!(
        (parts.next(), parts.next(), parts.next(), parts.next()),
        (Some(stamp), Some(version), Some("content"), None)
            if digits(stamp, 14) && digits(version, 5)
    )
}

/// The first path segment and the rest, which is empty or starts with `/`.
fn split_segment(rest: &str) -> (&str, &str) {
    match rest.find('/') {
        Some(index) => rest.split_at(index),
        None => (rest, ""),
    }
}

fn part_of(kind: Kind, tail: &str) -> Option<Part> {
    match (kind, tail) {
        (_, "") => Some(Part::Object),
        (Kind::Group, _) => None,
        (_, "/source/main") => Some(Part::Source),
        (Kind::Prog | Kind::Func | Kind::Intf | Kind::Incl, "/source/main/versions") => {
            Some(Part::SourceVersions)
        }
        (Kind::Prog | Kind::Func | Kind::Intf | Kind::Incl, tail)
            if tail
                .strip_prefix("/source/main/versions/")
                .is_some_and(is_version_content) =>
        {
            Some(Part::VersionContent)
        }
        (Kind::Incl, "/mainprograms") => Some(Part::MainPrograms),
        (Kind::Incl, _) => None,
        (Kind::Clas, "/objectstructure") => Some(Part::Structure),
        (Kind::Clas, "/includes") => Some(Part::Includes),
        (Kind::Clas, tail) => {
            let include = tail.strip_prefix("/includes/")?;

            if INCLUDES.contains(&include) {
                return Some(Part::IncludeSource);
            }

            if let Some((feed, version)) = include.split_once("/versions/") {
                return ((feed == "main" || INCLUDES.contains(&feed))
                    && is_version_content(version))
                .then_some(Part::VersionContent);
            }

            let feed = include.strip_suffix("/versions")?;

            (feed == "main" || INCLUDES.contains(&feed)).then_some(Part::IncludeVersions)
        }
        _ => None,
    }
}

/// An object name as one path segment. Existing M1 program paths accepted legal SAP segment
/// characters such as `$`, `-` and `.`; preserve those while accepting only the evidenced `%2f`
/// namespace escape. New M3 object paths remain deliberately narrower.
fn is_name(name: &str, namespace_escape: bool) -> bool {
    if namespace_escape {
        return is_m1_program_name(name);
    }

    let mut rest = name;

    if rest.is_empty() {
        return false;
    }

    while let Some(character) = rest.chars().next() {
        if character.is_ascii_alphanumeric() || character == '_' {
            rest = &rest[1..];
        } else {
            return false;
        }
    }

    true
}

fn is_m1_program_name(name: &str) -> bool {
    if name.is_empty() || matches!(name, "." | "..") {
        return false;
    }

    let mut rest = name;
    while let Some(character) = rest.chars().next() {
        if character == '%' {
            if !rest
                .get(..3)
                .is_some_and(|escape| escape.eq_ignore_ascii_case("%2f"))
            {
                return false;
            }
            rest = &rest[3..];
        } else if character == '/'
            || !(character.is_ascii_alphanumeric() || matches!(character, '_' | '$' | '-' | '.'))
        {
            return false;
        } else {
            rest = &rest[character.len_utf8()..];
        }
    }

    true
}

fn is_request(request: &str) -> bool {
    !request.is_empty()
        && request.len() <= MAX_REQUEST
        && request.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

/// A lock handle is sent fully percent-encoded; anything else could carry a second parameter.
fn is_encoded_handle(handle: &str) -> bool {
    !handle.is_empty() && is_encoded(handle)
}

/// Unreserved characters and `%XX` escapes only.
fn is_encoded(value: &str) -> bool {
    let bytes = value.as_bytes();
    let mut index = 0;

    while index < bytes.len() {
        match bytes[index] {
            byte if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') => {
                index += 1;
            }
            b'%' => {
                let escape = bytes.get(index + 1..index + 3);

                if !escape.is_some_and(|hex| hex.iter().all(u8::is_ascii_hexdigit)) {
                    return false;
                }

                index += 3;
            }
            _ => return false,
        }
    }

    true
}

/// Every `objectReference` of an activation body with all its fields, so a resend is compared
/// whole. A body that is not an `objectReferences` document of references with a `uri` has `None`.
fn references(body: &[u8]) -> Option<Vec<ObjectRef>> {
    let text = std::str::from_utf8(body).ok()?;
    let mut reader = Reader::from_str(text);
    let mut found = Vec::new();
    let mut root_seen = false;

    loop {
        match reader.read_event().ok()? {
            Event::Start(element) | Event::Empty(element) => {
                let name = element.local_name();

                if !root_seen {
                    root_seen = true;

                    if name.into_inner() != "objectReferences" {
                        return None;
                    }
                } else if name.into_inner() == "objectReference" {
                    found.push(reference_of(&element)?);
                } else {
                    return None;
                }
            }
            Event::Eof => return root_seen.then_some(found),
            _ => {}
        }
    }
}

/// The reference of an element; an absent `type` or `name` stays empty and an absent `parentUri`
/// stays `None`, so any difference from the first response is unequal.
fn reference_of(element: &BytesStart<'_>) -> Option<ObjectRef> {
    let mut uri = None;
    let mut found = ObjectRef::default();

    for attribute in element.attributes() {
        let attribute = attribute.ok()?;
        let value = attribute
            .normalized_value(quick_xml::XmlVersion::Implicit1_0)
            .ok()?
            .into_owned();

        match attribute.key.local_name().into_inner() {
            "uri" => uri = Some(value),
            "type" => found.kind = value,
            "name" => found.name = value,
            "parentUri" => found.parent_uri = Some(value),
            _ => {}
        }
    }

    found.uri = uri?;

    Some(found)
}

#[cfg(test)]
mod tests {
    use super::{
        Kind, Part, is_encoded, is_entity, is_name, parse_path, part_of, percent_decoded,
        reaches_classrun,
    };

    /// The classrun fault targets exactly the POST of one runner name: a missing name, a nested
    /// path, a query, or a fragment is not the runner's POST.
    #[cfg(feature = "fault-injection")]
    #[test]
    fn only_a_post_to_one_runner_name_is_the_classrun_fault_target() {
        use super::{CLASSRUN, is_classrun_post};
        use crate::transport::Request;

        assert!(is_classrun_post(&Request::post(
            format!("{CLASSRUN}/YCL_ABAPREACH_RUN_AB12CD34"),
            Vec::new()
        )));

        for uri in [
            CLASSRUN.to_owned(),
            format!("{CLASSRUN}/"),
            format!("{CLASSRUN}/YCL_X/y"),
            format!("{CLASSRUN}/YCL_X?a=1"),
            format!("{CLASSRUN}/YCL_X#f"),
        ] {
            assert!(
                !is_classrun_post(&Request::post(uri.clone(), Vec::new())),
                "{uri}"
            );
        }

        assert!(!is_classrun_post(&Request::get(format!(
            "{CLASSRUN}/YCL_X"
        ))));
    }

    #[test]
    fn names_are_sap_characters_and_only_a_program_takes_a_namespace_escape() {
        assert!(is_name("zcl_a1", false));
        assert!(!is_name("", false));
        assert!(!is_name("..", false));
        assert!(!is_name("%2e%2e", true));
        assert!(!is_name("%2fns%2fcl", false));
        assert!(is_name("%2fns%2fprog", true));
        assert!(!is_name("é", true));
        assert!(!is_name("", true));
        assert!(!is_name(".", true));
        assert!(!is_name("..", true));
        assert!(is_name("z.prog-1$", true));
    }

    #[test]
    fn an_entity_is_a_plain_or_namespaced_name_of_at_most_30_characters() {
        let longest_plain = "A".repeat(30);
        let longest_namespaced = format!("/N/{}", "B".repeat(27));

        for entity in [
            "T001",
            "T_001",
            "a1",
            "/BIC/AFOO",
            &longest_plain,
            &longest_namespaced,
        ] {
            assert!(is_entity(entity), "{entity}");
        }

        let too_long_plain = "A".repeat(31);
        let too_long_namespaced = format!("/N/{}", "B".repeat(28));

        for entity in [
            "",
            "/",
            "//",
            "/NS",
            "/NS/",
            "//X",
            "/NS/A/B",
            "T 001",
            "T-001",
            "T001%20",
            "\u{e9}",
            "/N-S/X",
            "/NS/X-Y",
            &too_long_plain,
            &too_long_namespaced,
        ] {
            assert!(!is_entity(entity), "{entity}");
        }
    }

    #[test]
    fn encoded_values_have_complete_hex_escapes() {
        assert!(is_encoded("a%2Bb%3d"));
        assert!(!is_encoded("a%2"));
        assert!(!is_encoded("a%2g"));
        assert!(!is_encoded("a b"));
    }

    #[test]
    fn classrun_is_reached_when_only_the_path_before_the_query_resolves_to_it() {
        // The dot segments after `?` pop the resource off the full text, so only the path
        // before the query still reaches it.
        assert!(reaches_classrun("/sap/bc/adt/oo/x/../classrun?/../.."));
    }

    #[test]
    fn classrun_is_reached_through_repeated_percent_encoding_only_when_it_is_the_resource() {
        assert!(reaches_classrun("/sap/bc/adt/oo/%63lassrun/YCL_X"));
        assert!(reaches_classrun("/sap/bc/adt/oo/%2563lassrun"));
        assert!(!reaches_classrun("/sap/bc/adt/oo/classes/zcl_a%41"));
        assert!(!reaches_classrun("/sap/bc/adt/discovery"));
    }

    #[test]
    fn percent_decoding_replaces_complete_escapes_and_keeps_the_rest() {
        assert_eq!(percent_decoded("%41"), "A");
        assert_eq!(percent_decoded("a%2Fb%41"), "a/bA");
        assert_eq!(percent_decoded("plain"), "plain");
        assert_eq!(percent_decoded("100%"), "100%");
        assert_eq!(percent_decoded("%zz%4"), "%zz%4");
    }

    #[test]
    fn a_function_group_has_no_part_below_it() {
        assert_eq!(part_of(Kind::Group, ""), Some(Part::Object));
        assert_eq!(part_of(Kind::Group, "/source/main"), None);
    }

    #[test]
    fn a_path_splits_into_its_kind_and_part() {
        let path = parse_path("/sap/bc/adt/functions/groups/zfg/fmodules/zfm/source/main").unwrap();

        assert_eq!((path.kind, path.part), (Kind::Func, Part::Source));
        assert!(parse_path("/sap/bc/adt/oo/classes/zcl/includes/main").is_none());
    }

    #[test]
    #[rustfmt::skip]
    fn admission_passes_the_delete_of_one_request_and_no_other_path() {
        use super::Admission;
        use crate::transport::Request;
        let uri = "/sap/bc/adt/cts/transportrequests/DEVK900001";
        let mut admission = Admission::default();
        assert!(admission.admits(&Request::delete(uri)));
        assert!(!admission.admits(&Request::new("DELETE", uri, b"body".to_vec())));
        for bad in [format!("{uri}?lockHandle=x"), format!("{uri}/X"), format!("{uri}0"), "/sap/bc/adt/cts/transportrequests/DEVK90001".to_owned()] {
            assert!(!admission.admits(&Request::delete(bad.clone())), "{bad}");
        }
    }

    #[cfg(feature = "fault-injection")]
    #[test]
    fn a_fault_target_is_a_write_of_the_exact_method_and_shape() {
        use super::{is_create_post, is_put_request};
        use crate::transport::Request;

        let source = "/sap/bc/adt/programs/programs/zprog/source/main?lockHandle=a%2B";
        let create = "/sap/bc/adt/oo/classes?corrNr=DEVK900001";

        assert!(is_put_request(&Request::put(source, Vec::new())));
        assert!(!is_put_request(&Request::post(source, Vec::new())));
        assert!(!is_put_request(&Request::get(source)));
        assert!(!is_put_request(&Request::put(
            "/sap/bc/adt/discovery",
            Vec::new()
        )));
        assert!(!is_put_request(&Request::put(
            format!("{source}#frag"),
            Vec::new()
        )));

        assert!(is_create_post(&Request::post(create, Vec::new())));
        assert!(!is_create_post(&Request::put(create, Vec::new())));
        assert!(!is_create_post(&Request::get(create)));
        assert!(!is_create_post(&Request::post(
            "/sap/bc/adt/discovery",
            Vec::new()
        )));
        assert!(!is_create_post(&Request::post(
            format!("{create}#frag"),
            Vec::new()
        )));
    }

    #[cfg(feature = "fault-injection")]
    #[test]
    fn a_delete_fault_target_is_a_delete_of_an_object_under_its_lock() {
        use super::is_delete_request;
        use crate::transport::Request;

        let object = "/sap/bc/adt/programs/programs/zprog";
        let delete = format!("{object}?lockHandle=a%2Bb&corrNr=DEVK900001");

        assert!(is_delete_request(&Request::delete(delete.clone())));
        assert!(is_delete_request(&Request::delete(format!(
            "{object}?lockHandle=a%2Bb"
        ))));
        // The method, the shape and the lock all count; a fragment never does.
        assert!(!is_delete_request(&Request::get(delete.clone())));
        assert!(!is_delete_request(&Request::put(
            delete.clone(),
            Vec::new()
        )));
        assert!(!is_delete_request(&Request::post(
            delete.clone(),
            Vec::new()
        )));
        assert!(!is_delete_request(&Request::delete(format!(
            "{delete}#frag"
        ))));
        assert!(!is_delete_request(&Request::delete(object)));
        assert!(!is_delete_request(&Request::delete(
            "/sap/bc/adt/discovery"
        )));
        assert!(!is_delete_request(&Request::delete(format!(
            "{object}/source/main?lockHandle=a%2Bb"
        ))));
    }
}
