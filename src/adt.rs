use quick_xml::escape::{EscapeError, ParseCharRefError, resolve_predefined_entity};
use quick_xml::events::{BytesRef, BytesStart, Event};
use quick_xml::name::ResolveResult;
use quick_xml::{Error, NsReader, Reader, XmlVersion};
use std::collections::HashSet;

/// The `atom:id` of the inactive version in the version list of an object.
pub const INACTIVE_VERSION_ID: &str = "99999";

/// The ADT URI of a program: the name is lowercased and every namespace `/` becomes `%2f`.
pub fn prog_uri(name: &str) -> String {
    format!(
        "/sap/bc/adt/programs/programs/{}",
        name.to_ascii_lowercase().replace('/', "%2f")
    )
}

/// The ADT URI of the source version list of a program: `GET <source>/versions`. The version
/// list of the program resource itself does not exist on 7.40 and 7.50.
pub fn versions_uri(program_uri: &str) -> String {
    format!("{program_uri}/source/main/versions")
}

/// The quickSearch that resolves the function group of a function module. The untyped search
/// returns an empty list while the module has only an inactive version, the typed one does not.
pub fn function_group_search_uri(name: &str) -> String {
    let query = format!(
        "operation=quickSearch&query={}&maxResults=10",
        name.to_ascii_uppercase()
    );

    format!("/sap/bc/adt/repository/informationsystem/search?{query}&objectType=FUGR%2FFF")
}

/// The function group of a function module from a quickSearch result. The `adtcore:uri` of the
/// matching `FUGR/FF` reference is `/sap/bc/adt/functions/groups/<fg>/fmodules/<fm>`; a result
/// without such a reference has `None`.
pub fn function_group_of(xml: &str, module: &str) -> Result<Option<String>, String> {
    let mut reader = Reader::from_str(xml);
    let mut group = None;

    loop {
        match reader.read_event().map_err(|error| error.to_string())? {
            Event::Start(element) | Event::Empty(element)
                if local_name(&element) == "objectReference" =>
            {
                if let Some(found) = group_of_reference(&element, module)? {
                    group = Some(found);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }

    Ok(group)
}

fn group_of_reference(element: &BytesStart<'_>, module: &str) -> Result<Option<String>, String> {
    let mut name = String::new();
    let mut uri = String::new();

    for attribute in element.attributes() {
        let attribute = attribute.map_err(|error| error.to_string())?;
        let value = attribute
            .normalized_value(XmlVersion::Implicit1_0)
            .map_err(|error| error.to_string())?
            .into_owned();

        match attribute.key.local_name().into_inner() {
            "name" => name = value,
            "uri" => uri = value,
            _ => {}
        }
    }

    if !name.eq_ignore_ascii_case(module) {
        return Ok(None);
    }

    Ok(group_of_uri(&uri, module))
}

fn group_of_uri(uri: &str, module: &str) -> Option<String> {
    let rest = uri.strip_prefix("/sap/bc/adt/functions/groups/")?;
    let (group, tail) = rest.split_once("/fmodules/")?;

    if group.is_empty() || tail.is_empty() || tail.contains('/') {
        return None;
    }

    if !tail.eq_ignore_ascii_case(module) {
        return None;
    }

    Some(group.to_ascii_uppercase())
}

/// The package of an object from its metadata: the name of `adtcore:packageRef`. A document
/// without one has `None`.
pub fn package_of(xml: &str) -> Result<Option<String>, String> {
    let mut reader = Reader::from_str(xml);

    loop {
        match reader.read_event().map_err(|error| error.to_string())? {
            Event::Start(element) | Event::Empty(element)
                if local_name(&element) == "packageRef" =>
            {
                for attribute in element.attributes() {
                    let attribute = attribute.map_err(|error| error.to_string())?;

                    if attribute.key.local_name().into_inner() == "name" {
                        let name = attribute
                            .normalized_value(XmlVersion::Implicit1_0)
                            .map_err(|error| error.to_string())?
                            .into_owned();

                        return Ok(Some(name).filter(|name| !name.is_empty()));
                    }
                }
            }
            Event::Eof => return Ok(None),
            _ => {}
        }
    }
}

/// The `adtcore:responsible` of an object from its metadata: the user who owns it. A document
/// without one has `None`.
pub fn responsible_of(xml: &str) -> Result<Option<String>, String> {
    let mut reader = Reader::from_str(xml);

    loop {
        match reader.read_event().map_err(|error| error.to_string())? {
            Event::Start(element) | Event::Empty(element) => {
                for attribute in element.attributes() {
                    let attribute = attribute.map_err(|error| error.to_string())?;

                    if attribute.key.local_name().into_inner() == "responsible" {
                        let owner = attribute
                            .normalized_value(XmlVersion::Implicit1_0)
                            .map_err(|error| error.to_string())?
                            .into_owned();

                        return Ok(Some(owner).filter(|owner| !owner.is_empty()));
                    }
                }
            }
            Event::Eof => return Ok(None),
            _ => {}
        }
    }
}

/// The member listing of a function group: `POST <this>` with no body. Unlike the group metadata,
/// which carries no function module link, it names every function module of the group.
pub fn group_nodestructure_uri(group: &str) -> String {
    format!(
        "/sap/bc/adt/repository/nodestructure?parent_type=FUGR%2FF&parent_name={}&withShortDescriptions=false",
        group.to_ascii_uppercase()
    )
}

/// The function modules in a `nodestructure` answer: the `OBJECT_NAME` of every node of type
/// `FUGR/FF`, upper-cased, each once and sorted. Includes (`FUGR/I`) are ignored. The answer is
/// an error, never an empty list, when it is not a complete document with a `TREE_CONTENT` (a
/// group the server does not know answers 200 with an empty body, a cut body has no closing tag),
/// when a function module has no valid name, or when the object type summary names `FUGR/FF` but
/// no such node was listed. SAP_BASIS 758 adds a category node of type `FUGR/FF` without a name
/// that is expandable; it is no function module and is skipped.
pub fn group_members(xml: &str) -> Result<Vec<String>, String> {
    let mut reader = Reader::from_str(xml);
    let mut members = std::collections::BTreeSet::new();
    let mut tree = false;
    let mut in_node = false;
    let mut in_types = false;
    let mut summary_has_modules = false;
    let mut field = String::new();
    let mut object_type = String::new();
    let mut object_name = String::new();
    let mut expandable = String::new();

    loop {
        match reader.read_event().map_err(|error| error.to_string())? {
            Event::Start(element) => {
                field = local_name(&element).to_owned();

                match field.as_str() {
                    "SEU_ADT_REPOSITORY_OBJ_NODE" => {
                        in_node = true;
                        object_type.clear();
                        object_name.clear();
                        expandable.clear();
                    }
                    "OBJECT_TYPES" => in_types = true,
                    _ => {}
                }
            }
            Event::Empty(element) => {
                tree |= local_name(&element) == "TREE_CONTENT";
            }
            Event::Text(text) => {
                let text = text.xml_content(XmlVersion::Implicit1_0);

                push_field(
                    &field,
                    &text,
                    &mut object_type,
                    &mut object_name,
                    &mut expandable,
                    in_node,
                );
                summary_has_modules |=
                    in_types && !in_node && field == "OBJECT_TYPE" && text == "FUGR/FF";
            }
            Event::CData(text) => {
                let text = text.into_inner().into_owned();

                push_field(
                    &field,
                    &text,
                    &mut object_type,
                    &mut object_name,
                    &mut expandable,
                    in_node,
                );
                summary_has_modules |=
                    in_types && !in_node && field == "OBJECT_TYPE" && text == "FUGR/FF";
            }
            Event::End(element) => {
                field.clear();

                match element.local_name().into_inner() {
                    "TREE_CONTENT" => tree = true,
                    "OBJECT_TYPES" => in_types = false,
                    "SEU_ADT_REPOSITORY_OBJ_NODE" => {
                        in_node = false;

                        let category = object_name.is_empty() && expandable == "X";

                        if object_type == "FUGR/FF" && !category {
                            if !is_member_name(&object_name) {
                                return Err(format!(
                                    "invalid function module name {object_name:?}"
                                ));
                            }

                            members.insert(object_name.to_ascii_uppercase());
                        }
                    }
                    _ => {}
                }
            }
            Event::Eof if !tree => {
                return Err("the member listing has no complete TREE_CONTENT".to_owned());
            }
            Event::Eof if members.is_empty() && summary_has_modules => {
                return Err("the member listing names function modules but lists none".to_owned());
            }
            Event::Eof => return Ok(members.into_iter().collect()),
            _ => {}
        }
    }
}

fn push_field(
    field: &str,
    text: &str,
    object_type: &mut String,
    object_name: &mut String,
    expandable: &mut String,
    in_node: bool,
) {
    if !in_node {
        return;
    }

    match field {
        "OBJECT_TYPE" => object_type.push_str(text),
        "OBJECT_NAME" => object_name.push_str(text),
        "EXPANDABLE" => expandable.push_str(text),
        _ => {}
    }
}

/// A function module name: at most 30 of letters, digits, `_` and `/` (namespace).
fn is_member_name(name: &str) -> bool {
    (1..=30).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'/')
}

/// One entry of `GET <source>/versions`: the version number, the user who wrote it, the time
/// and transport request of the change, and the source of this version.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct VersionEntry {
    pub id: String,
    pub author: String,
    pub updated: String,
    /// The `adtcore:name` of the `atom:link` to the transport request, empty when there is none.
    pub request: String,
    /// The `title` of that link.
    pub request_text: String,
    /// The `src` of `atom:content`: the source URI of this version.
    pub content: String,
}

impl VersionEntry {
    pub fn is_inactive(&self) -> bool {
        self.id == INACTIVE_VERSION_ID
    }

    fn trimmed(mut self) -> Self {
        self.id = self.id.trim().to_owned();
        self.author = self.author.trim().to_owned();
        self.updated = self.updated.trim().to_owned();
        self.request = self.request.trim().to_owned();
        self.request_text = self.request_text.trim().to_owned();
        self.content = self.content.trim().to_owned();

        self
    }

    fn push(&mut self, field: Field, text: &str) {
        let target = match field {
            Field::Id => &mut self.id,
            Field::Author => &mut self.author,
        };

        target.push_str(text);
    }
}

/// The first value of an attribute by local name that decodes. Namespace declarations are not
/// attributes of the element and an attribute the iterator reports as an error is skipped.
fn attribute_value(element: &BytesStart<'_>, name: &str) -> Option<String> {
    for attribute in element.attributes() {
        let Ok(attribute) = attribute else {
            continue;
        };
        let key: &str = attribute.key.as_ref();

        if key == "xmlns" || key.starts_with("xmlns:") {
            continue;
        }

        if attribute.key.local_name().into_inner() != name {
            continue;
        }

        if let Ok(value) = attribute.normalized_value(XmlVersion::Implicit1_0) {
            return Some(value.into_owned());
        }
    }

    None
}

/// The `src` of an `atom:content` element, when it decodes to a value that is not blank.
fn content_source(element: &BytesStart<'_>) -> Option<String> {
    let value = attribute_value(element, "src")?;
    let value = value.trim();

    (!value.is_empty()).then(|| value.to_owned())
}

/// The request name and text of an `atom:link` to a transport request. The two come from the same
/// element, and both are absent when the element is not such a link.
fn request_of(element: &BytesStart<'_>) -> Option<(String, String)> {
    let rel = attribute_value(element, "rel")?;

    if !rel.ends_with("/transport/request") {
        return None;
    }

    let name = attribute_value(element, "name")?;
    let name = name.trim();

    if name.is_empty() {
        return None;
    }

    let title = attribute_value(element, "title").unwrap_or_default();

    Some((name.to_owned(), title.trim().to_owned()))
}

/// The `atom:entry` elements of a version list by local name: `atom:id`,
/// `atom:author/atom:name`, `atom:updated`, the `atom:link` to the transport request and the `src`
/// of `atom:content`. The values are trimmed, because a pretty-printed feed puts the indentation
/// of the element in the text. A body the XML reader cannot read is an error; plain text outside
/// an entry is read without an entry.
///
/// The `updated` field takes the first non-blank value in document order. An `updated` element
/// nested in an open `id` or `author/name` belongs to that field, not to the entry.
pub fn parse_versions(xml: &str) -> Result<Vec<VersionEntry>, String> {
    let mut reader = Reader::from_str(xml);
    let mut entries = Vec::new();
    let mut open: Option<VersionEntry> = None;
    let mut field: Option<Field> = None;
    let mut in_author = false;
    let mut updated_depth: Option<usize> = None;
    let mut updated_done = false;
    let mut request_done = false;
    let mut content_done = false;

    loop {
        match reader.read_event().map_err(|error| error.to_string())? {
            Event::Start(element) => match local_name(&element) {
                "entry" => {
                    open = Some(VersionEntry::default());
                    field = None;
                    in_author = false;
                    updated_depth = None;
                    updated_done = false;
                    request_done = false;
                    content_done = false;
                }
                "id" if open.is_some() => field = Some(Field::Id),
                "author" => in_author = open.is_some(),
                "name" if in_author => field = Some(Field::Author),
                "updated" if open.is_some() => {
                    if updated_depth.is_some() {
                        updated_depth = updated_depth.map(|depth| depth + 1);
                    } else if field.is_none() && !updated_done {
                        updated_depth = Some(1);
                    }
                }
                "content" if open.is_some() && field.is_none() && !content_done => {
                    if let (Some(entry), Some(value)) = (open.as_mut(), content_source(&element)) {
                        entry.content = value;
                        content_done = true;
                    }
                }
                "link" if open.is_some() && field.is_none() && !request_done => {
                    if let (Some(entry), Some((request, request_text))) =
                        (open.as_mut(), request_of(&element))
                    {
                        entry.request = request;
                        entry.request_text = request_text;
                        request_done = true;
                    }
                }
                _ => {}
            },
            Event::Empty(element) => match local_name(&element) {
                "content" if open.is_some() && field.is_none() && !content_done => {
                    if let (Some(entry), Some(value)) = (open.as_mut(), content_source(&element)) {
                        entry.content = value;
                        content_done = true;
                    }
                }
                "link" if open.is_some() && field.is_none() && !request_done => {
                    if let (Some(entry), Some((request, request_text))) =
                        (open.as_mut(), request_of(&element))
                    {
                        entry.request = request;
                        entry.request_text = request_text;
                        request_done = true;
                    }
                }
                _ => {}
            },
            Event::Text(text) => {
                if let Some(entry) = open.as_mut() {
                    if let Some(field) = field {
                        entry.push(field, &text.xml_content(XmlVersion::Implicit1_0));
                    } else if updated_depth.is_some() {
                        entry
                            .updated
                            .push_str(&text.xml_content(XmlVersion::Implicit1_0));
                    }
                }
            }
            Event::CData(text) => {
                if let Some(entry) = open.as_mut() {
                    if let Some(field) = field {
                        entry.push(field, &text.into_inner());
                    } else if updated_depth.is_some() {
                        entry.updated.push_str(&text.into_inner());
                    }
                }
            }
            Event::GeneralRef(reference) => {
                if let Some(entry) = open.as_mut() {
                    if let Some(field) = field {
                        entry.push(field, &reference_text(&reference)?);
                    } else if updated_depth.is_some()
                        && let Ok(text) = reference_text(&reference)
                    {
                        entry.updated.push_str(&text);
                    }
                }
            }
            Event::End(element) => match element.local_name().into_inner() {
                "id" | "name" => field = None,
                "author" => in_author = false,
                "updated" => match updated_depth {
                    Some(depth) if depth > 1 => updated_depth = Some(depth - 1),
                    Some(_) => {
                        updated_depth = None;

                        if let Some(entry) = open.as_mut() {
                            let value = entry.updated.trim();

                            if value.is_empty() {
                                entry.updated.clear();
                            } else {
                                entry.updated = value.to_owned();
                                updated_done = true;
                            }
                        }
                    }
                    None => {}
                },
                "entry" => {
                    entries.extend(open.take().map(VersionEntry::trimmed));
                    updated_depth = None;
                    updated_done = false;
                    request_done = false;
                    content_done = false;
                }
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
    }

    Ok(entries)
}

/// Whether text is XML whitespace: space, tab, CR and LF, and no other Unicode space.
fn is_xml_whitespace(text: &str) -> bool {
    text.bytes()
        .all(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
}

/// The entries of a version feed body. The document must be one closed `feed` root, and only XML
/// whitespace, the XML declaration, comments, processing instructions and a doctype may stand
/// outside it. A self-closing `entry` is one more entry, because [`parse_versions`] opens an entry
/// only on a start tag.
pub fn parse_version_feed(xml: &str) -> Result<Vec<VersionEntry>, String> {
    let mut reader = Reader::from_str(xml);
    let mut depth: usize = 0;
    let mut root_seen = false;
    let mut root_closed = false;
    let mut empty_entries = 0usize;

    loop {
        match reader.read_event().map_err(|error| error.to_string())? {
            Event::Start(element) => {
                if !root_seen {
                    if local_name(&element) != "feed" {
                        return Err(format!("not an Atom feed: root {}", local_name(&element)));
                    }

                    root_seen = true;
                    depth = 1;
                } else if root_closed {
                    return Err("not an Atom feed: an element follows the feed".to_owned());
                } else {
                    depth += 1;
                }
            }
            Event::Empty(element) => {
                if !root_seen {
                    if local_name(&element) != "feed" {
                        return Err(format!("not an Atom feed: root {}", local_name(&element)));
                    }

                    root_seen = true;
                    root_closed = true;
                } else if root_closed {
                    return Err("not an Atom feed: an element follows the feed".to_owned());
                } else if local_name(&element) == "entry" {
                    empty_entries += 1;
                }
            }
            Event::End(_) => {
                if !root_seen || root_closed {
                    return Err("not an Atom feed: an element follows the feed".to_owned());
                }

                depth -= 1;

                if depth == 0 {
                    root_closed = true;
                }
            }
            Event::Text(text) => {
                if (!root_seen || root_closed) && !is_xml_whitespace(text.as_ref()) {
                    return Err("not an Atom feed: text outside the feed".to_owned());
                }
            }
            Event::CData(_) | Event::GeneralRef(_) => {
                if !root_seen || root_closed {
                    return Err("not an Atom feed: text outside the feed".to_owned());
                }
            }
            Event::Eof => {
                if !root_seen {
                    return Err("not an Atom feed: no root element".to_owned());
                }

                if !root_closed {
                    return Err("not an Atom feed: the feed is not closed".to_owned());
                }

                break;
            }
            _ => {}
        }
    }

    let mut entries = parse_versions(xml)?;
    entries.resize(entries.len() + empty_entries, VersionEntry::default());

    Ok(entries)
}

/// The entries of the `/system/information` feed that `ping` and `doctor` print. Every other
/// entry (the host address, the database server, the `NotAuthorized*` flags) is dropped here, so
/// it never reaches an output.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SystemInformation {
    pub application_server: Option<String>,
    pub kernel_release: Option<String>,
    pub database_system: Option<String>,
    pub os_name: Option<String>,
}

/// Reads `atom:id` and `atom:title` of every `atom:entry` by local name and keeps the four ids
/// of [`SystemInformation`]. A body that is not XML is an error; an unknown id is ignored.
pub fn parse_system_information(xml: &str) -> Result<SystemInformation, String> {
    let mut reader = Reader::from_str(xml);
    let mut info = SystemInformation::default();
    let mut in_entry = false;
    let mut id = String::new();
    let mut title = String::new();
    let mut field: Option<FeedField> = None;

    loop {
        match reader.read_event().map_err(|error| error.to_string())? {
            Event::Start(element) => match local_name(&element) {
                "entry" => {
                    in_entry = true;
                    id.clear();
                    title.clear();
                    field = None;
                }
                "id" if in_entry => field = Some(FeedField::Id),
                "title" if in_entry => field = Some(FeedField::Title),
                _ => {}
            },
            Event::Text(text) => {
                push_entry_text(
                    field,
                    &text.xml_content(XmlVersion::Implicit1_0),
                    &mut id,
                    &mut title,
                );
            }
            Event::CData(text) => push_entry_text(field, &text.into_inner(), &mut id, &mut title),
            Event::GeneralRef(reference) => {
                push_entry_text(field, &reference_text(&reference)?, &mut id, &mut title);
            }
            Event::End(element) => match element.local_name().into_inner() {
                "id" | "title" => field = None,
                "entry" => {
                    let slot = match id.trim() {
                        "ApplicationServerName" => Some(&mut info.application_server),
                        "KernelRelease" => Some(&mut info.kernel_release),
                        "DBSystem" => Some(&mut info.database_system),
                        "OSName" => Some(&mut info.os_name),
                        _ => None,
                    };

                    if let Some(slot) = slot {
                        slot.get_or_insert_with(|| title.trim().to_owned());
                    }

                    in_entry = false;
                }
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
    }

    Ok(info)
}

fn push_entry_text(field: Option<FeedField>, text: &str, id: &mut String, title: &mut String) {
    match field {
        Some(FeedField::Id) => id.push_str(text),
        Some(FeedField::Title) => title.push_str(text),
        None => {}
    }
}

#[derive(Clone, Copy)]
enum Field {
    Id,
    Author,
}

#[derive(Clone, Copy)]
enum FeedField {
    Id,
    Title,
}

/// What the body of an activation answer is. The status is 200 in every case, so the root of the
/// body decides: nothing, a worklist that activated nothing, or messages.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ActivationBody {
    Empty,
    /// `ioc:inactiveObjects`: the objects SAP still wants activated; nothing was activated.
    Worklist,
    /// `chkl:messages`.
    Messages,
    Other,
}

pub fn classify_activation(body: &str) -> ActivationBody {
    if body.trim().is_empty() {
        return ActivationBody::Empty;
    }

    let mut reader = Reader::from_str(body);

    loop {
        match reader.read_event() {
            Ok(Event::Start(element) | Event::Empty(element)) => {
                return match local_name(&element) {
                    "inactiveObjects" => ActivationBody::Worklist,
                    "messages" => ActivationBody::Messages,
                    _ => ActivationBody::Other,
                };
            }
            Ok(Event::Eof) | Err(_) => return ActivationBody::Other,
            Ok(_) => {}
        }
    }
}

/// An object reference of a worklist (`ioc:object/ioc:ref`) or of a search reply, kept as listed.
/// The package and the description exist only in a search reply.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ObjectRef {
    pub uri: String,
    pub kind: String,
    pub name: String,
    pub parent_uri: Option<String>,
    pub package: Option<String>,
    pub description: Option<String>,
}

/// The object references of an `ioc:inactiveObjects` list. An entry without `ioc:object` carries
/// only its transport request, and a reference inside `ioc:transport` is the request, so neither
/// is an object.
pub fn parse_object_refs(xml: &str) -> Result<Vec<ObjectRef>, String> {
    collect_refs(xml, false, false)
}

/// Like [`parse_object_refs`], but also reads the flat 7.40 feed, where every
/// `adtcore:objectReference` is an object. Only for the advisory inactive-sibling warning: the
/// admission and activation callers keep the strict reader.
pub fn parse_inactive_feed_refs(xml: &str) -> Result<Vec<ObjectRef>, String> {
    collect_refs(xml, true, false)
}

/// The objects of a `quickSearch` reply, in reply order: every `adtcore:objectReference`, with its
/// package and description when it names them. The reply is the flat feed of the inactive list on
/// 7.40, so the same reader serves both. Only this reader fills the package and the description:
/// a worklist reference is compared as a whole by the activation resend check.
pub fn parse_search_refs(xml: &str) -> Result<Vec<ObjectRef>, String> {
    collect_refs(xml, true, true)
}

fn collect_refs(xml: &str, flat: bool, details: bool) -> Result<Vec<ObjectRef>, String> {
    let mut reader = Reader::from_str(xml);
    let mut refs = Vec::new();
    let mut in_object = false;

    loop {
        match reader.read_event().map_err(|error| error.to_string())? {
            Event::Start(element) => match local_name(&element) {
                "object" => in_object = true,
                "ref" if in_object => refs.push(object_ref(&element, details)?),
                "objectReference" if flat => refs.push(object_ref(&element, details)?),
                _ => {}
            },
            Event::Empty(element)
                if (in_object && local_name(&element) == "ref")
                    || (flat && local_name(&element) == "objectReference") =>
            {
                refs.push(object_ref(&element, details)?);
            }
            Event::End(element) if element.local_name().into_inner() == "object" => {
                in_object = false;
            }
            Event::Eof => break,
            _ => {}
        }
    }

    Ok(refs)
}

fn object_ref(element: &BytesStart<'_>, details: bool) -> Result<ObjectRef, String> {
    let mut found = ObjectRef::default();

    for attribute in element.attributes() {
        let attribute = attribute.map_err(|error| error.to_string())?;
        let value = attribute
            .normalized_value(XmlVersion::Implicit1_0)
            .map_err(|error| error.to_string())?
            .into_owned();

        match attribute.key.local_name().into_inner() {
            "uri" => found.uri = value,
            "type" => found.kind = value,
            "name" => found.name = value,
            "parentUri" => found.parent_uri = Some(value),
            "packageName" if details => found.package = Some(value),
            "description" if details => found.description = Some(value),
            _ => {}
        }
    }

    Ok(found)
}

/// The body of the where-used request: `usageReferences` takes the object from the query.
pub const USAGE_REQUEST_XML: &str = r#"<?xml version="1.0" encoding="ASCII"?><usagereferences:usageReferenceRequest xmlns:usagereferences="http://www.sap.com/adt/ris/usageReferences"><usagereferences:affectedObjects/></usagereferences:usageReferenceRequest>"#;

/// The where-used request of an object: the `uri` query keeps the slashes of the object URI
/// literal, every other character outside the URI-safe set is percent-encoded.
pub fn usage_references_uri(object_uri: &str) -> String {
    let mut query = String::new();

    for byte in object_uri.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                query.push(char::from(byte));
            }
            other => query.push_str(&format!("%{other:02X}")),
        }
    }

    format!("/sap/bc/adt/repository/informationsystem/usageReferences?uri={query}")
}

/// One calling object of a where-used result.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Caller {
    pub kind: String,
    pub name: String,
}

/// The callers of a `usageReferenceResult`. The result also lists the package of each caller
/// (`DEVC/K`), which is not a caller, so every package entry is dropped; a repeated object
/// counts once.
pub fn parse_callers(xml: &str) -> Result<Vec<Caller>, String> {
    let mut reader = Reader::from_str(xml);
    let mut callers: Vec<Caller> = Vec::new();

    loop {
        match reader.read_event().map_err(|error| error.to_string())? {
            Event::Start(element) | Event::Empty(element)
                if local_name(&element) == "adtObject" =>
            {
                let mut caller = Caller::default();

                for attribute in element.attributes() {
                    let attribute = attribute.map_err(|error| error.to_string())?;
                    let value = attribute
                        .normalized_value(XmlVersion::Implicit1_0)
                        .map_err(|error| error.to_string())?
                        .into_owned();

                    match attribute.key.local_name().into_inner() {
                        "name" => caller.name = value,
                        "type" => caller.kind = value,
                        _ => {}
                    }
                }

                if !caller.name.is_empty()
                    && !caller.kind.starts_with("DEVC")
                    && !callers.contains(&caller)
                {
                    callers.push(caller);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }

    Ok(callers)
}

/// One using object of a where-used result, with the type as ADT names it (`CLAS/OC`).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct UsingObject {
    pub kind: String,
    pub name: String,
    pub package: Option<String>,
}

/// One `usageReferences:referencedObject`, as listed.
#[derive(Default)]
struct UsageEntry {
    uri: String,
    parent_uri: String,
    object: UsingObject,
}

/// The namespace of a message class reply root.
pub const MESSAGE_CLASS_NAMESPACE: &str = "http://www.sap.com/adt/MessageClass";

/// The ADT core namespace of the attributes and the package reference.
const ADT_CORE_NAMESPACE: &str = "http://www.sap.com/adt/core";

/// One message of a message class reply: its three-digit number, its text and its two flags,
/// when the reply has them.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MessageClassMessage {
    pub number: String,
    pub text: Option<String>,
    pub self_explainatory: Option<String>,
    pub documented: Option<String>,
}

/// A message class reply: the class name, description, reply language, master language, package
/// name and its messages in reply order.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MessageClass {
    pub name: String,
    pub description: String,
    pub language: String,
    pub master_language: String,
    pub package: Option<String>,
    pub messages: Vec<MessageClassMessage>,
}

/// The message class reply parsed: the root must be `messageClass` in the MessageClass namespace,
/// with one flat `mc:messages` child per message. Another root shape is an error, never a missing
/// class, and so is a reply cut before the root closes; a self-closed root is closed.
pub fn parse_message_class(xml: &str) -> Result<MessageClass, String> {
    let mut reader = NsReader::from_str(xml);
    let mut class = MessageClass::default();
    let (mut root_seen, mut root_closed, mut depth) = (false, false, 0usize);

    loop {
        let (namespace, event) = reader
            .read_resolved_event()
            .map_err(|error| error.to_string())?;

        match &event {
            Event::Start(element) | Event::Empty(element) => {
                let name = local_name(element);
                let namespace = match namespace {
                    ResolveResult::Bound(bound) => Some(bound.into_inner()),
                    _ => None,
                };
                let in_namespace = namespace == Some(MESSAGE_CLASS_NAMESPACE);
                let in_adt_core = namespace == Some(ADT_CORE_NAMESPACE);

                if !root_seen {
                    if name != "messageClass" || !in_namespace {
                        return Err(format!(
                            "not a message class reply: root {name} is not messageClass in the MessageClass namespace"
                        ));
                    }
                    root_seen = true;
                    root_closed = matches!(event, Event::Empty(_));
                    for (key, value) in attributes_of(element)? {
                        match key.as_str() {
                            "name" => class.name = value,
                            "description" => class.description = value,
                            "language" => class.language = value,
                            "masterLanguage" => class.master_language = value,
                            _ => {}
                        }
                    }
                } else if depth == 1 && in_adt_core && name == "packageRef" {
                    for (key, value) in attributes_of(element)? {
                        if key == "name" && !value.is_empty() {
                            class.package = Some(value);
                        }
                    }
                } else if depth == 1 && in_namespace && name == "messages" {
                    let mut message = MessageClassMessage::default();
                    for (key, value) in attributes_of(element)? {
                        match key.as_str() {
                            "msgno" => message.number = value,
                            "msgtext" => message.text = Some(value),
                            "selfexplainatory" => message.self_explainatory = Some(value),
                            "documented" => message.documented = Some(value),
                            _ => {}
                        }
                    }
                    class.messages.push(message);
                }

                if matches!(event, Event::Start(_)) {
                    depth += 1;
                }
            }
            Event::End(_) => {
                if depth > 0 {
                    depth -= 1;

                    if depth == 0 && root_seen {
                        root_closed = true;
                    }
                }
            }
            Event::Eof => {
                if !root_seen {
                    return Err("not a message class reply: no root element".to_owned());
                }
                if !root_closed {
                    return Err(
                        "not a message class reply: the root element is not closed".to_owned()
                    );
                }
                break;
            }
            _ => {}
        }
    }

    Ok(class)
}

/// The objects that use the asked object, from a `usageReferenceResult`. The reply is a tree: a
/// package (`DEVC/K`) is never a user, and a part of an object (a method, an include of a
/// function group, a function module) names its object as `parentUri` when the reply lists that
/// object, so only the object is kept. An entry with no type or no name is a part or a
/// placeholder, not an object. The `numberOfResults` attribute is not read: a trimmed or capped
/// reply keeps the original count. Order and repeats are the caller's concern.
pub fn parse_usage_objects(xml: &str) -> Result<Vec<UsingObject>, String> {
    let mut reader = Reader::from_str(xml);
    let mut entries: Vec<UsageEntry> = Vec::new();

    loop {
        match reader.read_event().map_err(|error| error.to_string())? {
            Event::Start(element) | Event::Empty(element) => match local_name(&element) {
                "referencedObject" => {
                    let mut entry = UsageEntry::default();

                    for (key, value) in attributes_of(&element)? {
                        match key.as_str() {
                            "uri" => entry.uri = value,
                            "parentUri" => entry.parent_uri = value,
                            _ => {}
                        }
                    }

                    entries.push(entry);
                }
                "adtObject" => {
                    if let Some(entry) = entries.last_mut() {
                        for (key, value) in attributes_of(&element)? {
                            match key.as_str() {
                                "name" => entry.object.name = value,
                                "type" => entry.object.kind = value,
                                _ => {}
                            }
                        }
                    }
                }
                "packageRef" => {
                    if let Some(entry) = entries.last_mut()
                        && entry.object.package.is_none()
                    {
                        entry.object.package = attributes_of(&element)?
                            .into_iter()
                            .find_map(|(key, value)| (key == "name").then_some(value));
                    }
                }
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
    }

    let is_object = |entry: &UsageEntry| {
        let object = &entry.object;

        !object.kind.trim().is_empty()
            && !object.name.trim().is_empty()
            && !object.kind.starts_with("DEVC")
    };
    let objects: HashSet<&str> = entries
        .iter()
        .filter(|entry| is_object(entry))
        .map(|entry| entry.uri.as_str())
        .collect();

    Ok(entries
        .iter()
        .filter(|entry| is_object(entry))
        .filter(|entry| entry.parent_uri.is_empty() || !objects.contains(entry.parent_uri.as_str()))
        .map(|entry| entry.object.clone())
        .collect())
}

/// The `href` of every collection of an ADT discovery document (`app:collection`), as listed.
pub fn discovery_collections(xml: &str) -> Result<Vec<String>, String> {
    let mut reader = Reader::from_str(xml);
    let mut hrefs = Vec::new();

    loop {
        match reader.read_event().map_err(|error| error.to_string())? {
            Event::Start(element) | Event::Empty(element)
                if local_name(&element) == "collection" =>
            {
                hrefs.extend(
                    attributes_of(&element)?
                        .into_iter()
                        .find_map(|(key, value)| (key == "href").then_some(value)),
                );
            }
            Event::Eof => break,
            _ => {}
        }
    }

    Ok(hrefs)
}

/// The attributes of an element as `(local name, value)` pairs.
fn attributes_of(element: &BytesStart<'_>) -> Result<Vec<(String, String)>, String> {
    let mut pairs = Vec::new();

    for attribute in element.attributes() {
        let attribute = attribute.map_err(|error| error.to_string())?;
        let value = attribute
            .normalized_value(XmlVersion::Implicit1_0)
            .map_err(|error| error.to_string())?
            .into_owned();

        pairs.push((attribute.key.local_name().into_inner().to_owned(), value));
    }

    Ok(pairs)
}

/// One checkrun or activation message, printed as `TYPE row N: MSG`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdtMessage {
    pub kind: String,
    pub row: u32,
    pub text: String,
}

impl AdtMessage {
    pub fn is_error(&self) -> bool {
        self.kind == "E"
    }

    pub fn render(&self) -> String {
        format!("{} row {}: {}", self.kind, self.row, self.text)
    }
}

/// Reads `checkMessage` (checkrun) and `msg` (activation `chkl:messages`) elements by local name.
pub fn parse_messages(xml: &str) -> Result<Vec<AdtMessage>, String> {
    let mut reader = Reader::from_str(xml);
    let mut messages = Vec::new();
    let mut open: Option<AdtMessage> = None;
    let mut in_text = false;

    loop {
        match reader.read_event().map_err(|error| error.to_string())? {
            Event::Start(element) => match local_name(&element) {
                "checkMessage" => messages.push(message_from(&element, "shortText", "uri")?),
                "msg" => open = Some(message_from(&element, "", "href")?),
                "txt" => in_text = open.is_some(),
                _ => {}
            },
            Event::Empty(element) => match local_name(&element) {
                "checkMessage" => messages.push(message_from(&element, "shortText", "uri")?),
                "msg" => messages.push(message_from(&element, "", "href")?),
                _ => {}
            },
            Event::Text(text) if in_text => {
                if let Some(message) = open.as_mut() {
                    message
                        .text
                        .push_str(&text.xml_content(XmlVersion::Implicit1_0));
                }
            }
            Event::GeneralRef(reference) if in_text => {
                let resolved = reference_text(&reference)?;

                if let Some(message) = open.as_mut() {
                    message.text.push_str(&resolved);
                }
            }
            Event::End(element) => match element.local_name().into_inner() {
                "txt" => in_text = false,
                "msg" => messages.extend(open.take()),
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
    }

    Ok(messages)
}

/// The `statusText` of the first checkrun report that SAP did not process, or `None` when every
/// report was processed. A report that was not processed carries no messages, so a reader of the
/// messages alone would take it for a pass.
pub fn check_not_processed(xml: &str) -> Result<Option<String>, String> {
    let mut reader = Reader::from_str(xml);

    loop {
        match reader.read_event().map_err(|error| error.to_string())? {
            Event::Start(element) | Event::Empty(element)
                if local_name(&element) == "checkReport" =>
            {
                let (status, text) = report_status(&element)?;

                if status == "notProcessed" {
                    return Ok(Some(text));
                }
            }
            Event::Eof => return Ok(None),
            _ => {}
        }
    }
}

/// Returns the reports and the located messages of one checkrun reply, in reply order, or `Err`
/// (one line) when the reply is not one complete XML document with at least one report. The reply
/// fails on an XML error, no root element, more than one root element, text or a reference outside
/// the root (only space, tab, CR and LF may be there), a declaration that is not the first event, a
/// doctype, a malformed comment or attribute (also a raw `<` in a value, or attributes without a
/// separating space), a character XML 1.0 does not allow in a reference in text or in an attribute
/// value, a declaration of another XML version (only 1.0 is read), invalid UTF-8 or the end of the
/// text inside an open element. Every report has the status `processed` or `notProcessed` and every
/// message the type `E`, `W` or `I`. Other XML rules are not checked.
pub fn check_reply(body: &[u8]) -> Result<CheckReply, String> {
    read_reply(body).map_err(|reason| {
        // One line: a reason may quote reply text, such as a bad reference name.
        reason
            .chars()
            .flat_map(|c| {
                if c.is_control() || c == '\u{2028}' || c == '\u{2029}' {
                    c.escape_default().collect()
                } else {
                    vec![c]
                }
            })
            .collect()
    })
}

fn read_reply(body: &[u8]) -> Result<CheckReply, String> {
    let xml = std::str::from_utf8(body).map_err(|_| "the reply is not valid UTF-8".to_owned())?;
    let mut reader = Reader::from_str(xml);
    let mut reply = CheckReply::default();
    let (mut depth, mut opened, mut closed, mut started) = (0usize, false, false, false);

    reader.config_mut().check_comments = true;

    loop {
        let event = reader
            .read_event()
            .map_err(|error| format!("XML error: {error}"))?;

        match &event {
            Event::Start(element) | Event::Empty(element) => {
                if depth == 0 && closed {
                    return Err("an element after the root element".to_owned());
                }

                strict_attributes(element)?;

                // The decoder refuses a reference to NUL, a surrogate or a code point above
                // U+10FFFF before the character rule below can see the character. This pass runs
                // before the status read so that reason also wins in statusText, and it maps only
                // that error, so an earlier malformed or too large reference keeps its text.
                for attribute in element.attributes() {
                    let value = attribute
                        .map_err(|error| format!("malformed attribute: {error}"))?
                        .normalized_value(XmlVersion::Implicit1_0)
                        .map_err(attribute_error)?;

                    allowed_characters(&value)?;
                }

                // Every element is read, so a malformed attribute fails anywhere.
                let (status, text) = report_status(element)
                    .map_err(|error| format!("malformed attribute: {error}"))?;

                match local_name(element) {
                    "checkReport" if matches!(status.as_str(), "processed" | "notProcessed") => {
                        reply.reports.push((status, text));
                    }
                    "checkReport" => return Err(format!("a report with the status {status:?}")),
                    "checkMessage" => {
                        let (location, message) = located_message(element, "shortText", "uri")?;

                        if !matches!(message.kind.as_str(), "E" | "W" | "I") {
                            return Err(format!("a message of the type {:?}", message.kind));
                        }

                        reply.messages.push((location, message));
                    }
                    _ => {}
                }
            }
            Event::Text(text) => {
                let text = text.xml_content(XmlVersion::Implicit1_0);

                if depth == 0 && text.contains(|c: char| !" \t\r\n".contains(c)) {
                    return Err("text outside the root element".to_owned());
                }
            }
            Event::CData(_) | Event::GeneralRef(_) if depth == 0 => {
                return Err("text outside the root element".to_owned());
            }
            Event::GeneralRef(reference) => {
                if let Some((code, "")) = numeric_reference(reference)
                    && is_refused_codepoint(code)
                {
                    return Err(forbidden_character(code));
                }

                let text =
                    reference_text(reference).map_err(|error| format!("XML error: {error}"))?;

                allowed_characters(&text)?;
            }
            Event::Decl(_) if started => return Err("a declaration that is not first".to_owned()),
            Event::Decl(declaration) => {
                let version = declaration
                    .version()
                    .map_err(|error| format!("XML error: {error}"))?;

                if version != "1.0" {
                    return Err(format!("XML error: unsupported XML version {version}"));
                }
            }
            Event::DocType(_) => return Err("a doctype".to_owned()),
            Event::Eof if opened && closed && depth == 0 => {
                return if reply.reports.is_empty() {
                    Err("the reply has no checkReport".to_owned())
                } else {
                    Ok(reply)
                };
            }
            Event::Eof if opened => return Err("the reply ends inside an open element".to_owned()),
            Event::Eof => return Err("the reply has no root element".to_owned()),
            _ => {}
        }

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

        started = true;
    }
}

/// What [`check_reply`] reads: `(status, statusText)` of every `checkReport`, and every
/// `checkMessage` with its `uri`.
#[derive(Debug, Default)]
pub struct CheckReply {
    pub reports: Vec<(String, String)>,
    pub messages: Vec<(String, AdtMessage)>,
}

fn report_status(element: &BytesStart<'_>) -> Result<(String, String), String> {
    let (mut status, mut text) = (String::new(), String::new());

    for attribute in element.attributes() {
        let attribute = attribute.map_err(|error| error.to_string())?;
        let value = attribute
            .normalized_value(XmlVersion::Implicit1_0)
            .map_err(|error| error.to_string())?
            .into_owned();

        match attribute.key.local_name().into_inner() {
            "status" => status = value,
            "statusText" => text = value,
            _ => {}
        }
    }

    Ok((status, text))
}

/// What the quick-xml attribute reader accepts but XML does not, read along the real attribute
/// boundaries (name, `=`, quoted value): a quote in a name, a raw `<` in a value and two attributes
/// without a space between them.
fn strict_attributes(element: &BytesStart<'_>) -> Result<(), String> {
    let tag = element.as_ref().as_bytes();
    let space = |byte: u8| b" \t\r\n".contains(&byte);
    let malformed = |reason: &str| Err(format!("malformed attribute: {reason}"));
    let skip = |from: usize| from + tag[from..].iter().take_while(|&&byte| space(byte)).count();
    let mut at = tag
        .iter()
        .position(|&byte| space(byte))
        .unwrap_or(tag.len());

    loop {
        let start = skip(at);

        if start == tag.len() {
            return Ok(());
        }

        if start == at {
            return Err("attributes without a separating space".to_owned());
        }

        let name = tag[start..]
            .iter()
            .take_while(|&&byte| byte != b'=' && !space(byte))
            .count();

        if tag[start..start + name]
            .iter()
            .any(|&byte| byte == b'"' || byte == b'\'')
        {
            return malformed("a quote in an attribute name");
        }

        let value = skip(start + name);
        let quote = match tag.get(value) {
            Some(b'=') => tag.get(skip(value + 1)).copied(),
            _ => None,
        };
        let Some(quote @ (b'"' | b'\'')) = quote else {
            return malformed("no quoted value");
        };
        let open = skip(value + 1) + 1;
        let length = tag[open..]
            .iter()
            .take_while(|&&byte| byte != quote)
            .count();

        if tag[open..open + length].contains(&b'<') {
            return Err("a raw < in an attribute value".to_owned());
        }

        if open + length == tag.len() {
            return malformed("no closing quote");
        }

        at = open + length + 1;
    }
}

/// Messages as `TYPE row N: MSG` lines; an unparsable body yields no lines (use
/// `parse_messages` to detect that case).
pub fn format_messages(xml: &str) -> Vec<String> {
    parse_messages(xml)
        .unwrap_or_default()
        .iter()
        .map(AdtMessage::render)
        .collect()
}

fn local_name<'a>(element: &'a BytesStart<'_>) -> &'a str {
    element.local_name().into_inner()
}

/// `Err` when a decoded reference or attribute value holds a character XML 1.0 does not allow.
fn allowed_characters(text: &str) -> Result<(), String> {
    match text.chars().find(|&character| !is_xml_char(character)) {
        Some(character) => Err(forbidden_character(character as u32)),
        None => Ok(()),
    }
}

/// The character rule on top of the decoder's own error for an attribute value: the decoder's
/// refusal of a NUL, a surrogate or a code point above U+10FFFF becomes the character reason, and
/// any other error keeps the decoder text, so an earlier malformed or too large reference is not
/// masked.
fn attribute_error(error: Error) -> String {
    match error {
        Error::Escape(EscapeError::InvalidCharRef(
            ParseCharRefError::IllegalCharacter(code) | ParseCharRefError::InvalidCodepoint(code),
        )) => forbidden_character(code),
        error => format!("malformed attribute: {error}"),
    }
}

/// The code point of the reference content after `&` (such as `#10` or `#xA`) and the rest after
/// its digits, when that content is a number.
fn numeric_reference(content: &str) -> Option<(u32, &str)> {
    let numbers = content.strip_prefix('#')?;
    let (radix, digits) = match numbers.strip_prefix('x') {
        Some(hex) => (16, hex),
        None => (10, numbers),
    };
    let length = digits
        .find(|character: char| !character.is_digit(radix))
        .unwrap_or(digits.len());
    let code = u32::from_str_radix(&digits[..length], radix).ok()?;

    Some((code, &digits[length..]))
}

fn forbidden_character(code: u32) -> String {
    format!("XML error: a reference to the character U+{code:04X}, which XML does not allow")
}

/// The characters XML 1.0 allows in a document.
pub(crate) fn is_xml_char(character: char) -> bool {
    matches!(character, '\t' | '\n' | '\r')
        || ('\u{20}'..='\u{D7FF}').contains(&character)
        || ('\u{E000}'..='\u{FFFD}').contains(&character)
        || character >= '\u{10000}'
}

/// A code point the quick-xml decoder refuses before it yields a character, so the character rule
/// cannot see it: a NUL, a surrogate and a code point above U+10FFFF.
fn is_refused_codepoint(code: u32) -> bool {
    code == 0 || char::from_u32(code).is_none()
}

/// Text of a `&name;` or `&#nnn;` reference inside element text.
pub(crate) fn reference_text(reference: &BytesRef<'_>) -> Result<String, String> {
    let resolved = match reference
        .resolve_char_ref()
        .map_err(|error| error.to_string())?
    {
        Some(character) => character.to_string(),
        None => resolve_predefined_entity(reference)
            .ok_or_else(|| format!("unknown entity &{};", &**reference))?
            .to_owned(),
    };

    Ok(resolved)
}

fn message_from(
    element: &BytesStart<'_>,
    text_attribute: &str,
    location_attribute: &str,
) -> Result<AdtMessage, String> {
    located_message(element, text_attribute, location_attribute).map(|(_, message)| message)
}

fn located_message(
    element: &BytesStart<'_>,
    text_attribute: &str,
    location_attribute: &str,
) -> Result<(String, AdtMessage), String> {
    let (mut kind, mut text, mut location, mut line) =
        (String::new(), String::new(), String::new(), String::new());

    for attribute in element.attributes() {
        let attribute = attribute.map_err(|error| error.to_string())?;
        let value = attribute
            .normalized_value(XmlVersion::Implicit1_0)
            .map_err(|error| error.to_string())?
            .into_owned();

        match attribute.key.local_name().into_inner() {
            "type" => kind = value,
            "line" => line = value,
            name if name == text_attribute => text = value,
            name if name == location_attribute => location = value,
            _ => {}
        }
    }

    let row = row_of(&location).or_else(|| line.parse().ok()).unwrap_or(0);

    Ok((location, AdtMessage { kind, row, text }))
}

fn row_of(location: &str) -> Option<u32> {
    let (_, fragment) = location.split_once('#')?;
    let start = fragment
        .split('&')
        .find_map(|part| part.strip_prefix("start="))?;

    start.split(',').next()?.parse().ok()
}
