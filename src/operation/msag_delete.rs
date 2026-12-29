//! The library side of deleting a message class: a read-only simulate and the delete of a local
//! or transportable class.

use crate::adt::{MessageClass, responsible_of};
use crate::app::{Exit, Factories, done, end_session, preview_error_attempt, route};
use crate::backend::{BackendKind, OperationKind};
use crate::cli::DeleteKind;
use crate::config::Connection;
use crate::operation::delete::{
    DeleteBackend, DeleteReply, ObjectFacts, PLAN_CHANGED, Reconcile, RowPlan, TrLock, resolve_tr,
    sha256_hex,
};
use crate::operation::delete_adt::NO_STATEFUL_SESSION;
use crate::operation::delete_adt::{failure, scrub};
use crate::operation::deploy::encode_lock_handle;
use crate::operation::dictionary::PreviewError;
use crate::operation::msag::{
    cells, check_language, dokil_select, fetch, master_session, open_language_session,
    read_message_class, render,
};
use crate::operation::msag_deploy::{BEFORE, HELD};
use crate::operation::msag_deploy::{
    Recording, RecordingTarget, check_recording, choose_request, lock, unlock,
};
use crate::operation::msag_lookup::{CHUNK_NUMBERS, run_select};
use crate::operation::msag_simulate::NOTE_RFC_SWITCH;
use crate::operation::read_table::TableData;
use crate::operation::transport_request::check_open_request;
use crate::operation::where_used::{self, DEFAULT_MAX, Query};
use crate::transport::Request;
use crate::transport::SadtTransport;
use std::collections::BTreeSet;

const NO_PACKAGE: &str = "package is unknown";
const REPORTED_LOCAL: &str =
    "W: SAP reports the object as local; no transport request records the delete";
const LOCK_MAY_REMAIN: &str = "; a lock may remain on the object";
const READ_BACK: &str = "DELETE answered 2xx but the read back failed";
pub(crate) const TRANSLATIONS_WARNING: &str =
    "W: translations of every message are deleted with the class";
const WHERE_USED_CAVEAT: &str = "W: a class where-used may not list every message use";
const NEEDS_RFC: &str = "ADT HTTP keeps no stateful session; delete needs RFC: simulate the delete again (command line: with --backend rfc)";
const NEEDS_NO_RFC: &str =
    "ADT HTTP keeps no stateful session; delete needs an RFC connection, none is configured";

pub struct MsagDelete<'a> {
    connection: &'a Connection,
    backend: Option<BackendKind>,
    factories: &'a mut dyn Factories,
    pending_lines: Vec<String>,
    planned: Option<PlannedFacts>,
    token_backend: Option<BackendKind>,
    refused_stateless: bool,
    reconcile_facts: Option<ReconcileFacts>,
    skip_where_used: bool,
}

struct ReconcileFacts {
    backend: BackendKind,
    master: String,
    request: Option<String>,
    numbers: BTreeSet<String>,
}

struct PlannedFacts {
    backend: BackendKind,
    master: String,
    author: String,
    stateless: bool,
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
            planned: None,
            token_backend: None,
            refused_stateless: false,
            reconcile_facts: None,
            skip_where_used: false,
        }
    }

    /// The backend a plan token pins: RFC when any planned row used RFC, none when any row
    /// carries the stateless refusal.
    pub fn token_backend(&self) -> Option<BackendKind> {
        if self.refused_stateless {
            None
        } else {
            self.token_backend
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

    fn close_session(&mut self, session: &mut dyn SadtTransport) {
        if let Some(note) = end_session(session) {
            self.pending_lines.push(note);
        }
    }

    fn refuse(
        &mut self,
        session: &mut dyn SadtTransport,
        uri: &str,
        handle: &str,
        mut reason: String,
    ) -> DeleteReply {
        if unlock(session, uri, handle).is_err() {
            reason.push_str(LOCK_MAY_REMAIN);
        }
        self.close_session(session);
        DeleteReply::Rejected(reason)
    }

    fn recording_reply(
        &mut self,
        request: &str,
        name: &str,
        backend: BackendKind,
        master: &str,
        numbers: &BTreeSet<String>,
    ) -> DeleteReply {
        let mut session =
            match open_language_session(backend, master, self.connection, self.factories) {
                Ok(session) => session,
                Err(error) => {
                    return DeleteReply::DeletedUnproven(format!(
                        "request {request} not checked ({error})"
                    ));
                }
            };
        let target = if numbers.is_empty() {
            RecordingTarget::Class
        } else {
            RecordingTarget::Numbers(numbers)
        };
        let recording = check_recording(
            &mut *session,
            request,
            &name.to_ascii_uppercase(),
            target,
            &self.connection.policies,
        );
        self.close_session(&mut *session);
        match recording {
            Recording::Recorded => DeleteReply::Deleted,
            Recording::Missing(line) => {
                DeleteReply::NotRecorded(line.strip_prefix("PARTIAL: ").unwrap_or(&line).to_owned())
            }
            Recording::NotChecked(line) => {
                DeleteReply::DeletedUnproven(line.strip_prefix("W: ").unwrap_or(&line).to_owned())
            }
        }
    }

    fn read_back(&mut self, name: &str, backend: BackendKind, master: &str) -> DeleteReply {
        let upper = name.to_ascii_uppercase();
        match self.probe(name, backend, master) {
            Probe::Gone => DeleteReply::Deleted,
            Probe::StillExists => DeleteReply::Partial(format!(
                "DELETE answered 2xx but {upper} still exists in a new session"
            )),
            Probe::Failed(reason) => DeleteReply::Partial(format!("{READ_BACK}: {reason}")),
        }
    }

    fn probe(&mut self, name: &str, backend: BackendKind, master: &str) -> Probe {
        let upper = name.to_ascii_uppercase();
        let opened = open_language_session(backend, master, self.connection, self.factories);
        let mut session = match opened {
            Ok(session) => session,
            Err(error) => return Probe::Failed(error.to_string()),
        };
        let read = read_message_class(&mut *session, &upper);
        self.close_session(&mut *session);
        match read {
            Err(PreviewError::Rejected(_)) => Probe::Gone,
            Ok(_) => Probe::StillExists,
            Err(error) => Probe::Failed(preview_reason(&error)),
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
        DeleteReply::Rejected("a message class is deleted from its plan".to_owned())
    }

    fn reconcile(&mut self, _kind: DeleteKind, name: &str) -> Reconcile {
        let cancel = self.factories.cancel();
        let _scope = cancel.hold_write();
        let Some(ReconcileFacts {
            backend,
            master,
            request,
            numbers,
        }) = self.reconcile_facts.take()
        else {
            return Reconcile::Failed("the message class delete kept no backend".to_owned());
        };
        match self.probe(name, backend, &master) {
            Probe::Gone => {
                if let Some(request) = request {
                    match self.recording_reply(&request, name, backend, &master, &numbers) {
                        DeleteReply::NotRecorded(text) | DeleteReply::DeletedUnproven(text) => {
                            self.pending_lines.push(format!("W: {text}"));
                        }
                        _ => {}
                    }
                }
                Reconcile::Gone
            }
            Probe::StillExists => Reconcile::StillExists,
            Probe::Failed(reason) => Reconcile::Failed(reason),
        }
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
        let mut stateless = false;
        let first = route(
            OperationKind::ReadMsag,
            self.backend,
            false,
            self.connection,
            self.factories,
            |transport, selection, _, _| {
                let read = read_message_class(transport, name);
                stateless = transport.stateful_supported() == Some(false);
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
        let Some(mut live_backend) = chosen else {
            return RowPlan::Rejected("the message class read chose no backend".to_owned());
        };
        let mut refuse_stateless = false;
        if live_backend == BackendKind::AdtHttp && stateless {
            if self.backend.is_none() && self.connection.rfc.is_some() {
                self.pending_lines.push(NOTE_RFC_SWITCH.to_owned());
                live_backend = BackendKind::RfcSadt;
            } else {
                let reason = if self.connection.rfc.is_some() {
                    NEEDS_RFC
                } else {
                    NEEDS_NO_RFC
                };
                self.pending_lines.push(format!("NOTE: {reason}"));
                refuse_stateless = true;
            }
        }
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
        self.planned = Some(PlannedFacts {
            backend: live_backend,
            master: master.clone(),
            author,
            stateless: refuse_stateless,
        });
        if refuse_stateless {
            self.refused_stateless = true;
        } else if live_backend == BackendKind::RfcSadt {
            self.token_backend = Some(BackendKind::RfcSadt);
        } else if self.token_backend.is_none() {
            self.token_backend = Some(BackendKind::AdtHttp);
        }
        let mut lines = planned.lines;
        if !self.skip_where_used {
            lines.extend(self.where_used(name, live_backend, &master));
        }
        RowPlan::Ready {
            hash: planned.hash,
            tr: planned.tr,
            lines,
        }
    }

    fn delete_planned(
        &mut self,
        kind: DeleteKind,
        name: &str,
        tr: Option<&str>,
        plan_hash: &str,
    ) -> DeleteReply {
        self.pending_lines.clear();
        self.skip_where_used = true;
        let planned = self.plan_row(kind, name, tr);
        self.skip_where_used = false;

        let hash = match planned {
            RowPlan::Rejected(reason) => return DeleteReply::Rejected(reason),
            RowPlan::NotFound => return DeleteReply::NotFound,
            RowPlan::HalfDeleted(remains) => return DeleteReply::Rejected(remains),
            RowPlan::Ready { hash, .. } => hash,
        };
        if hash != plan_hash {
            return DeleteReply::Rejected(PLAN_CHANGED.to_owned());
        }
        let Some(facts) = self.planned.take() else {
            return DeleteReply::Rejected("the message class read chose no backend".to_owned());
        };
        if facts.stateless {
            let reason = if self.connection.rfc.is_some() {
                NEEDS_RFC
            } else {
                NEEDS_NO_RFC
            };
            return DeleteReply::Rejected(reason.to_owned());
        }
        self.reconcile_facts = Some(ReconcileFacts {
            backend: facts.backend,
            master: facts.master.clone(),
            request: None,
            numbers: BTreeSet::new(),
        });
        let mut session = match open_language_session(
            facts.backend,
            &facts.master,
            self.connection,
            self.factories,
        ) {
            Ok(session) => session,
            Err(error) => return DeleteReply::Rejected(error.to_string()),
        };
        let cancel = self.factories.cancel();
        let _scope = cancel.hold_lock();
        if cancel.is_set() {
            self.close_session(&mut *session);
            return DeleteReply::Rejected(BEFORE.to_owned());
        }
        let uri = format!("/sap/bc/adt/messageclass/{}", name.to_ascii_lowercase());
        let held = match lock(&mut *session, &uri, name) {
            Ok(held) => held,
            Err(end) => {
                let exit = Exit {
                    code: end.code,
                    stdout: String::new(),
                    stderr: end.stderr,
                };
                let reason = self
                    .absorb_exit(&exit)
                    .unwrap_or_else(|| "the message class operation failed".to_owned());
                self.close_session(&mut *session);
                return DeleteReply::Rejected(reason);
            }
        };
        let handle = &held.handle;
        let checked = (|| -> Result<(Planned, String, BTreeSet<String>), String> {
            let class = fetch(&mut *session, name).map_err(|error| preview_reason(&error))?;
            check_language(&class, &facts.master, facts.backend)
                .map_err(|error| preview_reason(&error))?;
            let planned = assemble(
                &mut *session,
                &class,
                name,
                &facts.author,
                tr,
                self.connection,
            )?;
            if planned.hash != plan_hash {
                return Err(PLAN_CHANGED.to_owned());
            }
            if session.stateful_supported() == Some(false) {
                return Err(NO_STATEFUL_SESSION.to_owned());
            }
            let package = class.package.as_deref().unwrap_or_default().to_owned();
            let numbers = class.messages.iter().map(|m| m.number.clone()).collect();
            Ok((planned, package, numbers))
        })();
        let (planned, package, numbers) = match checked {
            Ok(checked) => checked,
            Err(reason) => return self.refuse(&mut *session, &uri, handle, reason),
        };
        self.pending_lines.extend(planned.lines);
        let route = match (
            package.starts_with('$'),
            held.is_local,
            held.corrnr.is_empty(),
        ) {
            (true, true, true) => Route::Local,
            (true, ..) | (_, true, false) => {
                let reason = format!(
                    "package {package} and the lock reply disagree whether the object is local"
                );
                return self.refuse(&mut *session, &uri, handle, reason);
            }
            _ => match choose_request(&held, tr) {
                Ok(Some(request)) => {
                    if let Err(reason) =
                        check_open_request(&mut *session, &request, &self.connection.user)
                    {
                        return self.refuse(&mut *session, &uri, handle, reason);
                    }
                    self.reconcile_facts = Some(ReconcileFacts {
                        backend: facts.backend,
                        master: facts.master.clone(),
                        request: Some(request.clone()),
                        numbers: numbers.clone(),
                    });
                    Route::Transportable(request)
                }
                Ok(None) => {
                    self.pending_lines.push(REPORTED_LOCAL.to_owned());
                    Route::Local
                }
                Err(end) => {
                    let exit = Exit {
                        code: end.code,
                        stdout: String::new(),
                        stderr: end.stderr,
                    };
                    let reason = self
                        .absorb_exit(&exit)
                        .unwrap_or_else(|| "the message class operation failed".to_owned());
                    return self.refuse(&mut *session, &uri, handle, reason);
                }
            },
        };
        if cancel.is_set() {
            return self.refuse(&mut *session, &uri, handle, HELD.to_owned());
        }
        let target = match &route {
            Route::Local => format!("{uri}?lockHandle={}", encode_lock_handle(handle)),
            Route::Transportable(request) => format!(
                "{uri}?lockHandle={}&corrNr={request}",
                encode_lock_handle(handle)
            ),
        };
        let reply = match session.request(Request::delete(target)) {
            Ok(response) if (200..300).contains(&response.status) => {
                self.close_session(&mut *session);
                let reply = self.read_back(name, facts.backend, &facts.master);
                if let (Route::Transportable(request), DeleteReply::Deleted) = (&route, &reply) {
                    return self.recording_reply(
                        request,
                        name,
                        facts.backend,
                        &facts.master,
                        &numbers,
                    );
                }
                return reply;
            }
            Ok(response) if response.status == 404 => DeleteReply::NotFound,
            Ok(response) if response.status >= 500 => {
                DeleteReply::Uncertain(scrub(&failure("DELETE failed", &response), handle))
            }
            Ok(response) => {
                let reason = scrub(&failure("DELETE failed", &response), handle);
                return self.refuse(&mut *session, &uri, handle, reason);
            }
            Err(error) if error.was_sent() => {
                DeleteReply::Uncertain(scrub(&format!("DELETE got no reply: {error}"), handle))
            }
            Err(error) => {
                let reason = scrub(&format!("DELETE not sent: {error}"), handle);
                return self.refuse(&mut *session, &uri, handle, reason);
            }
        };
        self.close_session(&mut *session);
        reply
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

enum Route {
    Local,
    Transportable(String),
}

enum Probe {
    Gone,
    StillExists,
    Failed(String),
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
    for chunk in numbers.chunks(CHUNK_NUMBERS) {
        let text = dokil_select(name, chunk, true);
        let data = run_select(transport, "DOKIL", &text, &connection.policies)?;
        let objects = column(&data, "OBJECT")?;
        let ids = column(&data, "ID")?;
        let languages = column(&data, "LANGU")?;
        let states = column(&data, "DOKSTATE")?;
        column(&data, "SELFDEF")?;
        for (((object, id), language), state) in
            objects.into_iter().zip(ids).zip(languages).zip(states)
        {
            let Some(number) = object.strip_prefix(name) else {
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
    let request = resolve_tr(&lock, tr, &mut lines)?;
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
