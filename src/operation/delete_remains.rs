//! The planning half of `delete CLAS <NAME> --remains`: gate, batch snippet and simulate.
use crate::backend::BackendKind;
use crate::cli::{DeleteKind, RunKind};
use crate::config::Connection;
use crate::domain::Status;
use crate::operation::delete::{
    DeleteBackend, DeleteReply, ObjectFacts, PLAN_CHANGED, Reconcile, RowPlan, in_scope, is_self,
    self_rejection, sha256_hex,
};
use crate::operation::delete_adt::Opener;
use crate::operation::deploy::CancelFlag;
use crate::operation::run::DEFAULT_TIMEOUT_SECS;
use crate::operation::run_plan::{RawArgs, RunArgs};
use crate::operation::run_runner::{DEFAULT_MAX_OUTPUT, RunCall, RunSettings, unix_now};
use crate::operation::runner_evidence::{
    Includes, class_row, directory_row, runner_class_includes, runner_class_trdir_includes,
};
use crate::operation::runner_route::random_nonce;
use crate::transport::SadtTransport;
use std::collections::BTreeSet;

/// The measured preview limit of one RFC connection (`.devrun/m4/facts/adt-endpoint-map.md` 1.8:
/// on FED 7.40 the 37th data preview failed with `Unable to generate more temporary subroutine
/// pools`). The C-1 rc matrix checks the HTTP session live.
pub const SESSION_PREVIEWS: usize = 35;
/// One snippet simulate: `check_client` reads `T000`, `preflight` reads `T000` and `TRNSPACE`.
pub const SIMULATE_PREVIEWS: usize = 3;
/// The previews the gate sends per member: TADIR, SEOCLASS, REPOSRC and TRDIR.
pub const GATE_PREVIEWS: usize = 4;
/// The most classes per batch: the batch session's one preview budget after one snippet simulate.
pub const MAX_REMAINS_ROWS: usize = (SESSION_PREVIEWS - SIMULATE_PREVIEWS) / GATE_PREVIEWS;
const HALF_DELETED_TADIR: &str = "object directory entry (TADIR)";
const NOT_YET: &str = "--remains cannot delete yet";
const CHECKED_NOT_YET: &str =
    "--remains cannot delete yet: the check before the run passed; nothing ran";
const NOT_CLAS: &str = "--remains removes only the remains of a half-deleted CLAS;";
/// The length of a `sha256_hex` digest, the format of the batch hash.
const HASH_LEN: usize = 64;

#[derive(Clone, Debug)]
pub struct RemainsEnv {
    pub connection: Connection,
    pub backend: BackendKind,
    pub timeout: u32,
    pub cancel: CancelFlag,
}

impl RemainsEnv {
    pub fn of(connection: &Connection, backend: BackendKind, cancel: CancelFlag) -> Self {
        Self {
            connection: connection.clone(),
            backend,
            timeout: DEFAULT_TIMEOUT_SECS,
            cancel,
        }
    }
}
enum GateRow {
    Planned { includes: Vec<String> },
    HalfDeleted,
    NotFound,
    Rejected(String),
}

struct Gate(Vec<(String, GateRow)>, String, Vec<String>, Option<usize>);
enum BatchState {
    /// The check before the run rejected every member row with this text.
    RejectedAll(String),
    /// The check passed for this batch hash; every member row answers the stop.
    Checked(String),
}
pub struct RemainsDelete<'a> {
    transport: &'a mut dyn SadtTransport,
    env: RemainsEnv,
    members: Vec<String>,
    gate: Option<Gate>,
    open: Option<&'a mut Opener<'a>>,
    batch: Option<BatchState>,
    row_hashes: Vec<Option<String>>,
}

impl<'a> RemainsDelete<'a> {
    pub fn new(transport: &'a mut dyn SadtTransport, env: RemainsEnv) -> Self {
        Self {
            transport,
            env,
            members: Vec::new(),
            gate: None,
            open: None,
            batch: None,
            row_hashes: Vec::new(),
        }
    }
    /// The opener the run cycle and the read after the run use.
    pub fn with_open(mut self, open: &'a mut Opener<'a>) -> Self {
        self.open = Some(open);
        self
    }
    fn gate_once(&mut self) {
        if self.gate.is_some() {
            return;
        }
        let members = std::mem::take(&mut self.members);
        let mut rows: Vec<(String, GateRow)> = Vec::new();
        let mut planned: Vec<(String, Vec<String>)> = Vec::new();
        for member in members {
            let answer = self.gate_member(&member);
            if let GateRow::Planned { includes } = &answer {
                planned.push((member.clone(), includes.clone()));
            }
            rows.push((member, answer));
        }
        let (mut hash, mut runner, mut first) = (String::new(), Vec::new(), None);
        if !planned.is_empty() {
            match self.simulate_snippet(&batch_snippet(&planned)) {
                Ok((got_hash, got_runner)) => {
                    hash = got_hash;
                    runner = got_runner;
                    first = rows
                        .iter()
                        .position(|(_, row)| matches!(row, GateRow::Planned { .. }));
                }
                Err(reason) => {
                    for (_, row) in &mut rows {
                        if matches!(row, GateRow::Planned { .. }) {
                            *row = GateRow::Rejected(reason.clone());
                        }
                    }
                }
            }
        }
        self.gate = Some(Gate(rows, hash, runner, first));
    }
    fn gate_member(&mut self, name: &str) -> GateRow {
        let directory = directory_row(&mut *self.transport, "CLAS", name);
        let class = class_row(&mut *self.transport, name);
        let sources = runner_class_includes(&mut *self.transport, name);
        let subc = runner_class_trdir_includes(&mut *self.transport, name);
        let directory = match directory {
            Ok(found) => found,
            Err(reason) => return GateRow::Rejected(reason),
        };
        let class = match class {
            Ok(found) => found,
            Err(reason) => return GateRow::Rejected(reason),
        };
        if class {
            return GateRow::Rejected(format!(
                "CLAS {name} still exists; --remains removes only the remains of a half-deleted \
                 class; delete it without --remains"
            ));
        }
        let (sources, subc) = match (
            includes_of(sources, "REPOSRC", name),
            includes_of(subc, "TRDIR", name),
        ) {
            (Ok(a), Ok(b)) => (a, b),
            (Err(reason), _) | (_, Err(reason)) => return GateRow::Rejected(reason),
        };
        let set: BTreeSet<String> = sources.into_iter().chain(subc).collect();
        let includes: Vec<String> = set.into_iter().collect();
        if !includes.is_empty() {
            return GateRow::Planned { includes };
        }
        if directory {
            return GateRow::HalfDeleted;
        }
        GateRow::NotFound
    }
    fn simulate_snippet(&mut self, text: &str) -> Result<(String, Vec<String>), String> {
        let raw = RawArgs {
            kind: RunKind::Snippet,
            target: "SNIPPET",
            params: &[],
            variant: None,
            alv: None,
            alv_columns: None,
            max_output: None,
        };
        let args = RunArgs::parse(&raw, Some(text))?;
        let hash = sha256_hex(text);
        let nonce = random_nonce();
        let settings = RunSettings {
            connection: &self.env.connection,
            args: &args,
            backend: self.env.backend,
            timeout: self.env.timeout,
            cancel: &self.env.cancel,
            max_output: DEFAULT_MAX_OUTPUT,
            nonce: &nonce,
            now_unix: unix_now(),
        };
        let result = RunCall::new(&settings).simulate(&mut *self.transport);
        let outcome = &result.outcome;
        if outcome.status == Some(Status::SimulatedOk) {
            let mut lines: Vec<String> =
                outcome.stdout.lines().skip(1).map(str::to_owned).collect();
            let extra = outcome
                .stderr
                .lines()
                .filter(|l| !l.is_empty())
                .map(str::to_owned);
            lines.extend(extra);
            return Ok((hash, lines));
        }
        let stderr = outcome.stderr.trim();
        let stdout = outcome.stdout.trim();
        Err(if !stderr.is_empty() {
            stderr.to_owned()
        } else if stdout.is_empty() {
            format!("the snippet simulate ended with exit {}", outcome.exit)
        } else {
            stdout.to_owned()
        })
    }
}

fn includes_of(
    read: Result<Includes, String>,
    table: &str,
    name: &str,
) -> Result<Vec<String>, String> {
    match read {
        Ok(Includes::Found(includes)) => Ok(includes),
        Ok(Includes::Incomplete(_)) => Err(format!(
            "{table} returned the row limit of {} for CLAS {name}; the include list would not be \
             exact",
            Includes::LIMIT
        )),
        Err(reason) => Err(reason),
    }
}

/// The snippet text of one batch: every name is a safe ABAP literal that passed the prefix and
/// suffix check; no variable and no `tadir_devclass`/`corrnumber`, which would ask for a request.
pub fn batch_snippet(planned: &[(String, Vec<String>)]) -> String {
    const CALL: &str = "CALL FUNCTION 'RS_DELETE_PROGRAM'\n  EXPORTING\n    program                    = '{include}'\n    suppress_popup             = 'X'\n    force_delete_used_includes = 'X'\n  EXCEPTIONS\n    enqueue_lock               = 1\n    object_not_found           = 2\n    permission_failure         = 3\n    reject_deletion            = 4\n    OTHERS                     = 5.\nprint( COND string( WHEN sy-subrc = 0 THEN |REMOVED {include}| ELSE |NOT_REMOVED {include}: RS_DELETE_PROGRAM sy-subrc { sy-subrc } message { sy-msgid } { sy-msgno }| ) ).\nCOMMIT WORK.";
    let mut lines: Vec<String> = Vec::new();
    for (_, includes) in planned {
        let includes: BTreeSet<&String> = includes.iter().collect();
        for include in includes {
            lines.push(CALL.replace("{include}", include));
        }
    }
    lines.join("\n") + "\n"
}

impl DeleteBackend for RemainsDelete<'_> {
    fn inspect(&mut self, kind: DeleteKind, name: &str) -> Result<Option<ObjectFacts>, String> {
        Err(format!("{NOT_CLAS} {kind} {name} is not a CLAS row"))
    }
    fn delete(&mut self, _kind: DeleteKind, _name: &str, _tr: Option<&str>) -> DeleteReply {
        DeleteReply::Rejected(NOT_YET.to_owned())
    }
    fn reconcile(&mut self, _kind: DeleteKind, _name: &str) -> Reconcile {
        Reconcile::Failed(NOT_YET.to_owned())
    }
    fn begin(&mut self, rows: &[(DeleteKind, String)], _tr: Option<&str>) -> Result<(), String> {
        self.gate = None;
        self.batch = None;
        self.row_hashes.clear();
        self.members = rows
            .iter()
            .filter(|(kind, name)| {
                *kind == DeleteKind::Clas && !is_self(*kind, name, None) && in_scope(name)
            })
            .map(|(_, name)| name.clone())
            .collect();
        if self.members.len() > MAX_REMAINS_ROWS {
            return Err(format!(
                "--remains takes at most {MAX_REMAINS_ROWS} classes per command; split the batch"
            ));
        }
        Ok(())
    }
    fn plans_in_run(&self, kind: DeleteKind) -> bool {
        kind == DeleteKind::Clas
    }
    /// Keeps a bounded copy of the member hashes only: the plan file has no length limit on a
    /// hash, so a string that is not a digest length becomes the invalid marker `None`.
    fn preflight_hashes(&mut self, rows: &[(DeleteKind, &str, &str)]) {
        for (_, name, hash) in rows {
            if !self.members.iter().any(|member| member == *name) {
                continue;
            }
            self.row_hashes
                .push((hash.len() == HASH_LEN).then(|| (*hash).to_owned()));
        }
    }
    fn plan_row(&mut self, kind: DeleteKind, name: &str, _tr: Option<&str>) -> RowPlan {
        if kind != DeleteKind::Clas {
            return RowPlan::Rejected(format!("{NOT_CLAS} {kind} {name} is not a CLAS row"));
        }
        self.gate_once();
        let Some(Gate(rows, hash, runner, first)) = &self.gate else {
            return RowPlan::Rejected("the --remains gate did not run".to_owned());
        };
        let Some(index) = rows.iter().position(|(member, _)| member == name) else {
            return RowPlan::Rejected(format!(
                "CLAS {name} is not a member of this --remains batch"
            ));
        };
        match &rows[index].1 {
            GateRow::Rejected(reason) => RowPlan::Rejected(reason.clone()),
            GateRow::HalfDeleted => RowPlan::HalfDeleted(HALF_DELETED_TADIR.to_owned()),
            GateRow::NotFound => RowPlan::NotFound,
            GateRow::Planned { includes } => {
                let mut lines: Vec<String> = Vec::new();
                for include in includes {
                    lines.push(format!("WILL REMOVE {include}"));
                }
                if *first == Some(index) {
                    lines.extend(runner.iter().cloned());
                }
                RowPlan::Ready {
                    hash: hash.clone(),
                    tr: None,
                    lines,
                }
            }
        }
    }
    fn delete_planned(
        &mut self,
        kind: DeleteKind,
        name: &str,
        _tr: Option<&str>,
        plan_hash: &str,
    ) -> DeleteReply {
        if kind != DeleteKind::Clas {
            return DeleteReply::Rejected(format!("{NOT_CLAS} {kind} {name} is not a CLAS row"));
        }

        if is_self(kind, name, None) {
            return DeleteReply::Rejected(self_rejection(kind, name));
        }

        if !self.members.iter().any(|member| member == name) {
            return DeleteReply::Rejected(format!(
                "CLAS {name} is not a member of this --remains batch"
            ));
        }

        if self.batch.is_none() {
            self.start_batch(plan_hash);
        }

        let Some(state) = self.batch.as_ref() else {
            return DeleteReply::Rejected("the --remains check did not run".to_owned());
        };
        match state {
            BatchState::RejectedAll(text) => DeleteReply::Rejected(text.clone()),
            BatchState::Checked(hash) if hash != plan_hash => {
                DeleteReply::Rejected(PLAN_CHANGED.to_owned())
            }
            BatchState::Checked(_) => DeleteReply::Rejected(CHECKED_NOT_YET.to_owned()),
        }
    }
}

impl RemainsDelete<'_> {
    /// Runs once per batch on the first member row: the fresh gate, the plan-hash comparison and
    /// the session-opener prerequisite decide the result; nothing after them is sent. The result
    /// is cached because repeating the previews per member row would exceed the batch session
    /// preview budget.
    fn start_batch(&mut self, plan_hash: &str) {
        let members = self.members.clone();
        let mut planned = Vec::new();
        let mut rows = Vec::new();
        for member in &members {
            let answer = self.gate_member(member);
            if let GateRow::Planned { includes } = &answer {
                planned.push((member.clone(), includes.clone()));
            }
            rows.push((member.clone(), answer));
        }
        let rejected = |text: String| BatchState::RejectedAll(text);
        if let Some((member, reason)) = rows.iter().find_map(|(member, row)| match row {
            GateRow::Rejected(reason) => Some((member.clone(), reason.clone())),
            _ => None,
        }) {
            let text =
                format!("the check before the run failed for CLAS {member}: {reason}; nothing ran");
            self.batch = Some(rejected(text));
            return;
        }
        let all_planned = rows
            .iter()
            .all(|(_, row)| matches!(row, GateRow::Planned { .. }));
        let hash = sha256_hex(&batch_snippet(&planned));
        let stored_mismatch = self
            .row_hashes
            .iter()
            .any(|stored| stored.as_deref() != Some(hash.as_str()));
        if !all_planned || hash != plan_hash || stored_mismatch {
            self.batch = Some(rejected(PLAN_CHANGED.to_owned()));
            return;
        }
        if self.open.is_none() {
            self.batch = Some(rejected(
                "--remains needs a session opener; nothing ran".to_owned(),
            ));
            return;
        }
        self.batch = Some(BatchState::Checked(hash));
    }
}
