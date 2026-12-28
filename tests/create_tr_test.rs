//! `create TR`: the create POST and the read-back that finds its number. Scripted transports
//! only; no SAP.

mod common;

use abapreach::app::{Exit, Factories, RfcLibraryInfo};
use abapreach::config::Connection;
use abapreach::operation::create_tr::{
    CreateInput, CreateTrCli, DateSource, Outcome, RequestType, Verdict, create,
    create_command_with, create_request,
};
use abapreach::operation::deploy::CancelFlag;
use abapreach::transport::{
    Request, Response, SadtTransport, TransportError,
    rfc::{FakeRfcApi, RfcTransport},
};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

/// One transport shared behind `Rc<RefCell<...>>`, as the app tests do.
struct Shared(Rc<RefCell<ScriptedTransport>>);

impl SadtTransport for Shared {
    fn request(&mut self, request: Request) -> Result<Response, TransportError> {
        self.0.borrow_mut().request(request)
    }

    fn close(&mut self) -> Result<(), TransportError> {
        self.0.borrow_mut().close()
    }
}
use common::{ScriptedTransport, preview};

const USER: &str = "DEVUSER";
const TEXT: &str = "ABAPReach D-1 probe";
const OLD: &str = "S4DK900001";
const NEW: &str = "S4DK900002";
const TASK: &str = "S4DK900003";

type Reply = Result<Response, TransportError>;

fn input(kind: RequestType, package: Option<&str>) -> CreateInput {
    CreateInput {
        kind,
        text: TEXT.to_owned(),
        package: package.map(str::to_owned),
        user: USER.to_owned(),
        since: "20261213".to_owned(),
    }
}

/// An `E070` answer: (number, strkorr, function, status, owner) per row.
fn e070(rows: &[(&str, &str, &str, &str, &str)]) -> Reply {
    let column = |index: usize| -> Vec<Option<&str>> {
        rows.iter()
            .map(|row| [row.0, row.1, row.2, row.3, row.4][index])
            .map(|value| Some(value).filter(|text| !text.is_empty()))
            .collect()
    };

    Ok(Response::text(
        200,
        preview(&[
            ("TRKORR", &column(0)),
            ("STRKORR", &column(1)),
            ("TRFUNCTION", &column(2)),
            ("TRSTATUS", &column(3)),
            ("AS4USER", &column(4)),
        ]),
    ))
}

fn requests(numbers: &[&str]) -> Reply {
    requests_of("K", numbers)
}

/// `requests` with the function of the asked type: a customizing request is `W`.
fn requests_of(function: &str, numbers: &[&str]) -> Reply {
    let rows: Vec<_> = numbers
        .iter()
        .map(|number| (*number, "", function, "D", USER))
        .collect();

    e070(&rows)
}

fn texts(rows: &[(&str, &str)]) -> Reply {
    let numbers: Vec<_> = rows.iter().map(|row| Some(row.0)).collect();
    let texts: Vec<_> = rows.iter().map(|row| Some(row.1)).collect();

    Ok(Response::text(
        200,
        preview(&[("TRKORR", &numbers), ("AS4TEXT", &texts)]),
    ))
}

fn answer(status: u16, body: &str) -> Reply {
    Ok(Response::text(status, body))
}

fn run(
    kind: RequestType,
    package: Option<&str>,
    replies: Vec<Reply>,
) -> (Result<Outcome, String>, ScriptedTransport) {
    let mut transport = ScriptedTransport::replies(replies);
    let outcome = create(&mut transport, &input(kind, package));

    (outcome, transport)
}

fn workbench(replies: Vec<Reply>) -> (Result<Outcome, String>, ScriptedTransport) {
    run(RequestType::Workbench, Some("ZABAPREACH"), replies)
}

fn verdict(outcome: Result<Outcome, String>) -> Verdict {
    outcome.expect("the create ran").verdict
}

fn unknown(reason: &str, numbers: &[&str]) -> Verdict {
    Verdict::Unknown {
        reason: reason.to_owned(),
        numbers: numbers.iter().map(|number| (*number).to_owned()).collect(),
    }
}

fn posts(transport: &ScriptedTransport) -> usize {
    transport
        .calls
        .iter()
        .filter(|call| call.method == "POST" && call.uri.contains("/cts/"))
        .count()
}

fn located_and_answered(location: &str, body: &str) -> Reply {
    let mut response = answer(200, &format!("/sap/bc/adt/cts/transportrequests/{body}"));

    response.as_mut().expect("a reply").headers.insert(
        "Location".to_owned(),
        format!("/sap/bc/adt/cts/transportrequests/{location}"),
    );

    response
}

fn worked(reply: Reply) -> Vec<Reply> {
    vec![
        requests(&[OLD]),
        reply,
        requests(&[OLD, NEW]),
        texts(&[(NEW, TEXT)]),
    ]
}

#[test]
fn an_empty_reply_and_one_new_request_with_the_text_is_created() {
    let (outcome, transport) = workbench(worked(answer(200, "")));
    let outcome = outcome.expect("the create ran");

    assert_eq!(outcome.verdict, Verdict::Created(NEW.to_owned()));
    assert_eq!(
        outcome.reply,
        "reply: HTTP 200, 0 bytes, number none, Location none"
    );
    assert_eq!(transport.calls.len(), 4);
    assert!(transport.calls[0].uri.ends_with("ddicEntityName=E070"));
    assert_eq!(
        String::from_utf8_lossy(&transport.calls[0].body),
        "SELECT TRKORR, STRKORR, TRFUNCTION, TRSTATUS, AS4USER FROM E070 WHERE AS4USER IN ( 'DEVUSER' ) \
         AND TRFUNCTION IN ( 'K' ) AND AS4DATE >= '20261213'"
    );
    assert_eq!(transport.calls[2].body, transport.calls[0].body);
    assert_eq!(
        String::from_utf8_lossy(&transport.calls[3].body),
        format!("SELECT TRKORR, AS4TEXT FROM E07T WHERE TRKORR IN ( '{NEW}' )")
    );
    assert_eq!(posts(&transport), 1);
    transport.assert_finished();
}

#[test]
fn a_workbench_request_without_a_package_sends_nothing() {
    let no_package = input(RequestType::Workbench, None);

    assert_eq!(
        create_request(&no_package).unwrap_err(),
        "a workbench request needs --package <package>"
    );

    let mut transport = ScriptedTransport::replies(Vec::new());

    assert_eq!(
        create(&mut transport, &no_package).unwrap_err(),
        "a workbench request needs --package <package>"
    );
    assert!(transport.calls.is_empty());
}

#[test]
fn the_workbench_post_carries_the_package() {
    let with = create_request(&input(RequestType::Workbench, Some("zabapreach")))
        .expect("a workbench request");
    let body = |request: &abapreach::transport::Request| {
        String::from_utf8_lossy(&request.body).into_owned()
    };

    assert_eq!(with.uri, "/sap/bc/adt/cts/transports");
    assert_eq!(
        with.headers["Content-Type"],
        "application/vnd.sap.as+xml; charset=UTF-8; dataname=com.sap.ADT.CreateCorrectionRequest"
    );
    assert_eq!(with.headers["Accept"], "text/plain");
    assert_eq!(
        body(&with),
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
         <asx:abap xmlns:asx=\"http://www.sap.com/abapxml\" version=\"1.0\"><asx:values><DATA>\
         <DEVCLASS>ZABAPREACH</DEVCLASS><REQUEST_TEXT>ABAPReach D-1 probe</REQUEST_TEXT>\
         <REF></REF><OPERATION>I</OPERATION></DATA></asx:values></asx:abap>"
    );
}

#[test]
fn the_customizing_post_is_the_organizer_document_and_refuses_a_package() {
    let mut customizing = input(RequestType::Customizing, None);
    customizing.text = "a <b> & \"c\"".to_owned();
    let request = create_request(&customizing).expect("a customizing request");

    assert_eq!(request.uri, "/sap/bc/adt/cts/transportrequests");
    assert_eq!(request.headers["Content-Type"], "text/plain");
    assert_eq!(
        request.headers["Accept"],
        "application/vnd.sap.adt.transportorganizer.v1+xml"
    );
    assert_eq!(
        String::from_utf8_lossy(&request.body),
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
         <tm:root xmlns:tm=\"http://www.sap.com/cts/adt/tm\" tm:useraction=\"newrequest\">\
         <tm:request tm:desc=\"a &lt;b&gt; &amp; &quot;c&quot;\" tm:type=\"W\" tm:cts_project=\"\">\
         <tm:task tm:owner=\"DEVUSER\"/></tm:request></tm:root>"
    );
    customizing.package = Some("ZABAPREACH".to_owned());
    assert_eq!(
        create_request(&customizing).unwrap_err(),
        "--package applies to a workbench request only"
    );
}

#[test]
fn an_input_that_fails_a_check_sends_nothing() {
    let long = "x".repeat(61);
    let cases = [
        ("", USER, "20261213", Some("ZABAPREACH")),
        (long.as_str(), USER, "20261213", Some("ZABAPREACH")),
        ("a\nb", USER, "20261213", Some("ZABAPREACH")),
        (TEXT, "BAD USER", "20261213", Some("ZABAPREACH")),
        (TEXT, USER, "2026-12-13", Some("ZABAPREACH")),
        (TEXT, USER, "20261213", Some("Z'P")),
        ("a\u{FFFE}", USER, "20261213", Some("ZABAPREACH")),
        ("a\u{FFFF}", USER, "20261213", Some("ZABAPREACH")),
        (TEXT, "DEV\u{FFFE}", "20261213", Some("ZABAPREACH")),
        (TEXT, USER, "20261213", Some("Z\u{FFFF}")),
    ];

    for (text, user, since, package) in cases {
        let mut bad = input(RequestType::Workbench, package);
        bad.text = text.to_owned();
        bad.user = user.to_owned();
        bad.since = since.to_owned();
        let mut transport = ScriptedTransport::replies(Vec::new());

        assert!(create(&mut transport, &bad).is_err(), "{text:?} {user:?}");
        assert!(transport.calls.is_empty());
    }

    let mut neighbour = input(RequestType::Workbench, Some("ZABAPREACH"));

    neighbour.text = "a\u{FFFD}b".to_owned();
    assert!(create_request(&neighbour).is_ok());
}

#[test]
fn a_task_row_is_never_a_new_request() {
    let (outcome, transport) = workbench(vec![
        requests(&[OLD]),
        answer(200, ""),
        e070(&[
            (OLD, "", "K", "D", USER),
            (NEW, "", "K", "D", USER),
            (TASK, NEW, "K", "D", USER),
        ]),
        texts(&[(NEW, TEXT), (TASK, TEXT)]),
    ]);

    assert_eq!(verdict(outcome), Verdict::Created(NEW.to_owned()));
    assert!(
        !String::from_utf8_lossy(&transport.calls[3].body).contains(TASK),
        "the task is not read for text"
    );
}

#[test]
fn an_earlier_request_with_the_same_text_is_not_new() {
    let rows = vec![requests(&[OLD]), answer(200, ""), requests(&[OLD])];
    let (outcome, transport) = workbench(rows);

    assert_eq!(
        verdict(outcome),
        unknown(
            "SAP did not refuse, but no new request of the logon user with this text is visible; check SE09",
            &[]
        )
    );
    assert_eq!(transport.calls.len(), 3);

    let refused = vec![
        requests(&[OLD]),
        answer(
            400,
            "<exc:exception xmlns:exc=\"http://www.sap.com/abapxml/types/communicationframework\">\
             <localizedMessage lang=\"EN\">Package is not transportable</localizedMessage></exc:exception>",
        ),
        requests(&[OLD]),
    ];

    assert_eq!(
        verdict(workbench(refused).0),
        Verdict::Rejected("HTTP 400: Package is not transportable".to_owned())
    );
}

#[test]
fn a_new_request_that_is_not_a_match_is_not_chosen() {
    let wrong_text = vec![
        requests(&[OLD]),
        answer(200, ""),
        requests(&[OLD, NEW]),
        texts(&[(NEW, "another text")]),
    ];
    let released = vec![
        requests(&[OLD]),
        answer(200, ""),
        e070(&[(OLD, "", "K", "D", USER), (NEW, "", "K", "R", USER)]),
        texts(&[(NEW, TEXT)]),
    ];
    let other_user = vec![
        requests(&[OLD]),
        answer(200, ""),
        e070(&[(OLD, "", "K", "D", USER), (NEW, "", "K", "D", "OTHER")]),
    ];

    for replies in [wrong_text, released, other_user] {
        let outcome = workbench(replies).0.expect("the create ran");

        assert!(
            matches!(&outcome.verdict, Verdict::Unknown { numbers, .. } if numbers.is_empty()),
            "{:?}",
            outcome.verdict
        );
    }
}

#[test]
fn several_matches_are_listed_and_none_is_chosen() {
    let second = "S4DK900004";
    let (outcome, _) = workbench(vec![
        requests(&[OLD]),
        answer(200, ""),
        requests(&[OLD, second, NEW]),
        texts(&[(NEW, TEXT), (second, TEXT)]),
    ]);

    assert_eq!(
        verdict(outcome),
        unknown("several new requests match; none is chosen", &[NEW, second])
    );
}

#[test]
fn a_refusal_with_a_matching_request_is_not_created() {
    let (outcome, _) = workbench(worked(answer(500, "")));

    assert_eq!(
        verdict(outcome),
        unknown(
            "SAP refused the create but a matching request appeared",
            &[NEW]
        )
    );
}

#[test]
fn a_lost_reply_is_read_back_and_the_post_is_not_repeated() {
    let lost = || Err(TransportError::PostSendUncertain("timeout".to_owned()));
    let (outcome, transport) = workbench(worked(lost()));
    let outcome = outcome.expect("the create ran");

    assert_eq!(outcome.verdict, Verdict::Created(NEW.to_owned()));
    assert_eq!(
        outcome.reply,
        "reply: none (post-send outcome uncertain: timeout)"
    );
    assert_eq!(posts(&transport), 1);

    let nothing = vec![requests(&[OLD]), lost(), requests(&[OLD])];
    let (outcome, transport) = workbench(nothing);

    assert!(matches!(verdict(outcome), Verdict::Unknown { .. }));
    assert_eq!(posts(&transport), 1);

    let refused = vec![
        requests(&[OLD]),
        Err(TransportError::PreSendConnectivity("no route".to_owned())),
    ];
    let (outcome, transport) = workbench(refused);

    assert!(
        outcome
            .unwrap_err()
            .starts_with("the create POST was not sent")
    );
    assert_eq!(transport.calls.len(), 2);
}

#[test]
fn a_number_in_the_reply_is_a_guard_and_never_the_source() {
    let mut located = answer(200, "");

    located.as_mut().expect("a reply").headers.insert(
        "Location".to_owned(),
        format!("/sap/bc/adt/cts/transportrequests/{NEW}"),
    );

    let (outcome, _) = workbench(worked(located));
    let outcome = outcome.expect("the create ran");

    assert_eq!(outcome.verdict, Verdict::Created(NEW.to_owned()));
    assert!(outcome.reply.contains("number S4DK900002"));
    assert!(
        outcome
            .reply
            .contains("Location /sap/bc/adt/cts/transportrequests/S4DK900002")
    );

    let (outcome, _) = workbench(worked(answer(200, "/sap/bc/adt/cts/transports/S4DK900009")));

    assert_eq!(
        verdict(outcome),
        unknown(
            "the reply names S4DK900009 but the read-back found S4DK900002",
            &[NEW]
        )
    );

    // A query or a fragment after a conflicting number does not hide it, slashes inside the
    // suffix included: the suffix is stripped before the path segment is taken.
    for suffix in ["?sap-client=100", "?next=/path", "#section/path"] {
        let mut located = answer(200, "");

        located.as_mut().expect("a reply").headers.insert(
            "Location".to_owned(),
            format!("/sap/bc/adt/cts/transportrequests/S4DK900009{suffix}"),
        );

        let (outcome, _) = workbench(worked(located));

        assert_eq!(
            verdict(outcome),
            unknown(
                "the reply names S4DK900009 but the read-back found S4DK900002",
                &[NEW]
            ),
            "{suffix}"
        );
    }

    // A `://` deeper in the path is path text, not a scheme: the last segment is still checked.
    let mut path_scheme = answer(200, "");

    path_scheme.as_mut().expect("a reply").headers.insert(
        "Location".to_owned(),
        "/sap/bc/adt/cts/transportrequests/https://S4DK900009".to_owned(),
    );

    let (outcome, _) = workbench(worked(path_scheme));

    assert_eq!(
        verdict(outcome),
        unknown(
            "the reply names S4DK900009 but the read-back found S4DK900002",
            &[NEW]
        )
    );

    // A host that looks like a number is not one, absolute or protocol-relative: an
    // authority-only URL has no path, and an empty Location header is no Location at all.
    let mut authority = answer(200, "");

    authority
        .as_mut()
        .expect("a reply")
        .headers
        .insert("Location".to_owned(), "https://S4DK900009".to_owned());

    let (outcome, _) = workbench(worked(authority));

    assert_eq!(verdict(outcome), Verdict::Created(NEW.to_owned()));

    let mut protocol_relative = answer(200, "");

    protocol_relative
        .as_mut()
        .expect("a reply")
        .headers
        .insert("Location".to_owned(), "//S4DK900009".to_owned());

    let (outcome, _) = workbench(worked(protocol_relative));

    assert_eq!(verdict(outcome), Verdict::Created(NEW.to_owned()));

    let mut empty = answer(200, "");

    empty
        .as_mut()
        .expect("a reply")
        .headers
        .insert("Location".to_owned(), String::new());

    let (outcome, _) = workbench(worked(empty));
    let outcome = outcome.expect("the create ran");

    assert_eq!(outcome.verdict, Verdict::Created(NEW.to_owned()));
    assert!(outcome.reply.contains("Location none"), "{}", outcome.reply);

    // A Location that names the read-back number does not mask a body that names another one:
    // the guard reads both sources on their own.
    let (outcome, _) = workbench(worked(located_and_answered(NEW, "S4DK900009")));

    assert_eq!(
        verdict(outcome),
        unknown(
            "the reply names S4DK900009 but the read-back found S4DK900002",
            &[NEW]
        )
    );

    let (outcome, _) = workbench(worked(located_and_answered("S4DK900009", NEW)));

    assert_eq!(
        verdict(outcome),
        unknown(
            "the reply names S4DK900009 but the read-back found S4DK900002",
            &[NEW]
        )
    );

    let silent = vec![requests(&[OLD]), answer(200, TASK), requests(&[OLD])];

    assert!(matches!(
        verdict(workbench(silent).0),
        Verdict::Unknown { numbers, .. } if numbers.is_empty()
    ));
}

#[test]
fn a_read_that_cannot_prove_a_new_request_stops_or_leaves_it_unknown() {
    let many: Vec<_> = (0..1000).map(|index| format!("S4DK{index:06}")).collect();
    let many: Vec<_> = many.iter().map(String::as_str).collect();
    let (outcome, transport) = workbench(vec![requests(&many)]);

    assert!(outcome.unwrap_err().contains("cannot prove a new request"));
    assert_eq!(transport.calls.len(), 1);

    let (outcome, transport) = workbench(vec![requests(&[OLD]), answer(200, ""), requests(&many)]);

    assert!(matches!(
        verdict(outcome),
        Verdict::Unknown { reason, numbers }
            if reason.starts_with("the read-back failed: cannot prove a new request") && numbers.is_empty()
    ));
    assert_eq!(posts(&transport), 1);

    let after = vec![
        requests(&[OLD]),
        answer(200, ""),
        Err(TransportError::NoResponse("reset".to_owned())),
    ];
    let (outcome, transport) = workbench(after);

    assert!(matches!(
        verdict(outcome),
        Verdict::Unknown { reason, .. } if reason.starts_with("the read-back failed")
    ));
    assert_eq!(posts(&transport), 1);

    let capped: Vec<_> = (0..200)
        .map(|index| format!("S4DK{:06}", 500_000 + index))
        .collect();
    let rows: Vec<_> = capped
        .iter()
        .map(|number| (number.as_str(), TEXT))
        .collect();
    let (outcome, _) = workbench(vec![
        requests(&[OLD]),
        answer(200, ""),
        requests(&[OLD, NEW]),
        texts(&rows),
    ]);

    assert!(matches!(
        verdict(outcome),
        Verdict::Unknown { reason, numbers } if reason.contains("200 row cap") && numbers.is_empty()
    ));
}

#[test]
fn the_description_is_compared_unchanged_not_trimmed() {
    let run = |description: &str, stored: &str| {
        let mut asked = input(RequestType::Workbench, Some("ZABAPREACH"));
        asked.text = description.to_owned();
        let mut transport = ScriptedTransport::replies(vec![
            requests(&[OLD]),
            answer(200, ""),
            requests(&[OLD, NEW]),
            texts(&[(NEW, stored)]),
        ]);

        (
            create(&mut transport, &asked).expect("the create ran"),
            transport,
        )
    };

    let (outcome, transport) = run(&format!(" {TEXT}"), TEXT);

    assert_eq!(
        outcome.verdict,
        unknown(
            "SAP did not refuse, but no new request of the logon user with this text is visible; check SE09",
            &[]
        )
    );
    assert_eq!(posts(&transport), 1);

    let (outcome, _) = run(TEXT, &format!("{TEXT}  "));

    assert_eq!(outcome.verdict, Verdict::Created(NEW.to_owned()));
}

#[test]
fn a_blank_localized_message_keeps_the_message() {
    let answered = |body: &str| {
        let replies = vec![requests(&[OLD]), answer(400, body), requests(&[OLD])];

        verdict(workbench(replies).0)
    };
    let exception = |localized: &str, message: &str| {
        format!(
            "<exc:exception xmlns:exc=\"http://www.sap.com/abapxml/types/communicationframework\">\
             <localizedMessage lang=\"EN\">{localized}</localizedMessage><message>{message}</message>\
             </exc:exception>"
        )
    };

    assert_eq!(
        answered(&exception(" ", "Request S4DK900002 already exists")),
        Verdict::Rejected("HTTP 400: Request S4DK900002 already exists".to_owned())
    );
    assert_eq!(
        answered(&exception("  ", " ")),
        Verdict::Rejected("HTTP 400".to_owned())
    );
}

#[test]
fn a_blank_or_malformed_request_number_is_a_stop_before_and_unknown_after() {
    let (outcome, transport) = workbench(vec![e070(&[("", "", "K", "D", USER)])]);

    assert!(outcome.unwrap_err().contains("blank or malformed TRKORR"));
    assert_eq!(transport.calls.len(), 1);

    let (outcome, transport) = workbench(vec![
        requests(&[OLD]),
        answer(200, ""),
        e070(&[(OLD, "", "K", "D", USER), ("S4DK9", "", "K", "D", USER)]),
    ]);

    assert!(matches!(
        verdict(outcome),
        Verdict::Unknown { reason, numbers } if reason.contains("blank or malformed TRKORR") && numbers.is_empty()
    ));
    assert_eq!(posts(&transport), 1);
}

#[test]
fn the_rfc_tunnel_does_not_create_a_request() {
    for (kind, package) in [
        (RequestType::Workbench, Some("ZABAPREACH")),
        (RequestType::Customizing, None),
    ] {
        let request = create_request(&input(kind, package)).expect("a request");
        let mut transport = RfcTransport::new(FakeRfcApi::ok());

        assert!(
            matches!(
                transport.request(request),
                Err(TransportError::RequestNotAllowed(_))
            ),
            "{kind:?}"
        );
    }
}

/// A fixed date source: yesterday is always the day the fixtures were built for.
struct FixedDate(&'static str);

impl DateSource for FixedDate {
    fn yesterday(&mut self) -> String {
        self.0.to_owned()
    }
}

/// The factories of a test: one ADT transport scripted with `replies`.
struct OneTransport {
    opened: VecDeque<Result<Box<dyn SadtTransport>, TransportError>>,
    languages: Rc<RefCell<Vec<Option<String>>>>,
}

impl Factories for OneTransport {
    fn adt(
        &mut self,
        connection: &abapreach::config::Connection,
    ) -> Result<Box<dyn SadtTransport>, TransportError> {
        self.languages
            .borrow_mut()
            .push(connection.http_language.clone());

        self.opened.pop_front().expect("one ADT connect")
    }

    fn rfc(
        &mut self,
        _: &abapreach::config::Connection,
    ) -> Result<Box<dyn SadtTransport>, TransportError> {
        panic!("create TR does not open RFC")
    }

    fn rfc_library(&mut self, _: &abapreach::config::Connection) -> Result<RfcLibraryInfo, String> {
        panic!("create TR probes no RFC library")
    }

    fn rfc_ping(&mut self, _: &abapreach::config::Connection) -> Result<(), TransportError> {
        panic!("create TR pings no RFC")
    }

    fn cancel(&self) -> CancelFlag {
        CancelFlag::new()
    }
}

fn cli_command(
    customizing: bool,
    tr: Option<&str>,
    package: Option<&str>,
    simulate: bool,
    replies: Vec<Reply>,
) -> Exit {
    cli_command_with_languages(customizing, tr, package, simulate, replies).0
}

fn cli_command_with_languages(
    customizing: bool,
    tr: Option<&str>,
    package: Option<&str>,
    simulate: bool,
    replies: Vec<Reply>,
) -> (Exit, Vec<Option<String>>) {
    let mut connection = Connection::test_insecure();

    connection.user = USER.to_owned();

    let opened: Result<Box<dyn SadtTransport>, TransportError> = Ok(Box::new(Shared(Rc::new(
        RefCell::new(ScriptedTransport::replies(replies)),
    ))));
    let languages = Rc::new(RefCell::new(Vec::new()));
    let mut transport = OneTransport {
        opened: VecDeque::from(vec![opened]),
        languages: languages.clone(),
    };
    let exit = create_command_with(
        &connection,
        None,
        &CreateTrCli {
            customizing,
            text: TEXT,
            package,
            tr,
            simulate,
        },
        &mut transport as &mut dyn Factories,
        &mut FixedDate("20261213"),
    );

    (exit, languages.borrow().clone())
}

#[test]
fn the_command_line_stops_a_workbench_request_without_a_package() {
    for simulate in [false, true] {
        let exit = cli_command(false, None, None, simulate, vec![]);

        assert_eq!(
            exit,
            Exit {
                code: 2,
                stdout: String::new(),
                stderr: "STOP: a workbench request needs --package <package>".to_owned(),
            },
            "simulate {simulate}"
        );
    }
}

#[test]
fn the_simulate_prints_the_will_line_and_sends_nothing() {
    let exit = cli_command(false, None, Some("ZABAPREACH"), true, vec![]);

    assert_eq!(
        exit,
        Exit {
            code: 0,
            stdout: format!("WILL CREATE TR (workbench, owner DEVUSER, text '{TEXT}')"),
            stderr: String::new(),
        }
    );

    let exit = cli_command(true, None, None, true, vec![]);

    assert_eq!(
        exit,
        Exit {
            code: 0,
            stdout: format!("WILL CREATE TR (customizing, owner DEVUSER, text '{TEXT}')"),
            stderr: String::new(),
        }
    );
}

#[test]
fn the_command_line_refuses_tr_package_and_customizing_before_any_request() {
    for (customizing, tr, package) in [
        (true, None, Some("ZABAPREACH")),
        (false, Some("DEVK900001"), None),
    ] {
        let exit = cli_command(customizing, tr, package, false, vec![]);

        assert_eq!(exit.code, 2, "{tr:?}");
        assert!(exit.stdout.is_empty());
    }

    let refused = cli_command(true, None, Some("ZABAPREACH"), false, vec![]);

    assert_eq!(
        refused.stderr,
        "STOP: --package applies to a workbench request"
    );

    let tr = cli_command(false, Some("DEVK900001"), None, false, vec![]);

    assert_eq!(
        tr.stderr,
        "STOP: --tr does not apply to create TR: DEVK900001"
    );
}

#[test]
fn the_command_line_prints_the_verdict_and_the_reply_line() {
    let (exit, languages) = cli_command_with_languages(
        false,
        None,
        Some("ZABAPREACH"),
        false,
        vec![
            requests(&[OLD]),
            answer(200, ""),
            requests(&[OLD, NEW]),
            texts(&[(NEW, TEXT)]),
        ],
    );

    assert_eq!(exit.code, 0);
    assert_eq!(exit.stdout, "CREATE: TR S4DK900002 (workbench)");
    assert_eq!(
        exit.stderr,
        "reply: HTTP 200, 0 bytes, number none, Location none"
    );
    assert_eq!(
        languages,
        [None],
        "create TR keeps the server default language"
    );

    let exit = cli_command(
        true,
        None,
        None,
        false,
        vec![
            requests_of("W", &[OLD]),
            answer(200, ""),
            requests_of("W", &[OLD, NEW]),
            texts(&[(NEW, TEXT)]),
        ],
    );

    assert_eq!(exit.code, 0);
    assert_eq!(exit.stdout, "CREATE: TR S4DK900002 (customizing)");

    let exit = cli_command(
        false,
        None,
        Some("ZABAPREACH"),
        false,
        vec![requests(&[OLD]), answer(200, ""), requests(&[OLD])],
    );

    assert_eq!(exit.code, 1);
    assert!(
        exit.stdout
            .starts_with("CREATE: UNKNOWN: SAP did not refuse")
    );
}
