//! The evidence reads of message classes and their comparison.

mod common;

use abapreach::operation::export::LanguageOpener;
use abapreach::operation::msag_evidence::{Evidence, Row, compare, read};
use abapreach::policy::Policies;
use abapreach::transport::{Request, Response, SadtTransport, TransportError};
use common::preview;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;

type Reply = Result<Response, TransportError>;

fn ok(body: impl AsRef<str>) -> Reply {
    Ok(Response::text(200, body))
}

fn dd02l(table: &str) -> Reply {
    ok(preview(&[
        ("TABNAME", &[Some(table)]),
        ("TABCLASS", &[Some("TRANSP")]),
        ("VIEWCLASS", &[None]),
    ]))
}

fn empty(columns: &[&str]) -> Reply {
    let none: &[Option<&str>] = &[];
    let named: Vec<(&str, &[Option<&str>])> = columns.iter().map(|name| (*name, none)).collect();
    ok(preview(&named))
}

fn full(columns: &[&str]) -> Reply {
    let values: Vec<Option<&str>> = vec![Some("001"); 5000];
    let named: Vec<(&str, &[Option<&str>])> = columns
        .iter()
        .map(|name| (*name, values.as_slice()))
        .collect();
    ok(preview(&named))
}

fn statement(table: &str, reply: Reply) -> Vec<Reply> {
    vec![dd02l(table), reply]
}

#[derive(Default)]
struct Log {
    replies: VecDeque<Reply>,
    opened: usize,
    closed: usize,
    active: Option<usize>,
    languages: Vec<String>,
    statements: Vec<usize>,
    tables: Vec<&'static str>,
}

type Shared = Rc<RefCell<Log>>;

struct Fake {
    log: Shared,
    session: usize,
}

fn statement_table(request: &Request) -> Option<&'static str> {
    let body = String::from_utf8_lossy(&request.body);
    if body.contains("FROM DOKHL") {
        Some("DOKHL")
    } else if body.contains("FROM DOKTL") {
        assert!(body.contains("GROUP BY OBJECT, LANGU"), "{body}");
        Some("DOKTL")
    } else if body.contains("FROM T100U") {
        Some("T100U")
    } else if body.contains("FROM T100 ") {
        Some("T100")
    } else {
        None
    }
}

impl SadtTransport for Fake {
    fn request(&mut self, request: Request) -> Result<Response, TransportError> {
        let mut log = self.log.borrow_mut();
        if let Some(table) = statement_table(&request) {
            log.statements[self.session] += 1;
            log.tables.push(table);
        }
        log.replies
            .pop_front()
            .expect("a request without a scripted reply")
    }

    fn close(&mut self) -> Result<(), TransportError> {
        let mut log = self.log.borrow_mut();
        assert_eq!(
            log.active,
            Some(self.session),
            "a session closed while it was not the open one"
        );
        log.active = None;
        log.closed += 1;
        Ok(())
    }
}

fn opener(log: Shared) -> Box<LanguageOpener<'static>> {
    Box::new(move |language| {
        let mut state = log.borrow_mut();
        assert!(
            state.active.is_none(),
            "a new session opened before the previous one closed"
        );
        state.languages.push(language.to_owned());
        state.opened += 1;
        let session = state.opened - 1;
        state.active = Some(session);
        state.statements.push(0);
        drop(state);
        Ok(Box::new(Fake {
            log: Rc::clone(&log),
            session,
        }) as Box<dyn SadtTransport>)
    })
}

fn run(
    numbers: &BTreeSet<String>,
    policies: &Policies,
    replies: Vec<Reply>,
) -> (Result<Evidence, String>, Shared) {
    let log = Rc::new(RefCell::new(Log {
        replies: replies.into(),
        ..Log::default()
    }));
    let mut open = opener(Rc::clone(&log));
    let result = read(&mut *open, "ZMSG", "D", numbers, policies);
    (result, log)
}

fn one_number() -> BTreeSet<String> {
    BTreeSet::from(["001".to_owned()])
}

#[test]
fn msag_evidence_reads_four_tables_and_opens_a_new_session_after_twelve_statements() {
    let numbers: BTreeSet<String> = (1..=400).map(|number| format!("{number:03}")).collect();
    let mut replies = Vec::new();
    for _ in 0..4 {
        replies.extend(statement("DOKHL", empty(&["OBJECT", "LANGU"])));
        replies.extend(statement("DOKTL", empty(&["OBJECT", "LANGU", "CNT"])));
        replies.extend(statement("T100", empty(&["MSGNR", "SPRSL", "TEXT"])));
    }
    replies.extend(statement("T100U", empty(&["MSGNR", "SELFDEF"])));
    let (result, log) = run(&numbers, &Policies::default(), replies);
    assert_eq!(result.unwrap(), Evidence::default());

    let log = log.borrow();
    assert_eq!(log.opened, 2);
    assert_eq!(log.closed, 2);
    assert_eq!(log.active, None);
    assert_eq!(log.languages, ["D", "D"]);
    assert_eq!(log.statements, [12, 1]);
    let count = |table: &str| log.tables.iter().filter(|name| **name == table).count();
    assert_eq!(count("T100U"), 1);
    assert_eq!(count("DOKHL"), 4);
    assert_eq!(count("DOKTL"), 4);
    assert_eq!(count("T100"), 4);
    assert!(log.replies.is_empty());
}

#[test]
fn msag_evidence_stops_on_a_refused_failed_or_full_reply_and_names_the_table() {
    let numbers = one_number();
    let refused_policies = Policies {
        read_table_denied: vec!["DOKHL".to_owned()],
        ..Policies::default()
    };
    let (result, log) = run(&numbers, &refused_policies, vec![]);
    let error = result.unwrap_err();
    assert!(error.contains("DOKHL"), "{error}");
    assert!(error.contains("read_table_denied"), "{error}");
    assert!(log.borrow().tables.is_empty());

    let failed = [
        statement("DOKHL", empty(&["OBJECT", "LANGU"])),
        statement("DOKTL", Ok(Response::text(500, "<exc/>"))),
    ]
    .concat();
    let (result, log) = run(&numbers, &Policies::default(), failed);
    let error = result.unwrap_err();
    assert!(error.contains("DOKTL"), "{error}");
    assert!(error.contains("HTTP 500"), "{error}");
    assert_eq!(log.borrow().tables, ["DOKHL", "DOKTL"]);

    let full_reply = [
        statement("DOKHL", empty(&["OBJECT", "LANGU"])),
        statement("DOKTL", empty(&["OBJECT", "LANGU", "CNT"])),
        statement("T100", full(&["MSGNR", "SPRSL", "TEXT"])),
    ]
    .concat();
    let (result, log) = run(&numbers, &Policies::default(), full_reply);
    let error = result.unwrap_err();
    assert!(error.contains("T100"), "{error}");
    assert!(error.contains("5000"), "{error}");
    assert_eq!(log.borrow().tables, ["DOKHL", "DOKTL", "T100"]);
}

fn row(columns: &[(&str, &str)]) -> Row {
    columns
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect()
}

#[test]
fn msag_evidence_compare_reports_each_kind_of_difference() {
    let mut before = Evidence::default();
    before.headers.insert(
        "001".to_owned(),
        BTreeSet::from([row(&[("DOKSTATE", "A")])]),
    );
    before.lines.insert(
        "002".to_owned(),
        BTreeMap::from([("D".to_owned(), 1), ("E".to_owned(), 2)]),
    );
    before.flags.insert("003".to_owned(), "1".to_owned());
    before.translations.insert(
        "004".to_owned(),
        BTreeMap::from([("D".to_owned(), "Alt".to_owned())]),
    );

    let mut after = Evidence::default();
    after.headers.insert(
        "001".to_owned(),
        BTreeSet::from([row(&[("DOKSTATE", "B")])]),
    );
    after.lines.insert(
        "002".to_owned(),
        BTreeMap::from([("D".to_owned(), 1), ("E".to_owned(), 3)]),
    );
    after.translations.insert(
        "004".to_owned(),
        BTreeMap::from([("D".to_owned(), "Neu".to_owned())]),
    );

    assert_eq!(
        compare(&before, &after),
        [
            "doc header 001: DOKSTATE=A -> DOKSTATE=B",
            "doc lines 002: D=1, E=2 -> D=1, E=3",
            "flag row 003: \"1\" -> none",
            "translation 004: D \"Alt\" -> D \"Neu\"",
        ]
    );
    assert!(compare(&before, &before).is_empty());
}

#[test]
fn msag_evidence_compare_allows_a_new_flag_row_with_a_blank_flag() {
    let before = Evidence::default();
    let mut after = Evidence::default();
    after.flags.insert("001".to_owned(), String::new());
    assert!(compare(&before, &after).is_empty());

    after.flags.insert("002".to_owned(), "1".to_owned());
    assert_eq!(compare(&before, &after), ["flag row 002: none -> \"1\""]);
}
