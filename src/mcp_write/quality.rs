//! The MCP tools `abap_activate_simulate`, `abap_activate`, `abap_aunit` and `abap_atc`.
//!
//! Activation is a write: it needs `mcp_write`, a connection with `write: on`, a plan token from
//! a passed simulation and, under `confirm`, the human. `abap_aunit` and `abap_atc` run code on
//! the server, so they sit behind `mcp_run` instead: they have no token, and the human always
//! confirms, whatever `mcp_write` says. All call the operations of the command line; this module
//! adapts arguments and results.

use super::{
    Deadline, McpTools, Operation, SUMMARY_OBJECT_LINES, Seen, Settled, Ticket, WithCancel,
    WriteGate, ask, bind, refuse_write_off,
};
use crate::app::end_session;
use crate::backend::{BackendKind, Failure, OperationKind, Router, SelectionReason};
use crate::config::Connection;
use crate::domain::{Outcome, Status};
use crate::mcp::{Session, ToolHandler, ToolResult};
use crate::mcp_read::{optional, required};
use crate::operation::activate::{self, ActivateInput, ActivateTarget};
use crate::operation::atc;
use crate::operation::aunit::{self, AunitKind, AunitTarget, Scope};
use crate::operation::quality;
use crate::operation::run_plan::{mcp_object_gate, mcp_switches};
use crate::policy::{McpRun, RunPolicy};
use clap::ValueEnum;
use serde_json::{Map, Value, json};

impl<G: WriteGate> McpTools<'_, G> {
    /// The connection of `abap_aunit` and `abap_atc`: `run: off` refuses first, then `mcp_run` off.
    fn run_connection(&self, arguments: &Map<String, Value>) -> Result<Connection, String> {
        let mut connection = self.read.connection(arguments)?;

        mcp_switches(&connection.policies, &connection.id)?;
        connection.policies = connection.policies.for_mcp();

        Ok(connection)
    }

    /// `abap_activate_simulate` and `abap_activate`.
    pub(super) fn activate(
        &mut self,
        arguments: &Map<String, Value>,
        execute: bool,
        session: &mut dyn Session,
    ) -> Result<ToolResult, String> {
        let mut deadline = Deadline::start(self.limits.call);
        let connection = self.writer(arguments)?;

        refuse_write_off(&connection, execute.then_some("activate"))?;

        let targets = activate_targets(arguments)?;

        activate::check_targets(&targets)?;

        let mut tokens: Vec<String> = targets.iter().map(ActivateTarget::token).collect();

        tokens.sort();

        let ticket = Ticket::new(
            Operation::Activate,
            connection.id.clone(),
            bind([("objects", Some(tokens.join("\n")))]),
        );
        let stored = if execute {
            Some(self.authorize(&connection, arguments, &ticket, session, &mut deadline)?)
        } else {
            None
        };
        let cancel = session.cancel();

        Self::proceed(&deadline, &cancel, self.limits)?;

        let explicit = stored.as_ref().and_then(|stored| stored.backend);
        let mut seen = Seen::default();
        let _write = execute.then(|| cancel.hold_write());
        let mut factories = WithCancel {
            inner: self.read.factories(),
            cancel: cancel.clone(),
            opened: None,
        };
        let exit = crate::app::route(
            OperationKind::Activate,
            explicit,
            false,
            &connection,
            &mut factories,
            |transport, selection, cancel, _| {
                seen.backend = Some(selection.backend);

                let input = ActivateInput {
                    targets: &targets,
                    client: &connection.client,
                    user: &connection.user,
                    simulate: !execute,
                };
                let result = activate::run(transport, &input, cancel);
                let attempt = quality::attempt(result, end_session(transport));

                seen.status = attempt.outcome.status;

                attempt
            },
        );

        drop(factories);

        let issue = (!execute && seen.status == Some(Status::SimulatedOk)).then_some(Ticket {
            backend: seen.backend,
            ..ticket
        });
        let label = tokens.join(" ");

        Ok(self.finish(
            &connection,
            &exit,
            seen.status,
            issue,
            json!({}),
            // The output is object names and SAP messages: scrub it instead of rejecting it.
            true,
            execute.then(|| Settled::new("abap_activate", &label, &cancel, session)),
        ))
    }

    /// `abap_aunit`: runs test code, so the human confirms every call.
    pub(super) fn aunit(
        &mut self,
        arguments: &Map<String, Value>,
        session: &mut dyn Session,
    ) -> Result<ToolResult, String> {
        self.quality_run(arguments, session, QualityTool::Aunit)
    }

    /// `abap_atc`: creates and reads a check run on the system, so the human confirms every call.
    pub(super) fn atc(
        &mut self,
        arguments: &Map<String, Value>,
        session: &mut dyn Session,
    ) -> Result<ToolResult, String> {
        self.quality_run(arguments, session, QualityTool::Atc)
    }

    /// The path `abap_aunit` and `abap_atc` share: connection gates, scope, confirmation need,
    /// allow list, probe, form, deadline, backend pin and result.
    fn quality_run(
        &mut self,
        arguments: &Map<String, Value>,
        session: &mut dyn Session,
        tool: QualityTool,
    ) -> Result<ToolResult, String> {
        let mut deadline = Deadline::start(self.limits.call);
        let connection = self.run_connection(arguments)?;

        if tool == QualityTool::Atc && optional(arguments, "variant")?.is_some() {
            return Err(
                "abap_atc takes no variant; it uses the system check variant of the system"
                    .to_owned(),
            );
        }

        let object = match optional(arguments, "type")? {
            Some(kind) => {
                let kind = AunitKind::from_str(kind, false)
                    .map_err(|_| "type must be one of PROG, CLAS, FUGR".to_owned())?;

                Some((kind, required(arguments, "name")?))
            }
            None => {
                if optional(arguments, "name")?.is_some() {
                    return Err("name needs a type".to_owned());
                }

                None
            }
        };
        let scope = Scope::parse(
            object,
            optional(arguments, "package")?,
            optional(arguments, "tr")?,
        )?;

        // The human must be asked, so a client that cannot answer is refused before any request.
        if !session.can_elicit() {
            return Err(format!(
                "{} always needs a human confirmation and this client cannot answer one (it did \
                 not advertise elicitation, or its protocol is older than 2025-06-18); mcp_run is \
                 {} for {}",
                tool.name(),
                connection.policies.mcp_run,
                connection.id
            ));
        }

        let cancel = session.cancel();
        // The backend the run will use, known before the form: the one the first request
        // settled (a stateless ADT HTTP session leaves for RFC), or the only one configured.
        let mut backend: Option<BackendKind> = None;
        let settled_before = Outcome {
            status: Some(Status::Active),
            exit: 0,
            stdout: String::new(),
            stderr: String::new(),
        };
        let (targets, notes) = match &scope {
            Scope::Object(target) => {
                run_allowed(&connection, std::slice::from_ref(target))?;

                let router = Router::new(connection.adt.is_some(), connection.rfc.is_some());
                let first = router
                    .select(tool.kind(), None, false, Failure::Initial)
                    .ok();

                // Only ADT HTTP with an RFC route can still change: its first reply shows
                // whether the session keeps state. Nothing else needs a request.
                if first != Some(BackendKind::AdtHttp) || connection.rfc.is_none() {
                    backend = first;
                } else {
                    let mut factories = WithCancel {
                        inner: self.read.factories(),
                        cancel: cancel.clone(),
                        opened: None,
                    };
                    let exit = crate::app::route(
                        tool.kind(),
                        None,
                        false,
                        &connection,
                        &mut factories,
                        |transport, selection, _, _| {
                            backend = Some(selection.backend);

                            let result = if selection.backend == BackendKind::AdtHttp {
                                aunit::probe_session(transport, target)
                            } else {
                                Ok(())
                            }
                            .map(|()| settled_before.clone());

                            quality::attempt(result, end_session(transport))
                        },
                    );

                    drop(factories);

                    if exit.code != 0 {
                        return Ok(self.finish(
                            &connection,
                            &exit,
                            None,
                            None,
                            json!({}),
                            true,
                            None,
                        ));
                    }
                }

                (vec![target.clone()], Vec::new())
            }
            // The objects of a package or a request are read first, so that the human sees them.
            _ => {
                let mut resolved: Option<(Vec<AunitTarget>, Vec<String>)> = None;
                let mut factories = WithCancel {
                    inner: self.read.factories(),
                    cancel: cancel.clone(),
                    opened: None,
                };
                let exit = crate::app::route(
                    tool.kind(),
                    None,
                    false,
                    &connection,
                    &mut factories,
                    |transport, selection, _, _| {
                        backend = Some(selection.backend);

                        let result = aunit::resolve_scope(transport, &scope).map(|found| {
                            resolved = Some(found);

                            settled_before.clone()
                        });

                        quality::attempt(result, end_session(transport))
                    },
                );

                drop(factories);

                match resolved.filter(|_| exit.code == 0) {
                    Some(found) => found,
                    None => {
                        return Ok(self.finish(
                            &connection,
                            &exit,
                            None,
                            None,
                            json!({}),
                            true,
                            None,
                        ));
                    }
                }
            }
        };
        let tokens: Vec<String> = targets.iter().map(ToString::to_string).collect();
        let scope_text = match &scope {
            Scope::Object(_) => None,
            Scope::Package(package) => Some(format!("package {package}")),
            Scope::Request(request) => Some(format!("request {request}")),
        };
        let mut ticket = Ticket::new(
            tool.operation(),
            connection.id.clone(),
            bind([("objects", Some(tokens.join("\n"))), ("scope", scope_text)]),
        );

        ticket.listing = tokens.clone();
        ticket.backend = backend;

        batch_listed(&targets)?;

        if !matches!(scope, Scope::Object(_)) {
            run_allowed(&connection, &targets)?;
        }

        let registry = self.registry;
        let elicit = self.limits.elicit;
        let read = &mut self.read;

        ask(
            &connection,
            &ticket,
            registry,
            elicit,
            session,
            &mut |name, args| read.call(name, args),
        )?;
        // The answer is in; what follows is work, and the deadline counts only work.
        deadline.restart();
        Self::proceed(&deadline, &cancel, self.limits)?;

        let mut seen = Seen::default();
        let mut factories = WithCancel {
            inner: self.read.factories(),
            cancel: cancel.clone(),
            opened: None,
        };
        let batch = !matches!(scope, Scope::Object(_));
        // The run repeats what the human confirmed. A choice exists only with both backends
        // configured; with one, the router has nothing to decide.
        let pinned = backend.filter(|_| connection.adt.is_some() && connection.rfc.is_some());
        let mut exit = crate::app::route(
            tool.kind(),
            pinned,
            false,
            &connection,
            &mut factories,
            |transport, _, _, _| {
                let result = match tool {
                    QualityTool::Aunit => {
                        aunit::run_resolved(transport, &targets, &connection.client, batch, &notes)
                    }
                    QualityTool::Atc => atc::run_resolved(
                        transport,
                        &targets,
                        &connection.client,
                        batch,
                        None,
                        &notes,
                    ),
                };
                let attempt = quality::attempt(result, end_session(transport));

                seen.status = attempt.outcome.status;

                attempt
            },
        );

        drop(factories);

        // The pin is the backend of the confirmation, not a flag of the caller.
        exit.stdout = exit.stdout.replace(
            &format!("reason: {}", SelectionReason::ExplicitBackend),
            "reason: backend of the confirmation",
        );
        exit.stderr = exit.stderr.replace(
            "--backend pins the backend",
            "the confirmation pins the backend",
        );

        let label = tokens.join(" ");

        Ok(self.finish(
            &connection,
            &exit,
            seen.status,
            None,
            json!({}),
            true,
            Some(Settled::new(tool.name(), &label, &cancel, session)),
        ))
    }
}

/// Which of the two quality run tools a call is.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum QualityTool {
    Aunit,
    Atc,
}

impl QualityTool {
    fn name(self) -> &'static str {
        match self {
            Self::Aunit => "abap_aunit",
            Self::Atc => "abap_atc",
        }
    }

    fn operation(self) -> Operation {
        match self {
            Self::Aunit => Operation::Aunit,
            Self::Atc => Operation::Atc,
        }
    }

    fn kind(self) -> OperationKind {
        match self {
            Self::Aunit => OperationKind::Aunit,
            Self::Atc => OperationKind::Atc,
        }
    }
}

/// The `objects` argument of the activation tools: a non-empty array of `TYPE/SUBTYPE:NAME`.
fn activate_targets(arguments: &Map<String, Value>) -> Result<Vec<ActivateTarget>, String> {
    let objects = arguments
        .get("objects")
        .and_then(Value::as_array)
        .filter(|objects| !objects.is_empty())
        .ok_or("objects must be a non-empty array of TYPE/SUBTYPE:NAME strings")?;

    objects
        .iter()
        .map(|object| {
            object
                .as_str()
                .ok_or_else(|| "objects must be strings of the form TYPE/SUBTYPE:NAME".to_owned())
                .and_then(str::parse)
        })
        .collect()
}

/// The `mcp_run_allow` gate of `abap_aunit` and `abap_atc`: every object of the call (also each
/// object a package or a request resolved to) must be on the list as `TYPE:NAME`, by the same
/// exact rule and the same gate (`mcp_object_gate`) as `abap_run`. One object off the list refuses
/// the whole call, naming every object that is missing; nothing runs.
fn run_allowed(connection: &Connection, targets: &[AunitTarget]) -> Result<(), String> {
    let policies = &connection.policies;
    let mut missing: Vec<String> = Vec::new();

    for target in targets {
        if let Err(message) =
            mcp_object_gate(policies, &connection.id, target.kind.token(), &target.name)
        {
            // `run: off` and `mcp_run: off` refuse for every object alike.
            if policies.run == RunPolicy::Off || policies.mcp_run == McpRun::Off {
                return Err(message);
            }

            let entry = format!("{}:{}", target.kind.token(), target.name);

            if !missing.contains(&entry) {
                missing.push(entry);
            }
        }
    }

    if missing.is_empty() {
        return Ok(());
    }

    Err(format!(
        "not on mcp_run_allow of {}: {}; nothing was run",
        connection.id,
        missing.join(", ")
    ))
}

/// The batch bound of the quality run tools: the confirmation form lists at most
/// [`SUMMARY_OBJECT_LINES`] objects, and the human never confirms a run from a list that was cut.
/// The command line keeps its own bound.
fn batch_listed(targets: &[AunitTarget]) -> Result<(), String> {
    if targets.len() > SUMMARY_OBJECT_LINES {
        return Err(format!(
            "{} objects found; the confirmation form lists at most {SUMMARY_OBJECT_LINES} and a \
             run is never confirmed from a cut list: narrow the package or request",
            targets.len()
        ));
    }

    Ok(())
}
