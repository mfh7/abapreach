# Changelog

All notable changes to ABAPReach are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

**Current Rust CLI:** version `0.19.1` supports `PROG`, `FUNC`, `CLAS` (including local
includes) and `INTF` objects, program includes, the DDIC types `DTEL`, `DOMA`, `TABL` and `TTYP`,
and `TRAN`. It reads, deploys, creates and deletes text pools (`TEXT`). Its commands are `read`,
`deploy`, `create`, `create TR`, `delete`, `check`, `read-table`, `sql`, `search`, `where-used`,
`dumps`, `dump`, `ping`, `versions`, `inactive`, `activate`, `aunit`, `run`, `doctor` and the MCP
server. Earlier versions supported `PROG` only.
Versions `0.1.0` to `0.10.0` below describe the earlier Python implementation,
not features available in the current Rust CLI. Their tags live in the
internal repository where that implementation was developed. See the
[roadmap](docs/roadmap.md) for the path to 1.0.0, which brings all of them to Rust.

## [Unreleased]

### Added
- Read, simulate and deploy a function group include as `PROG <include>`. For simulation and
  deploy, pass the function pool as `--main SAPL<group>` (or `--main /NS/SAPL<group>`), or omit
  `--main` if SAP lists only that pool. Simulation and deploy refuse `L<group>U..` includes; use
  `deploy FUNC` for function modules. See [Program includes](docs/getting-started.md#program-includes). (#57)
- `doctor` reports four more RFC capabilities: `call and job`, `locks`, `unlock --simulate`, and
  `DDIC and text pool reads without a temporary class`. See
  [Check the connection](docs/getting-started.md#check-the-connection).
- [`abapreach gate`](docs/getting-started.md#check-a-transport-request) checks a transport request
  for object conflicts, table key conflicts and inactive objects, then runs ATC and ABAP Unit
  unless skipped. It reports pass or fail without releasing the request. The MCP tool
  [`abap_transport_check`](docs/mcp.md#tools) runs only the transport checks.
- `abapreach delete` accepts `--backend adt|rfc`. With the flag, it never falls back to another
  backend. Pass the same value when you simulate and when you delete to use one backend for both.
- `abapreach job submit PROG <NAME>` schedules one report over RFC and asks SAP to start it as
  soon as possible. A successful submit leaves the job, its spool request and an XMI log entry
  in SAP, plus a temporary variant when you pass selection parameters. Use `job status`,
  `job log` and `job spool` to inspect your own jobs. MCP provides the same actions through
  `abap_job`, with typed confirmation for submit. See
  [Background jobs](docs/getting-started.md#background-jobs) and [`abap_job`](docs/mcp.md#abap_job).
- `abapreach delete TR:<TRKORR>` deletes an empty, modifiable transport request owned by the
  logon user. Simulate first to save a plan. After the delete, ABAPReach reads the request and
  its tasks to check what is left. See
  [Delete a transport request](docs/deploy-safety.md#delete-a-transport-request).
- `abapreach locks [--name <NAME>]` lists the logon user's own SM12 entries in the logon client,
  over RFC only. `--name` keeps the entries whose lock argument contains the text, ignoring ASCII
  case. `NO LOCKS` and exit 0 when none match; a missing RFC connection or library is a `STOP`
  with exit 2, and a failed logon or call an `ERROR` with exit 1. The MCP tool `abap_locks` takes
  `conn` and `name`, applies the same checks, is always listed and returns `locks` and `count`. See
  [Locks and object status](docs/getting-started.md#locks-and-object-status) and
  [MCP server](docs/mcp.md#tools).
- `abapreach unlock --name <NAME> --plan <FILE> [--simulate] --conn <ID>` removes your own SM12
  locks on SAP_BASIS 758 only, where removal was verified for a program lock. CLI only. Both
  forms require the name and plan, even with `run: direct`, and stop before connecting with exit 2
  under `run: off` or `write: off`. Simulate to save a plan without removing any locks. When you
  run it, ABAPReach asks SAP to remove only entries that still match the plan in all ten fields.
  It reads the locks again to check what remains. Row results are `UNLOCKED`, `GONE_OR_CHANGED`,
  `STILL_LOCKED` or `UNKNOWN`. For a plan with rows, `unlock` keeps any nonzero exit code from the
  temporary class run. Otherwise it exits 0 if all rows are `UNLOCKED`, or 1 if not. See
  [Remove your own locks](docs/getting-started.md#remove-your-own-locks).
- `abapreach status <KIND> <NAME> [--backend adt|rfc]` shows the lock holders, the inactive entry
  and the last change of one object. `KIND` is `PROG`, `FUNC`, `CLAS`, `INTF`, `DOMA`, `DTEL`,
  `TABL` or `TTYP`. The command only reads and cannot prove that a run finished;
  `LOCK: none seen` does not prove that there is no lock. The lock lines need RFC whatever
  `--backend` says, and without it they are `LOCK: UNKNOWN`. Any `UNKNOWN` line makes the command
  exit 1, so `status` never exits 0 on a connection without RFC. The CLI command has no MCP tool. See
  [Locks and object status](docs/getting-started.md#locks-and-object-status).
- `abapreach transport-log <TRKORR> [--backend adt|rfc]` shows one transport request and its log
  steps from the connected system, through a temporary class in `$TMP`. It prints the `REQUEST`
  line, one line per log action (`rc=`, `NOT DONE`, `RUNNING`), then one `SUMMARY:` line per system
  with one of six statuses (or `NO LOG`). Exit 0 when the log was read, also for a failed import.
  A task number or an unknown number is a `STOP`. The command is refused on a productive client,
  on a system that refuses repository changes, and with `write: off`; `run: off` does not refuse it.
  The MCP tool `abap_transport_log` takes `conn` and `tr`, is always listed, is refused under
  `mcp_write: off`, takes the write slot and needs no question or token. See
  [Read a transport request log](docs/getting-started.md#read-a-transport-request-log).
- `abapreach fields <NAME> [--backend adt|rfc]` prints the active fields of a table or structure
  over the data preview, one line each after the header
  `FIELDNAME|KEY|DATATYPE|LENG|DECIMALS|DESCRIPTION`. Descriptions come from the English texts
  only, and rows whose name starts with `.` are left out. CLI only. See
  [Read a table and delete objects](docs/getting-started.md#read-a-table-and-delete-objects).
- `abapreach export --package <PACKAGE> <DIR> [--force] [--no-text] [--runner] [--backend adt|rfc]`
  writes one package into `DIR/<package>`: programs and includes, interfaces, classes with their
  local includes, the function modules of its function groups in the ADT format, and message
  classes. Without `--runner`, it also reads `DTEL`, `DOMA`, `TABL`, `TTYP` and text pools of
  programs, classes and function groups over RFC on `SAP_BASIS` 758 when RFC is configured and
  `--backend adt` is not set. Unavailable entries are skipped. `--runner` reads these entries
  through one temporary class in `$TMP`; `--no-text` leaves the pools out on either path.
  Subpackages, function group includes and other types are not exported. The manifest
  `.abapreach-export.json` holds one hash per file. An existing folder is a `STOP` unless
  `--force`; old files stay. CLI only. See [Export a package](docs/getting-started.md#export-a-package).
- `abapreach drift <DIR> [--pull] [--runner] [--backend adt|rfc]` compares an export folder with the
  live package and prints lines only for rows that are not `OK`, then the `SKIPPED` lines and
  `DRIFT: <n> OK, ...`. It reads the DDIC and text entries that the manifest holds as files, using
  the same RFC or class path as `export`. Without `--runner`, an entry still in SAP and on disk
  is `UNCHECKED` if the RFC reader is disabled or the read is unavailable. On the RFC reader
  path, stderr shows `NOTE: <n> entries not read over RFC without --runner (<reason>)` once per
  reason. `--pull` writes the live content into each `SAP` file and its new hash into the manifest,
  and prints `PULLED`. A missing or unreadable manifest, or one from another
  connection, is a `STOP` before any connection. Exit 0 when every row is `OK` or `PULLED`, 1
  otherwise or on `ERROR`, 2 on a `STOP`. CLI only. See
  [Compare an export with the system](docs/getting-started.md#compare-an-export-with-the-system).
- An `I:` hint on stderr after a run that ends `RUN_UNKNOWN`, an unsettled `TRAN` create, or an
  unsettled `create` or `deploy` of a DDIC object or `TEXT`, names `status` (when there is an
  object), `locks` and `dumps`. See
  [Locks and object status](docs/getting-started.md#locks-and-object-status).
- `read-table`, `sql`, `search` and `where-used` take `--backend adt|rfc`; a pinned backend does
  not fall back. See [Ping the system](docs/getting-started.md#ping-the-system).
- `read --no-write`, CLI only, refuses a read that needs a temporary class in SAP (exit 2).
  Eligible RFC reads of `DTEL`, `DOMA`, `TABL`, `TTYP` and `TEXT` and data-preview reads of `TRAN`
  can still run. Extension types are refused; reads of `PROG`, `FUNC`, `CLAS`, `INTF` and `MSAG`
  are unaffected. See
  [DDIC objects and transaction codes](docs/getting-started.md#ddic-objects-and-transaction-codes).
- `read MSAG` and `abap_read_source` export message classes as abapGit XML in the master language
  and return the file's hash. The read reports what the XML leaves out and needs no temporary class.
- `deploy MSAG`, `abap_simulate` and `abap_deploy` compare the XML with the live message class.
  Simulations write nothing. Deploy makes the changes live without activation and uses a temporary
  class only for texts whose self-explanatory flag or long text a normal write would damage.
- `create MSAG`, `abap_create_simulate` and `abap_create` support empty message classes with a
  description and package. Use deploy to add messages. See
  [Message classes](docs/getting-started.md#message-classes) for the write operations.
- [`delete MSAG:<NAME>`](docs/getting-started.md#delete-a-message-class), `abap_delete_simulate`
  and `abap_delete` support deleting message classes. The simulation shows the message count
  and warns about translations and long texts. The delete checks that the class is gone and,
  if it was transportable, checks the transport request.
- `where-used MSAG <CLASS>` lists the objects that use a message class, and `--message <NNN>` (3
  digits) searches for one message; the MCP tool `abap_where_used` takes `message` too. A class
  that does not exist is an error. A number that the class does not list in the logon language
  prints a `W:` line and is still searched. On the 758 system a class-level search mostly lists
  the objects that name the class, not every message use.
- A connection can refuse repository writes with `"write": "off"` in `policies` or
  `servers[].policies`; `"on"` is the default. The CLI and MCP then refuse writing calls before
  connecting with `STOP: <command> is refused for <conn> (policy write: off)`; the per-command and
  per-type rules are in [Getting started](docs/getting-started.md#refuse-writes-on-a-connection)
  and [MCP server](docs/mcp.md#write). ADT HTTP and RFC SADT also refuse write requests such as
  `LOCK`, `PUT` and `DELETE`, and the run of a temporary class. `doctor` prints `policy write: on`
  or `policy write: off`, and `capability deploy PROG: none (write: off)` for such a connection.
  In the tool list, the four simulate MCP tools follow `mcp_write`; the four executing tools need
  `mcp_write` `token` or `confirm` and `write` `on`.
- `abapreach call FUNC <NAME>` describes a remote-enabled module (`--describe`), checks the
  arguments and the active source (`--simulate [--plan <FILE>]`), or calls it once; it needs an RFC
  connection and the SAP RFC library. `--args <FILE>` holds the JSON sections `IMPORTING`,
  `CHANGING` and `TABLES`; `--rows` (1 to 100000, default 100) limits each result table. The call
  is not a dry run and is never retried. See
  [Call a function module](docs/getting-started.md#call-a-function-module).
- The MCP tool `abap_call` takes `conn`, `name`, `describe`, `simulate`, `args` and `rows`. It is
  listed with `abap_run` and `abap_aunit`, needs the exact `FUNC:NAME` on `mcp_run_allow`, and asks
  the human to type the module name for every call; `describe` and `simulate` ask nobody. See
  [MCP server](docs/mcp.md#mcp_run).
- `mcp_run_allow` accepts `FUNC:NAME` entries for a function module name of at most 30 characters.
  See [MCP server](docs/mcp.md#mcp_run).
- `atc` and `abap_atc` run ABAP Test Cockpit checks for an object, a package or a transport request.
  See [Getting started](docs/getting-started.md#inactive-objects-activation-and-abap-unit) and
  [MCP server](docs/mcp.md#mcp_run).

### Changed
- When the active `TABL` definition differs from the file after deploy, stdout can show a unified
  diff from `file` to `active` and `active hash <hash>` before `ACTIVE`. The run must return usable
  active rows whose hash matches the reported result. MCP leaves both out if those rows contain a
  configured secret. See [DDIC and TRAN](docs/deploy-safety.md#ddic-and-tran). (#44)
- `read` and `abap_read_source` print `package <PACKAGE>` before `hash` for `PROG` (including
  includes), `FUNC`, `CLAS`, `INTF`, `DTEL`, `DOMA`, `TABL`, `TTYP`, `TEXT` and `TRAN`. If the
  package cannot be read, they warn without failing the read. See
  [Read an existing program](docs/getting-started.md#read-an-existing-program) and
  [MCP tools](docs/mcp.md#tools) for how the tool handles configured secrets. (#48)
- `aunit --tr` and `abap_aunit` with `tr` resolve `LIMU FUNC`, `LIMU REPS` and `LIMU REPT` to
  their owning objects. `NOT-CHECKED` names `INTF`, `DDLS`, `ENHO`, program includes, objects
  without a plain `Z` or `Y` name, and those `LIMU` parts that cannot be mapped. The warning
  count for unmapped entries covers only other `LIMU` parts. If the `E071` read returns 5000
  rows, no tests run. See
  [Inactive objects, activation and ABAP Unit](docs/getting-started.md#inactive-objects-activation-and-abap-unit).
- `where-used` stops for namespaced `PROG`, `FUNC`, `FUGR`, `CLAS` and `INTF` names with
  `a namespaced <TYPE> name is not supported yet: <name>` in place of the previous
  `has no verified where-used path yet` wording. DDIC types are unchanged.
- For DDIC, `TRAN` and `TEXT` operations that use a temporary class, ABAPReach now logs on over
  ADT HTTP in the server entry's `lang` (default `EN`) instead of the SAP user's default language.
  This applies to delete batches that use the class, `export --runner` and `drift --runner`.
  To keep the SAP user's default language, set `lang` to that language. You can also set `lang`
  to another language.
  If the SAP user's default differs from `lang`, ABAPReach can reject an older `--base` hash
  (MCP `base`) or delete plan, even for a batch where only `TRAN` objects need the class. Read the
  object again for a fresh hash or simulate the delete again. `create TR` and commands on source
  kinds alone are unchanged.
  See [Languages and read-back after a write](docs/getting-started.md#languages-and-read-back-after-a-write).
- `read` and `abap_read_source` try the RFC reader first for `DTEL`, `DOMA`, `TABL`, `TTYP` and
  `TEXT` on connections with `rfc`, unless the CLI pins `--backend adt`. The reader returns active
  definitions only on SAP 758; `DTEL` also requires the master language to match `lang`. It prints
  the hash and the package from data preview without a class, `RUNNER:` line or repository preflight.
  A failed package preview warns without failing the read. An unavailable reader prints a `NOTE:`
  before using the class, or stops if `--no-write`, `write: off` or `mcp_write: off` blocks it.
  A refused RFC logon ends the read without fallback. MCP reads still take the single in-flight
  slot and keep `readOnlyHint: false`. The RFC reader and the class both use `lang`.
  See [DDIC objects and transaction codes](docs/getting-started.md#ddic-objects-and-transaction-codes).
- `check` checks an empty class include as the one comment line `*` and leaves the file on disk
  as it is. An empty main source still prints `UNCHECKED <file>: source file is empty`, and
  `deploy` still refuses an empty file. See
  [Check a directory](docs/getting-started.md#check-a-directory).
- A refused `--base` on the CLI now ends its `STOP` line with
  ` (--base takes the hash that read prints, not the sha256 of a file)`, and `deploy --help` says
  that `--base` takes the `hash` line that `read` prints, not the sha256 of a file. The message of
  an MCP call is unchanged. See [Deploy a text pool](docs/getting-started.md#deploy-a-text-pool).
- `read TRAN` reads the transaction through the data preview (tables `TSTC`, `TSTCT` and `TADIR`)
  and creates the temporary class only when the preview is refused, with a `NOTE:` line. A read by
  preview creates no class and prints no `RUNNER:` line. The `text=` line uses the language of
  `lang`, also over ADT HTTP; when the transaction has no text in that language but has texts in
  others, a `W:` line lists them. Under `mcp_write: off` an MCP `TRAN` read works by preview and
  still takes the write slot. Simulate, create and delete still use the class. See
  [DDIC objects and transaction codes](docs/getting-started.md#ddic-objects-and-transaction-codes)
  and [MCP server](docs/mcp.md#ddic-and-tran-types).
- A `write` key at the top level of `connections.json` or directly in a `servers[]` entry now stops
  the load. The message says to move it to `policies.write` or
  `servers[<n>].policies.write`.
- `delete --remains` prints the `NOT_REMOVED <include>: RS_DELETE_PROGRAM sy-subrc 2 ...` line for
  a class-pool include only when the fallback `DELETE REPORT ... STATE 'I'` fails too; when the
  fallback succeeds, only `REMOVED <include>: inactive version` is printed. A `--remains` plan
  made with 0.19.1 for `CLAS` rows must be simulated again; a plan for `PROG` rows stays valid.
- `delete PROG:<NAME> --remains` (also `remains: true` in MCP) can remove a complete program in
  any package if its `TRDIR` row has `SUBC` 1, there is no `TADIR` row for the program, and no
  `TSTC` row names it in `PGMNA`. No transport request records the delete. If the read after the
  run still finds a `TRDIR` row, the result is `PARTIAL`. See
  [Remove leftover class or program data](docs/deploy-safety.md#remove-leftover-class-or-program-data). (#46)
- `delete --simulate` and `delete` give the reason below when all of these hold: the program's
  package is unknown, it has no `TADIR` entry, `TRDIR` lists it as `SUBC` 1, and no transaction names it.
  `package is unknown; the program has no object directory entry; next step: delete PROG:<NAME> --remains`.
- After a lost reply to a DDIC deploy, create or delete, or to a `TRAN` create or delete,
  ABAPReach counts 120 s from the start of each wait for SAP state to settle, instead of from
  when the clock was created. It checks elapsed time only after a read that does not settle the
  wait, so 120 s is not a hard timeout. A DDIC or `TRAN` delete batch can take longer.
- On upgrade, every connection with an RFC connection whose `run` is `plan` (the default) or
  `direct` gains `call`, `write: off` connections included (there with the question); `run: off`
  refuses it.
- A 0.19.1 or earlier binary stops at start on a configuration with a `FUNC:NAME` entry in
  `mcp_run_allow`; 0.20.0 reads it.
- A server with `mcp_run: confirm` lists `abap_call` after an upgrade; it admits no module until a
  `FUNC:NAME` entry is added to `mcp_run_allow`.
- After an upgrade, a server with a connection that has `mcp_run: confirm` and `run` not `off` also
  lists `abap_atc`, which may check the `PROG`, `CLAS` and `FUGR` entries already on
  `mcp_run_allow`.

### Fixed
- `abap_run` no longer cuts stdout before checking for configured secrets. In 0.19.1, the 1 MiB
  cut could expose the start of a secret that crossed the limit. The tool now withholds all of
  stdout if it contains a configured secret. Otherwise, the 1 MiB limit and the
  `W: output cut at ...` note still apply.
- ABAPReach no longer treats an [ABAP authorization error after sending a classrun POST over RFC](docs/deploy-safety.md#runner-authorization)
  as a refusal. The class may have run, so `run` reports `RUN_UNKNOWN`. Writes follow the same
  read-back checks as other uncertain runs.
- On Ctrl-C after sending a DELETE, the CLI now prints the report and exits 130 for an ADT-only
  source batch or a batch of two or more rows with at least one row that uses a temporary class.
  A single DDIC, `TRAN` or `TEXT` row keeps its previous interrupt rules. This does not cover
  `SIGKILL`.

## [0.19.1] - 2026-12-23

The matrix for this release ran selected test groups on the 758 system only. On the 7.40
system, only `check` on include programs ran, over ADT HTTP. This build was not checked on
the 7.50 system. See [0.19.1 release checks](docs/behavior-differences.md#0191-release-checks-rc1).

### Added
- `check` reads `.abap` files without a recognized abapGit name and identifies programs, global
  classes, global interfaces and function modules from their declarations. It checks function
  modules under their SAP function group, including files named `<fg>.fugr.<fm>.abap`, and
  converts the `*"` header in memory. A mismatched function group leaves the file `UNCHECKED`.
  Use `--map <FILE>` to assign a file to an object explicitly. See
  [Check a directory](docs/getting-started.md#check-a-directory). (#55)
- `delete PROG:<NAME> --remains` can remove inactive-only source, a leftover object directory
  entry (`TADIR`), or both. It refuses a program with a `TRDIR` entry or source in any other
  state. Source cleanup works in any package; directory entry removal is limited to `$TMP`.
  This also applies to `remains: true` in MCP. Use one kind (`CLAS` or `PROG`) per batch, with
  up to 8 rows that pass the name and protected-object checks. See
  [Remove leftover class or program data](docs/deploy-safety.md#remove-leftover-class-or-program-data). (#45)

### Changed
- A `check` run that exited 0 in 0.19.0 can now exit 1 (`ERROR`) or 2 (`UNCHECKED`) because
  it checks files it used to skip by name. If such a file's contents aren't UTF-8, it still
  reports `SKIPPED` and has no effect on the exit code. (#55)
- 0.19.0 sent a namespaced include file, such as `#ns#inc.prog.abap`, to SAP as a program.
  `check` now leaves it `UNCHECKED` without a request, so the run exits 2, or 1 if another file
  has an `ERROR`. (#55)

### Fixed
- `check` checks an include under its main program or function group. In 0.19.0, checking
  some includes on their own could report a false `ERROR` for unchanged source or miss a real
  syntax error. When the location in a message identifies another object's `/source/main` path,
  `check` omits warnings and information and prints the object name with errors. (#55)
- `delete CLAS:<NAME> --remains` can now remove inactive-only class-pool includes. Once cleanup
  removes the listed includes, it can also remove the class's `TADIR` entry if the package is
  `$TMP`, so the class can end `DELETED`. A class with only its `TADIR` entry is still unsupported.
  The MCP delete tools use the same cleanup. (#38)

## [0.19.0] - 2026-12-17

### Added
- The MCP tools `abap_delete_simulate` and `abap_delete` take the optional boolean `remains` to
  remove class-pool includes of a half-deleted class, as `delete --remains` does (#38). The
  `plan_token` binds `remains`. With `run: off`, the server refuses `remains: true` before it
  connects to SAP. The confirmation states that the delete creates a temporary class in `$TMP`.
  Calls without `remains` are unchanged. See [MCP tools](docs/mcp.md#tools).
- `abapreach delete CLAS:<NAME>... --remains --plan <FILE> --conn <ID>` removes the class-pool
  includes of a half-deleted class (#38). Simulate first to see `WILL REMOVE <include>` for each
  include. One snippet calls `RS_DELETE_PROGRAM` for the listed includes in a batch of up to 8
  classes. After the run, one read per class determines `DELETED`, `HALF_DELETED` or `PARTIAL`.
  Only `CLAS` rows are accepted and the `TADIR` entry is left in place. Delete without `--remains`
  is unchanged. See
  [the class remains rules](docs/deploy-safety.md#remove-the-remains-of-a-half-deleted-class).
- `abapreach create TR --text '<description>' --conn <id> (--package <pkg> | --customizing)` creates a
  transport request over ADT HTTP (#23). Use `--customizing` for a customizing request. For a
  workbench request, pass `--package`. Without it, the CLI prints `STOP` and exits 2.
  `--simulate` prints `WILL CREATE TR` without sending a POST. The CLI confirms the new
  request by reading it back from SAP. The MCP create tool does not accept `TR`. See
  [Create a transport request](docs/getting-started.md#create-a-transport-request).
- `abapreach deploy TEXT <NAME> <FILE> --conn <ID>` replaces the whole logon-language text pool
  of a program, class or function group. Other languages stay unchanged. `--simulate` prints
  the diff and `live hash` without writing the pool. Pass that hash as `--base` to refuse a write
  if the pool changed. Use `--tr` only on the write and `--owner PROG|CLAS|FUGR` if the name is
  ambiguous. An empty file is refused. `read-back hash <hash>` and `ACTIVE` require matching
  file and read-back hashes. A lost write reply gives `PARTIAL: reconciliation incomplete; ...`
  and exits 1 without resending the write. The MCP tools `abap_simulate` and `abap_deploy` take
  `TEXT` and an optional `owner`; see [Text pool](docs/mcp.md#text-pool-text) (#27).
  See [Deploy a text pool](docs/getting-started.md#deploy-a-text-pool).
- `abapreach create TEXT <NAME> <FILE> --conn <ID>` writes the first text pool in the logon language
  of a program, class or function group. If a pool exists, it prints `CREATE: REJECTED` and
  `<NAME> already has a text pool in <language>; use deploy TEXT`. `--simulate` shows a diff against
  an empty pool and the planned request without writing a pool. Use `--tr` for a transportable
  owner and `--owner PROG|CLAS|FUGR` for an ambiguous name. It refuses `--package` and `--text`.
  `read-back hash <hash>` and `CREATE: ACTIVE` require matching file and read-back hashes. A lost
  reply gives `PARTIAL: reconciliation incomplete; ...` and exits 1 without resending (#27).
  See [Create a text pool](docs/getting-started.md#create-a-text-pool).
- `abapreach delete TEXT:<NAME> --plan <FILE> --conn <ID>` removes the logon-language text pool of
  a program, class or function group. The owner and other languages stay. Run `--simulate` first
  to write the plan and see the program, package, request, first 50 rows and plan hash. The hash
  covers the program, logon language and all rows. A mismatch gives
  `Plan changed since simulate; simulate again`. A pool missing on the first read gives `NOT_FOUND`.
  In both runs, use `--tr` for transportable owners and `--owner PROG|CLAS|FUGR` for shared names.
  A lost reply gives `PARTIAL` and exits 1 without resending (#27):
  `a text pool cannot be settled from a new session; check with read before retrying`.
  See [Delete a text pool](docs/getting-started.md#delete-a-text-pool).
- `abapreach check <DIR> --conn <ID>` walks a directory and maps abapGit file names to programs,
  interfaces, classes and class includes. It checks them in SAP without saving anything (#21).
  Each file gets `OK`, `ERROR`, `SKIPPED` or `UNCHECKED`, followed at the end of the run by
  `SUMMARY: <n> files, <e> with errors, <u> unchecked`. A missing object is `UNCHECKED`; a function
  group file is `SKIPPED`. Exit 0 means no errors or unchecked files. Any syntax error gives 1,
  even with unchecked files. Unchecked files without a syntax error, or a refusal, give 2.
  If backend attempts produce no result, the exit is 2 with no `SUMMARY:` line. Use
  `--backend adt|rfc` to select one backend. The MCP server has no `check` tool.
  See [Check a directory](docs/getting-started.md#check-a-directory).
- `abapreach read <KIND> <NAME> <OUT> --version <id> --conn <ID>` writes the selected version's
  source instead of the active source. Use a five-digit ID from `versions`. The command reads
  the version list over ADT HTTP or RFC, then sends one `GET` for the selected source. It refuses
  an ID that is not in the list. The read does not write to SAP or take a lock. `--include` and
  `--fugr` work as they do with `versions`.
  `--version 99999` writes the inactive source and prints to stderr:
  `W: version 99999 is the inactive version (not activated yet)`.
  `versions` ends the inactive entry with ` inactive`. Before connecting to SAP, the command
  checks the kind, options and output path. An existing `<OUT>` requires `--force`.
  For an unsupported kind, the command stops with
  `STOP: --version applies only to PROG, FUNC, CLAS and INTF`.
  With `--lines` or `--main`, it stops with
  `STOP: --version reads the whole source; it takes no --lines or --main`. (#30)
- The MCP tools `abap_read_source`, `abap_simulate`, `abap_deploy`, `abap_create_simulate` and
  `abap_create` take type `TEXT` and an optional `owner` (`PROG`, `CLAS` or `FUGR`). Both delete
  tools refuse `TEXT`. These calls follow the CLI rules and use one temporary class per run.
  A read returns the XML rows and their `hash`. It counts as a write for the single in-flight slot
  and the `mcp_write` policy.
  Deploy: only the write call takes `tr`. The `plan_token` binds the SHA-256 of the XML and the
  `owner`, not `tr`. Under `confirm`, the question shows the owner and the request before the write.
  Create: `source` is required, and `text` and `package` are refused. Both calls take the same
  `owner` when one is needed, and the `plan_token` binds it.
  See [Text pool](docs/mcp.md#text-pool-text). (#27)
- An optional server `id` in `connections.json` takes the place of `systemId` in the connection ID,
  credential keys, SAProuter key and MCP policy key so two servers with the same SID can share
  one file. `systemId` stays the SID. An invalid `id` stops the file from loading with a message
  ending in `must be one or more of A-Z, 0-9, _ and -`. `"id": null` is the same as no `id`.
  Each `id`, or `systemId` when no `id` is set, must be unique. A collision involving an `id` gives
  `duplicate id or systemId <KEY> in servers[<n>] and servers[<m>]`. For a server `id` starting with
  `-`, printed commands use `--conn=<id>` with the full connection ID after `=`. See
  [Two systems with the same SID](docs/getting-started.md#two-systems-with-the-same-sid). (#29)
- `ping` compares the configured `systemId` with the SID SAP reports, ignoring case, and writes
  `ERROR: systemId <configured> but the system answers <real>` to stderr on a mismatch (exit 1);
  `abap_ping` returns that line as an error result. `doctor` makes the same comparison and prints
  the error on stdout after the `instance` line (exit 1). With no SID, both print
  `W: SID not checked: <reason>` on the same streams without changing the exit code; the reason
  is `no system id in the reply` or the reason the reading failed, in which case `doctor` shows
  `instance unknown (<reason>)` before the warning.
  See [Ping the system](docs/getting-started.md#ping-the-system). (#29)
- `read --version <id> --diff` adds a unified diff from the selected version to the active source
  after the usual two stdout lines, with headers `--- version <id>` and `+++ active` and three
  lines of context. It prints `DIFF: none` if the sources match after the same normalization used
  for the hash. Both results exit 0, and `--diff` does not change the version source written to
  `<OUT>` or suppress the inactive version warning. If the active read fails, the command leaves
  `<OUT>` untouched and prints no diff. `--diff` without `--version` is a usage error (exit 2)
  before any connection or file write. See
  [Read an old version](docs/getting-started.md#read-an-old-version). (#30)

### Changed

- `read`, `deploy`, `create` and `doctor` have one-line descriptions in `--help`. `deploy --help`
  says that the SAP syntax check in `--simulate` covers existing `PROG`, `FUNC`, `CLAS` and `INTF`
  objects, and that `TRAN` has no deploy. `versions --help` says the list is in the order SAP sends
  it (newest first on every tested release). (#21)
- The `HALF_DELETED` error of `delete` and the `RUNNER_LEFTOVER` hint of a half-deleted class
  point to `delete CLAS:<NAME> --remains` where it can remove the remains, instead of telling you
  to ask your SAP administrator. The error says
  `delete CLAS:<NAME> --remains removes the class-pool includes` for a class with a complete list
  of class-pool includes and no class definition row. The hint prints the two `--remains` commands
  when the include list is complete. A class with only its directory entry, a class whose include
  list reached the row limit or that still has a class definition row, a program and an interface
  keep the old text. See
  [the class remains rules](docs/deploy-safety.md#remove-the-remains-of-a-half-deleted-class).
  (#38)

### Fixed

- `run PROG` and `run SNIPPET` print `RAN` as the last stderr line when they run to their end.
  Stdout, exit codes and the MCP result are unchanged. `run SNIPPET --simulate` warns once on
  stderr after a successful check if it finds a `WRITE` statement, whose output is not captured:
  `W: snippet line <n>: WRITE output is not captured; use print( ) to return text`.
  The warning also appears when a statement starts with `write` for another reason, as in
  `write = 1.`. See
  [Run a snippet](docs/getting-started.md#run-a-snippet) and
  [Results](docs/getting-started.md#results). (#43)
- `deploy` and `deploy --simulate` print `REJECTED: lock failed: HTTP <code>: <SAP text>` and exit 1
  when SAP refuses the lock over ADT HTTP or RFC SADT. ABAPReach closes the session without
  writing source or unlocking. The line uses SAP's `localizedMessage`, with runs of whitespace
  collapsed to single spaces, and prints it whole up to 200 characters. For longer text it cuts
  before the last space in the first 200 characters, keeps the first 200 (trimmed) if character 200
  or 201 is a space, or prints `(message cut)` if there is no such break. An empty, non-XML,
  malformed or truncated body, or a missing or blank `localizedMessage`, gives the bare line
  `REJECTED: lock failed: HTTP <code>`. The line names the owner only if SAP's text does; ABAPReach
  does not look it up separately. See
  [Recommended sequence](docs/deploy-safety.md#recommended-sequence). (#42)
- `read CLAS /<NS>/<NAME>` reads the main source of a namespaced class over ADT HTTP and RFC, or a
  local include with `--include`, where it previously stopped with
  `a namespaced CLAS name has no verified source path yet`. `versions`, `read --version` and writes
  still refuse namespaced class names. `check <dir>` still reports a namespaced class file as
  `UNCHECKED`; see [Check a directory](docs/getting-started.md#check-a-directory). (#37)
- `ping`, `doctor` and the MCP tool `abap_ping` print `***` for a whole value that is, or is part
  of, a configured secret (the password or the SAProuter route; letter case ignored): the system
  id, release, kernel, database, operating system, and the host and SID of the instance name,
  each on its own. The host and the SID also print `***` when they overlap an occurrence of a
  secret in the name. A SID that is part of the password gives `instance appx_***_00` and
  `system id ***`. The instance number is not tested on its own, but the scrub of the whole line
  still applies to it, and the SID check compares the SID as SAP reported it. See
  [Ping the system](docs/getting-started.md#ping-the-system). (#29)
- When SAP answers a runner activation with `Method "<X>" is not declared or inherited` and
  names the runner's own class, ABAPReach removes that class and verifies that it is gone before
  retrying under a fresh class name. This avoids spending all 3 retries on the same broken
  class. The error occurred on the 7.50 system with six lanes running in parallel. In the rc.4
  stress check, 0 of 69 deletes ended `failed after 3 retries`. See
  [0.19.0 release checks](docs/behavior-differences.md#0190-release-checks-rc4).

## [0.18.4] - 2026-12-12

### Added
- `abapreach versions <KIND> <NAME> --conn <ID>` lists the version history of a `PROG`, `FUNC`,
  `CLAS` or `INTF`, in the order SAP returns it (newest first on every release probed). Each entry
  is one `VERSION <id> <updated> <author> <request>` line, with the request text added when SAP
  gives one. A field that SAP leaves out prints as `-`. An entry with a blank or missing id is
  skipped and counted in one `W:` line. The last line is `VERSIONS: <n>`. `--include` picks a
  class include. `--fugr` names the function group of a `FUNC`, and ABAPReach checks it against
  the group that the SAP search returns (#30). `--backend adt|rfc` pins one backend. See
  [List the versions of an object](docs/getting-started.md#list-the-versions-of-an-object).
- `abapreach read TEXT <NAME> <OUT> --conn <ID>` reads the active text pool of a program, class or
  function group in the logon language through the temporary runner class. It writes the pool to
  `<OUT>` as XML rows and prints their hash. If more than one object has the name,
  `--owner PROG|CLAS|FUGR` picks one. A `TEXT` deploy, create or delete is refused (#27). The MCP
  server has neither command: `versions` has no tool, and `abap_read_source` takes no `TEXT` type
  and no `owner`. See
  [DDIC objects and transaction codes](docs/getting-started.md#ddic-objects-and-transaction-codes).
- The CLI prints `I: creating the temporary runner class <NAME> for this command; ...` on stderr
  before it sends the create request of a class that several runs share, so a process that is
  killed still leaves a name to look for. See
  [one class for a command](docs/deploy-safety.md#ddic-and-tran).
- When an MCP call leaves temporary runner classes in SAP, the data of the call lists their names
  in `runner_leftovers`, in the order the classes were left. One call can leave two classes.
  `runner_leftover` keeps the first name. Without a class that stays, neither field is present.
  See [DDIC and `TRAN` types](docs/mcp.md#ddic-and-tran-types).
- `ABAPREACH_RUNNER_TRACE=1` makes the CLI print, on stderr, one `RUNNER_TRACE:` summary line for
  every runner cycle and one `RUNNER_TRACE_STEP:` line for each distinct request key of the cycle.
  The summary holds the last runner class name, the backend, the POST transport, how the cycle
  ended, and the number and total time of session opens, session closes, requests and retry pauses,
  with the number of requests that met a transport error and of replies outside 200 to 299. A step
  line holds the method and path of a request (the class name written as `<N>`, only the `_action`
  and `version` query parameters kept) and the count, failures, replies outside 200 to 299 and time
  of the requests with that key. The trace counts the requests that the runner sends through its
  session; a CSRF token fetch, a logoff that the HTTP transport runs inside a request, a table read
  and a system information call are not counted. The lines carry no payload, header, user, lock
  handle or class source. Only the value `1` turns the trace on. An MCP server that is started
  with the variable set also adds the lines, in the `notes` of the result of a tool call that runs a
  runner cycle. See [Runner trace](docs/getting-started.md#runner-trace).

### Changed
- A CLI `deploy` of a DDIC object uses one temporary runner class for both runner runs. Run 1
  creates it, run 2 rewrites and activates it under the same name, and the end of the command
  removes it. The `RUNNER:` line of a run in the shared class ends with
  `kept for the command, removed at its end`, unless the class stays in SAP (see Fixed). `read`,
  `create`, `simulate` and every MCP call keep a class for each run. See
  [one class for a command](docs/deploy-safety.md#ddic-and-tran).
- A CLI `delete` or `delete --simulate` batch with two or more DDIC or `TRAN` rows runs all of
  them in one temporary runner class and removes it when the batch ends, except a retired class
  (next entry). A delete of one DDIC or `TRAN` row and every MCP row keep a class for each run.
  See
  [one class for a command](docs/deploy-safety.md#ddic-and-tran).
- If the status of a run in a shared class is unknown (a lost classrun reply, or a reply that
  cannot be believed, such as an HTTP 5xx), ABAPReach retires the class. It sends nothing more to
  the class, never removes it, and reports it as `RUNNER_LEFTOVER` with a hint that the classrun
  may still be in progress. See [uncertain run](docs/deploy-safety.md#ddic-and-tran).
- The CLI prints every `RUNNER_LEFTOVER` report of a shared class on stderr as soon as it closes
  the class, in the order the classes were left. They come after the `I:` line that named the
  class and before the `W:` notes and the `STOP:` line of the command. The command exits 1, or 130
  after a signal. See
  [leftover reports](docs/deploy-safety.md#ddic-and-tran).
- A runner write or activation that a parallel session of the same user disturbed is retried up to
  three times, not once, under the same class name. The pause before a retry grows: 1 to 3, 2 to
  4 and 3 to 5 seconds. Each retry prints `W: runner <stage> retry <n> of 3: <reason>`, and a
  third failed retry ends the row with `runner <stage> failed after 3 retries: <reason>`. If a
  retry needs a new session and none can be opened, the row ends with
  `runner <stage> failed at retry <n> of 3: <reason>; a new session could not be opened: <error>`.
  The one retry of runner creation is unchanged. A run whose creation used that retry has no
  retry left for a write or activation failure: its row ends at once with
  `runner <stage> failed after one retry: <reason>` (#33). See
  [runner retries](docs/behavior-differences.md#sap-740-runner-creation).

### Fixed
- The `RUNNER:` line of a run whose class stays in SAP no longer ends with `removed after the
  run`. A retired run ends with `retired, left in SAP`, and a run whose cleanup could not remove
  the class or prove it gone ends with `left in SAP`. See
  [`RUNNER:` tail](docs/deploy-safety.md#ddic-and-tran).
- `delete --simulate` and `delete` report `HALF_DELETED` for an interface (`INTF`) that ADT does
  not find (HTTP 404) when its `TADIR` entry, its `SEOCLASS` row or its source rows remain, instead
  of `NOT_FOUND` (#33). The same check runs when ADT returns metadata without a package and no
  `TADIR` entry exists, instead of `REJECTED`. An interface whose metadata names no package but
  whose `TADIR` entry remains is still `REJECTED`. See [Delete](docs/deploy-safety.md#delete).
- After a delete that SAP answers OK, or that a new session settles as gone after a lost reply
  (`DELETED (reconciled)`), `delete` reads once more for the remains of a class, program or
  interface. A row that still has a directory entry or source rows reports `HALF_DELETED` instead
  of `DELETED`, counts as `FAILED` and makes the command exit 1. The delete is never sent again.
  A `TADIR` row flagged `DELFLAG = X` is not a remain (#33). See
  [Delete](docs/deploy-safety.md#delete).
- A `delete` batch that mixes ADT rows with DDIC or `TRAN` rows is no longer run again on the
  other backend once an ADT row started its `LOCK` or a DDIC or `TRAN` run started, on the CLI and
  on MCP. A second run would repeat what the first one did and drop the report of the batch. See
  [Delete](docs/deploy-safety.md#delete).
- A `systemId` in `connections.json` that is not upper case now stops the load and names the file
  and the entry, for example `<file>: systemId dev in servers[1] must be upper case`, instead of
  `unknown system DEV` at the first use of the connection (#31). See
  [Configure a connection](docs/getting-started.md#configure-a-connection).
- An interrupt that arrives just as a write guard ends is no longer missed. The interrupt handler
  now sets the cancel flag before it reads the guards, so the check that follows the guard sees the
  interrupt. See [Trace files and interrupts](docs/getting-started.md#trace-files-and-interrupts).

## [0.18.3] - 2026-12-05

### Fixed
- ABAPReach refuses to load `connections.json` when two `systemId` entries match, even if their
  case differs (#28). See [Configure a connection](docs/getting-started.md#configure-a-connection).
- When a typed search reply omits a package, `search` looks it up for supported object types and
  fills in a missing description if the lookup supplies one (#24). See
  [Search objects](docs/getting-started.md#search-objects).
- `sql` wraps long statements to fit SAP's limit of 255 UTF-16 code units per line and refuses
  tokens longer than that limit (#22). See [Run SQL with joins](docs/getting-started.md#run-sql-with-joins).
- The runner activation retry now covers a message that the temporary class itself does not
  contain `IF_OO_ADT_CLASSRUN`. One retry may not be enough under heavy parallel load (#33). See
  [runner retries](docs/behavior-differences.md#sap-740-runner-creation).
- If the temporary runner class is gone but its directory entry remains, ABAPReach checks for
  leftover class-pool includes and reports what it finds (#33). See
  [runner cleanup](docs/deploy-safety.md#ddic-and-tran).
- `delete --simulate` and `delete` report `HALF_DELETED` when a class or program is missing but
  ABAPReach finds its directory entry or source remains (#33). See [Delete](docs/deploy-safety.md#delete).
- A data preview reply cut short inside an XML element now returns an error instead of partial
  rows (#33). See [data preview behavior](docs/behavior-differences.md#read-table-against-the-reference-rfc-read-table).

### Known limitation

ABAPReach reports `HALF_DELETED` only for classes and programs in `delete --simulate` and
[`delete`](docs/deploy-safety.md#delete). For an interface whose SAP object directory entry is gone
but whose source remains, ABAPReach reports `REJECTED` with
`ERROR: cannot read INTF <NAME>: package is unknown` if SAP returns metadata without a package,
or `NOT_FOUND` if SAP returns HTTP 404 instead of metadata. In either case, ABAPReach sends no
delete request and writes nothing to SAP for that interface; ask your SAP administrator to remove
the remains.

## [0.18.2] - 2026-11-29

### Fixed
- A runner is a temporary helper class ABAPReach creates in SAP to run one step, then removes.
  If runner creation over RFC fails with
  `protocol error: RfcInvoke: An exception has occurred that was not caught. (RFC code 3)`,
  ABAPReach retries once with a fresh class name after confirming that the first class is gone.
  The error was observed only on SAP 7.40. The retry applies to matching RFC errors on any SAP
  release and leaves ADT HTTP unchanged. See
  [runner creation and rejection messages](docs/behavior-differences.md#sap-740-runner-creation).

## [0.18.1] - 2026-11-28

### Fixed
- A runner is a temporary helper class ABAPReach creates in SAP to run one step, then removes.
  ABAPReach checks its inactive source before activation. A write or activation that a parallel
  session of the same user disturbed (`Implementation missing for
  method ...`, `Class ... does not exist`, where the class may be another one of the same user's
  activation, or `Method "..." is not declared or inherited in class "<runner class>"`, for the
  runner's own class only) is retried once under the same class name after a
  random pause of 1 to 3 seconds. The retry is shown as one `W: runner <stage> retried once:
  <reason>` line. The one retry is shared by all stages; a second failure ends the row with
  `REJECTED: runner activate failed after one retry: ...` or, for the inactive-source check,
  `REJECTED: runner source check (inactive) failed after one retry: the inactive class source
  differs from the generated source` (or `...: the class has no inactive source`). On RFC every
  library error closes the connection, so the retry and the cleanup run on a new session; when
  none can be opened the text is `REJECTED: runner <stage> failed after one retry: <reason>; a
  new session could not be opened: <error>` and the cleanup says so in a `W:` line.
- An activation error inside the snippet of `run` (even `Implementation missing` of a local
  class) is never retried: it stays a `SNIPPET_ERROR`.
- Such a failure, and a classrun POST that answers 404 on a system whose discovery lists classrun,
  no longer reports `needs ADT classrun; not available`. That STOP now names its stage
  (`(activate)` or `(POST 404)`), and an activation error that only mentions
  `IF_OO_ADT_CLASSRUN` is no longer taken for a missing interface.

### Known limitation

The 0.18.1 live acceptance check for runners under parallel load was not fully met. On the 7.40
system, four lanes ran at once on rc.3 as one SAP user with the test harness's runner lock off.
Each lane was one test process for one access path on one host. The two DDIC scenarios,
`m6-dtel-base-mismatch` and `m6-stru-text-mismatch`, each ran on three RFC lanes. A cell is one
scenario on one access path. The ADT lane does not run these scenarios on this release.

Two of the six RFC runs ended `REJECTED` during runner creation with
`runner create failed: protocol error: RfcInvoke: An exception has occurred that was not caught. (RFC code 3)`.
The SAP short-dump log (`ST22`) showed `UNCAUGHT_EXCEPTION` in the SAP standard class
`CL_OO_CLIF_SOURCE`. Version 0.18.1 does not retry this error. The other four RFC runs passed, and both
failed cells passed when rerun one lane at a time, with a clean sweep. The same error stopped a `TRAN`
read in the rc.2 `m6-tran-lifecycle` cell on macos-arm64 `rfc-sdk` with parallel lanes.

On SAP 7.40, several ABAPReach processes for the same SAP user can hit this error if they create
runner classes at the same time. The checks saw `CREATE: REJECTED` and the error text on separate
lines for DDIC create, `REJECTED: runner create failed: ...` for DDIC deploy, and
`ERROR: runner create failed: ...` for the `TRAN` read. DDIC create and deploy also print a
`W: runner create failed: ...` warning. The code uses `ERROR: runner create failed: ...` for
`run PROG` and `run SNIPPET` too; the release checks did not see this error on those commands.

The requested operation never ran. The failed creation can leave a temporary class behind;
ABAPReach runs its usual runner cleanup. Run DDIC, `TRAN`, `run PROG` and `run SNIPPET` operations
for one SAP user one at a time on 7.40, or rerun the rejected command. A retry is planned for 0.18.2.
See the [0.18.1 release checks](docs/behavior-differences.md#0181-release-checks-rc1-to-rc3).

## [0.18.0] - 2026-11-27

### Added
- MCP deploy by edits: `abap_simulate` and `abap_deploy` take `edits` (an array of `{old, new}`, each
  `old` matching exactly once in the live source, applied in order) and `base` (the live hash)
  instead of `source`. Pass exactly one of `source` and `edits`. The checks, the diff and the syntax
  check run on the resulting full source. A bad edit stops with `edit N: old not found`,
  `edit N: old matches K times; add context` or `edit N: old is empty`, and nothing is written. The
  `plan_token` binds `base` and the hash of the edits in place of the source hash, and the deploy
  stops without writing when its result differs from the simulated one. `PROG`, `FUNC`, `CLAS` (with
  local includes) and `INTF`; not the DDIC types, `TRAN` or `create_include`.
- `abap_read_source` with `lines` also returns `hash`, the hash of the whole source, so a client can
  send edits without a full read. A partial read without `hash` means the source holds a configured
  secret.
- `sql [--rows N] (QUERY | --file F)` runs one read-only `SELECT` with joins through the ADT
  freestyle data preview: `INNER` and `LEFT [OUTER]` joins, `WHERE`, `GROUP BY`, `HAVING`,
  `ORDER BY`, `DISTINCT` and the aggregates `COUNT`, `SUM`, `MIN`, `MAX` and `AVG`. The grammar is
  closed: ABAPReach parses the statement and sends only its canonical single-line rendering, and the
  RFC admission boundary refuses a freestyle body that is not canonical. Subqueries, `UNION`,
  `EXISTS`, `WITH`, `INTO`, `UP TO`, host variables, path expressions, comments, `RIGHT` and `CROSS`
  joins and the client options are refused with `STOP` (exit 2) before anything is sent. The
  `read_table_denied` list applies to every table and view in `FROM` and `JOIN`, and a view is read
  only when `DD26S` lists its base tables and all of them are allowed (CDS entities, generated CDS
  SQL views and unknown names are refused). The output has the shape and the 1 MiB cut of
  `read-table`.
- `search PATTERN [--type T] [--max N]` finds objects by name through the ADT object search
  (`quickSearch`). `*` is the only wildcard. One line `<ADT type> <name> package=<P> <description>`
  per object, then `SEARCH: <n> objects`; exit 0 also without a hit. `--type` takes `PROG`, `FUNC`,
  `FUGR`, `CLAS`, `INTF`, `DTEL`, `DOMA`, `TABL` (transparent tables), `TTYP`, `TRAN`, `DDLS` or
  `MSAG`; a release that ignores the filter is filtered locally, with a `W:` line. `--max` takes 1 to
  1000 (default 50).
- `where-used TYPE NAME [--max N]` lists the objects that use `PROG`, `FUNC`, `FUGR`, `CLAS`,
  `INTF`, `DTEL`, `DOMA`, `TABL` or `TTYP`, one line `USED-BY <TYPE> <NAME> package=<P> via=<ADT|table>`
  each, then `WHERE-USED: <n>`. It asks the ADT `usageReferences` search first. For a DDIC type whose
  collection the release does not list (or that answers 404 or 500) it reads the cross-reference
  tables `WBCROSSGT`, `DD03L` and `DD04L` instead, tags the lines with the table and prints a `W:`
  line. A `TABL` uses the `tables` or the `structures` collection by its table class. A reply over
  64 MiB is refused (`--max` only cuts the printed list). Objects only, not lines of code; `MSAG`
  and `TRAN` stop.
- `dumps [--date YYYYMMDD] [--user U | --all] [--rows N]` lists the ST22 short dumps from table
  `SNAP`, newest first (default: the logon user, the last 7 days, 20 rows), and `dump <id>` shows the
  error, program, include, line, user, client, the short text and the source around the failing line.
  The dump text is read from `FLIST` to `FLIST08`. `--all` shows every user's dumps; it is a display
  filter, not an access boundary (`SNAP` is not on the `read_table_denied` list). On the 7.50 system the
  data preview refuses `SNAP`: the RFC paths read it through `RFC_READ_TABLE` (this needs an English
  logon). Without `--backend` and with RFC configured, ADT HTTP moves on to RFC (the MCP tools have no
  `backend` argument); with `--backend adt` or without RFC it stops with the hint `--backend rfc`.
  There, `dump` through a single-byte RFC library (the SAP GUI for Windows `sapnwrfccm.dll`) stops
  before any call with `STOP: this RFC library uses single-byte characters and cannot read the dump
  text of SNAP on this release; use the SAP NW RFC SDK (ABAPREACH_RFC_LIBRARY) to read it`: the server
  cannot send the dump text to that library and writes a short dump for every attempt. `dumps` works.
- `ping [--backend adt|rfc]` shows the system, the application server instance that answered and the
  round trip time, from `/system/information` over ADT HTTP and `RFC_SYSTEM_INFO` over RFC. On the
  7.40 system, which has no `/system/information`, the instance is `unknown` over ADT HTTP and the
  exit code is 0. `ping` prints the instance name in clear, as SAP reports it. `doctor` prints the same
  reading with the host masked: `instance ***_<SID>_<NN>`, or `instance ***` for a name of another shape.
  An instance that cannot be shown gives `instance unknown (<reason>)`, where the reason is one of a
  fixed set of categories (never error text).
- MCP read tools `abap_sql` (`conn`, `query`, `rows`), `abap_search` (`conn`, `pattern`, `type`, `max`),
  `abap_where_used` (`conn`, `type`, `name`, `max`), `abap_dumps` (`conn`, `date`, `user`, `all`, `rows`)
  and `abap_dump` (`conn`, `id`, `all`). They are listed under `mcp_write: off`, honor
  `read_table_denied` as the commands do, and replace a result that holds a configured secret with
  `REJECTED: payload contains a configured secret`.
- MCP read tool `abap_ping` (`conn`): the same reading as `ping`, with the instance name in clear.
  The structured result has `backend`, `instance`, `instance_unknown`, `system_id`, `release`,
  `kernel`, `database`, `os`, `round_trip_ms` and `includes_logon`. It is listed under `mcp_write: off`.
- RFC admission: exact shapes for the freestyle data preview, the object search, the where-used
  search and `/system/information`; each refuses a broader shape. The search shape is also the one
  the function group lookup and the `doctor` leftover search use. The RFC transports gain typed
  `RFC_SYSTEM_INFO` and `RFC_READ_TABLE` calls (the latter only for the 7.50 `SNAP` fallback).

### Changed
- `read-table` asks the ABAP dictionary about the table before it reads it (`DD02L`,
  `DDLDEPENDENCY`, `DD26S`), with the rules of `sql`. A dictionary refusal (a view over a denied
  table, a generated CDS SQL view, a CDS entity, a structure, an unknown name) is now `STOP` with
  exit 2; it was `REJECTED` with exit 1. A lookup that fails stays `REJECTED` with exit 1. The check
  needs up to 24 lookups, so a view with more than about 21 base tables is refused.
- Every MCP deploy (`abap_simulate` and `abap_deploy`, with `source` or with `edits`) is refused with
  `REJECTED: payload contains a configured secret` when the live source of the object holds a
  configured secret (the logon password, the SAProuter string or its host fragments; a fragment
  that equals a configured server host, `adt.host` or `rfc.ashost`, is not a secret). The refusal
  comes before any base check, edit, diff or hash, and the re-read under the lock is guarded the same
  way. A source that holds the same literal as a router host fragment is refused over MCP too; use
  the CLI for it. The CLI is unchanged.
- An MCP `abap_deploy` of a full source whose live source moved since the simulation stops with
  `STOP: live changed since your read: base does not match`, the text of a deploy by edits, instead of
  naming `--base` and the live hash. The CLI text is unchanged.
- The same applies to an MCP deploy of a DDIC type (`abap_deploy` with an XML source).
- `abap_read_table` checks every cell for a configured secret as SAP sent it, including the rows past
  the 1 MiB output cut; a secret in a row that was cut from the text now gives
  `REJECTED: payload contains a configured secret`.
- An MCP call with a `conn` that names no configured system and client gets
  `STOP: unknown connection id; use <SID>_<client> of a configured system and client` and no longer
  has its value quoted back. The CLI text is unchanged.
- Every result of an MCP read tool, an argument error included, is scrubbed of the secrets of the
  connection at one place before it is returned. `dumps` and `dump` drop Unicode format characters
  from every field, as `search` and `where-used` do.
- `search` and `where-used` print a `W:` line when objects without a usable name were left out, and
  `dumps` prints `-` for an empty user or client.

### Fixed
- `read-table` checks the base tables of a view against the `read_table_denied` list (0.17.1 already
  checked the direct `DD26S` bases). New in 0.18: the check follows views over views, refuses a
  generated CDS SQL view (found through `DDLDEPENDENCY`) and an unknown entity, and a refusal is
  `STOP` with exit 2.

## [0.17.1] - 2026-11-25

### Changed
- Fault-injection builds: `hold-post:<ms>` also prints `FAULT: classrun POST sending` on stderr right
  before the classrun POST request starts (the POST session may still log on after it), so the live
  Ctrl-C cells can press while the POST is in flight. Release builds are unchanged.

### Fixed
- Tests: the `hold-post` test sets its cancel flag from the fake POST handler instead of a fixed
  1000 ms sleep; the source check of the `hold-post` call reads only `fn post(` and pins its order;
  `hold_post` is proven to wait its time; `RFC_CLOSED` with the 758 screen dump text is a runtime
  failure.
- Docs: the doc comment of `is_runtime_error_body` names the 758 ADT page and its fixture.

## [0.17.0] - 2026-11-23

### Added
- `inactive [--all]` lists the inactive objects of the logon user (`<ADT type> <name> <user>`, an
  include also names its main program); MCP tool `abap_inactive`. The reply shape of the list was
  checked live on the 7.50, 7.40 and 758 systems; `--all` sends `?USERNAME=*`. An entry marked
  deleted ends with ` deleted`, and `activate` refuses it. The owner of an entry in the flat 7.40
  feed comes from the version feed, never from `adtcore:responsible`.
- `activate [--simulate] TYPE/SUBTYPE:NAME...` activates own inactive Z/Y objects (`PROG/P`,
  `PROG/I`, `CLAS/OC`, `INTF/OI`, `FUGR/FF`), one activation request per object with the worklist
  resend of a transportable class, and proves the result against the inactive list. It refuses a
  productive client (`T000`), `FUGR/F` and every foreign or unlisted object before any request. MCP
  tools `abap_activate_simulate` and `abap_activate` (plan token, `mcp_write`).
- `aunit PROG|CLAS|FUGR NAME` and `aunit --package P` / `--tr TRKORR` run ABAP Unit (harmless
  tests, every duration) and print `<kind> <level> <prog> <class>-><method>: <text>`; exit 0 only
  without alerts. It refuses a productive client and a policy `run: off`. MCP tool `abap_aunit` sits
  behind the policy `mcp_run: confirm` (default `off`) and `mcp_run_allow`: every object of the call
  (also each object a `--package` or `--tr` batch resolves to) must be on the list as `TYPE:NAME`,
  otherwise the whole call is refused before any test runs, naming the missing objects. A batch of
  more than 60 objects is refused (the confirmation form lists 60; the CLI keeps 100). The human
  confirms every call. The reply shape of the run was checked live on the 7.50, 7.40 and 758 systems.
- RFC admission: the ABAP Unit run configuration (harmless tests, one object) and
  `inactiveobjects?USERNAME=`.
- Fault-injection builds accept `hold-post:<ms>` (pause after the classrun POST, marker
  `FAULT: classrun POST done, pausing N ms`), so the live Ctrl-C cells land after the POST on a slow
  system.
- `run CLAS <class>` (0.17.0): executes an existing class that implements `IF_OO_ADT_CLASSRUN`
  and prints its reply as is. `run` is not a dry run. `run --simulate --plan <FILE>` reads the
  class (exists, active, interface, package, author, active source hash) and the client role and
  writes the plan file; the run needs that file under the default policy and stops when the
  arguments or the live facts differ. Only `Z` and `Y` names run, `--allow-standard` allows a
  standard class; a productive client (`T000-CCCATEGORY = P`) refuses every run. The request is
  sent once from a new session; `--timeout` (default 600, at most 3600) bounds it over ADT HTTP
  and is refused on RFC. Outcomes: reply and exit 0, `RUN_FAILED: runtime error; see ST22
  (dumps)`, `RUN_UNKNOWN: the reply was lost; the code may have run`, `REJECTED`, `STOP`. The
  first Ctrl-C prints `I: run in progress on the server; waiting for the reply (Ctrl-C again to
  leave)` on stderr and waits for the reply, the second leaves with exit 130. A temporary runner
  class (the `runner_prefix` of the connection or `YCL_ABAPREACH_RUN_`, plus exactly eight characters
  of `0-9A-Z`) is never run. The plan binds the main source of a class or report, not the
  includes it calls.
- `run PROG <report>` (0.17.0): submits an active executable report inside the temporary runner
  class (`SUBMIT ... EXPORTING LIST TO MEMORY AND RETURN`, new runner mode `RUN_PROG`) and prints
  its list. `--param NAME=VALUE` (parameters and single-value select-options, values up to 45
  characters) and `--variant` are checked against the selection screen; the plan binds the report
  name, its source hash, `SUBC`, package and every option, and the class compares the active source
  hash again right before `SUBMIT` (`REJECTED: report changed since the simulate`). The class
  checks `S_PROGRAM` (`SUBMIT`) and `TRDIR-SUBC = 1`. `run PROG` and `run SNIPPET` work on
  development systems only: they stop before any change on a system or client that forbids
  repository changes.
- ALV capture for `run PROG`: a grid the report shows (`CL_SALV_TABLE`,
  `REUSE_ALV_GRID_DISPLAY`) is captured with `CL_SALV_BS_RUNTIME_INFO` and printed as tab-separated
  lines (a header of the column texts, then one line per row); only the visible columns of the field
  catalog by default, `--alv-columns all` for every column (CLI only); amounts and quantities are
  written with their currency and unit decimals; `--alv off` keeps the plain list. One grid per run
  is captured.
- `run SNIPPET <file>` (0.17.0): the statements of the file become the body of a method of the
  runner class; the only output is `print( iv_text )`. A snippet that could leave its method
  (`METHOD`, `ENDMETHOD`, `METHODS`, `CLASS`, `ENDCLASS`, `INTERFACE`, `ENDINTERFACE`, `FORM`,
  `ENDFORM`, `DEFINE`, `END-OF-DEFINITION`, `INCLUDE`, judged per statement, colon chains
  included), a statement left open, a control character or a line over 255 characters is refused
  before any connection. A compile error is `SNIPPET_ERROR: line <n>: <text>` (exit 2) with the
  line of the file; the snippet text and its hash are part of the plan.
- Outcomes of a report or snippet: `RAN` (exit 0, no rollback by ABAPReach, as in SA38),
  `RUN_FAILED: exception <class>: <text>` (a catchable exception; rolled back),
  `RUN_FAILED: runtime error; see ST22 (dumps)`, `RUN_UNKNOWN: the reply was lost; the code may have
  run`, `SNIPPET_ERROR`. `--max-output <bytes>` (default 6 MiB; MCP 1 MiB) is counted by the runner
  in bytes of the reply and ends in `W: output cut after <n> lines` with the outcome `RAN`. The
  payload names the logon user and an expiry (generation time plus `--timeout` plus 20 minutes; RFC:
  75 minutes): a runner class left behind by a second Ctrl-C refuses to run again. The second
  Ctrl-C leaves with exit 130 and prints the `RUNNER_LEFTOVER` lines. The first Ctrl-C prints its
  waiting text (it was not printed before).
- Policy keys `run` (`off`, `plan`, `direct`; default `plan`), `mcp_run` (`off`, `confirm`; default
  `off`), `mcp_run_allow` (exact `TYPE:NAME` entries: `CLAS:`, `PROG:` or `FUGR:`; a plain name stops
  the configuration load; so does a name with a blank, a pattern character, an invalid character or
  a length over the limit of its type) and `mcp_run_snippet` (`off`, `on`; default `off`). `run:
  off` also refuses `run` and `aunit` on the CLI and in MCP. A 0.16 binary stops on a configuration that holds them.
- MCP tool `abap_run` (class, report and snippet), behind `mcp_run` and `mcp_run_allow` (a snippet also
  behind `mcp_run_snippet: on`); it and `abap_aunit` are
  listed only for a connection with `mcp_run: confirm` and `run` not `off`. It always asks the
  human in a form that shows the full content, whatever `mcp_write` says, refuses a confirmation
  longer than 6000 characters, takes the single write slot, and passes its output through the
  secret check. `read_table_denied` does not protect against what a run reads.

### Fixed
- `run PROG` of a report that sends a screen (dump `DYNPRO_SEND_IN_BACKGROUND`) is reported
  `RUN_FAILED: runtime error; see ST22 (dumps)` when the reply carries the English dump text, on
  ADT HTTP and on RFC; it was `RUN_UNKNOWN`. Seen live: on 750 both backends answer `Screen output
  without connection to user`; on 758 RFC answers the same and the ADT HTTP page says `Sending of
  dynpro <program> <screen> not possible: No window system type specified`. On 740 the RFC
  connection closes without a message, and the run stays `RUN_UNKNOWN`, as does any other HTTP 500
  and any other `RFC_CLOSED`.
- `delete FUGR` on SAP_BASIS 758: the member listing has an expandable `FUGR/FF` category node
  without a name, which stopped the delete with `member listing: invalid function module name ""`.
  The category node is skipped; an unnamed module node is still an error.
- `aunit` on SAP_BASIS 758: the existence read of the object sent `Accept: application/xml`,
  which the release answers with `HTTP 406`; it now accepts any representation.
- TABL conversion check on SAP_BASIS 758: the release has no function module `DD_DECIDE`, so the
  runner aborted and `deploy TABL` printed `ERROR` (`the simulate status is uncertain`). A change
  that needs the conversion verdict is now `REJECTED: The conversion check of <table> is not
  available on this release (no function module DD_DECIDE)`. Changes decided before that step
  (new tables, no change, table class) are unaffected.

## [0.16.1] - 2026-11-20

### Added
- `deploy`, `deploy --simulate` and `delete` over ADT: `--tr <request>` now adds a transportable
  object that no open request holds (the lock answers no `CORRNR`) to that request. Before any
  write ABAPReach reads the request from `E070` over the data preview and stops unless it exists,
  is a workbench request and not a task, is modifiable, and is owned by the logon user or holds a
  modifiable task of that user. `deploy` prints `transport request <request> (object added)`;
  `deploy --simulate` prints `WILL ADD <TYPE> <NAME> to <request>`. Without `--tr` the STOP stays
  and names the way out. The MCP `tr` argument follows the same rule.
- `doctor` prints `RUNNER out type: <interface>`, the type of the classrun `OUT` parameter, and a
  `RUNNER orphan: <class>` line for each runner class that has a `TADIR` row and no class. When
  either orphan preview returns its limit of 50 rows, `doctor` prints `RUNNER orphans: more than 50
  rows, list incomplete` instead of a list.

### Changed
- Classrun runner (issue #12): the runner class declares its output reference with the type of
  parameter `OUT` of `IF_OO_ADT_CLASSRUN~MAIN`, read from `SEOSUBCODF` before the class is created.
  `IF_OO_ADT_INTRNL_CLASSRUN` (7.40, 7.50; the generated class is unchanged) and
  `IF_OO_ADT_CLASSRUN_OUT` (newer releases) are known; any other type stops the run (exit 2) and
  names the type found. The new `SEOSUBCODF` read uses `IN` with one value per column, because a
  single-value `=` in a data preview `WHERE` is reported unreliable on some releases (issue #13).
- The source `PUT` of the runner class and of `deploy` (PROG, FUNC, CLAS, INTF and class includes)
  sends `Accept: text/plain`; a release that refuses a source `PUT` without it answered
  `HTTP 400: Accept header missing` (issue #12).
- Runner cleanup proof: after the class `GET` answers 404, a new session reads `TADIR` for the
  runner name. A row left there is a leftover (`RUNNER_LEFTOVER`); a failed read is
  `W: runner cleanup proof failed: TADIR <reason>` and also counts as a leftover. The same check
  runs when a lost create leaves the class state unknown and the class `GET` answers 404. When only
  the `TADIR` row is left, `RUNNER_LEFTOVER` adds `hint: only the object directory entry (TADIR)
  is left; remove it in SE03 (Change Object Directory Entries) or SE80` (issue #12).
- MCP server (issue #15): `connections.json` and `connections.local.json` are re-read on every tool
  call, so a connection added while the server runs resolves. Policies stay as the server started
  with them; a call that finds other policies logs `W: policies changed in connections.json; restart
  the MCP server to apply them` to stderr. A connection absent at start (new server or new client)
  gets the start top-level policies with `mcp_write` off and the built-in tables added to the deny
  list, until restart; a file that no longer parses stops the call with the parse error. A
  connection that the file named at start keeps its start target and credentials: when the file now
  resolves it differently, the call stops with `STOP: connection <ID> changed in connections.json
  since the MCP server started; restart the MCP server to use it` and nothing is contacted. See [MCP
  configuration](docs/mcp.md#configuration).

### Fixed
- `read` creates a missing parent directory of the output path (source, DDIC XML and `TRAN`
  output); a parent that cannot be created is `cannot create directory <dir>: <error>` (issue #14).
- Classrun runner (issue #12): the classrun `POST` now runs on a new session of the cycle backend
  (a new HTTP session, or a new RFC connection posting over SADT), opened after the source check
  and closed after the reply. The cycle session keeps the class lock, the delete and the proofs.
  On some releases (SAP_BASIS 758) a `POST` from the session that created and activated the class
  answered `Class does not implement if_oo_adt_classrun~main method!`, while a new connection ran
  the same class. A new session that cannot be opened is `REJECTED: runner POST failed: cannot
  open the POST session` before any `POST`, and the cleanup still runs.
- RFC backends (rfc-gui, rfc-sdk): a request sent over `SADT_REST_RFC_ENDPOINT` without an `Accept`
  header now carries `Accept: */*`; a request that names `Accept` is sent unchanged. On SAP_BASIS
  758 the endpoint answered `HTTP 400` to such requests, so `doctor` printed `RUNNER leftovers:
  unknown (search failed: HTTP 400)` (issue #12).

## [0.16.0] - 2026-11-12

### Added
- DDIC types `DTEL`, `DOMA`, `TTYP`, transparent tables and `INTTAB` structures (`TABL`), and
  transaction codes `TRAN`, for `read`, `deploy`, `deploy --simulate`, `create`, `create --simulate`
  and `delete`. `TRAN` has no `deploy`: use `create` or `delete`.
- Every operation on these types runs through one temporary runner class, over ADT classrun or RFC
  SADT. The class is named `<runner_prefix><8 characters>` and created in `$TMP` in each cycle, then
  removed. `runner_prefix` is set on a server entry of the config file; the default is
  `YCL_ABAPREACH_RUN_`.
- `deploy` of these types runs two cycles: run 1 shows the diff and the live hash, run 2 writes.
- Conversion verdict: a change that SAP converts with SE14 (for example a shorter field or a new
  type) is rejected with the SE14 reason. Deleting a table that holds rows is rejected.
- `doctor` prints `RUNNER` lines: the classrun availability, the runner prefix, the post transport,
  the preflight facts, and the leftover runner classes with their age and the commands that remove
  them.
- MCP: all seven tools that take a `type` accept `DTEL`, `DOMA`, `TABL`, `TTYP` and `TRAN`;
  `abap_deploy` and `abap_simulate` refuse `TRAN`. See
  [DDIC and `TRAN` types](docs/mcp.md#ddic-and-tran-types).

### Changed
- MCP: `abap_create` and `abap_create_simulate` refuse `prog` for every type except `TRAN`
  (`prog only applies to TRAN`), as the CLI does. 0.15.0 ignored it.
- An unpinned command on a stateless ADT session uses the RFC path. The CLI prints
  `NOTE: ADT HTTP is stateless on this release; the RFC path is used`.
- MCP: `abap_read_source` is no longer read-only (`readOnlyHint` is `false` for every type). A read
  of a DDIC or `TRAN` object takes the single write slot and creates the runner class, so a client
  that auto-allows `abap_read_source` also allows those classes. `abap_delete` always asks.
- DDIC `read`: a run that ends `NOT_FOUND` or `REJECTED` exits 1 and writes no file (Python exits
  2). See [DDIC `read`](docs/behavior-differences.md#ddic-read).
- System change option guard: the runner rejects only `EDTFLAG` `N`, SAP's standard rule. The Python
  tool rejected any non-empty value. See
  [System change option guard](docs/behavior-differences.md#system-change-option-guard).

### Fixed
- RFC backend: the connection now opens with `NO_BASXML=1` (classic RFC serialization). Before,
  `deploy` and `deploy --simulate` of a source of about 59 KB or more over RFC failed with
  `RfcInvoke: The read XML document had an invalid format` (an `XML_FORMAT_ERROR` dump in
  `SAPLSADT_REST`): the server could not read the basXML stream of a high-entropy `MESSAGE_BODY`
  from about 64 KB on.

### Known limitations
- A client killed (SIGKILL) while an ADT HTTP stateful session holds the class lock leaves that lock
  until the server session times out: about 38 minutes observed on a 7.50 system. `doctor` lists the
  runner class and the remove commands; they succeed once the lock is gone.
- Tested so far: the types and `TRAN` pass over ADT HTTP on the 7.50 system and over RFC SADT on the
  7.40 system. RFC SADT also works on the 7.50 system. ADT HTTP cells on the 7.40 system are
  UNSUPPORTED (no stateful session). The classrun POST also runs over RFC SADT, so a connection
  without an HTTP route can use these types.

## [0.15.0] - 2026-11-07

### Added
- `create PROG`: a program (`--subc 1`, the default) or an include (`--subc I`). The name is up to
  40 characters, starts with `Z` or `Y`, and the `--text` is up to 70 characters. `--package`
  defaults to `$TMP`. `create PROG --subc 1` takes an optional FILE and runs a simulate deploy
  after `CREATE: ACTIVE`; it writes no source. `--subc I` takes no FILE: deploy the source after
  the `INCLUDE` statement exists in the parent program.
- Program includes: `read`, `deploy`, `deploy --simulate` and `delete` of an include named as a
  `PROG`. `--main <PROG>` names the main program of an include. Without it, exactly one listed main
  program is used, which is printed as `main <PROG>`.
- MCP: `abap_create_simulate` and `abap_create` take `subc`; `abap_simulate`,
  `abap_deploy` and `abap_read_source` take `main`. `plan_token`s are bound to `subc`, `package`
  and `text`, and an include deploy runs under the main program that its simulate resolved.
- The simulate of a program delete lists the transactions that start the program as
  `WHERE-USED TRAN <tcode>`.

### Changed
- Every ADT HTTP stateful session ends with a logoff (`GET /sap/public/bc/icf/logoff`) on every exit
  path, in the CLI and in MCP. 0.14.0 ended the session with a discovery GET, which left enqueue
  locks in SM12. A failed logoff prints `W: session close failed: <reason>`; the status and exit
  code do not change, and the logoff is not retried.
- An ADT HTTP `delete` batch logs off the stateful session after each row it deleted, and the next
  row runs in a new session. A row that deletes nothing keeps its session.
- Include delete, and program and include where-used, run over RFC SADT as well, including on the
  SAP 7.40 system.
- Version metadata set to `0.15.0`.

### Known limitations
- TRAN is not supported in 0.15.0; it is planned for 0.16.0 over the ADT classrun path. See
  [TRAN is not supported](docs/behavior-differences.md#tran-0160).
- A new include's first deploy prints `W: no syntax check before the first activation of a new
  include (main <PROG>)`. The live matrix did not produce this state: activating a parent program
  that holds `INCLUDE <name>.` always fills the include's main program index. The warning path is
  covered by offline fixtures only.
- A transportable include delete over RFC SADT is proven by a fixture only. The 0.15.0 matrix
  records no live run of that case.
- OpenCode, pi and Codex were not rerun for 0.15.0. Their behaviour is unchanged from the 0.14.0
  gate and was not re-verified in this release.
- A SIGKILL during a write can still leave an ADT lock on the object. Check SM12 before a retry.

## [0.14.0] - 2026-11-06

### Added
- `read-table` command: reads an SAP table through the ADT data preview, with view resolution and
  routing between the ADT HTTP and RFC backends.
- `delete` command: planned delete of PROG, FUGR, FUNC, CLAS and INTF objects through a batch state machine, with ADT delete
  transport, admission checks and reconciliation of the outcome.
- MCP stdio server: JSON-RPC MCP protocol with read tools (untrusted payload and scrub rules) and
  write tools.
- `mcp_write` policy per connection (`off` by default, `confirm`, `token`) for the MCP write tools.
- `read_table_denied` deny list for `read-table`.

### Changed
- Version metadata set to `0.14.0`.

### Known limitations
- Codex is not verified for MCP in this release; the Codex gate was deferred.
- pi cannot answer an elicitation: writes under `mcp_write = confirm` are refused with a `STOP`
  that names the missing capability. Reads work.
- OpenCode has no Decline button; Esc is a cancel.
- `mcp_write` is read once at server start. An agent that can edit `connections.json` can relax
  it, and the change applies at the next start.
- A SIGKILL during a write can leave the ADT lock on the object. Check SM12 before a retry.
- A cancel after the source PUT ends as `PARTIAL` (source saved inactive, nothing activated);
  this case was not reproduced live with an MCP client.
- There is no restore after delete. `rfc-deploy restore` is not in this release.
- On a system whose ADT HTTP keeps no stateful session (observed on SAP_BASIS 7.40),
  `deploy --backend adt` stops before the lock, and a deploy or delete without the pin runs over
  RFC SADT.
- `read-table` MCP output is cut at 1 MiB and rows are capped at 1000 per call.

## [0.13.0] - 2026-11-04

### Added
- Source objects beyond `PROG`: `FUNC`, `CLAS` (main source and local includes) and `INTF` can be
  read and deployed.
- `FUNC` interface change is detected before deploy: the interface diff is printed and the callers
  found by where-used are listed as an advisory warning; the deploy is not blocked by it.
- Create `FUGR`, `FUNC`, `CLAS` and `INTF` objects, with name and text limits, `Z`/`Y` name rules,
  and a source-free skeleton. A create whose outcome is uncertain is reconciled, and no automatic
  rollback is performed.
- `read --lines` prints an inclusive line interval of the active source to stdout only. The full
  source is read and hashed before the projection.
- `--create-include` creates a missing local include of a `CLAS` in one POST. Without it, a missing
  include stops with `INCLUDE_MISSING: <kind> (re-run with --create-include)` and exit 1, with no
  write. This differs intentionally from the Python tool, which stops on a missing include.
- Transportable `CLAS` activation runs in two steps: when the first activation answers with an
  inactive-objects worklist, every worklist entry (including method entries) is sent again without
  pre-audit, only when every entry is under the class URI; an error message fails the deploy and a
  warning-only response is verified by rereading the source.
- RFC admission allow-list covers the new object kinds.
- Fault-injection builds accept `drop-reply:CREATE`, `fail-read:RECONCILE` and `hold-lock:<ms>`
  (1-60000; pauses after the LOCK until the time is up or Ctrl-C), combinable as a
  comma-separated `ABAPREACH_FAULT` list, to test uncertain create outcomes and interrupts.

### Fixed
- The inactive-sibling warning for function groups (`W: inactive objects in function group ...`)
  now works on SAP 7.40, whose inactive-objects feed is a flat `adtcore:objectReferences` list.
  RFC admission and the activation worklist keep reading only the 7.50 shape.
- Windows, SAP GUI 8.00 `sapnwrfccm.dll`: the library is a single-byte build, so the UTF-16 strings
  ABAPReach passed were read as one character (`RFC_INVALID_PARAMETER` from `RfcSetTraceDir` and
  `RfcOpenConnection`). The character width is now detected from the library and every string is
  passed in it; the RFC SADT probe passes with this library.
- Windows: `dev_rfc.log` no longer lands in the working directory. `RFC_TRACE_DIR` is also written
  to the environment of the shared UCRT (`ucrtbase.dll`), which is where the SAP libraries read it;
  this holds for the statically linked release build as well as for a dynamic-CRT build.
- Windows, NW RFC SDK: the ICU libraries beside a library named `sapnwrfc.dll` are mapped by
  absolute path before the library, so the SDK no longer exits at load with
  `Could not open the ICU common library` when its folder is not on `PATH`. A missing set prints a
  `WARNING: RFC ICU libraries were not found ...` line.
- `doctor` never prints the ADT host or the application server host: the `configured` lines show
  `***` for the host, and the text of a failed probe is scrubbed of both.
- `doctor` library line ends with `chars UTF-16` or `chars single-byte`, the character size of the
  loaded RFC library.
- A single-byte RFC library refuses non-ASCII request metadata (URI, headers, connection
  parameters) with a message that points to the NW RFC SDK library; ABAP source travels as XSTRING
  bytes and is not affected.

## [0.12.0] - 2026-11-02

### Added
- Release binaries for Windows x64 (`x86_64-pc-windows-msvc`), Linux x64 (`x86_64-unknown-linux-gnu`),
  Linux arm64 (`aarch64-unknown-linux-gnu`) and macOS arm64 (`aarch64-apple-darwin`), one archive per
  target with a `.sha256` file: `.zip` for Windows, `.tar.gz` for macOS and Linux.
- Per-OS RFC library discovery. The SAP GUI library (family `SAP GUI`) is tried first, highest
  version first; then the NW RFC SDK library (family `NW RFC SDK`). Lookup per OS is documented in
  `docs/getting-started.md` (RFC library lookup).
- `ABAPREACH_RFC_LIBRARY` sets an explicit library path. If that path cannot be loaded, ABAPReach
  stops and reports it; it never falls back to the discovered candidates.
- Architecture check before a library is loaded: a library built for another architecture is
  refused with `architecture mismatch: the library is <found> but this binary is <expected>`.
- Linux: ICU libraries beside the SDK library are preloaded; if they are missing, a
  `WARNING: RFC ICU libraries were not found beside the RFC library` line is printed.
- `doctor` prints the loaded library as `RFC library: <path> version <version> architecture
  <architecture> family <family> source <explicit ABAPREACH_RFC_LIBRARY or discovered>`, and the
  outcome of `RfcSetTraceDir` (exported and set, not exported and environment only, or returned rc).
- `doctor` reports the local credentials file permission: `local credentials: user-only permission`,
  or `local credentials: permission not checked` with a hint to restrict the file to the user.
- Deploy input accepts a UTF-8 BOM and CRLF line endings.
- TLS: HTTPS verification uses the operating system trust store. `ca_file` in an `adt` block adds
  PEM certificates on top of it; an unreadable file stops with `cannot read CA file <path>: <reason>`,
  and a file without certificates with `no certificate found in CA file <path>`.
- CI workflow `ci` and tag release workflow `release` (tags `v*`): native verification on four
  runners, packaged-binary checks, and release candidate promotion.

### Changed
- Ctrl-C, SIGTERM and SIGHUP are handled the same way. An interrupt while the lock is held unlocks
  first, then exits with code 130 (`INTERRUPT_EXIT_CODE`).
- The RFC trace environment is set before the signal handlers are registered, while the process
  still has one thread; `RfcSetTraceDir` then points the trace directory at the OS temp directory.

## [0.11.1] - 2026-11-01

### Added
- `<SID>_SAPROUTER` gives the SAProuter route of a system a home outside the shared config file.
  Lookup follows the credential keys (environment, then `connections.local.json`, then
  `servers[].rfc.saprouter` in `connections.json`); a route found there replaces the config value
  for every client of that system. A route may carry a `/W/<password>`, so it is never printed:
  `doctor` reports `SAProuter: configured (from <environment|connections.local.json|connections.json>)`
  and the route, its route passwords and router hosts are scrubbed from command output.
- For development only: the Cargo feature `fault-injection` (absent from release builds) and
  `ABAPREACH_FAULT=drop-reply:PUT|ACTIVATE`, which drops the reply of that RFC write after SAP
  executed it, to live-test reconciliation on RFC.

### Fixed
- A read-only GET that was sent but never answered counts as a connection failure: while no
  write was sent and neither `--base` nor `--backend` pins the backend, the command falls back
  to RFC. Before, `read` and `deploy` stopped with `post-send outcome uncertain`.
- `doctor` capability lines list only backends whose probe passed, `none` if neither.
- HTTP 401 on any ADT request, the CSRF token refetch included, ends with
  `ERROR: authorization failed: HTTP 401`, exit 1, no fallback and no retry, the same as a wrong
  password on RFC. Before, ADT HTTP stopped with `STOP: cannot read live source: HTTP 401`, exit 2.
- Lock warnings claim `(lock was released)` only after a successful UNLOCK reply; an unanswered
  LOCK or a failed session end after a lock warns `a lock on <NAME> may remain, check SM12`; a
  refused LOCK or a run without a LOCK no longer warns about a lock.
- An overwrite confirmed at the `ask` prompt says `(confirmed at the prompt)` instead of
  `(policy allow)`.
- The fallback note reads `failed before anything was written`.

## [0.11.0] - 2026-11-01

First release of the Rust implementation (milestone 1, partial scope).

### Added
- Single binary `abapreach` with `read PROG`, `deploy PROG` (`--simulate`, `--base`, `--tr`,
  `--backend adt|rfc`), `doctor` and `--version`.
- ADT HTTP backend: verified HTTPS by default, stateful session, CSRF token, cookies, no redirects.
- RFC backend: ADT requests tunnelled through `SADT_REST_RFC_ENDPOINT`, using the SAP GUI RFC
  library (or the NW RFC SDK) loaded at runtime; no SAP binaries are bundled.
- Capability routing: ADT by default; fallback to RFC only for failures before anything was sent
  or for a missing capability (for example an ADT server without stateful sessions); never with
  `--base` or `--backend`, never after an authorization error.
- Deploy safety: diff, base hash checked before and after the lock in the same session, syntax
  check without save, transport request rules, unlock on every exit including Ctrl-C.
- Reconciliation of uncertain writes by comparing active and inactive source content.
- Connection configuration compatible with the Python tooling (`connections.json`,
  `connections.local.json`, `<SID>_<CLIENT>_USER|PASS`), including RFC-only servers.
- `foreign_inactive` guard: before the lock, `deploy` and `deploy --simulate` read
  `GET <source>/versions` and refuse to overwrite the inactive version of another user
  (`REJECTED`, exit 1, nothing locked). The policy lives in the optional `policies` object of
  `connections.json` (`servers[].policies` overrides single keys): `reject` (default), `allow` or
  `ask`; an unreadable version list fails closed unless the policy is `allow`. `doctor` prints the
  effective policy.

### Fixed
- The `foreign_inactive` guard reads the source version list `GET <source>/versions`
  (`/sap/bc/adt/programs/programs/<name>/source/main/versions`, Accept
  `application/atom+xml;type=feed`). The program level `/versions` URI answered HTTP 404 on a
  live 7.50 and 7.40 system.
- The guard reads the version list a second time right after the lock, so an inactive version
  another user saves between the first check and the lock is still refused; the lock is released
  and nothing is written. A prompt is never shown while the lock is held: `ask` then behaves as
  `reject` for a version that appeared in between.
- The version list parser trims the `atom:id` and author values and reads CDATA sections, so a
  pretty-printed or CDATA-wrapped feed still names the inactive version and its owner.
- The `ask` prompt carries a one-line summary (`<NAME>: inactive version of <OWNER> would be
  overwritten (<n> lines changed vs active). Overwrite? [y/N] `) on stderr; stdout keeps the diff
  buffered until the run ends, so the answer was given without seeing the change.

**Earlier Python implementation (historical)**

## [0.10.0] - 2026-10-31
Python implementation: review fixes; all messages and documentation in English.

## [0.9.0] - 2026-10-31
Python implementation: transport gate, version restore, ENHO, DDLS, TRAN, INTF.

## [0.8.0] - 2026-10-31
Python implementation: message classes and text pools, short dumps, remote function test calls,
package export and drift, inactive objects and activation, ABAP Unit.

## [0.7.0] - 2026-10-31
Python implementation: DDIC objects (data elements, domains, tables, table types).

## [0.6.0] - 2026-10-29
Python implementation: planned, hash-gated delete.

## [0.5.0] - 2026-10-27
Python implementation: class metadata hardening and local class includes.

## [0.4.0] - 2026-10-26
Python implementation: `--base` hash, MCP server, sensitive-table denylist.

## [0.3.0] - 2026-10-25
Python implementation: object creation.

## [0.2.0] - 2026-10-25
Python implementation: server-side deploy function module and deploy client.

## [0.1.0] - 2026-10-24
Python implementation: RFC read client and shared ADT tooling.
