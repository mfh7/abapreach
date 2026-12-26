//! Write-guard policies from the `policies` block of `connections.json`.
//!
//! The block is one object per guard, so a later guard adds a key instead of a new section:
//! a top-level `policies` sets the value for every server and `servers[].policies` overrides
//! single keys. An unknown guard name or an unknown value stops the run at load time.

use serde::Deserialize;
use std::fmt::Display;
use std::io::{IsTerminal, Write, stderr, stdin};

/// What `foreign_inactive` does when the inactive version belongs to another user.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum ForeignInactive {
    /// Refuse before the lock.
    Reject,
    /// Write anyway and print a warning.
    Allow,
    /// Ask on the terminal; no terminal counts as `reject`.
    Ask,
}

impl ForeignInactive {
    pub fn token(self) -> &'static str {
        match self {
            Self::Reject => "reject",
            Self::Allow => "allow",
            Self::Ask => "ask",
        }
    }
}

impl Display for ForeignInactive {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.token())
    }
}

/// Whether the MCP server may write, and how a write is confirmed.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum McpWrite {
    /// No MCP write tool for this server.
    #[default]
    Off,
    /// A write is confirmed by the human through elicitation.
    Confirm,
    /// A write needs a plan token from a simulation.
    Token,
}

impl McpWrite {
    pub fn token(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Confirm => "confirm",
            Self::Token => "token",
        }
    }
}

impl Display for McpWrite {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.token())
    }
}

/// Whether the CLI may run code (`run`), and how: the setting of the `run` policy.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum RunPolicy {
    /// `run` is refused on the CLI and in MCP, and so is `aunit`.
    Off,
    /// The two-step flow: `run --simulate ... --plan F`, then `run ... --plan F`.
    #[default]
    Plan,
    /// The CLI may run without a plan file. MCP ignores this value.
    Direct,
}

impl RunPolicy {
    pub fn token(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Plan => "plan",
            Self::Direct => "direct",
        }
    }
}

impl Display for RunPolicy {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.token())
    }
}

/// Whether the connection may send repository writes: the setting of the `write` policy.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum WritePolicy {
    /// Every repository write is refused before it leaves the transport.
    Off,
    /// Repository writes go as before.
    #[default]
    On,
}

impl WritePolicy {
    pub fn token(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::On => "on",
        }
    }
}

impl Display for WritePolicy {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.token())
    }
}

/// Whether the MCP server may run code, and how it is confirmed.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum McpRun {
    /// No MCP run tool for this server.
    #[default]
    Off,
    /// Every run is confirmed by the human through elicitation, whatever `mcp_write` says.
    Confirm,
}

impl McpRun {
    pub fn token(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Confirm => "confirm",
        }
    }
}

impl Display for McpRun {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.token())
    }
}

/// Whether MCP may run a code snippet (`mcp_run_snippet`).
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum McpRunSnippet {
    #[default]
    Off,
    On,
}

impl McpRunSnippet {
    pub fn token(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::On => "on",
        }
    }
}

impl Display for McpRunSnippet {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.token())
    }
}

/// The tables `read_table_denied` holds when the key is absent: credential and crypto tables.
pub const DEFAULT_READ_TABLE_DENIED: [&str; 8] = [
    "USR02",
    "USH02",
    "USH02_ARC_TMP",
    "USRPWDHISTORY",
    "RFCDES",
    "RSECTAB",
    "RSECACTB",
    "SSF_PSE_D",
];

/// The effective policies of one connection: every guard has a value, `reject` unless configured.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Policies {
    pub foreign_inactive: ForeignInactive,
    /// Upper-case table names `read-table` refuses; an empty list denies nothing.
    pub read_table_denied: Vec<String>,
    pub mcp_write: McpWrite,
    /// Whether the connection may send repository writes.
    pub write: WritePolicy,
    /// The `run` policy of the CLI; `off` also refuses `run` and `aunit` in MCP.
    pub run: RunPolicy,
    pub mcp_run: McpRun,
    /// Upper-case `TYPE:NAME` entries (`CLAS`, `PROG`, `FUGR`, `FUNC`) MCP may run: exact, no
    /// patterns; `aunit` batches need every object on it. Empty allows none.
    pub mcp_run_allow: Vec<String>,
    pub mcp_run_snippet: McpRunSnippet,
}

impl Default for Policies {
    fn default() -> Self {
        Self {
            foreign_inactive: ForeignInactive::Reject,
            read_table_denied: DEFAULT_READ_TABLE_DENIED
                .iter()
                .map(|table| (*table).to_owned())
                .collect(),
            mcp_write: McpWrite::Off,
            write: WritePolicy::On,
            run: RunPolicy::Plan,
            mcp_run: McpRun::Off,
            mcp_run_allow: Vec::new(),
            mcp_run_snippet: McpRunSnippet::Off,
        }
    }
}

impl Policies {
    /// Whether `TYPE:NAME` is on `mcp_run_allow` (exact type and name, ignoring case). An entry
    /// names one object type: `CLAS:ZX` does not allow `PROG ZX`.
    pub fn is_run_allowed(&self, object_type: &str, name: &str) -> bool {
        let wanted = format!("{}:{}", object_type.trim(), name.trim());

        self.mcp_run_allow
            .iter()
            .any(|allowed| allowed.eq_ignore_ascii_case(&wanted))
    }

    /// Whether `table` is on the deny list, ignoring case.
    pub fn is_read_table_denied(&self, table: &str) -> bool {
        self.read_table_denied
            .iter()
            .any(|denied| denied.eq_ignore_ascii_case(table.trim()))
    }

    /// The default entries the configured deny list does not hold, for the doctor warning.
    pub fn missing_default_denied(&self) -> Vec<&'static str> {
        DEFAULT_READ_TABLE_DENIED
            .iter()
            .copied()
            .filter(|table| !self.is_read_table_denied(table))
            .collect()
    }

    /// The policies the MCP server runs with: `ask` has no terminal there, so it counts as
    /// `reject`, and `run: direct` counts as `plan` (MCP always confirms with the human).
    pub fn for_mcp(&self) -> Self {
        let mut policies = self.clone();

        if policies.foreign_inactive == ForeignInactive::Ask {
            policies.foreign_inactive = ForeignInactive::Reject;
        }

        if policies.run == RunPolicy::Direct {
            policies.run = RunPolicy::Plan;
        }

        policies
    }
}

/// One `policies` object as written in the configuration; an absent key keeps the outer value.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyDocument {
    #[serde(default)]
    foreign_inactive: Option<ForeignInactive>,
    /// `[]` is an explicit empty list; an absent key keeps the outer list.
    #[serde(default)]
    read_table_denied: Option<Vec<String>>,
    #[serde(default)]
    mcp_write: Option<McpWrite>,
    #[serde(default)]
    write: Option<WritePolicy>,
    #[serde(default)]
    run: Option<RunPolicy>,
    #[serde(default)]
    mcp_run: Option<McpRun>,
    /// `[]` is an explicit empty list; an absent key keeps the outer list.
    #[serde(default)]
    mcp_run_allow: Option<Vec<String>>,
    #[serde(default)]
    mcp_run_snippet: Option<McpRunSnippet>,
}

/// The object types an `mcp_run_allow` entry may name.
const RUN_ALLOW_TYPES: [&str; 4] = ["CLAS", "PROG", "FUGR", "FUNC"];

/// One `mcp_run_allow` entry in its stored form: `TYPE:NAME` in upper case. A name without a
/// type, an unknown type or an empty name is an error; the text says what to write.
pub fn parse_run_allow_entry(entry: &str) -> Result<String, String> {
    let entry = entry.trim();
    let form = "write TYPE:NAME with TYPE CLAS, PROG, FUGR or FUNC, for example CLAS:ZCL_TEST";
    let Some((object_type, name)) = entry.split_once(':') else {
        return Err(format!(
            "mcp_run_allow entry {entry:?} has no object type; {form}"
        ));
    };
    let object_type = object_type.trim().to_ascii_uppercase();
    let name = name.trim().to_ascii_uppercase();

    if !RUN_ALLOW_TYPES.contains(&object_type.as_str()) {
        return Err(format!(
            "mcp_run_allow entry {entry:?} has the object type {object_type:?}; {form}"
        ));
    }

    if name.is_empty() {
        return Err(format!("mcp_run_allow entry {entry:?} has no name; {form}"));
    }

    check_run_allow_name(entry, &object_type, &name)?;

    Ok(format!("{object_type}:{name}"))
}

/// The name rule of an `mcp_run_allow` entry: one exact object name, never a pattern. The length
/// is the one of the type (class 30, report 40, function group 26, function module 30); the
/// characters are `A-Z`, `0-9`, `_` and `/` (a namespace), starting with a letter or `/`.
fn check_run_allow_name(entry: &str, object_type: &str, name: &str) -> Result<(), String> {
    let longest = match object_type {
        "CLAS" | "FUNC" => 30,
        "PROG" => 40,
        _ => 26,
    };

    if name.chars().any(|character| "*%?+".contains(character)) {
        return Err(format!(
            "mcp_run_allow entry {entry:?} holds a pattern character; write one exact object name, \
             patterns are not supported"
        ));
    }

    if name.chars().any(char::is_whitespace) {
        return Err(format!(
            "mcp_run_allow entry {entry:?} holds a blank in the name; write one exact object name"
        ));
    }

    if name.len() > longest {
        return Err(format!(
            "mcp_run_allow entry {entry:?} has a name of {} characters; a {object_type} name has at \
             most {longest}",
            name.len()
        ));
    }

    let allowed = name.starts_with(|first: char| first.is_ascii_alphabetic() || first == '/')
        && name.bytes().all(|byte| {
            byte.is_ascii_uppercase() || byte.is_ascii_digit() || b"_/".contains(&byte)
        });

    if !allowed {
        return Err(format!(
            "mcp_run_allow entry {entry:?} has an invalid name; use A-Z, 0-9, _ and / (a \
             namespace), starting with a letter or /"
        ));
    }

    Ok(())
}

impl PolicyDocument {
    /// The first entry of `mcp_run_allow` that is not `TYPE:NAME`, as the load error. An empty
    /// string stays ignored.
    pub fn validate(&self) -> Result<(), String> {
        for entry in self.mcp_run_allow.iter().flatten() {
            if !entry.trim().is_empty() {
                parse_run_allow_entry(entry)?;
            }
        }

        Ok(())
    }

    pub fn apply(&self, outer: &Policies) -> Policies {
        Policies {
            foreign_inactive: self.foreign_inactive.unwrap_or(outer.foreign_inactive),
            read_table_denied: self.read_table_denied.as_ref().map_or_else(
                || outer.read_table_denied.clone(),
                |tables| {
                    tables
                        .iter()
                        .map(|table| table.trim().to_ascii_uppercase())
                        .filter(|table| !table.is_empty())
                        .collect()
                },
            ),
            mcp_write: self.mcp_write.unwrap_or(outer.mcp_write),
            write: self.write.unwrap_or(outer.write),
            run: self.run.unwrap_or(outer.run),
            mcp_run: self.mcp_run.unwrap_or(outer.mcp_run),
            mcp_run_allow: self.mcp_run_allow.as_ref().map_or_else(
                || outer.mcp_run_allow.clone(),
                |names| {
                    // `validate` refused a malformed entry at load; one that gets here anyway
                    // matches nothing.
                    names
                        .iter()
                        .filter_map(|name| parse_run_allow_entry(name).ok())
                        .collect()
                },
            ),
            mcp_run_snippet: self.mcp_run_snippet.unwrap_or(outer.mcp_run_snippet),
        }
    }
}

/// What the version list said about the inactive version of the program.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InactiveVersion<'a> {
    /// There is no inactive version.
    Absent,
    /// The inactive version belongs to this user (SAP reports the author of the version).
    Owned { owner: &'a str },
    /// The version list could not be read, so the state of the inactive version is unknown.
    Unknown { reason: &'a str },
}

/// The summary the `ask` policy shows with its prompt: stdout keeps the diff until the process
/// ends, so without it the user answers with the change still invisible.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Prompt<'a> {
    /// The object the deploy writes.
    pub name: &'a str,
    /// The lines the deploy changes against the active version.
    pub changed: usize,
}

impl Prompt<'_> {
    /// The one line the user answers on, naming the object, the owner and the size of the change.
    fn summary(&self, owner: &str) -> String {
        format!(
            "{}: inactive version of {} would be overwritten ({} lines changed vs active). \
             Overwrite? [y/N] ",
            self.name, owner, self.changed
        )
    }
}

/// What one guard decided: continue the deploy, or refuse it before anything is locked.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Decision {
    /// Continue; the optional line is a `W:` warning for stderr.
    Continue(Option<String>),
    /// Refuse; the reason is printed as `REJECTED: <reason>` with exit 1, without a lock.
    Refuse(String),
}

/// The terminal the `ask` policy prompts on: the prompt goes to stderr, the answer comes from
/// stdin. Tests replace it to answer without a terminal.
pub trait Confirmer {
    /// Whether the prompt can be shown and answered at all.
    fn interactive(&self) -> bool;

    /// Shows `prompt` and reads one answer; only `y` and `yes` count as yes.
    fn confirm(&self, prompt: &str) -> bool;
}

/// The real terminal of the process.
#[derive(Clone, Copy, Debug, Default)]
pub struct Terminal;

impl Confirmer for Terminal {
    fn interactive(&self) -> bool {
        stdin().is_terminal() && stderr().is_terminal()
    }

    fn confirm(&self, prompt: &str) -> bool {
        eprint!("{prompt}");
        let _ = stderr().flush();
        let mut answer = String::new();

        match stdin().read_line(&mut answer) {
            Ok(_) => matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes"),
            Err(_) => false,
        }
    }
}

impl Policies {
    /// The `foreign_inactive` guard: another user's inactive version is overwritten by the next
    /// deploy, so the policy decides whether that happens, and an unreadable version list fails
    /// closed unless the policy is `allow`.
    ///
    /// `prompt` describes the deploy for the `ask` policy and is `None` when the guard runs while
    /// the lock is held: an answer would come with the object locked, so `ask` then refuses like
    /// `reject` instead of prompting.
    pub fn inactive_version(
        &self,
        state: InactiveVersion<'_>,
        user: &str,
        prompt: Option<Prompt<'_>>,
        confirmer: &dyn Confirmer,
    ) -> Decision {
        let policy = self.foreign_inactive;

        match state {
            InactiveVersion::Absent => Decision::Continue(None),
            InactiveVersion::Owned { owner } if same_user(owner, user) => Decision::Continue(None),
            InactiveVersion::Owned { owner } => match policy {
                ForeignInactive::Reject => Decision::Refuse(exists(owner)),
                ForeignInactive::Allow => Decision::Continue(Some(overwrite(owner))),
                ForeignInactive::Ask => ask(owner, prompt, confirmer),
            },
            InactiveVersion::Unknown { reason } => match policy {
                ForeignInactive::Allow => {
                    Decision::Continue(Some(format!("W: {reason}; continuing (policy allow)")))
                }
                policy => Decision::Refuse(format!("{reason} (policy {policy})")),
            },
        }
    }
}

fn exists(owner: &str) -> String {
    format!("inactive version of another user exists: {owner}")
}

fn overwrite(owner: &str) -> String {
    format!("W: overwriting the inactive version of {owner} (policy allow)")
}

fn ask(owner: &str, prompt: Option<Prompt<'_>>, confirmer: &dyn Confirmer) -> Decision {
    let Some(prompt) = prompt else {
        return Decision::Refuse(exists(owner));
    };

    if !confirmer.interactive() {
        return Decision::Refuse(format!("{} (policy ask needs a terminal)", exists(owner)));
    }

    if confirmer.confirm(&prompt.summary(owner)) {
        return Decision::Continue(Some(format!(
            "W: overwriting the inactive version of {owner} (confirmed at the prompt)"
        )));
    }

    Decision::Refuse(format!("{} (declined at the prompt)", exists(owner)))
}

fn same_user(owner: &str, user: &str) -> bool {
    owner.eq_ignore_ascii_case(user)
}
