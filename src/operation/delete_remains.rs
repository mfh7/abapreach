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
use crate::operation::run::{DEFAULT_TIMEOUT_SECS, RunResult, Verdict};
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
enum Answer {
    Clean,
    Remains(String),
    CannotTell(String),
}
struct BatchRun {
    hash: String,
    answers: Vec<Answer>,
    lines: Vec<Vec<String>>,
}
enum BatchState {
    /// The cached rejection of the batch: the check before the run refused it, or the run was
    /// refused before the snippet ran; every member row answers this text and its own lines.
    RejectedAll(String, Vec<Vec<String>>),
    /// The evidence after the run attempt (ran, failed or lost): the read after it decided every
    /// member row.
    AfterRun(BatchRun),
}
pub struct RemainsDelete<'a> {
    transport: &'a mut dyn SadtTransport,
    env: RemainsEnv,
    members: Vec<String>,
    gate: Option<Gate>,
    open: Option<&'a mut Opener<'a>>,
    run: Option<&'a mut (dyn FnMut(&str) -> RunResult + 'a)>,
    batch: Option<BatchState>,
    row_hashes: Vec<Option<String>>,
    pending_lines: Vec<String>,
}

impl<'a> RemainsDelete<'a> {
    pub fn new(transport: &'a mut dyn SadtTransport, env: RemainsEnv) -> Self {
        Self {
            transport,
            env,
            members: Vec::new(),
            gate: None,
            open: None,
            run: None,
            batch: None,
            row_hashes: Vec::new(),
            pending_lines: Vec::new(),
        }
    }
    /// The opener the run cycle and the read after the run use.
    pub fn with_open(mut self, open: &'a mut Opener<'a>) -> Self {
        self.open = Some(open);
        self
    }
    /// Replaces only the run step with a fake from the snippet text to its result.
    pub fn with_run(mut self, run: &'a mut (dyn FnMut(&str) -> RunResult + 'a)) -> Self {
        self.run = Some(run);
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
/// suffix check; no `tadir_devclass`/`corrnumber`, which would ask for a request. The package of
/// each class is read at run time, so the gate needs no extra preview.
pub fn batch_snippet(planned: &[(String, Vec<String>)]) -> String {
    const CALL: &str = "CALL FUNCTION 'RS_DELETE_PROGRAM'\n  EXPORTING\n    program                    = '{include}'\n    suppress_popup             = 'X'\n    force_delete_used_includes = 'X'\n  EXCEPTIONS\n    enqueue_lock               = 1\n    object_not_found           = 2\n    permission_failure         = 3\n    reject_deletion            = 4\n    OTHERS                     = 5.\nlv_rc = sy-subrc.\nprint( COND string( WHEN sy-subrc = 0 THEN |REMOVED {include}| ELSE |NOT_REMOVED {include}: RS_DELETE_PROGRAM sy-subrc { sy-subrc } message { sy-msgid } { sy-msgno }| ) ).\nCOMMIT WORK.\nIF lv_rc = 2.\nDELETE REPORT '{include}' STATE 'I'.\nlv_rc = sy-subrc.\nprint( COND string( WHEN lv_rc = 0 THEN |REMOVED {include}: inactive version| ELSE |NOT_REMOVED {include}: DELETE REPORT STATE I sy-subrc { lv_rc }| ) ).\nIF lv_rc <> 0.\nlv_left = abap_true.\nENDIF.\nCOMMIT WORK.\nELSEIF lv_rc <> 0.\nlv_left = abap_true.\nENDIF.";
    const TADIR: &str = "CLEAR lv_devclass.\nSELECT SINGLE devclass FROM tadir INTO lv_devclass WHERE pgmid = 'R3TR' AND object = 'CLAS' AND obj_name = '{name}' AND delflag <> 'X'.\nIF lv_left = abap_false AND sy-subrc = 0 AND lv_devclass = '$TMP'.\nCALL FUNCTION 'TR_TADIR_INTERFACE'\n  EXPORTING\n    wi_delete_tadir_entry = 'X'\n    wi_tadir_pgmid        = 'R3TR'\n    wi_tadir_object       = 'CLAS'\n    wi_tadir_obj_name     = '{name}'\n    wi_test_modus         = ' '\n  EXCEPTIONS\n    OTHERS                = 1.\nprint( COND string( WHEN sy-subrc = 0 THEN |REMOVED {name}: TADIR entry| ELSE |NOT_REMOVED {name}: TR_TADIR_INTERFACE sy-subrc { sy-subrc }| ) ).\nCOMMIT WORK.\nENDIF.";
    let mut lines: Vec<String> = vec![
        "DATA lv_rc TYPE sy-subrc.".to_owned(),
        "DATA lv_devclass TYPE tadir-devclass.".to_owned(),
        "DATA lv_left TYPE abap_bool.".to_owned(),
    ];
    for (name, includes) in planned {
        lines.push("CLEAR lv_left.".to_owned());
        let includes: BTreeSet<&String> = includes.iter().collect();
        for include in includes {
            lines.push(CALL.replace("{include}", include));
        }
        lines.push(TADIR.replace("{name}", name));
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
        self.pending_lines.clear();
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
    fn half_deleted(&mut self, kind: DeleteKind, name: &str) -> Result<Option<String>, String> {
        if kind != DeleteKind::Clas {
            return Ok(None);
        }
        let Some(index) = self.members.iter().position(|member| member == name) else {
            return Ok(None);
        };
        match self.batch.as_ref() {
            Some(BatchState::AfterRun(run)) => match &run.answers[index] {
                Answer::Clean => Ok(None),
                Answer::Remains(remains) => Ok(Some(remains.clone())),
                Answer::CannotTell(reason) => Err(reason.clone()),
            },
            _ => Ok(None),
        }
    }
    fn delete_planned(
        &mut self,
        kind: DeleteKind,
        name: &str,
        _tr: Option<&str>,
        plan_hash: &str,
    ) -> DeleteReply {
        self.pending_lines.clear();

        if kind != DeleteKind::Clas {
            return DeleteReply::Rejected(format!("{NOT_CLAS} {kind} {name} is not a CLAS row"));
        }

        if is_self(kind, name, None) {
            return DeleteReply::Rejected(self_rejection(kind, name));
        }

        let Some(index) = self.members.iter().position(|member| member == name) else {
            return DeleteReply::Rejected(format!(
                "CLAS {name} is not a member of this --remains batch"
            ));
        };

        if self.batch.is_none() {
            self.start_batch(plan_hash);
        }

        let state = self.batch.as_ref().expect("batch state after start_batch");
        let (reply, lines) = match state {
            BatchState::RejectedAll(text, lines) => {
                (DeleteReply::Rejected(text.clone()), lines[index].clone())
            }
            BatchState::AfterRun(run) if run.hash != plan_hash => {
                (DeleteReply::Rejected(PLAN_CHANGED.to_owned()), Vec::new())
            }
            BatchState::AfterRun(run) => match &run.answers[index] {
                Answer::Clean | Answer::Remains(_) => {
                    (DeleteReply::Deleted, run.lines[index].clone())
                }
                Answer::CannotTell(reason) => (
                    DeleteReply::Partial(reason.clone()),
                    run.lines[index].clone(),
                ),
            },
        };
        self.pending_lines = lines;
        reply
    }
    /// What the backend printed for the row it handled last (taken once): printed after the row
    /// header and before the plan lines or the status.
    fn take_lines(&mut self) -> Vec<String> {
        std::mem::take(&mut self.pending_lines)
    }
}

impl RemainsDelete<'_> {
    /// Runs once per batch: the fresh gate and hash check guard the single snippet run, and the
    /// read after it answers every member row, so later rows send nothing.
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
        let rejected =
            |text: String| BatchState::RejectedAll(text, vec![Vec::new(); members.len()]);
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
        let snippet = batch_snippet(&planned);
        let hash = sha256_hex(&snippet);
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
        let result = self.run_snippet(&snippet);
        let mut lines = distribute_lines(&members, &planned, &result);
        let verdict = match result.verdict {
            None | Some(Verdict::Refused) => {
                self.batch = Some(BatchState::RejectedAll(run_text(&result), lines));
                return;
            }
            Some(verdict) => verdict,
        };
        if matches!(verdict, Verdict::Failed | Verdict::Unknown) {
            let note = format!(
                "W: the snippet run ended {}; the answer comes from the read after the run",
                verdict.token()
            );
            for member_lines in &mut lines {
                member_lines.push(note.clone());
            }
        }
        let answers = self.read_after_run(&members, verdict);
        self.batch = Some(BatchState::AfterRun(BatchRun {
            hash,
            answers,
            lines,
        }));
    }
    fn run_snippet(&mut self, text: &str) -> RunResult {
        if let Some(run) = self.run.as_mut() {
            return run(text);
        }
        let raw = RawArgs {
            kind: RunKind::Snippet,
            target: "SNIPPET",
            params: &[],
            variant: None,
            alv: None,
            alv_columns: None,
            max_output: None,
        };
        let args = match RunArgs::parse(&raw, Some(text)) {
            Ok(args) => args,
            Err(reason) => return RunResult::stopped(reason),
        };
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
        let Some(open) = self.open.as_deref_mut() else {
            return RunResult::stopped("the batch has no session opener");
        };
        RunCall::new(&settings).execute(&mut *self.transport, None, open)
    }
    fn read_after_run(&mut self, members: &[String], verdict: Verdict) -> Vec<Answer> {
        let list = members
            .iter()
            .map(|member| format!("CLAS {member}"))
            .collect::<Vec<_>>()
            .join(", ");
        let text_of = |member: &str, reason: &str| {
            format!(
                "the read after the run failed for CLAS {member}: {reason}; the run verdict was {}; \
                 the batch members were {list}",
                verdict.token()
            )
        };
        let cannot = |reason: &str| -> Vec<Answer> {
            members
                .iter()
                .map(|member| Answer::CannotTell(text_of(member, reason)))
                .collect()
        };
        let Some(open) = self.open.as_deref_mut() else {
            return cannot("no session opener");
        };
        let mut session = match open() {
            Ok(session) => session,
            Err(error) => return cannot(&format!("cannot open a new session: {error}")),
        };
        let mut answers = Vec::with_capacity(members.len());
        let mut stopped: Option<String> = None;
        for member in members {
            let read = match &stopped {
                Some(reason) => Err(reason.clone()),
                None => read_member(&mut *session, member),
            };
            match read {
                Ok(answer) => answers.push(answer),
                Err(reason) => {
                    answers.push(Answer::CannotTell(text_of(member, &reason)));
                    stopped = Some(reason);
                }
            }
        }
        let _ = session.close();
        answers
    }
}

fn run_text(result: &RunResult) -> String {
    let stderr = result.outcome.stderr.trim();
    let stdout = result.outcome.stdout.trim();
    if !stderr.is_empty() {
        stderr.to_owned()
    } else if stdout.is_empty() {
        format!("the snippet run ended with exit {}", result.outcome.exit)
    } else {
        stdout.to_owned()
    }
}

fn distribute_lines(
    members: &[String],
    planned: &[(String, Vec<String>)],
    result: &RunResult,
) -> Vec<Vec<String>> {
    let mut lines: Vec<Vec<String>> = vec![Vec::new(); members.len()];
    for line in result.outcome.stdout.lines() {
        let named = line
            .strip_prefix("REMOVED ")
            .or_else(|| line.strip_prefix("NOT_REMOVED "))
            .map(|rest| rest.split(':').next().unwrap_or(rest));
        let index = named
            .and_then(|name| {
                planned
                    .iter()
                    .position(|(_, includes)| includes.iter().any(|include| include == name))
                    .or_else(|| members.iter().position(|member| member == name))
            })
            .unwrap_or(0);
        lines[index].push(line.to_owned());
    }
    for line in result
        .outcome
        .stderr
        .lines()
        .filter(|line| !line.is_empty())
    {
        lines[0].push(line.to_owned());
    }
    lines
}

fn read_member(transport: &mut dyn SadtTransport, name: &str) -> Result<Answer, String> {
    let tadir = directory_row(transport, "CLAS", name)?;
    let class = class_row(transport, name)?;
    let (sources, sources_incomplete) =
        after_includes(runner_class_includes(transport, name), "REPOSRC", name)?;
    let (subc, subc_incomplete) =
        after_includes(runner_class_trdir_includes(transport, name), "TRDIR", name)?;
    let names: Vec<String> = sources
        .into_iter()
        .chain(subc)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut parts = Vec::new();
    if tadir {
        parts.push("object directory entry (TADIR)".to_owned());
    }
    if class {
        parts.push("class definition row (SEOCLASS)".to_owned());
    }
    if !names.is_empty() {
        let count = if sources_incomplete || subc_incomplete {
            format!("{} or more", names.len())
        } else {
            names.len().to_string()
        };
        parts.push(format!(
            "{count} class-pool includes ({})",
            include_list(&names)
        ));
    }
    Ok(if parts.is_empty() {
        Answer::Clean
    } else {
        Answer::Remains(parts.join(" and "))
    })
}

fn after_includes(
    read: Result<Includes, String>,
    table: &str,
    name: &str,
) -> Result<(Vec<String>, bool), String> {
    match read {
        Ok(Includes::Found(names)) => Ok((names, false)),
        Ok(Includes::Incomplete(names)) if names.is_empty() => Err(format!(
            "{table} returned the row limit of {} for CLAS {name}; the include list would not be \
             exact",
            Includes::LIMIT
        )),
        Ok(Includes::Incomplete(names)) => Ok((names, true)),
        Err(reason) => Err(reason),
    }
}

/// Mirrors `include_list` of the ADT delete backend so both remains lines show the same names.
fn include_list(names: &[String]) -> String {
    let shown = names.iter().take(8).cloned().collect::<Vec<_>>().join(", ");
    if names.len() > 8 {
        format!("{shown}, ...")
    } else {
        shown
    }
}
