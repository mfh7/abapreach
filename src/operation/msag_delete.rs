//! The library side of deleting a message class: a read-only simulate now, the real delete later.

use crate::adt::{MessageClass, responsible_of};
use crate::app::{Exit, Factories, done, end_session, preview_error_attempt, route};
use crate::backend::{BackendKind, OperationKind};
use crate::cli::DeleteKind;
use crate::config::Connection;
use crate::operation::delete::{
    DeleteBackend, DeleteReply, ObjectFacts, Reconcile, RowPlan, TrLock, sha256_hex,
};
use crate::operation::dictionary::PreviewError;
use crate::operation::msag::{
    cells, dokil_select, master_session, open_language_session, read_message_class, render,
};
use crate::operation::msag_lookup::run_select;
use crate::operation::read_table::TableData;
use crate::operation::where_used::{self, DEFAULT_MAX, Query};
use crate::transport::SadtTransport;
use std::collections::BTreeSet;

const NOT_AVAILABLE: &str = "delete of a message class is not available yet";
const NO_PACKAGE: &str = "package is unknown";
const TR_LOCK_UNKNOWN: &str =
    "TR: decided by the lock at execute; simulation cannot see the owning request";
const TRANSLATIONS_WARNING: &str = "W: translations of every message are deleted with the class";
const WHERE_USED_CAVEAT: &str = "W: a class where-used may not list every message use";

pub struct MsagDelete<'a> {
    connection: &'a Connection,
    backend: Option<BackendKind>,
    factories: &'a mut dyn Factories,
    pending_lines: Vec<String>,
}

impl<'a> MsagDelete<'a> {
    pub fn new(
        connection: &'a Connection,
        backend: Option<BackendKind>,
        factories: &'a mut dyn Factories,
    ) -> Self {
        Self {
            connection,
            backend,
            factories,
            pending_lines: Vec::new(),
        }
    }

    /// Takes the `NOTE:` and `W:` lines of an exit for the row and returns the reason of an exit
    /// that did not pass, without the prefix the engine prints itself.
    fn absorb_exit(&mut self, exit: &Exit) -> Option<String> {
        let mut reasons = Vec::new();
        for line in exit.stderr.lines() {
            if line.starts_with("NOTE:") || line.starts_with("W:") {
                self.pending_lines.push(line.to_owned());
                continue;
            }
            let reason = line
                .strip_prefix("ERROR: ")
                .or_else(|| line.strip_prefix("REJECTED: "))
                .or_else(|| line.strip_prefix("STOP: "))
                .unwrap_or(line);
            if !reason.is_empty() {
                reasons.push(reason.to_owned());
            }
        }
        if exit.code == 0 {
            None
        } else if reasons.is_empty() {
            Some("the message class operation failed".to_owned())
        } else {
            Some(reasons.join("; "))
        }
    }

    fn where_used(&mut self, name: &str, backend: BackendKind, language: &str) -> Vec<String> {
        let query = match Query::new("MSAG", name, DEFAULT_MAX) {
            Ok(query) => query,
            Err(reason) => return vec![format!("WHERE-USED: unavailable ({reason})")],
        };
        let mut transport =
            match open_language_session(backend, language, self.connection, self.factories) {
                Ok(transport) => transport,
                Err(error) => {
                    return vec![format!("WHERE-USED: unavailable ({error})")];
                }
            };
        let result = where_used::list(&mut *transport, &query, &self.connection.policies);
        let note = end_session(&mut *transport);
        let mut lines = match result {
            Ok(listing) => {
                let mut lines = listing.warnings.clone();
                lines.push(WHERE_USED_CAVEAT.to_owned());
                lines.extend(listing.text().lines().map(str::to_owned));
                lines
            }
            Err(error) => vec![format!(
                "WHERE-USED: unavailable ({})",
                preview_reason(&error)
            )],
        };
        if let Some(note) = note {
            lines.push(note);
        }
        lines
    }
}

impl DeleteBackend for MsagDelete<'_> {
    fn inspect(&mut self, kind: DeleteKind, name: &str) -> Result<Option<ObjectFacts>, String> {
        Err(format!("{kind} {name} is planned in a run"))
    }

    fn delete(&mut self, _kind: DeleteKind, _name: &str, _tr: Option<&str>) -> DeleteReply {
        DeleteReply::Rejected(NOT_AVAILABLE.to_owned())
    }

    fn reconcile(&mut self, _kind: DeleteKind, _name: &str) -> Reconcile {
        Reconcile::Failed(NOT_AVAILABLE.to_owned())
    }

    fn plans_in_run(&self, kind: DeleteKind) -> bool {
        kind == DeleteKind::Msag
    }

    fn plan_row(&mut self, kind: DeleteKind, name: &str, tr: Option<&str>) -> RowPlan {
        if kind != DeleteKind::Msag {
            return RowPlan::Rejected(format!("{kind} {name} is not a message class"));
        }
        let mut chosen = None;
        let mut author = String::new();
        let mut missing = false;
        let first = route(
            OperationKind::ReadMsag,
            self.backend,
            false,
            self.connection,
            self.factories,
            |transport, selection, _, _| {
                let read = read_message_class(transport, name);
                let note = end_session(transport);
                match read {
                    Ok(bytes) => {
                        let xml = String::from_utf8_lossy(&bytes);
                        match responsible_of(&xml) {
                            Ok(owner) => {
                                chosen = Some(selection.backend);
                                author = owner.unwrap_or_default();
                                done().noted(note)
                            }
                            Err(reason) => {
                                preview_error_attempt(PreviewError::Rejected(reason)).noted(note)
                            }
                        }
                    }
                    Err(PreviewError::Rejected(_)) => {
                        missing = true;
                        done().noted(note)
                    }
                    Err(error) => preview_error_attempt(error).noted(note),
                }
            },
        );
        let first_reason = self.absorb_exit(&first);
        if missing {
            return RowPlan::NotFound;
        }
        if let Some(reason) = first_reason {
            return RowPlan::Rejected(reason);
        }
        let Some(live_backend) = chosen else {
            return RowPlan::Rejected("the message class read chose no backend".to_owned());
        };
        let connection = self.connection;
        let mut ready: Option<Planned> = None;
        let mut master = String::new();
        let second = master_session(
            OperationKind::ReadMsag,
            Some(live_backend),
            false,
            connection,
            self.factories,
            name,
            |transport, class, language, _| match assemble(
                transport, class, name, &author, tr, connection,
            ) {
                Ok(planned) => {
                    master = language.to_owned();
                    ready = Some(planned);
                    done()
                }
                Err(reason) => preview_error_attempt(PreviewError::Rejected(reason)),
            },
        );
        let second_reason = self.absorb_exit(&second);
        if let Some(reason) = second_reason {
            return RowPlan::Rejected(reason);
        }
        let Some(planned) = ready else {
            return RowPlan::Rejected("the message class simulate planned no row".to_owned());
        };
        let mut lines = planned.lines;
        lines.extend(self.where_used(name, live_backend, &master));
        RowPlan::Ready {
            hash: planned.hash,
            tr: planned.tr,
            lines,
        }
    }

    fn take_lines(&mut self) -> Vec<String> {
        std::mem::take(&mut self.pending_lines)
    }
}

struct Planned {
    lines: Vec<String>,
    hash: String,
    tr: Option<String>,
}

fn column(data: &TableData, name: &str) -> Result<Vec<String>, String> {
    cells(data, name).ok_or_else(|| format!("DOKIL: the reply has no {name} column"))
}

fn preview_reason(error: &PreviewError) -> String {
    match error {
        PreviewError::Refused(message) | PreviewError::Rejected(message) => message.clone(),
        PreviewError::Failed { message, .. } => message.clone(),
    }
}

fn assemble(
    transport: &mut dyn SadtTransport,
    class: &MessageClass,
    name: &str,
    author: &str,
    tr: Option<&str>,
    connection: &Connection,
) -> Result<Planned, String> {
    let package = class.package.clone().ok_or_else(|| NO_PACKAGE.to_owned())?;
    let file = render(class)?;
    let mut numbers: Vec<String> = class.messages.iter().map(|m| m.number.clone()).collect();
    numbers.sort();
    let member: BTreeSet<String> = numbers.iter().cloned().collect();
    let mut other_ids = BTreeSet::new();
    let mut long_numbers = BTreeSet::new();
    let mut long_rows = BTreeSet::new();
    for chunk in numbers.chunks(100) {
        let text = dokil_select(&class.name, chunk, true);
        let data = run_select(transport, "DOKIL", &text, &connection.policies)?;
        let objects = column(&data, "OBJECT")?;
        let ids = column(&data, "ID")?;
        let languages = column(&data, "LANGU")?;
        let states = column(&data, "DOKSTATE")?;
        column(&data, "SELFDEF")?;
        for (((object, id), language), state) in
            objects.into_iter().zip(ids).zip(languages).zip(states)
        {
            let Some(number) = object.strip_prefix(&class.name) else {
                continue;
            };
            if !member.contains(number) {
                continue;
            }
            if !id.eq_ignore_ascii_case("NA") {
                other_ids.insert(number.to_owned());
            } else if !state.eq_ignore_ascii_case("N") {
                long_numbers.insert(number.to_owned());
                long_rows.insert((object, id, language, state));
            }
        }
    }
    if !other_ids.is_empty() {
        let list: Vec<String> = other_ids.into_iter().collect();
        return Err(format!(
            "{}: case (f): the delete would remove another object's documentation",
            list.join(", ")
        ));
    }
    let lock = if package.starts_with('$') {
        TrLock::Local
    } else {
        TrLock::Unlocked
    };
    let mut lines = Vec::new();
    let request = match lock {
        TrLock::Local => {
            if let Some(request) = tr {
                lines.push(format!("W: local object; --tr {request} ignored"));
            }
            None
        }
        TrLock::Unlocked => {
            if tr.is_none() {
                lines.push(TR_LOCK_UNKNOWN.to_owned());
            }
            tr.map(str::to_owned)
        }
        TrLock::Locked { .. } | TrLock::Multiple(_) => unreachable!("the package decides the lock"),
    };
    let object = format!(
        "DELETE MSAG {name} package {package} author {author} TR {}",
        request.as_deref().unwrap_or("-")
    );
    lines.push(object.clone());
    lines.push(format!("messages {}", class.messages.len()));
    for number in &long_numbers {
        lines.push(format!(
            "W: {number}: deleted, it has a long text: release 758 removes it, 740 keeps the rows"
        ));
    }
    lines.push(TRANSLATIONS_WARNING.to_owned());
    let mut hashed = vec![format!("RENDER {}", file.hash), object];
    for (object, id, language, state) in &long_rows {
        hashed.push(format!("LONG {object} {id} {language} {state}"));
    }
    Ok(Planned {
        lines,
        hash: sha256_hex(&hashed.join("\n")),
        tr: request,
    })
}
