//! `RenewingSession`: a new SAP session before request 17, stateless backends and failures.

mod common;

use abapreach::operation::delete_adt::Opener;
use abapreach::operation::session_renewal::{REQUESTS_PER_SESSION, RenewingSession};
use abapreach::transport::{Request, Response, SadtTransport, TransportError};
use common::CloseFails;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

type Reply = Result<Response, TransportError>;
type Counts = Rc<RefCell<(usize, usize, usize)>>;

/// Sends, closes and opens counted in that order.
struct Probe(Counts, Option<bool>);
impl SadtTransport for Probe {
    fn request(&mut self, _: Request) -> Reply {
        self.0.borrow_mut().0 += 1;
        Ok(Response::empty(200))
    }
    fn close(&mut self) -> Result<(), TransportError> {
        self.0.borrow_mut().1 += 1;
        Ok(())
    }
    fn supports_request_timeout(&self) -> bool {
        true
    }
    fn stateful_supported(&self) -> Option<bool> {
        self.1
    }
    fn uses_single_byte_characters(&self) -> bool {
        true
    }
}
fn opener<'a>(counts: &Counts, stateful: Option<bool>) -> Box<Opener<'a>> {
    let counts = Rc::clone(counts);
    Box::new(move || {
        counts.borrow_mut().2 += 1;
        Ok(Box::new(Probe(Rc::clone(&counts), stateful)) as Box<dyn SadtTransport>)
    })
}
fn send_ok(s: &mut RenewingSession<'_>, how_many: usize) {
    for _ in 0..how_many {
        assert!(s.request(Request::get("/a")).is_ok());
    }
}
fn timed_ok(s: &mut RenewingSession<'_>, how_many: usize) {
    for _ in 0..how_many {
        assert!(
            s.request_within(Request::get("/a"), Duration::from_secs(5))
                .is_ok()
        );
    }
}

#[test]
fn session_renewal_opens_a_new_session_before_request_17() {
    assert_eq!(REQUESTS_PER_SESSION, 16);
    let counts = Counts::default();
    let mut first = Probe(Rc::clone(&counts), Some(true));
    let mut open = opener(&counts, Some(true));
    let mut s = RenewingSession::new(&mut first, &mut *open);
    send_ok(&mut s, 16);
    assert_eq!(*counts.borrow(), (16, 0, 0), "16 requests open nothing");
    send_ok(&mut s, 1);
    assert_eq!(*counts.borrow(), (17, 1, 1), "the 17th renews");
    timed_ok(&mut s, 15);
    assert_eq!(*counts.borrow(), (32, 1, 1), "request_within counts");
    send_ok(&mut s, 1);
    assert_eq!(*counts.borrow(), (33, 2, 2), "the 33rd renews");
    assert_eq!(s.close(), Ok(()));
    assert_eq!(*counts.borrow(), (33, 3, 2));
    assert_eq!(s.close(), Ok(()));
    assert_eq!(*counts.borrow(), (33, 3, 2), "closes once");
}

#[test]
fn session_renewal_keeps_one_session_when_the_backend_keeps_no_state() {
    let counts = Counts::default();
    let mut first = Probe(Rc::clone(&counts), Some(false));
    let mut open = opener(&counts, Some(false));
    let mut s = RenewingSession::new(&mut first, &mut *open);
    send_ok(&mut s, 20);
    timed_ok(&mut s, 20);
    assert_eq!(*counts.borrow(), (40, 0, 0));
    assert_eq!(s.stateful_supported(), Some(false));
}

#[test]
fn session_renewal_returns_a_failed_open_again_without_another_logon() {
    let counts = Counts::default();
    let mut first = Probe(Rc::clone(&counts), Some(true));
    let refused = TransportError::Authorization("logon refused".to_owned());
    let mut open: Box<Opener<'_>> = Box::new({
        let (counts, refused) = (Rc::clone(&counts), refused.clone());
        move || {
            counts.borrow_mut().2 += 1;
            Err(refused.clone())
        }
    });
    let mut s = RenewingSession::new(&mut first, &mut *open);
    send_ok(&mut s, 16);
    assert_eq!(s.request(Request::get("/a")), Err(refused.clone()));
    assert_eq!(*counts.borrow(), (16, 1, 1));
    let again = [
        s.request(Request::get("/b")),
        s.request_within(Request::get("/c"), Duration::from_secs(1)),
        s.system_info().map(|_| Response::empty(200)),
    ];
    assert!(again.iter().all(|r| r == &Err(refused.clone())));
    assert_eq!(*counts.borrow(), (16, 1, 1), "no other logon, nothing sent");
    let query = (
        s.stateful_supported(),
        s.supports_request_timeout(),
        s.uses_single_byte_characters(),
    );
    assert_eq!(query, (Some(true), true, true), "last session answers");
    assert_eq!(s.close(), Ok(()));
    assert_eq!(*counts.borrow(), (16, 1, 1), "close() sends nothing");
}

#[test]
fn session_renewal_keeps_the_close_error_of_an_old_session_as_a_warning() {
    let counts = Counts::default();
    let mut first = CloseFails {
        inner: Probe(Rc::clone(&counts), Some(true)),
        error: TransportError::PreSendConnectivity("logoff refused".to_owned()),
    };
    let mut open = opener(&counts, Some(true));
    let mut s = RenewingSession::new(&mut first, &mut *open);
    send_ok(&mut s, 17);
    assert_eq!(*counts.borrow(), (17, 1, 1));
    let warning = "W: session close failed: pre-send connectivity failure: logoff refused";
    assert_eq!(s.warnings(), [warning]);
}
