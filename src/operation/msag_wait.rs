//! Wait until two reads in a row return the same message class.
//!
//! Two equal reads are only that observation. They do not show that the class has stopped
//! changing, and a later commit can still follow. Each read opens a new session in the master
//! language, reads the class and closes the session. A failed read never equals another read,
//! not even an identical failure.

use crate::adt::MessageClass;
use crate::app::Factories;
use crate::backend::BackendKind;
use crate::config::Connection;
use crate::operation::deploy::CancelFlag;
use crate::operation::msag::{check_language, fetch, open_language_session};
use crate::operation::runner_reconcile::{Clock, Stable, stable_state};

#[derive(Debug)]
enum Reading {
    Class(MessageClass),
    Failed,
}

/// Two failed reads are never equal, so a failure never settles the wait.
impl PartialEq for Reading {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Class(left), Self::Class(right)) => left == right,
            _ => false,
        }
    }
}

/// Reads the message class `name` once in a new session opened in `master`.
fn read_once(
    backend: BackendKind,
    master: &str,
    conn: &Connection,
    factories: &mut dyn Factories,
    name: &str,
) -> Option<MessageClass> {
    let mut session = open_language_session(backend, master, conn, factories).ok()?;
    let result = fetch(&mut *session, name)
        .and_then(|class| check_language(&class, master, backend).map(|()| class));

    let _ = session.close();

    result.ok()
}

/// Waits until two reads of `name` in a row return the same [`MessageClass`].
///
/// Each read opens a new session in `master`, reads the class with `fetch` and checks it with
/// `check_language`, then closes the session. A failed read never equals another read, even an
/// identical failure. Nothing is written. The guard of `cancel.hold_write()` is held for the
/// whole wait and a second interrupt stops it; a second interrupt during a read that equals the
/// read before still settles.
///
/// Two equal reads are only that observation: they do not show that the class has stopped
/// changing.
pub fn wait(
    backend: BackendKind,
    master: &str,
    conn: &Connection,
    factories: &mut dyn Factories,
    name: &str,
    clock: &mut dyn Clock,
    cancel: &CancelFlag,
) -> Stable<MessageClass> {
    let _write = cancel.hold_write();
    let abort = || cancel.is_second_interrupt();
    let settled = stable_state(clock, &abort, || {
        match read_once(backend, master, conn, factories, name) {
            Some(class) => Reading::Class(class),
            None => Reading::Failed,
        }
    });

    match settled {
        Stable::Settled(Reading::Class(class)) => Stable::Settled(class),
        // A failed read never equals the read before, so it never settles.
        Stable::Settled(Reading::Failed) | Stable::GaveUp => Stable::GaveUp,
        Stable::Skipped => Stable::Skipped,
    }
}
