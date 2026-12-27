//! The stable-state wait on a message class: two equal reads in a row, the give up on changing or
//! failed reads, and the abort guard on a second interrupt.

use abapreach::adt::{MessageClass, parse_message_class};
use abapreach::backend::BackendKind;
use abapreach::config::Connection;
use abapreach::operation::deploy::{CancelFlag, InterruptAction};
use abapreach::operation::msag_wait::wait;
use abapreach::operation::runner_reconcile::{Clock, Stable};
use abapreach::transport::{Request, Response, SadtTransport, TransportError};
use abapreach::{Factories, Opened, RfcLibraryInfo};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

type Reply = Result<Response, TransportError>;

struct FakeClock {
    now: Rc<Cell<Duration>>,
    waits: Vec<Duration>,
    /// Runs before the nth wait (1-based) decides.
    hook: Option<(usize, Box<dyn FnMut()>)>,
}

impl Clock for FakeClock {
    fn wait(&mut self, duration: Duration, abort: &dyn Fn() -> bool) -> bool {
        self.waits.push(duration);

        if let Some((nth, hook)) = &mut self.hook
            && *nth == self.waits.len()
        {
            hook();
        }

        if abort() {
            return false;
        }

        self.now.set(self.now.get() + duration);

        true
    }

    fn elapsed(&self) -> Duration {
        self.now.get()
    }
}

#[derive(Clone, Default)]
struct Log {
    calls: Rc<RefCell<Vec<Request>>>,
    closes: Rc<Cell<usize>>,
}

struct Session {
    reply: Option<Reply>,
    log: Log,
}

impl SadtTransport for Session {
    fn request(&mut self, request: Request) -> Reply {
        self.log.calls.borrow_mut().push(request);
        self.reply.take().expect("request without a reply")
    }

    fn close(&mut self) -> Result<(), TransportError> {
        self.log.closes.set(self.log.closes.get() + 1);
        Ok(())
    }
}

/// A fake SAP whose ADT sessions answer from the script of the test.
struct Fake {
    reply: Box<dyn FnMut(&Connection) -> Reply>,
    log: Log,
    languages: Rc<RefCell<Vec<Option<String>>>>,
}

impl Factories for Fake {
    fn adt(&mut self, connection: &Connection) -> Opened {
        self.languages
            .borrow_mut()
            .push(connection.http_language.clone());
        let reply = (self.reply)(connection);
        Ok(Box::new(Session {
            reply: Some(reply),
            log: self.log.clone(),
        }))
    }

    fn rfc(&mut self, _: &Connection) -> Opened {
        unreachable!("no RFC session in this test")
    }

    fn rfc_library(&mut self, _: &Connection) -> Result<RfcLibraryInfo, String> {
        unreachable!("no library")
    }

    fn rfc_ping(&mut self, _: &Connection) -> Result<(), TransportError> {
        unreachable!("no ping")
    }
}

struct Rig {
    fake: Fake,
    clock: FakeClock,
    cancel: CancelFlag,
}

impl Rig {
    fn new(reply: impl FnMut(&Connection) -> Reply + 'static) -> Self {
        Self {
            fake: Fake {
                reply: Box::new(reply),
                log: Log::default(),
                languages: Rc::new(RefCell::new(Vec::new())),
            },
            clock: FakeClock {
                now: Rc::new(Cell::new(Duration::ZERO)),
                waits: Vec::new(),
                hook: None,
            },
            cancel: CancelFlag::new(),
        }
    }

    fn run(&mut self) -> Stable<MessageClass> {
        wait(
            BackendKind::AdtHttp,
            "EN",
            &Connection::test_insecure(),
            &mut self.fake,
            "ZMSG",
            &mut self.clock,
            &self.cancel,
        )
    }

    fn reads(&self) -> usize {
        self.fake.log.calls.borrow().len()
    }
}

fn class_xml(text: &str, language: &str, master: &str) -> String {
    format!(
        r#"<mc:messageClass xmlns:mc="http://www.sap.com/adt/MessageClass" xmlns:adtcore="http://www.sap.com/adt/core" adtcore:name="ZMSG" adtcore:description="Text" adtcore:language="{language}" adtcore:masterLanguage="{master}"><mc:messages mc:msgno="001" mc:msgtext="{text}"/></mc:messageClass>"#
    )
}

#[test]
fn msag_wait_settles_when_two_reads_agree() {
    let xml = class_xml("Text", "EN", "EN");
    let body = xml.clone();
    let mut rig = Rig::new(move |_| Ok(Response::text(200, body.clone())));

    assert_eq!(
        rig.run(),
        Stable::Settled(parse_message_class(&xml).unwrap())
    );
    assert_eq!(rig.reads(), 2);
    assert_eq!(rig.fake.log.closes.get(), 2);
    assert!(
        rig.fake
            .log
            .calls
            .borrow()
            .iter()
            .all(|call| call.method == "GET" && call.uri == "/sap/bc/adt/messageclass/zmsg")
    );
    assert!(
        rig.fake
            .languages
            .borrow()
            .iter()
            .all(|language| language.as_deref() == Some("EN"))
    );
}

#[test]
fn msag_wait_gives_up_on_changing_or_failed_reads() {
    let mut count = 0_u32;
    let changing = move |_: &Connection| {
        count += 1;
        Ok(Response::text(
            200,
            class_xml(&format!("Text {count}"), "EN", "EN"),
        ))
    };
    let malformed = |_: &Connection| Ok(Response::text(200, "<not a message class"));
    let wrong_language = |_: &Connection| Ok(Response::text(200, class_xml("Text", "DE", "EN")));

    for (label, mut rig) in [
        ("changing text", Rig::new(changing)),
        ("malformed body", Rig::new(malformed)),
        ("wrong language", Rig::new(wrong_language)),
    ] {
        assert_eq!(rig.run(), Stable::GaveUp, "{label}");
        assert!(rig.reads() > 1, "{label}");
        assert_eq!(rig.fake.log.closes.get(), rig.reads(), "{label}");
    }
}

#[test]
fn msag_wait_is_skipped_by_the_abort_check() {
    let xml = class_xml("Text", "EN", "EN");
    let body = xml.clone();
    let mut rig = Rig::new(move |_| Ok(Response::text(200, body.clone())));
    let flag = rig.cancel.clone();
    let actions = Rc::new(RefCell::new(Vec::new()));
    let seen = actions.clone();
    rig.clock.hook = Some((
        2,
        Box::new(move || {
            seen.borrow_mut().push(flag.on_interrupt());
            seen.borrow_mut().push(flag.on_interrupt());
        }),
    ));

    assert_eq!(rig.run(), Stable::Skipped);
    assert_eq!(
        *actions.borrow(),
        [InterruptAction::Deferred, InterruptAction::Deferred]
    );
    assert_eq!(rig.reads(), 1);
    assert_eq!(rig.fake.log.closes.get(), 1);

    let expected = parse_message_class(&xml).unwrap();
    let actions = Rc::new(RefCell::new(Vec::new()));
    let seen = actions.clone();
    let mut rig = Rig::new(|_| unreachable!("replaced below"));
    // The second interrupt arrives inside the read that equals the read before.
    let flag = rig.cancel.clone();
    let mut reads = 0_u32;
    rig.fake.reply = Box::new(move |_| {
        reads += 1;
        if reads == 2 {
            seen.borrow_mut().push(flag.on_interrupt());
            seen.borrow_mut().push(flag.on_interrupt());
        }
        Ok(Response::text(200, class_xml("Text", "EN", "EN")))
    });

    assert_eq!(rig.run(), Stable::Settled(expected));
    assert_eq!(
        *actions.borrow(),
        [InterruptAction::Deferred, InterruptAction::Deferred]
    );
    assert_eq!(rig.reads(), 2);
}
