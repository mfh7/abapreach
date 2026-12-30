use crate::extension::{ExtensionKind, ExtensionOptions, Registry, Verbs};
use crate::operation::activate::ActivateTarget;
use crate::operation::aunit::AunitKind;
use crate::operation::dumps::{DEFAULT_ROWS as DUMPS_ROWS, ROWS as DUMPS_RANGE};
use crate::operation::payload::Kind;
use crate::operation::search::{DEFAULT_MAX, MAX_RESULTS};
use crate::operation::where_used::{
    DEFAULT_MAX as WHERE_USED_MAX, MAX_RESULTS as WHERE_USED_RESULTS,
};
use crate::transport::rfc::MAX_CALL_ROWS;
use clap::builder::{PossibleValue, PossibleValuesParser, TypedValueParser};
use clap::{Arg, ArgMatches, CommandFactory, FromArgMatches, Parser, Subcommand, ValueEnum};
use std::path::PathBuf;
use std::str::FromStr;

#[derive(Debug, Parser)]
#[command(name = "abapreach", version)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Reads one object (source, XML or text pool) into a file
    #[command(
        after_help = "DTEL, DOMA, TABL, TTYP and TEXT are read over RFC without a temporary class \
                      when the connection has RFC, --backend is not adt and the reader is \
                      available. They use a temporary class that the command creates in $TMP and \
                      deletes again when the connection has no RFC, --backend is adt or the reader \
                      is unavailable, unless --no-write or write: off refuses it. A refused RFC \
                      logon ends the read, and so does a failed lookup of the program of a TEXT \
                      pool. TRAN is read by data preview and uses the class only when the preview \
                      is refused."
    )]
    Read {
        #[arg(value_parser = read_type::<ObjectKind>())]
        kind: TypeArg<ObjectKind>,
        name: String,
        out: PathBuf,

        #[arg(long)]
        force: bool,

        #[arg(long)]
        include: Option<IncludeKind>,

        #[arg(long)]
        fugr: Option<String>,

        #[arg(long)]
        lines: Option<LineRange>,

        /// The main program of a `PROG` include, as `INCLUDE <NAME>.` names it.
        #[arg(long)]
        main: Option<String>,

        /// A `TEXT` read only: the owner of the pool when several objects share the name.
        #[arg(long)]
        owner: Option<Owner>,

        /// PROG, FUNC, CLAS and INTF: reads this version from the `versions` list (five digits)
        /// instead of the active source; 99999 is the inactive version
        #[arg(long, value_parser = version_id)]
        version: Option<String>,

        /// With `--version`: also prints a unified diff from that version to the active source;
        /// OUT still gets the version
        #[arg(long, requires = "version")]
        diff: bool,

        #[arg(long)]
        backend: Option<Backend>,

        #[arg(long)]
        conn: String,

        /// Refuses a read that would create an object in SAP (DTEL, DOMA, TABL, TTYP, TRAN, TEXT
        /// and extension types); DTEL, DOMA, TABL, TTYP and TEXT only when the connection has no
        /// RFC, --backend is adt or the RFC reader is unavailable, TRAN only when its data
        /// preview is refused
        #[arg(long)]
        no_write: bool,
    },
    /// Writes a file to one existing object; `--simulate` checks it and saves nothing
    #[command(after_help = "TRAN has no deploy; use create or delete.")]
    Deploy {
        #[arg(value_parser = extended_type::<ObjectKind>(&READ_RUNNER_KINDS, Vec::new(), &SIDE_TOKENS))]
        kind: TypeArg<ObjectKind>,
        name: String,
        file: PathBuf,

        /// PROG, FUNC, CLAS and INTF: runs the SAP syntax check (errors and warnings) on the file
        /// and saves nothing; the object must exist. No check runs when the file equals the live
        /// source, or when SAP reports the check of a `PROG` include at its first activation under
        /// `--main` as not processed; that case gives a warning, not a rejection. For DTEL, DOMA,
        /// TABL, TTYP and TEXT a simulate still creates and deletes a temporary class in $TMP.
        /// For MSAG a simulate compares the file with the live class, reads T100, T100U and DOKIL,
        /// saves nothing and makes no temporary class.
        #[arg(long)]
        simulate: bool,

        /// 64 hex digits: the `hash` line that `read` prints, not the sha256 of a file
        #[arg(long)]
        base: Option<String>,

        #[arg(long)]
        tr: Option<String>,

        #[arg(long)]
        backend: Option<Backend>,

        #[arg(long)]
        include: Option<IncludeKind>,

        #[arg(long)]
        create_include: bool,

        #[arg(long)]
        fugr: Option<String>,

        /// The main program of a `PROG` include, as `INCLUDE <NAME>.` names it.
        #[arg(long)]
        main: Option<String>,

        /// A `TEXT` deploy only: the owner of the pool when several objects share the name.
        #[arg(long)]
        owner: Option<Owner>,

        #[arg(long)]
        conn: String,
    },
    /// Creates one object; a `PROG` create with a FILE then simulates a deploy of that file
    Create {
        #[arg(value_parser = create_type::<CreateKind>())]
        kind: TypeArg<CreateKind>,
        /// Every kind but `TR`: the name of the object; `TR` (a transport request) has none.
        #[arg(required_if_eq_any = NAME_REQUIRED)]
        name: Option<String>,

        /// A `PROG` create: the source a simulate deploy checks after `CREATE: ACTIVE`. DTEL, DOMA, TABL, TTYP and TEXT: the XML file; for TEXT the shape `read TEXT` writes.
        file: Option<PathBuf>,

        /// Required except for DTEL, DOMA, TABL and TTYP, whose description is in the XML file, and for TEXT, which takes none.
        #[arg(long, required_if_eq_any = TEXT_REQUIRED)]
        text: Option<String>,

        /// Required for MSAG, which has no default package.
        #[arg(long)]
        package: Option<String>,

        /// A `TR` create only: a customizing request (W) instead of a workbench request (K).
        #[arg(long)]
        customizing: bool,

        #[arg(long)]
        fugr: Option<String>,

        /// A `TRAN` create only: the report the transaction starts.
        #[arg(long)]
        prog: Option<String>,

        /// A `PROG` create only: `1` for a program (the default) or `I` for an include.
        #[arg(long)]
        subc: Option<Subc>,

        #[arg(long)]
        tr: Option<String>,

        /// For DTEL, DOMA, TABL, TTYP, TRAN and TEXT a simulate still creates and deletes a
        /// temporary class in $TMP.
        #[arg(long)]
        simulate: bool,

        #[arg(long)]
        backend: Option<Backend>,

        /// A `TEXT` create only: the owner of the pool when several objects share the name.
        #[arg(long)]
        owner: Option<Owner>,

        #[arg(long)]
        conn: String,
    },
    /// Syntax-checks every abapGit source file below a directory on the server, saving nothing
    #[command(
        after_help = "One line per file (OK, ERROR after its E/W lines, SKIPPED, UNCHECKED), then \
                      SUMMARY. Exit 0: no error and nothing unchecked; 1: a syntax error; 2: a \
                      refusal, or files left unchecked without an error."
    )]
    Check {
        /// Every *.abap file below it; hidden directories are skipped
        dir: PathBuf,

        /// A file of '<path>.abap <KIND> <NAME> [<include>]' lines that says what files are
        #[arg(long, value_name = "FILE")]
        map: Option<PathBuf>,

        #[arg(long)]
        backend: Option<Backend>,

        #[arg(long)]
        conn: String,
    },
    /// Exports the sources of one package into DIR/<package>, with its DDIC objects and text pools
    #[command(
        after_help = "DDIC objects and text pools are read over RFC without a temporary class when the connection has RFC, --backend is not adt and the reader is available; they are SKIPPED otherwise. --runner reads them through one temporary class in $TMP, which it creates and removes. Function group includes are not exported."
    )]
    Export {
        /// The package to export
        #[arg(long)]
        package: String,

        /// The directory that receives the package folder
        dir: PathBuf,

        #[arg(long)]
        force: bool,

        /// Leaves text pools out of the export
        #[arg(long)]
        no_text: bool,

        /// Reads DDIC objects and text pools through one temporary class in $TMP, which it creates and removes
        #[arg(long)]
        runner: bool,

        #[arg(long)]
        backend: Option<Backend>,

        #[arg(long)]
        conn: String,
    },
    /// Compares a package export folder with the live system, with its DDIC objects and text pools
    #[command(
        after_help = "DDIC objects and text pools are read over RFC without a temporary class when the connection has RFC, --backend is not adt and the reader is available; they are UNCHECKED otherwise. --runner reads them through one temporary class in $TMP, which it creates and removes. Function group includes are not exported."
    )]
    Drift {
        /// The export folder of one package
        dir: PathBuf,

        /// Writes the live source into each file whose object changed only in SAP
        #[arg(long)]
        pull: bool,

        /// Reads DDIC objects and text pools through one temporary class in $TMP, which it creates and removes
        #[arg(long)]
        runner: bool,

        #[arg(long)]
        backend: Option<Backend>,

        #[arg(long)]
        conn: String,
    },
    /// Reads rows of one table through the ADT data preview.
    ReadTable {
        table: String,

        #[arg(long, value_delimiter = ',')]
        fields: Vec<String>,

        #[arg(long = "where")]
        where_clause: Option<String>,

        /// 1 to 5000; the data preview of the 740 release stops there.
        #[arg(long, default_value_t = 100, value_parser = clap::value_parser!(u32).range(1..=5000))]
        rows: u32,

        #[arg(long)]
        backend: Option<Backend>,

        #[arg(long)]
        conn: String,
    },
    /// Runs one read-only SELECT with joins through the ADT freestyle data preview.
    Sql {
        /// The statement, as one argument; or use `--file`.
        #[arg(required_unless_present = "file", conflicts_with = "file")]
        query: Option<String>,

        /// A file that holds the statement.
        #[arg(long)]
        file: Option<PathBuf>,

        /// 1 to 5000; the data preview of the 740 release stops there.
        #[arg(long, default_value_t = 100, value_parser = clap::value_parser!(u32).range(1..=5000))]
        rows: u32,

        #[arg(long)]
        backend: Option<Backend>,

        #[arg(long)]
        conn: String,
    },
    /// Finds objects by name pattern through the ADT object search
    Search {
        /// The name or a pattern: `*` is the only wildcard, and a pattern without one names exactly
        /// one object
        pattern: String,

        /// One object type: PROG, FUNC, FUGR, CLAS, INTF, DTEL, DOMA, TABL (transparent tables),
        /// TTYP, TRAN, DDLS or MSAG
        #[arg(long = "type", value_name = "TYPE")]
        object_type: Option<String>,

        /// 1 to 1000 results
        #[arg(long, default_value_t = DEFAULT_MAX, value_parser = clap::value_parser!(u32).range(i64::from(*MAX_RESULTS.start())..=i64::from(*MAX_RESULTS.end())))]
        max: u32,

        #[arg(long)]
        backend: Option<Backend>,

        #[arg(long)]
        conn: String,
    },
    /// Lists the version history of an object in the order SAP sends it (newest first on every
    /// tested release)
    Versions {
        kind: ObjectKind,
        name: String,

        #[arg(long)]
        include: Option<IncludeKind>,

        /// The function group of a FUNC, checked against the group the search answers
        #[arg(long)]
        fugr: Option<String>,

        #[arg(long)]
        backend: Option<Backend>,

        #[arg(long)]
        conn: String,
    },
    /// Lists the ST22 short dumps from table SNAP, newest first, one line each
    Dumps {
        /// List the dumps from this day on, written YYYYMMDD; without it the last 7 days and one more day for the time zone
        #[arg(long)]
        date: Option<String>,

        /// List the dumps of this user; without it the dumps of the logon user
        #[arg(long)]
        user: Option<String>,

        /// List the dumps of every user, as ST22 does; not with --user
        #[arg(long)]
        all: bool,

        /// 1 to 1000
        #[arg(long, default_value_t = DUMPS_ROWS, value_parser = clap::value_parser!(u32).range(i64::from(*DUMPS_RANGE.start())..=i64::from(*DUMPS_RANGE.end())))]
        rows: u32,

        /// Release 7.50 refuses SNAP in the data preview; there `rfc` reads it through RFC_READ_TABLE
        #[arg(long)]
        backend: Option<Backend>,

        #[arg(long)]
        conn: String,
    },
    /// Shows one short dump: error, program, include, line, user, client, short text and source
    Dump {
        /// The id `dumps` prints: DATUM/UZEIT/AHOST/UNAME/MODNO
        id: String,

        /// Show the dump of another user
        #[arg(long)]
        all: bool,

        /// Release 7.50 refuses SNAP in the data preview; there `rfc` reads it through RFC_READ_TABLE
        #[arg(long)]
        backend: Option<Backend>,

        #[arg(long)]
        conn: String,
    },
    /// Lists the objects that use one object, through ADT or the standard cross-reference tables
    WhereUsed {
        /// PROG, FUNC, FUGR, CLAS, INTF, DTEL, DOMA, TABL, TTYP or MSAG
        #[arg(value_name = "TYPE")]
        object_type: String,

        /// The object name
        name: String,

        /// MSAG only, 3 digits: on 758 a class-level search mostly lists who names the class, not every message use; use --message for one message
        #[arg(long)]
        message: Option<String>,

        /// 1 to 5000 objects
        #[arg(long, default_value_t = WHERE_USED_MAX, value_parser = clap::value_parser!(u32).range(i64::from(*WHERE_USED_RESULTS.start())..=i64::from(*WHERE_USED_RESULTS.end())))]
        max: u32,

        #[arg(long)]
        backend: Option<Backend>,

        #[arg(long)]
        conn: String,
    },
    /// Shows the request and the log steps of one transport request, from the connected system
    /// only.
    #[command(
        after_help = "Reads the log through a temporary class that the command creates in $TMP \
                      and deletes again."
    )]
    TransportLog {
        /// The transport request number, for example DEVK900001
        trkorr: String,
        #[arg(long)]
        backend: Option<Backend>,
        #[arg(long)]
        conn: String,
    },
    /// Runs the read-only transport gate of one request: conflicts, keys and inactive objects,
    /// then ATC and ABAP Unit unless skipped. Policy `run: off` and a productive client refuse
    /// the runs; both skip flags give a pure read.
    #[command(
        after_help = "ATC and ABAP Unit run on the same backend unless --no-atc or --no-aunit \
                      skips them; both skip flags give a pure read. Policy `run: off` or a \
                      productive client refuses any run, never the pure read. --variant is for \
                      ATC only and conflicts with --no-atc."
    )]
    Gate {
        /// The transport request number, for example DEVK900001
        trkorr: String,

        /// Skips ATC; ATC and ABAP Unit run unless skipped, refused by `run: off` or a productive
        /// client; both skip flags give a pure read
        #[arg(long)]
        no_atc: bool,

        /// Skips ABAP Unit; ATC and ABAP Unit run unless skipped, refused by `run: off` or a
        /// productive client; both skip flags give a pure read
        #[arg(long)]
        no_aunit: bool,

        /// The ATC check variant; the system check variant from the ATC customizing when omitted
        #[arg(long, conflicts_with = "no_atc")]
        variant: Option<String>,

        #[arg(long)]
        backend: Option<Backend>,

        #[arg(long)]
        conn: String,
    },
    /// Lists the logon user's own SAP lock entries (SM12); needs an RFC connection
    Locks {
        /// Keeps the entries whose lock argument contains the text, ASCII case-insensitive
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        conn: String,
    },
    /// Removes own lock entries that match a name; needs RFC for `--simulate`
    Unlock {
        /// The lock argument text to match, ASCII case-insensitive; must not be blank
        #[arg(long)]
        name: String,

        /// Writes the plan file and removes nothing
        #[arg(long)]
        simulate: bool,

        /// The plan file that `--simulate` writes
        #[arg(long)]
        plan: PathBuf,

        #[arg(long)]
        conn: String,
    },
    /// Shows the inactive entry, the last change and the lock holders of one object; it reads only
    /// and cannot prove that a run has finished
    Status {
        kind: crate::operation::status::Kind,
        name: String,
        #[arg(long)]
        backend: Option<Backend>,
        #[arg(long)]
        conn: String,
    },
    /// Prints the field list of a table or structure
    Fields {
        /// The table or structure name
        name: String,
        #[arg(long)]
        backend: Option<Backend>,
        #[arg(long)]
        conn: String,
    },
    /// Deletes objects from a plan written by `--simulate`.
    Delete {
        /// `MSAG` rows take a command of their own, with no other type
        #[arg(required = true, value_name = "TYPE:NAME")]
        targets: Vec<DeleteTarget>,

        /// For DTEL, DOMA, TABL, TTYP, TRAN and TEXT a simulate still creates and deletes a
        /// temporary class in $TMP.
        #[arg(long)]
        simulate: bool,

        #[arg(long)]
        tr: Option<String>,

        #[arg(long)]
        plan: PathBuf,

        /// `TEXT` rows only: the owner of each pool when several objects share a name.
        #[arg(long)]
        owner: Option<Owner>,

        /// `CLAS` and `PROG` rows only, one kind per command: removes the remains of a
        /// half-deleted class or program, including a program that has no object directory entry
        #[arg(long)]
        remains: bool,

        #[arg(long)]
        backend: Option<Backend>,

        #[arg(long)]
        conn: String,
    },
    /// Lists the inactive objects of the logon user, one `<ADT type> <name> <user>` line each.
    Inactive {
        /// Every user's entries instead of the logon user's own.
        #[arg(long)]
        all: bool,

        #[arg(long)]
        backend: Option<Backend>,

        #[arg(long)]
        conn: String,
    },
    /// Activates own inactive Z/Y objects, named as `inactive` prints them.
    #[command(
        after_help = "Accepted types: PROG/P, PROG/I (with its main program), CLAS/OC, INTF/OI, \
                      FUGR/FF. --simulate checks every rule and activates nothing."
    )]
    Activate {
        #[arg(required = true, value_name = "TYPE/SUBTYPE:NAME")]
        objects: Vec<ActivateTarget>,

        #[arg(long)]
        simulate: bool,

        #[arg(long)]
        backend: Option<Backend>,

        #[arg(long)]
        conn: String,
    },
    /// Runs ABAP Unit (harmless tests, every duration) of an object, a package or a request.
    #[command(
        after_help = "Test code runs on the SAP system. Z and Y objects only. A productive client \
                      is refused. Policy `run: off` refuses the command."
    )]
    Aunit {
        #[arg(requires = "name")]
        kind: Option<AunitKind>,

        #[arg(requires = "kind")]
        name: Option<String>,

        /// Every program, class and function group of the package.
        #[arg(long, conflicts_with_all = ["kind", "tr"])]
        package: Option<String>,

        /// Every program, class and function group of the request and its tasks.
        #[arg(long, conflicts_with_all = ["kind", "package"])]
        tr: Option<String>,

        #[arg(long)]
        backend: Option<Backend>,

        #[arg(long)]
        conn: String,
    },
    /// Runs the ABAP Test Cockpit (ATC) checks of an object, a package or a request.
    #[command(
        after_help = "Z and Y objects only. A productive client is refused. Policy `run: off` \
                      refuses the command."
    )]
    Atc {
        #[arg(requires = "name")]
        kind: Option<AunitKind>,

        #[arg(requires = "kind")]
        name: Option<String>,

        /// Every program, class and function group of the package.
        #[arg(long, conflicts_with_all = ["kind", "tr"])]
        package: Option<String>,

        /// Every program, class and function group of the request and its tasks.
        #[arg(long, conflicts_with_all = ["kind", "package"])]
        tr: Option<String>,

        /// The ATC check variant; the system check variant from the ATC customizing when omitted.
        #[arg(long)]
        variant: Option<String>,

        #[arg(long)]
        backend: Option<Backend>,

        #[arg(long)]
        conn: String,
    },
    /// Runs a class, a report or a snippet with the authorizations of the logon user.
    #[command(
        after_help = "CLAS runs a class that implements IF_OO_ADT_CLASSRUN. run is not a dry run: data the code writes stays written. --simulate only \
                      reads and writes the plan file; it never executes anything. Without \
                      --simulate the run needs the plan file of its simulate unless the \
                      connection policy run is direct."
    )]
    Run {
        #[arg(value_enum)]
        kind: RunKind,

        /// The class or report name; for SNIPPET the file with the ABAP statements.
        target: String,

        /// Reads the facts the plan binds and writes the plan file; nothing is executed.
        #[arg(long)]
        simulate: bool,

        /// The plan file: written by --simulate, required by the run unless the policy is direct.
        #[arg(long)]
        plan: Option<PathBuf>,

        /// PROG only: a parameter or single-value select-option of the report (repeatable).
        #[arg(long = "param", value_name = "NAME=VALUE")]
        params: Vec<String>,

        /// PROG only: the selection variant of the report.
        #[arg(long)]
        variant: Option<String>,

        /// PROG only: capture an ALV grid the report shows (default on).
        #[arg(long)]
        alv: Option<AlvMode>,

        /// PROG only: print the columns the grid shows, or every column of its table.
        #[arg(long)]
        alv_columns: Option<AlvColumns>,

        /// Allow a standard class or report; without it only Z and Y names run.
        #[arg(long)]
        allow_standard: bool,

        /// Seconds the run POST may take over ADT HTTP (default 600, at most 3600); refused on RFC.
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=3600))]
        timeout: Option<u32>,

        /// PROG and SNIPPET: the most output bytes the run prints (default 6 MiB).
        #[arg(long, value_parser = clap::value_parser!(u64).range(1..=6_291_456))]
        max_output: Option<u64>,

        #[arg(long)]
        backend: Option<Backend>,

        #[arg(long)]
        conn: String,
    },
    /// Calls a remote-enabled function module once; needs an RFC connection
    #[command(
        after_help = "On a connection with write: off the call asks before it runs and needs a \
                      terminal. --describe and --simulate do not ask."
    )]
    Call {
        kind: crate::operation::call::Kind,
        name: String,

        /// Prints the parameter lines of the module without calling it
        #[arg(long, conflicts_with = "simulate")]
        describe: bool,

        /// Checks the arguments and the active source and writes the plan file; calls no module
        #[arg(long, conflicts_with = "describe")]
        simulate: bool,

        /// The JSON arguments file checked against the module; without it the arguments are {}
        #[arg(long, conflicts_with = "describe")]
        args: Option<PathBuf>,

        /// The plan file: --simulate writes it, the call reads it; needed when policy run is plan
        #[arg(long, conflicts_with = "describe")]
        plan: Option<PathBuf>,

        /// 1 to 100000
        #[arg(
            long,
            default_value_t = 100,
            value_parser = clap::value_parser!(u32).range(1..=MAX_CALL_ROWS as i64),
            conflicts_with_all = ["describe", "simulate"]
        )]
        rows: u32,

        #[arg(long)]
        conn: String,
    },
    /// Runs a report as a background job through the XBP function modules; needs an RFC connection
    Job {
        #[command(subcommand)]
        action: JobCommand,
    },
    /// Serves the MCP tools on stdio.
    Mcp,
    /// Checks the configuration, the credentials and every path to one system
    Doctor {
        #[arg(long)]
        conn: String,
    },
    /// Shows the system, the application server instance that answered and the round trip time
    Ping {
        /// `adt` reads /system/information over ADT HTTP, `rfc` calls RFC_SYSTEM_INFO
        #[arg(long)]
        backend: Option<Backend>,

        #[arg(long)]
        conn: String,
    },
}

/// What `job` does.
#[derive(Debug, Subcommand)]
pub enum JobCommand {
    /// Submits a report as a background job and starts it
    #[command(
        after_help = "On a connection with write: off the submit asks before it sends and needs a \
                      terminal. --simulate does not ask."
    )]
    Submit {
        kind: crate::operation::job::Kind,
        name: String,

        /// PROG only: the selection variant of the report
        #[arg(long)]
        variant: Option<String>,

        /// PROG only: a parameter or single-value select-option of the report (repeatable)
        #[arg(long = "param", value_name = "NAME=VALUE")]
        params: Vec<String>,

        /// The job name (1-32 printable ASCII characters); defaults to the report name
        #[arg(long)]
        jobname: Option<String>,

        /// Allow a standard report; without it only Z and Y names run
        #[arg(long)]
        allow_standard: bool,

        /// Checks the report and its arguments and writes the plan file; submits no job
        #[arg(long)]
        simulate: bool,

        /// The plan file: --simulate writes it, the submit reads it; needed when policy run is plan
        #[arg(long)]
        plan: Option<PathBuf>,

        #[arg(long)]
        conn: String,
    },

    /// Prints the status of a background job of the logon user
    Status {
        jobname: String,
        jobcount: String,

        #[arg(long)]
        conn: String,
    },

    /// Prints the job log of a background job of the logon user
    Log {
        jobname: String,
        jobcount: String,

        #[arg(long)]
        conn: String,
    },

    /// Prints the list output of one step of a background job of the logon user
    Spool {
        jobname: String,
        jobcount: String,

        /// The step of the job (1 to 2147483647)
        #[arg(
            long,
            default_value_t = 1,
            value_parser = clap::value_parser!(u32).range(1..=2147483647)
        )]
        step: u32,

        /// Writes the lines to FILE instead of stdout
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,

        /// Replaces an existing file of --out; no effect without --out
        #[arg(long)]
        force: bool,

        #[arg(long)]
        conn: String,
    },
}

/// What `run` executes.
#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub enum RunKind {
    #[value(name = "CLAS")]
    Clas,
    #[value(name = "PROG")]
    Prog,
    #[value(name = "SNIPPET")]
    Snippet,
}

impl RunKind {
    pub fn token(self) -> &'static str {
        match self {
            Self::Clas => "CLAS",
            Self::Prog => "PROG",
            Self::Snippet => "SNIPPET",
        }
    }
}

/// `--alv` of a `PROG` run.
#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub enum AlvMode {
    On,
    Off,
}

impl AlvMode {
    pub fn token(self) -> &'static str {
        match self {
            Self::On => "on",
            Self::Off => "off",
        }
    }
}

/// `--alv-columns` of a `PROG` run (CLI only, never MCP).
#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub enum AlvColumns {
    Visible,
    All,
}

impl AlvColumns {
    pub fn token(self) -> &'static str {
        match self {
            Self::Visible => "visible",
            Self::All => "all",
        }
    }
}

/// The DDIC and transaction types that run through the temporary class, in the order the help
/// lists them.
pub const RUNNER_KINDS: [Kind; 5] = [Kind::Dtel, Kind::Doma, Kind::Tabl, Kind::Ttyp, Kind::Tran];

/// The types `read` and `deploy` take through the temporary class: [`RUNNER_KINDS`] and the text
/// pool.
pub const READ_RUNNER_KINDS: [Kind; 6] = [
    Kind::Dtel,
    Kind::Doma,
    Kind::Tabl,
    Kind::Ttyp,
    Kind::Tran,
    Kind::Text,
];

/// The extra type tokens `read`, `deploy` and `create` take, after the runner types and before
/// the extension ones.
const SIDE_TOKENS: [&str; 1] = ["MSAG"];

/// The types `create` takes through the temporary class: [`RUNNER_KINDS`] and the text pool. The
/// MCP create takes them all as well.
pub const CREATE_RUNNER_KINDS: [Kind; 6] = READ_RUNNER_KINDS;

/// The types the command line `delete` takes through the temporary class, as `create` does.
pub const DELETE_RUNNER_KINDS: [Kind; 6] = READ_RUNNER_KINDS;

/// The `kind` values of `create` that need `--text`: a DDIC object takes its description from the
/// XML file, every other type has none.
const TEXT_REQUIRED: [(&str, &str); 7] = [
    ("kind", "PROG"),
    ("kind", "FUGR"),
    ("kind", "FUNC"),
    ("kind", "CLAS"),
    ("kind", "INTF"),
    ("kind", "TRAN"),
    ("kind", "MSAG"),
];

/// The `kind` values of `create` that need a `name`: every built-in kind but `TR`, which SAP
/// numbers. The types of an extension join this list in `command`, which knows their tokens.
const NAME_REQUIRED: [(&str, &str); 12] = [
    ("kind", "PROG"),
    ("kind", "FUGR"),
    ("kind", "FUNC"),
    ("kind", "CLAS"),
    ("kind", "INTF"),
    ("kind", "DTEL"),
    ("kind", "DOMA"),
    ("kind", "TABL"),
    ("kind", "TTYP"),
    ("kind", "TRAN"),
    ("kind", "TEXT"),
    ("kind", "MSAG"),
];

/// The object kinds `delete` accepts: the standard ones, the DDIC and transaction types, and the
/// types of the registered extension.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeleteKind {
    Prog,
    Fugr,
    Func,
    Clas,
    Intf,
    Msag,
    Runner(Kind),
    Tr,
    Extension(ExtensionKind),
}

impl DeleteKind {
    const STANDARD: [(&'static str, Self); 5] = [
        ("PROG", Self::Prog),
        ("FUGR", Self::Fugr),
        ("FUNC", Self::Func),
        ("CLAS", Self::Clas),
        ("INTF", Self::Intf),
    ];

    /// The kind a token names: a standard one, or one of `extensions`.
    pub fn parse(token: &str, extensions: &[ExtensionKind]) -> Option<Self> {
        Self::STANDARD
            .iter()
            .find(|(known, _)| *known == token)
            .map(|(_, kind)| *kind)
            .or_else(|| {
                extensions
                    .iter()
                    .find(|kind| kind.token() == token)
                    .map(|kind| Self::Extension(*kind))
            })
    }

    /// [`DeleteKind::parse`] that also knows the types of `runners`, `MSAG` and the transport
    /// request `TR`.
    fn parse_with(
        token: &str,
        extensions: &[ExtensionKind],
        runners: &[Kind],
        msag: bool,
        tr: bool,
    ) -> Option<Self> {
        Self::parse(token, &[])
            .or_else(|| {
                runners
                    .iter()
                    .find(|kind| kind.token() == token)
                    .map(|kind| Self::Runner(*kind))
            })
            .or_else(|| (msag && token == "MSAG").then_some(Self::Msag))
            .or_else(|| (tr && token == "TR").then_some(Self::Tr))
            .or_else(|| Self::parse(token, extensions))
    }
}

/// One `TYPE:NAME` argument of `delete`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeleteTarget {
    pub kind: DeleteKind,
    pub name: String,
}

impl DeleteTarget {
    /// `TYPE:NAME` for a standard type or one of `extensions`.
    pub fn parse(text: &str, extensions: &[ExtensionKind]) -> Result<Self, String> {
        Self::parse_with(text, extensions, &[], false, false)
    }

    /// [`DeleteTarget::parse`] for the command line, which also knows the DDIC and transaction
    /// types, `TEXT`, `MSAG` and the transport request `TR`.
    pub fn parse_cli(text: &str, extensions: &[ExtensionKind]) -> Result<Self, String> {
        Self::parse_with(text, extensions, &DELETE_RUNNER_KINDS, true, true)
    }

    /// [`DeleteTarget::parse`] for the MCP write tool, which knows the DDIC and transaction types
    /// and `MSAG`, but not `TEXT` or `TR`.
    pub fn parse_mcp(text: &str, extensions: &[ExtensionKind]) -> Result<Self, String> {
        Self::parse_with(text, extensions, &RUNNER_KINDS, true, false)
    }

    fn parse_with(
        text: &str,
        extensions: &[ExtensionKind],
        runners: &[Kind],
        msag: bool,
        tr: bool,
    ) -> Result<Self, String> {
        let invalid = || {
            let types = DeleteKind::STANDARD
                .iter()
                .map(|(token, _)| *token)
                .chain(runners.iter().map(|kind| kind.token()))
                .chain(msag.then_some("MSAG"))
                .chain(tr.then_some("TR"))
                .chain(extensions.iter().map(|kind| kind.token()))
                .collect::<Vec<_>>()
                .join("|");

            format!("delete target must be TYPE:NAME ({types}): {text:?}")
        };
        let (kind, name) = text.split_once(':').ok_or_else(invalid)?;
        let kind =
            DeleteKind::parse_with(kind, extensions, runners, msag, tr).ok_or_else(invalid)?;

        if name.is_empty() {
            return Err(invalid());
        }

        Ok(Self {
            kind,
            name: name.to_owned(),
        })
    }
}

impl FromStr for DeleteTarget {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        Self::parse_cli(text, &[])
    }
}

/// The type argument of `read`, `deploy` and `create`: a standard type, a DDIC or transaction
/// type, `MSAG`, or one of the registered extension.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TypeArg<K> {
    Standard(K),
    Runner(Kind),
    Msag,
    Extension(ExtensionKind),
}

impl<K: PartialEq> PartialEq<K> for TypeArg<K> {
    fn eq(&self, other: &K) -> bool {
        matches!(self, Self::Standard(kind) if kind == other)
    }
}

/// The standard types, [`CREATE_RUNNER_KINDS`] and [`SIDE_TOKENS`], for `create`.
fn create_type<K: ValueEnum + Clone + Send + Sync + 'static>()
-> impl TypedValueParser<Value = TypeArg<K>> {
    extended_type::<K>(&CREATE_RUNNER_KINDS, Vec::new(), &SIDE_TOKENS)
}

/// The standard types, [`READ_RUNNER_KINDS`] and [`SIDE_TOKENS`], for `read`.
fn read_type<K: ValueEnum + Clone + Send + Sync + 'static>()
-> impl TypedValueParser<Value = TypeArg<K>> {
    extended_type::<K>(&READ_RUNNER_KINDS, Vec::new(), &SIDE_TOKENS)
}

/// The standard types, the `runners` types, the `side` tokens (`read`, `deploy` and `create`) and
/// `extensions`, for a registered extension. The help of a type shows in the long `--help`.
fn extended_type<K: ValueEnum + Clone + Send + Sync + 'static>(
    runners: &'static [Kind],
    extensions: Vec<ExtensionKind>,
    side: &'static [&'static str],
) -> impl TypedValueParser<Value = TypeArg<K>> {
    let values = K::value_variants()
        .iter()
        .filter_map(ValueEnum::to_possible_value)
        .chain(runners.iter().map(|kind| PossibleValue::new(kind.token())))
        .chain(side.iter().map(|token| PossibleValue::new(*token)))
        .chain(extensions.iter().map(|kind| {
            let value = PossibleValue::new(kind.token());

            match kind.spec().help {
                "" => value,
                help => value.help(help),
            }
        }))
        .collect::<Vec<_>>();

    PossibleValuesParser::new(values).map(move |token| {
        if side.contains(&token.as_str()) {
            return TypeArg::Msag;
        }

        K::from_str(&token, false).map_or_else(
            |_| {
                runners
                    .iter()
                    .find(|kind| kind.token() == token)
                    .map_or_else(
                        || {
                            TypeArg::Extension(
                                *extensions
                                    .iter()
                                    .find(|kind| kind.token() == token)
                                    .expect("the parser admits only the listed tokens"),
                            )
                        },
                        |kind| TypeArg::Runner(*kind),
                    )
            },
            TypeArg::Standard,
        )
    })
}

/// The command line grammar of the process: the derived one, widened by the types and options of
/// the registered extension. Without an extension it is the derived grammar unchanged.
pub fn command(registry: &Registry) -> clap::Command {
    let mut command = Cli::command().version(registry.version_text());
    let kinds: Vec<ExtensionKind> = registry.kinds().collect();

    if kinds.is_empty() {
        return command;
    }

    let with = |keep: &dyn Fn(&ExtensionKind) -> bool| -> Vec<ExtensionKind> {
        kinds.iter().filter(|kind| keep(kind)).copied().collect()
    };
    let reads = with(&|kind| kind.spec().verbs.contains(Verbs::READ));
    let deploys = with(&|kind| kind.spec().deploy_refusal.is_some());
    let creates = with(&|kind| kind.spec().verbs.contains(Verbs::CREATE));
    let deletes = with(&|kind| kind.spec().verbs.contains(Verbs::DELETE));

    // `mut_arg` re-adds the argument at the end of the list, which would move it behind the other
    // positionals: the explicit indices keep the order of the derived grammar.
    let positional = |names: [&'static str; 3]| {
        move |sub: clap::Command| {
            names.into_iter().zip(1..).fold(sub, |sub, (name, index)| {
                sub.mut_arg(name, |arg| arg.index(index))
            })
        }
    };

    command = command
        .mut_subcommand("read", positional(["kind", "name", "out"]))
        .mut_subcommand("read", |sub| {
            sub.mut_arg("kind", |arg| {
                arg.value_parser(extended_type::<ObjectKind>(
                    &READ_RUNNER_KINDS,
                    reads,
                    &SIDE_TOKENS,
                ))
            })
        })
        .mut_subcommand("deploy", positional(["kind", "name", "file"]))
        .mut_subcommand("deploy", |sub| {
            sub.mut_arg("kind", |arg| {
                arg.value_parser(extended_type::<ObjectKind>(
                    &READ_RUNNER_KINDS,
                    deploys,
                    &SIDE_TOKENS,
                ))
            })
        })
        .mut_subcommand("create", positional(["kind", "name", "file"]))
        .mut_subcommand("create", |sub| {
            sub.mut_arg("kind", |arg| {
                arg.value_parser(extended_type::<CreateKind>(
                    &CREATE_RUNNER_KINDS,
                    creates.clone(),
                    &SIDE_TOKENS,
                ))
            })
        })
        // An extension type has no XML description either: its create needs `--text`.
        .mut_subcommand("create", |sub| {
            sub.mut_arg("text", |arg| {
                arg.required_if_eq_any(creates.iter().map(|kind| ("kind", kind.token())))
            })
        })
        // Every kind but `TR` names an object: the types of an extension join the static
        // `NAME_REQUIRED` list, which already holds every built-in kind.
        .mut_subcommand("create", |sub| {
            let named: Vec<(&str, &str)> =
                creates.iter().map(|kind| ("kind", kind.token())).collect();

            sub.mut_arg("name", |arg| arg.required_if_eq_any(named))
        })
        .mut_subcommand("delete", |sub| {
            sub.mut_arg("targets", |arg| {
                arg.value_parser(move |text: &str| DeleteTarget::parse_cli(text, &deletes))
            })
        });

    let mut seen: Vec<&'static str> = Vec::new();

    for kind in &kinds {
        for option in kind.spec().create_options {
            if seen.contains(&option.id) {
                continue;
            }

            seen.push(option.id);
            command = command.mut_subcommand("create", |sub| {
                sub.arg(
                    Arg::new(option.id)
                        .long(option.long)
                        .value_name(option.value_name)
                        .help(option.help),
                )
            });
        }
    }

    command
}

/// Parses the arguments against [`command`]; the second value holds the extension options given.
pub fn parse(
    args: Vec<String>,
    registry: &Registry,
) -> Result<(Cli, ExtensionOptions), clap::Error> {
    let mut command = command(registry);
    let mut matches = command.try_get_matches_from_mut(args)?;
    let options = extension_options(&matches, registry);
    let cli =
        Cli::from_arg_matches_mut(&mut matches).map_err(|error| error.format(&mut command))?;

    Ok((cli, options))
}

fn extension_options(matches: &ArgMatches, registry: &Registry) -> ExtensionOptions {
    let Some(create) = matches.subcommand_matches("create") else {
        return ExtensionOptions::new();
    };

    registry
        .kinds()
        .flat_map(|kind| kind.spec().create_options)
        .filter_map(|option| {
            create
                .try_get_one::<String>(option.id)
                .ok()
                .flatten()
                .map(|value| (option.id, value.clone()))
        })
        .collect()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub enum ObjectKind {
    #[value(name = "PROG")]
    Prog,
    #[value(name = "FUNC")]
    Func,
    #[value(name = "CLAS")]
    Clas,
    #[value(name = "INTF")]
    Intf,
}

/// The object kinds `create` accepts; DDIC, `MSAG`, `TEXT`, `DDLS` and `ENHO` are out of scope.
#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub enum CreateKind {
    #[value(name = "PROG")]
    Prog,
    #[value(name = "FUGR")]
    Fugr,
    #[value(name = "FUNC")]
    Func,
    #[value(name = "CLAS")]
    Clas,
    #[value(name = "INTF")]
    Intf,
    #[value(name = "TR")]
    Tr,
}

/// `--subc` of a `PROG` create: a program (`1`, the default) or an include (`I`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub enum Subc {
    #[value(name = "1")]
    Program,
    #[value(name = "I")]
    Include,
}

/// `--owner` of a `TEXT` read: the kind of object whose program carries the text pool.
#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub enum Owner {
    #[value(name = "PROG")]
    Prog,
    #[value(name = "CLAS")]
    Clas,
    #[value(name = "FUGR")]
    Fugr,
}

impl Owner {
    pub fn token(self) -> &'static str {
        match self {
            Self::Prog => "PROG",
            Self::Clas => "CLAS",
            Self::Fugr => "FUGR",
        }
    }
}

/// A local include of a class: `CCIMP`, `CCDEF`, `CCMAC` or `CCAU`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub enum IncludeKind {
    #[value(name = "CCIMP")]
    Ccimp,
    #[value(name = "CCDEF")]
    Ccdef,
    #[value(name = "CCMAC")]
    Ccmac,
    #[value(name = "CCAU")]
    Ccau,
}

/// `--lines A-B`: one-based, inclusive, `A <= B`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LineRange {
    pub start: usize,
    pub end: usize,
}

impl FromStr for LineRange {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let invalid = || format!("--lines must be A-B (one-based, inclusive, A <= B): {text:?}");
        let (start, end) = text.split_once('-').ok_or_else(invalid)?;
        let number = |digits: &str| {
            if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(invalid());
            }

            digits.parse::<usize>().map_err(|_| invalid())
        };
        let (start, end) = (number(start)?, number(end)?);

        if start == 0 || start > end {
            return Err(invalid());
        }

        Ok(Self { start, end })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub enum Backend {
    Adt,
    Rfc,
}

/// A version id as `versions` prints it: five digits.
fn version_id(value: &str) -> Result<String, String> {
    if value.len() == 5 && value.bytes().all(|byte| byte.is_ascii_digit()) {
        Ok(value.to_owned())
    } else {
        Err("a version is five digits as `versions` prints it, for example 00013".to_owned())
    }
}
