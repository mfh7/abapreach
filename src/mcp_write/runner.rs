//! The MCP tools for the DDIC types (`DTEL`, `DOMA`, `TABL`, `TTYP`), `TRAN` (M6 Task 26) and the
//! text pool (`TEXT`).
//!
//! A DDIC or `TEXT` read goes over the RFC reader first when that applies, and a `TRAN` read
//! through the data preview; only the fallback needs a temporary class in `$TMP` and is then
//! refused when the connection forbids MCP writes or has `write: off`. The other operations run
//! through a temporary class in `$TMP` (see `operation/runner.rs`), so they are more than a read
//! and are refused when the connection forbids MCP writes or has `write: off`. Every operation
//! takes the single in-flight slot. The tools call the same operations as the command line; this
//! module only adapts arguments and results and binds the plan token.

use super::{
    DdicPreview, Deadline, McpTools, Operation, Settled, Ticket, WithCancel, WriteGate, ask, bind,
    parse, refuse_write_off,
};
use crate::app::{Exit, option_misuse, run_transport_log};
use crate::cli::{CREATE_RUNNER_KINDS, DeleteKind, DeleteTarget, Owner, READ_RUNNER_KINDS, Subc};
use crate::config::Connection;
use crate::domain::{Origin, Status};
use crate::extension::Registry;
use crate::hash::source_hash;
use crate::mcp::{Session, ToolResult};
use crate::mcp_read::{SECRET_REJECTED, holds_secret, optional, required};
use crate::operation::create_ddic::{self, DdicCreate};
use crate::operation::delete::sha256_hex;
use crate::operation::deploy_ddic::{self, DdicDeploy, Preview};
use crate::operation::payload::Kind;
use crate::operation::read_ddic::{self, DdicRead};
use crate::operation::runner_route::random_nonce;
use crate::operation::runner_tran::{self, TranCreate, TranRead};
use crate::operation::simulate_ddic::{self, DdicSimulate, SECRET_STOP, Simulation};
use crate::operation::tran_preview;
use crate::operation::transport_log;
use crate::policy::{McpWrite, WritePolicy};
use crate::runner_cli::{self, CreateOptions, SourceOptions};
use serde_json::{Map, Value, json};
use std::fs;
use std::path::{Path, PathBuf};

/// The most DDIC or transaction rows one MCP call handles. One row is one class cycle (about 25 s
/// on the slowest path), so the 55 s deadline of a call, which is only looked at between rows,
/// leaves room for one. Task 26A fixes the final number from the measured timings.
pub(super) const MAX_RUNNER_ROWS: usize = 1;

/// What a reader that asks while a DDIC deploy waits for its human is told.
const BUSY_WAITING: &str =
    "STOP: busy: a DDIC deploy is waiting for its confirmation; read again afterwards";

/// The type a call names, if it names one of `kinds`.
fn type_of(arguments: &Map<String, Value>, kinds: &[Kind]) -> Option<Kind> {
    let token = arguments.get("type")?.as_str()?;

    kinds.iter().find(|kind| kind.token() == token).copied()
}

/// The DDIC, transaction or text pool type a create call names.
pub(super) fn runner_type_of(arguments: &Map<String, Value>) -> Option<Kind> {
    type_of(arguments, &CREATE_RUNNER_KINDS)
}

/// The type a read or deploy call names; the same list [`runner_type_of`] takes for create.
pub(super) fn runner_read_type_of(arguments: &Map<String, Value>) -> Option<Kind> {
    type_of(arguments, &READ_RUNNER_KINDS)
}

/// The `owner` of a call: only `TEXT` takes one, and it is `PROG`, `CLAS` or `FUGR`. `kind` is the
/// type the call names, `None` for a type that runs over ADT.
pub(super) fn owner_of(
    arguments: &Map<String, Value>,
    kind: Option<Kind>,
) -> Result<Option<Owner>, String> {
    let Some(owner) = optional(arguments, "owner")? else {
        return Ok(None);
    };

    if kind != Some(Kind::Text) {
        return Err("owner only applies to TEXT".to_owned());
    }

    parse::<Owner>(owner, "owner must be one of PROG, CLAS, FUGR").map(Some)
}

/// An option these types do not take is refused, never ignored. `false` is the same as absent.
fn reject_options(arguments: &Map<String, Value>, kind: Kind, keys: &[&str]) -> Result<(), String> {
    for key in keys {
        if !matches!(
            arguments.get(*key),
            None | Some(Value::Null) | Some(Value::Bool(false))
        ) {
            return Err(format!("{key} does not apply to {}", kind.token()));
        }
    }

    Ok(())
}

/// The local rules of the DDIC and transaction rows of a delete batch, and how many there are.
pub(super) fn check_delete_rows(
    targets: &[DeleteTarget],
    tr: Option<&str>,
) -> Result<usize, String> {
    let rows = targets
        .iter()
        .filter(|target| matches!(target.kind, DeleteKind::Runner(_)))
        .count();

    if rows == 0 {
        return Ok(0);
    }

    if targets
        .iter()
        .any(|target| matches!(target.kind, DeleteKind::Extension(_)))
    {
        return Err(
            "a DTEL, DOMA, TABL, TTYP or TRAN row cannot share a call with an extension type"
                .to_owned(),
        );
    }

    if rows > MAX_RUNNER_ROWS {
        return Err(format!(
            "a call takes at most {MAX_RUNNER_ROWS} DTEL, DOMA, TABL, TTYP or TRAN object over \
             MCP; delete the others in further calls"
        ));
    }

    runner_cli::check_delete(targets, tr)?;

    Ok(rows)
}

/// The status of an operation of these types, from the status line it prints. The operations
/// return their text only, so this reads a closed set of exact tokens.
/// shortcut: the text is the only record of the status, upgrade when the operations return it.
fn runner_status(exit: &Exit) -> Option<Status> {
    exit.stdout.lines().rev().find_map(|line| {
        let line = line
            .strip_prefix("CREATE_SIM: ")
            .or_else(|| line.strip_prefix("CREATE: "))
            .unwrap_or(line);
        let leads = |token: &str| {
            line == token
                || line
                    .strip_prefix(token)
                    .is_some_and(|rest| rest.starts_with(':') || rest.starts_with(" ("))
        };

        if line == "SIMULATED_OK" {
            Some(Status::SimulatedOk)
        } else if leads("ACTIVE") {
            Some(Status::Active)
        } else if leads("INACTIVE") {
            Some(Status::Inactive)
        } else if leads("REJECTED") {
            Some(Status::Rejected)
        } else if leads("PARTIAL") {
            Some(Status::Partial)
        } else {
            None
        }
    })
}

/// The live hash that run 1 of a simulate printed: the base of the deploy it earns.
fn live_hash(stdout: &str) -> Option<String> {
    stdout
        .lines()
        .find_map(|line| line.strip_prefix("live hash "))
        .filter(|hash| hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .map(str::to_owned)
}

/// A private directory for the file a read writes, removed with the value.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Result<Self, String> {
        let path = std::env::temp_dir().join(format!("abapreach-read-{}", random_nonce()));
        // Only the unix mode below needs `mut`.
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut builder = fs::DirBuilder::new();

        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;

            builder.mode(0o700);
        }

        builder
            .create(&path)
            .map_err(|error| format!("cannot create a scratch directory: {error}"))?;

        Ok(Self(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl<G: WriteGate> McpTools<'_, G> {
    /// `abap_read_source` of a DDIC, transaction or text pool type. A `DTEL`, `DOMA`, `TABL`,
    /// `TTYP` or `TEXT` read on a connection with `rfc` uses the RFC reader without a class; a
    /// guard refuses it only when the reader is unavailable. Other reads create and delete a
    /// temporary class, refused where MCP writes are off or `write: off`, except `TRAN`; under
    /// `confirm` and `token` nothing asks and nothing takes a token, because nothing outlives the
    /// call.
    pub(super) fn runner_read(
        &mut self,
        arguments: &Map<String, Value>,
        session: &mut dyn Session,
    ) -> Result<ToolResult, String> {
        let kind = runner_read_type_of(arguments)
            .ok_or("type must be a DDIC, transaction or text pool type")?;
        let connection = self.read.connection(arguments)?;
        let rfc_reader = read_ddic::uses_rfc_reader(kind, &connection, None);

        if !rfc_reader && connection.policies.mcp_write == McpWrite::Off && kind != Kind::Tran {
            return Err(read_ddic::mcp_write_refusal_text(kind, &connection.id));
        }

        let command = (kind != Kind::Tran).then(|| format!("read {}", kind.token()));

        if !rfc_reader {
            refuse_write_off(&connection, command.as_deref())?;
        }

        let name = required(arguments, "name")?;
        let owner = owner_of(arguments, Some(kind))?;

        reject_options(arguments, kind, &["lines", "include", "fugr", "main"])?;

        let scratch = Scratch::new()?;
        let out = scratch.0.join("read.xml");

        runner_cli::check_read(kind, name, &out, false, None, &SourceOptions::default())?;

        let mut factories = WithCancel {
            inner: self.read.factories(),
            cancel: session.cancel(),
            opened: None,
        };
        let exit = if kind == Kind::Tran {
            let fallback = if connection.policies.mcp_write == McpWrite::Off {
                tran_preview::Fallback::Off(&connection.id)
            } else if connection.policies.write == WritePolicy::Off {
                tran_preview::Fallback::WriteOff(&connection.id)
            } else {
                tran_preview::Fallback::Class
            };

            tran_preview::read(
                &connection,
                None,
                &TranRead { name, out: &out },
                &mut factories,
                fallback,
            )
        } else if rfc_reader {
            let fallback = if connection.policies.mcp_write == McpWrite::Off {
                read_ddic::Fallback::Off(&connection.id)
            } else if connection.policies.write == WritePolicy::Off {
                read_ddic::Fallback::WriteOff(&connection.id)
            } else {
                read_ddic::Fallback::Class
            };

            read_ddic::read_cli(
                &connection,
                None,
                &DdicRead {
                    kind,
                    name,
                    out: &out,
                    force: false,
                    owner,
                },
                &mut factories,
                fallback,
            )
        } else {
            read_ddic::read(
                &connection,
                None,
                &DdicRead {
                    kind,
                    name,
                    out: &out,
                    force: false,
                    owner,
                },
                &mut factories,
            )
        };

        drop(factories);

        // The operation reports the scratch file; the data goes into the result instead.
        let shown = out.display().to_string();
        let exit = Exit {
            stdout: exit
                .stdout
                .lines()
                .filter(|line| !line.contains(&shown) && !line.starts_with("hash "))
                .collect::<Vec<_>>()
                .join("\n"),
            ..exit
        };
        let rows: Option<Vec<String>> = (exit.code == 0)
            .then(|| fs::read_to_string(&out).ok())
            .flatten()
            .map(|text| text.lines().map(str::to_owned).collect());
        let status = rows.as_ref().map(|_| Status::Active);
        let mut result = self.finish(&connection, &exit, status, None, json!({}), true, None);

        let Some(rows) = rows else {
            return Ok(result);
        };

        let xml = rows.join("\n");

        if holds_secret(&connection, &xml) {
            return Ok(ToolResult::error(SECRET_REJECTED.to_owned()));
        }

        let hash = source_hash(&rows);
        // `finish` already redacted the operation's package line; move it before the hash.
        let package = result
            .text
            .lines()
            .find(|line| line.starts_with("package "))
            .map(str::to_owned);
        let rest = match &package {
            Some(package) => result
                .text
                .lines()
                .filter(|line| *line != package)
                .collect::<Vec<_>>()
                .join("\n"),
            None => result.text.clone(),
        };
        let package = package.map_or(String::new(), |line| format!("\n{line}"));
        let mut text = format!("{xml}\n{} lines{package}\nhash {hash}", rows.len());

        if !rest.is_empty() {
            text.push('\n');
            text.push_str(&rest);
        }

        result.text = text.trim_end().to_owned();
        result.structured["partial"] = json!(false);
        result.structured["source"] = json!(xml);
        result.structured["lines"] = json!(rows.len());
        result.structured["hash"] = json!(hash);

        Ok(result)
    }

    /// `abap_transport_log`: the REQUEST line and the log action lines of one transport request.
    /// It creates and deletes a temporary class, so it is refused where MCP writes are off or the
    /// connection has `write: off`; under `confirm` and `token` it runs without a question and
    /// without a token, because nothing outlives it.
    pub(super) fn transport_log(
        &mut self,
        arguments: &Map<String, Value>,
        session: &mut dyn Session,
    ) -> Result<ToolResult, String> {
        let tr = required(arguments, "tr")?;
        let trkorr = transport_log::normalize_request(tr)?;
        let connection = self.read.connection(arguments)?;

        if connection.policies.mcp_write == McpWrite::Off {
            return Err(format!(
                "reading a transport log needs a temporary class; mcp_write is off for {}",
                connection.id
            ));
        }

        refuse_write_off(&connection, Some("transport-log"))?;

        let mut factories = WithCancel {
            inner: self.read.factories(),
            cancel: session.cancel(),
            opened: None,
        };
        let exit = run_transport_log(&connection, &trkorr, None, &mut factories);
        drop(factories);

        Ok(self.finish(&connection, &exit, None, None, json!({}), false, None))
    }

    /// `abap_simulate` and `abap_deploy` of a DDIC type or the text pool. A deploy is two runs:
    /// run 1 shows the diff and the live hash, and under `confirm` the human is asked with that
    /// diff before run 2 writes anything.
    pub(super) fn runner_deploy(
        &mut self,
        connection: Connection,
        kind: Kind,
        arguments: &Map<String, Value>,
        execute: bool,
        session: &mut dyn Session,
        deadline: Deadline,
    ) -> Result<ToolResult, String> {
        let name = required(arguments, "name")?;
        let tr = optional(arguments, "tr")?;
        let owner = owner_of(arguments, Some(kind))?;

        reject_options(
            arguments,
            kind,
            &[
                "lines",
                "include",
                "fugr",
                "main",
                "create_include",
                "edits",
                "base",
            ],
        )?;
        // A transaction has no deploy: this refuses it, and checks the name and the request.
        runner_cli::check_deploy(kind, name, tr, &SourceOptions::default())?;

        let xml = required(arguments, "source")?;
        let upper = name.to_ascii_uppercase();
        // The token of a TEXT deploy leaves tr out: its simulate takes none and the write does.
        let text = kind == Kind::Text;
        let request = DdicSimulate {
            kind,
            name: &upper,
            xml,
            tr: tr.filter(|_| !(text && execute)),
            simulation: Simulation::Deploy {
                base: None,
                origin: Origin::Mcp,
            },
            owner,
        };

        simulate_ddic::check(&request, &upper)?;

        let fields = bind([
            ("type", Some(kind.token().to_owned())),
            ("name", Some(upper.clone())),
            ("source_sha256", Some(sha256_hex(xml))),
            ("tr", tr.filter(|_| !text).map(str::to_ascii_uppercase)),
            ("owner", owner.map(|owner| owner.token().to_owned())),
        ]);
        let ticket = Ticket::new(Operation::Deploy, connection.id.clone(), fields);
        let admitted = if execute {
            Some(self.admit(&connection, arguments, &ticket, session)?)
        } else {
            None
        };
        let cancel = session.cancel();

        Self::proceed(&deadline, &cancel, self.limits)?;

        let (registry, timeout) = (self.registry, self.limits.elicit);
        let mut factories = WithCancel {
            inner: self.read.factories(),
            cancel: cancel.clone(),
            opened: None,
        };
        let mut declined = None;
        let exit = match &admitted {
            Some((stored, confirm)) => {
                let write = DdicDeploy {
                    kind,
                    name: &upper,
                    xml,
                    tr,
                    base: stored.base.as_deref(),
                    origin: Origin::Mcp,
                    owner,
                };
                let mut gate = |preview: &Preview<'_>| -> Result<(), String> {
                    if !confirm {
                        return Ok(());
                    }

                    let mut shown = stored.clone();

                    // The ticket of a TEXT deploy binds no tr, so the question shows it here.
                    if text && let Some(tr) = tr {
                        shown
                            .fields
                            .insert("tr".to_owned(), tr.to_ascii_uppercase());
                    }

                    shown.ddic = Some(DdicPreview::of(preview.runner, preview.printed));

                    ask(
                        &connection,
                        &shown,
                        registry,
                        timeout,
                        session,
                        &mut |_, _| ToolResult::error(BUSY_WAITING.to_owned()),
                    )
                    .inspect_err(|message| declined = Some(message.clone()))
                };

                deploy_ddic::deploy_gated(
                    &connection,
                    stored.backend,
                    &write,
                    &mut factories,
                    &mut gate,
                )
            }
            None => simulate_ddic::simulate(&connection, None, &request, &mut factories),
        };
        let opened = factories.opened;

        drop(factories);

        if let Some(message) = declined {
            return Err(message);
        }

        // The live definition holds a secret: nothing else of the run is shown, no hash, diff or
        // token.
        if exit.stderr.lines().any(|line| line == SECRET_STOP) {
            return Ok(ToolResult::error(SECRET_REJECTED.to_owned()));
        }

        let status = runner_status(&exit);
        let issue =
            (!execute && exit.code == 0 && status == Some(Status::SimulatedOk)).then(|| Ticket {
                backend: opened,
                base: live_hash(&exit.stdout),
                ..ticket
            });

        Ok(self.finish(
            &connection,
            &exit,
            status,
            issue,
            json!({}),
            true,
            execute.then(|| Settled::new("abap_deploy", name, &cancel, session)),
        ))
    }

    /// `abap_create_simulate` and `abap_create` of a DDIC type, `TRAN` or the text pool. A text
    /// pool create is the CLI one: the first pool of an owner that has none, with the owner
    /// argument in both runs and bound in the plan token.
    pub(super) fn runner_create(
        &mut self,
        connection: Connection,
        kind: Kind,
        arguments: &Map<String, Value>,
        execute: bool,
        session: &mut dyn Session,
        mut deadline: Deadline,
    ) -> Result<ToolResult, String> {
        let options = self.create_options(arguments)?;
        let registry = self.registry;
        let empty = Registry::new();
        let registry = registry.unwrap_or(&empty);

        if let Some(message) = option_misuse(None, &options, registry) {
            return Err(message.to_owned());
        }

        let name = required(arguments, "name")?;
        let text = optional(arguments, "text")?;
        let package = optional(arguments, "package")?;
        let fugr = optional(arguments, "fugr")?;
        let tr = optional(arguments, "tr")?;
        let prog = optional(arguments, "prog")?;
        let source = optional(arguments, "source")?;
        let subc = match optional(arguments, "subc")? {
            Some(subc) => Some(parse::<Subc>(subc, "subc must be one of 1, I")?),
            None => None,
        };
        let tran = kind == Kind::Tran;
        let owner = owner_of(arguments, Some(kind))?;

        match (tran, prog, source, text) {
            (true, None, _, _) => return Err("prog is required for TRAN".to_owned()),
            (true, _, Some(_), _) => return Err("source does not apply to TRAN".to_owned()),
            (true, _, _, None) => return Err("text is required for TRAN".to_owned()),
            (false, Some(_), _, _) => return Err("prog only applies to TRAN".to_owned()),
            (false, _, None, _) => {
                return Err(format!("source (the XML) is required for {}", kind.token()));
            }
            _ => {}
        }

        let options = CreateOptions {
            text,
            package,
            tr,
            fugr,
            subc,
            prog,
            file: source.map(|_| Path::new("source")),
        };

        runner_cli::check_create(kind, name, &options)?;

        let upper = name.to_ascii_uppercase();
        let simulation = Simulation::Create { package, text };

        if let Some(xml) = source {
            let request = DdicSimulate {
                kind,
                name: &upper,
                xml,
                tr,
                simulation,
                owner,
            };

            simulate_ddic::check(&request, &upper)?;
        }

        let fields = bind([
            ("type", Some(kind.token().to_owned())),
            ("name", Some(upper.clone())),
            ("text", text.map(str::to_owned)),
            ("package", package.map(str::to_ascii_uppercase)),
            ("tr", tr.map(str::to_ascii_uppercase)),
            ("prog", prog.map(str::to_ascii_uppercase)),
            ("source_sha256", source.map(sha256_hex)),
            ("owner", owner.map(|owner| owner.token().to_owned())),
        ]);
        let ticket = Ticket::new(Operation::Create, connection.id.clone(), fields);
        let stored = if execute {
            Some(self.authorize(&connection, arguments, &ticket, session, &mut deadline)?)
        } else {
            None
        };
        let cancel = session.cancel();

        Self::proceed(&deadline, &cancel, self.limits)?;

        let explicit = stored.as_ref().and_then(|stored| stored.backend);
        let _write = execute.then(|| cancel.hold_write());
        let mut factories = WithCancel {
            inner: self.read.factories(),
            cancel: cancel.clone(),
            opened: None,
        };
        let exit = match (prog, source) {
            (Some(report), _) => {
                let request = TranCreate {
                    name,
                    report,
                    text,
                    package,
                    tr,
                    simulate: !execute,
                };

                runner_tran::create(&connection, explicit, &request, &mut factories)
            }
            (None, Some(xml)) if execute => {
                let request = DdicCreate {
                    kind,
                    name,
                    xml,
                    package,
                    text,
                    tr,
                    owner,
                };

                create_ddic::create(&connection, explicit, &request, &mut factories)
            }
            (None, Some(xml)) => {
                let request = DdicSimulate {
                    kind,
                    name: &upper,
                    xml,
                    tr,
                    simulation,
                    owner,
                };

                simulate_ddic::simulate(&connection, None, &request, &mut factories)
            }
            (None, None) => unreachable!("the checks above need a report or an XML"),
        };
        let opened = factories.opened;

        drop(factories);

        let status = runner_status(&exit);
        let issue =
            (!execute && exit.code == 0 && status == Some(Status::SimulatedOk)).then_some(Ticket {
                backend: opened,
                ..ticket
            });

        Ok(self.finish(
            &connection,
            &exit,
            status,
            issue,
            json!({}),
            true,
            execute.then(|| Settled::new("abap_create", name, &cancel, session)),
        ))
    }
}
