//! A small fake SAP for the runner cycle and its reconciliation (M6 Task 16): runner classes in
//! `$TMP`, the classrun POST with a scripted reply, and data previews of the DDIC tables whose
//! rows follow a `World` that may change with the time and with the POSTs that ran. No SAP.

use abapreach::runner_protocol::hex_text;
use abapreach::transport::http::HttpTransport;
use abapreach::transport::{Request, Response, SadtTransport, TransportError, runner_verdict};
use std::cell::{Cell, RefCell};
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;
use std::time::Duration;

pub const LOGOFF: &str = "/sap/public/bc/icf/logoff";
pub const OBJECT: &str = "YTEST_ABAPREACH_DT";
const LOCK_BODY: &str = concat!(
    r#"<asx:abap xmlns:asx="http://www.sap.com/abapxml"><asx:values><DATA>"#,
    r#"<LOCK_HANDLE>h+1/=</LOCK_HANDLE><CORRNR></CORRNR><IS_LOCAL>X</IS_LOCAL>"#,
    r#"</DATA></asx:values></asx:abap>"#,
);
const MESSAGES_OK: &str = r#"<chkl:messages xmlns:chkl="x"></chkl:messages>"#;
const MESSAGE_CLASS_ZMSG: &str = r#"<mc:messageClass xmlns:mc="http://www.sap.com/adt/MessageClass" xmlns:adtcore="http://www.sap.com/adt/core" adtcore:name="ZMSG" adtcore:description="Text" adtcore:language="EN" adtcore:masterLanguage="EN"><mc:messages mc:msgno="001" mc:msgtext="Text"/></mc:messageClass>"#;

/// What the data previews see of the object.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct World {
    /// An active definition row.
    pub definition: bool,
    /// A TADIR row.
    pub directory: bool,
    /// An inactive definition row (`AS4LOCAL = 'N'`).
    pub inactive: bool,
    /// The previews fail with HTTP 500.
    pub broken: bool,
}

/// A discovery document that lists collections but not classrun.
const DISCOVERY_WITHOUT_CLASSRUN: &str = r#"<app:service xmlns:app="x"><app:workspace><app:collection href="/sap/bc/adt/oo/classes"/></app:workspace></app:service>"#;

/// What a classrun POST answers.
#[derive(Clone, Debug)]
pub enum PostReply {
    /// The run executed and its text came back.
    Output(String),
    /// The run executed, then the reply is lost.
    Lost,
    /// HTTP status and body; the run executed.
    Status(u16, String),
    /// The run executed, then the call ends with this error (an ABAP runtime failure over RFC).
    Error(TransportError),
}

/// What the world may depend on.
#[derive(Clone, Copy, Debug)]
pub struct Tick {
    /// The virtual time.
    pub elapsed: Duration,
    /// Classrun POSTs that ran.
    pub posts: usize,
    /// Data previews answered so far, the current one included.
    pub previews: usize,
}

/// The world as a function of the time elapsed and of what ran.
pub type Evolution = Box<dyn Fn(&Tick) -> World>;

pub struct Sap {
    pub classes: BTreeMap<String, String>,
    /// `(session, "METHOD uri")` of every request.
    pub log: Vec<(usize, String)>,
    pub sessions: usize,
    pub closes: usize,
    pub stateful: bool,
    pub posts: usize,
    /// Replies of the classrun POSTs in order; later POSTs answer an empty 200.
    pub post_replies: VecDeque<PostReply>,
    pub evolution: Evolution,
    /// The virtual time the evolution reads.
    pub now: Rc<Cell<Duration>>,
    /// DELETE of a class answers 500 and does nothing, this many times.
    pub failing_deletes: usize,
    /// From this activation on (counted from 1) an activation answers HTTP 403 and does nothing.
    pub refused_activations_from: Option<usize>,
    pub activations: usize,
    pub previews: usize,
    /// The text of every data preview.
    pub previewed: Vec<String>,
    /// The previews of the inactive version (`AS4LOCAL = 'N'`) answer HTTP 500.
    pub inactive_fails: bool,
    /// Runs when a classrun POST arrives, before it executes.
    pub on_post: Option<Box<dyn FnMut()>>,
    /// Reads of the message class `ZMSG` answer HTTP 500.
    pub message_class_fails: bool,
    /// The source of the class each classrun POST ran, in order.
    pub posted: Vec<String>,
    /// Builds the output of a POST with no scripted reply from the class source it ran.
    pub reply_with: Option<ReplyWith>,
    /// A TADIR row carries `DELFLAG = X` (a deletion recorded in a transport request); when
    /// unset the flag is blank.
    pub directory_flagged: bool,
    /// Every read of an ADT program fails before it is sent, as when the route is down.
    pub programs_unreachable: bool,
    /// The class-pool includes the `LIKE` previews of `REPOSRC` and `TRDIR` find.
    pub includes: Vec<String>,
    /// Replaces `includes` when a classrun POST arrives, as when the snippet removed some.
    pub includes_after_post: Option<Vec<String>>,
    pub tstc_present: bool,
    pub tstct_rows: Vec<(String, String)>,
    pub preview_refusal: Option<(String, u16)>,
}

/// Builds the output of a classrun POST from the class source it ran.
pub type ReplyWith = Box<dyn Fn(&str) -> String>;

/// Builds the reply of an `MSAG` run from the posted class source: `BEGIN:MSAG`, one `LINE` for
/// each message line, the status, and the closing count, bound to the nonce of the source.
pub fn msag_reply_with<S: AsRef<str>>(lines: &[S], status: &str) -> ReplyWith {
    let lines: Vec<String> = lines
        .iter()
        .map(|line| format!("LINE:{}", hex_text(line.as_ref())))
        .collect();
    let status = status.to_owned();

    Box::new(move |source: &str| {
        let nonce = nonce_of(source);
        let mut framed = vec!["BEGIN:MSAG".to_owned()];

        framed.extend(lines.iter().cloned());
        framed.push(format!("STATUS:{status}"));
        framed.push(format!("END:{}", framed.len()));

        framed
            .iter()
            .map(|line| format!("ABAPREACH:{nonce}:{line}\n\n"))
            .collect()
    })
}

/// The decoded payload text inside a generated runner class source.
pub fn payload_of(source: &str) -> String {
    const PREFIX: &str = "    lv_b64 = lv_b64 && '";
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let encoded: String = source
        .lines()
        .filter_map(|line| line.strip_prefix(PREFIX)?.strip_suffix("'."))
        .collect();
    let (mut bytes, mut buffer, mut bits) = (Vec::new(), 0u32, 0);

    for character in encoded.bytes().filter(|byte| *byte != b'=') {
        buffer = (buffer << 6) | ALPHABET.iter().position(|key| *key == character).unwrap() as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }

    String::from_utf8(bytes).unwrap()
}

/// The nonce of the payload inside a generated runner class source.
fn nonce_of(source: &str) -> String {
    payload_of(source)
        .lines()
        .find_map(|line| line.strip_prefix("NONCE=").map(str::to_owned))
        .expect("nonce in the posted payload")
}

pub type Shared = Rc<RefCell<Sap>>;

pub fn new_sap(stateful: bool, now: &Rc<Cell<Duration>>, evolution: Evolution) -> Shared {
    Rc::new(RefCell::new(Sap {
        classes: BTreeMap::new(),
        log: Vec::new(),
        sessions: 0,
        closes: 0,
        stateful,
        posts: 0,
        post_replies: VecDeque::new(),
        evolution,
        now: now.clone(),
        failing_deletes: 0,
        refused_activations_from: None,
        activations: 0,
        previews: 0,
        previewed: Vec::new(),
        inactive_fails: false,
        on_post: None,
        message_class_fails: false,
        posted: Vec::new(),
        reply_with: None,
        directory_flagged: false,
        programs_unreachable: false,
        includes: Vec::new(),
        includes_after_post: None,
        tstc_present: true,
        tstct_rows: vec![("E".to_owned(), "Demo transaction".to_owned())],
        preview_refusal: None,
    }))
}

impl Sap {
    pub fn world(&self) -> World {
        (self.evolution)(&Tick {
            elapsed: self.now.get(),
            posts: self.posts,
            previews: self.previews,
        })
    }

    pub fn count(&self, needle: &str) -> usize {
        self.log
            .iter()
            .filter(|(_, line)| line.contains(needle))
            .count()
    }

    fn handle(
        &mut self,
        session: usize,
        request: Request,
        admit: bool,
    ) -> Result<Response, TransportError> {
        self.log
            .push((session, format!("{} {}", request.method, request.uri)));

        if self.programs_unreachable && request.uri.starts_with("/sap/bc/adt/programs/") {
            return Err(TransportError::PreSendConnectivity(
                "unreachable".to_owned(),
            ));
        }

        if admit && runner_verdict(&request) == Some(false) {
            return Err(TransportError::RequestNotAllowed(request.uri));
        }

        let (path, query) = request
            .uri
            .split_once('?')
            .unwrap_or((request.uri.as_str(), ""));
        let name = path
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_ascii_uppercase();
        let method = request.method.as_str();

        Ok(match (method, path) {
            ("GET", LOGOFF) => Response::text(200, ""),
            ("GET", "/sap/bc/adt/discovery") => {
                self.reply(Response::text(200, DISCOVERY_WITHOUT_CLASSRUN))
            }
            ("POST", "/sap/bc/adt/datapreview/ddic" | "/sap/bc/adt/datapreview/freestyle") => {
                let body = String::from_utf8_lossy(&request.body).into_owned();

                self.preview(&body)
            }
            ("POST", "/sap/bc/adt/oo/classes") => {
                let body = String::from_utf8_lossy(&request.body).into_owned();
                let name = body
                    .split("adtcore:name=\"")
                    .nth(1)
                    .and_then(|rest| rest.split('"').next())
                    .expect("name in create body")
                    .to_owned();

                match self.classes.entry(name) {
                    Entry::Occupied(_) => self.reply(Response::text(409, "exists")),
                    Entry::Vacant(slot) => {
                        slot.insert(String::new());
                        self.reply(Response::text(201, ""))
                    }
                }
            }
            ("POST", "/sap/bc/adt/activation") => {
                self.activations += 1;

                if self
                    .refused_activations_from
                    .is_some_and(|from| self.activations >= from)
                {
                    return Ok(self.reply(Response::text(403, "forbidden")));
                }

                self.reply(Response::text(200, MESSAGES_OK))
            }
            ("POST", path) if path.starts_with("/sap/bc/adt/oo/classrun/") => {
                self.posts += 1;
                self.posted
                    .push(self.classes.get(&name).cloned().unwrap_or_default());

                if let Some(after) = self.includes_after_post.take() {
                    self.includes = after;
                }

                if let Some(hook) = self.on_post.as_mut() {
                    hook();
                }

                match self.post_replies.pop_front() {
                    Some(PostReply::Output(text)) => self.reply(Response::text(200, text)),
                    Some(PostReply::Status(status, body)) => {
                        self.reply(Response::text(status, body))
                    }
                    Some(PostReply::Lost) => {
                        return Err(TransportError::PostSendUncertain("reply lost".to_owned()));
                    }
                    Some(PostReply::Error(error)) => return Err(error),
                    None => {
                        let text = match (&self.reply_with, self.posted.last()) {
                            (Some(build), Some(source)) => build(source),
                            _ => String::new(),
                        };

                        self.reply(Response::text(200, text))
                    }
                }
            }
            ("POST", _) if query.contains("_action=LOCK") => {
                self.reply(Response::text(200, LOCK_BODY))
            }
            ("POST", _) if query.contains("_action=UNLOCK") => self.reply(Response::text(200, "")),
            ("PUT", _) => {
                if let Some(class) = self.classes.get_mut(&name_of_source(path)) {
                    *class = String::from_utf8_lossy(&request.body).into_owned();
                }

                self.reply(Response::text(200, ""))
            }
            ("DELETE", _) => {
                if self.failing_deletes > 0 {
                    self.failing_deletes -= 1;

                    return Ok(self.reply(Response::text(500, "delete failed")));
                }

                self.classes.remove(&name);
                self.reply(Response::text(200, ""))
            }
            ("GET", path) if path.ends_with("/source/main") => {
                match self.classes.get(&name_of_source(path)) {
                    Some(source) => self.reply(Response::text(200, source)),
                    None => self.reply(Response::text(404, "")),
                }
            }
            ("GET", path) if path.starts_with("/sap/bc/adt/oo/classes/") => {
                if self.classes.contains_key(&name) {
                    self.reply(Response::text(200, "<class/>"))
                } else {
                    self.reply(Response::text(404, ""))
                }
            }
            ("GET", "/sap/bc/adt/messageclass/zmsg") => {
                if self.message_class_fails {
                    self.reply(Response::text(500, "read failed"))
                } else {
                    self.reply(Response::text(200, MESSAGE_CLASS_ZMSG))
                }
            }
            _ => panic!("unexpected request {request:?}"),
        })
    }

    /// A stateful server sets the context cookie on every reply.
    fn reply(&self, mut response: Response) -> Response {
        if self.stateful {
            response
                .headers
                .insert("Set-Cookie".to_owned(), "sap-contextid=ctx".to_owned());
        }

        response
    }

    fn preview(&mut self, body: &str) -> Response {
        use super::preview;

        self.previews += 1;
        self.previewed.push(body.to_owned());

        if let Some((needle, status)) = &self.preview_refusal
            && body.contains(needle)
        {
            return Response::text(*status, "refused");
        }
        let world = self.world();
        let none: &[Option<&str>] = &[];
        let table = body
            .split(" FROM ")
            .nth(1)
            .and_then(|rest| rest.split(' ').next())
            .unwrap_or_default();
        let select = body
            .trim_start_matches("SELECT ")
            .split(" FROM ")
            .next()
            .unwrap_or_default();
        let fields: Vec<&str> = select
            .strip_prefix("DISTINCT ")
            .unwrap_or(select)
            .split(", ")
            .collect();
        let quoted: Vec<&str> = body.split('\'').skip(1).step_by(2).collect();

        if (world.broken || (self.inactive_fails && body.contains("AS4LOCAL = 'N'")))
            && !matches!(table, "T000" | "TRNSPACE" | "SEOSUBCODF")
            && !body.contains(" WHERE OBJ_NAME IN ( ")
        {
            return Response::text(500, "preview failed");
        }

        if table == "TSTCT" {
            let field = fields.first().copied().unwrap_or_default();
            let lang = quoted.first().copied().unwrap_or_default();
            let values: Vec<Option<&str>> = if !(world.definition && self.tstc_present) {
                Vec::new()
            } else if field == "SPRSL" {
                self.tstct_rows
                    .iter()
                    .map(|(key, _)| Some(key.as_str()))
                    .collect()
            } else {
                self.tstct_rows
                    .iter()
                    .filter(|(key, _)| key == lang)
                    .map(|(_, text)| Some(text.as_str()))
                    .collect()
            };
            return Response::text(200, preview(&[(field, &values)]));
        }
        let (present, key) = match table {
            "T000" => {
                return Response::text(
                    200,
                    preview(&[
                        ("CCCATEGORY", &[Some("C")]),
                        ("CCCORACTIV", &[Some("1")]),
                        ("CCNOCLIIND", &[None]),
                    ]),
                );
            }
            "TRNSPACE" => {
                return Response::text(200, preview(&[("EDITFLAG", &[Some("X")])]));
            }
            "SEOSUBCODF" => {
                return Response::text(
                    200,
                    preview(&[
                        ("CLSNAME", &[Some("IF_OO_ADT_CLASSRUN")]),
                        ("CMPNAME", &[Some("MAIN")]),
                        ("SCONAME", &[Some("OUT")]),
                        ("TYPE", &[Some("IF_OO_ADT_INTRNL_CLASSRUN")]),
                    ]),
                );
            }
            // The class-pool include list: every `LIKE '<pool>%'` preview answers the includes
            // that start with the pool, one column named as the first selected field.
            "REPOSRC" | "TRDIR" if body.contains(" LIKE '") => {
                let pattern = quoted.first().copied().unwrap_or_default();
                let prefix = pattern.split('%').next().unwrap_or_default();
                let values: Vec<Option<&str>> = self
                    .includes
                    .iter()
                    .filter(|name| name.starts_with(prefix))
                    .map(|name| Some(name.as_str()))
                    .collect();
                let field = fields.first().copied().unwrap_or_default();

                return Response::text(200, preview(&[(field, &values)]));
            }
            // The cleanup proof of the runner class: the directory row goes with the class.
            "TADIR" if body.contains(" WHERE OBJ_NAME IN ( ") => {
                return Response::text(
                    200,
                    preview(&[("PGMID", none), ("OBJECT", none), ("OBJ_NAME", none)]),
                );
            }
            "TADIR" => (world.directory, quoted.last().copied().unwrap_or_default()),
            "TSTC" => (
                world.definition && self.tstc_present,
                quoted.first().copied().unwrap_or_default(),
            ),
            "SEOCLASS" => (
                self.classes
                    .contains_key(quoted.first().copied().unwrap_or_default()),
                quoted.first().copied().unwrap_or_default(),
            ),
            _ => {
                let inactive = body.contains("AS4LOCAL = 'N'");

                (
                    if inactive {
                        world.inactive
                    } else {
                        world.definition
                    },
                    quoted.first().copied().unwrap_or_default(),
                )
            }
        };
        let columns: Vec<(&str, Vec<Option<&str>>)> = fields
            .iter()
            .map(|field| {
                let value = match *field {
                    "DEVCLASS" => "$TMP",
                    "DELFLAG" if self.directory_flagged => "X",
                    "DELFLAG" => "",
                    "PGMNA" => "ZREPORT",
                    "DYPNO" => "1000",
                    "CINFO" => "80",
                    "TABCLASS" => "TRANSP",
                    "VIEWCLASS" => "",
                    _ => key,
                };

                (
                    *field,
                    if present {
                        vec![Some(value)]
                    } else {
                        Vec::new()
                    },
                )
            })
            .collect();
        let borrowed: Vec<(&str, &[Option<&str>])> = columns
            .iter()
            .map(|(field, values)| (*field, if values.is_empty() { none } else { &values[..] }))
            .collect();

        Response::text(200, preview(&borrowed))
    }
}

/// The class name of `/sap/bc/adt/oo/classes/<name>/source/main`.
fn name_of_source(path: &str) -> String {
    path.trim_start_matches("/sap/bc/adt/oo/classes/")
        .split('/')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase()
}

pub struct Session {
    sap: Shared,
    id: usize,
    admit: bool,
}

impl SadtTransport for Session {
    fn request(&mut self, request: Request) -> Result<Response, TransportError> {
        self.sap.borrow_mut().handle(self.id, request, self.admit)
    }

    fn close(&mut self) -> Result<(), TransportError> {
        self.sap.borrow_mut().closes += 1;

        Ok(())
    }
}

pub type Opened = Result<Box<dyn SadtTransport>, TransportError>;

pub fn session(sap: &Shared, admit: bool) -> Session {
    let mut state = sap.borrow_mut();

    state.sessions += 1;

    Session {
        sap: sap.clone(),
        id: state.sessions,
        admit,
    }
}

pub fn http_session(sap: &Shared) -> Opened {
    Ok(Box::new(HttpTransport::wrapping(session(sap, false))))
}

pub fn rfc_session(sap: &Shared) -> Opened {
    Ok(Box::new(session(sap, true)))
}
