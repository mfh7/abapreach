# Behavior differences from the reference tooling

The Rust CLI is a port of an earlier internal tool. This page lists known
intentional behavior differences for operations available in the Rust CLI. It is not a feature-parity claim. See the [roadmap](roadmap.md)
for current scope.

Each entry names the live matrix scenario that exercises it, where one exists. A cell is one test
scenario on one access path. A lane is one test process for one access path on one host. A runner
is a temporary helper class ABAPReach creates in SAP to run one step, then removes. An entry marked
"not exercised" describes implemented behavior that the release-candidate matrix does not test.

The reference for the comparisons on this page is an earlier, unpublished internal tool. The
tool is not distributed with ABAPReach and no link to it is given. The table of differences
describes where ABAPReach behaves differently from that tool.

## Intentional differences

### 1. ADT delete transport selection happens at execute time

ADT simulation is read-only and cannot report which request currently owns a transportable
object. The execute-time LOCK reply decides the request; an explicit `--tr` must match it.
The LOCK reply also names the owner of the request (`CORRUSER`). When that owner is not the
connection user, ABAPReach releases the lock, sends no DELETE and reports `REJECTED` with the
request number; an owner the reply does not name (empty `CORRUSER`, for example on `$TMP`) is not
checked by ABAPReach. The 403 that SAP gives for a write with a wrong `corrNr` is a write-time
fact, not a LOCK reply, so it cannot be relied on to stop a foreign request before the DELETE.
Matrix: not exercised (requires a transportable delete fixture); covered by fixture tests.

### 2. Function modules use the ADT server-rendered format

The source of a `FUNC` is the ADT format: `FUNCTION <name> IMPORTING ... .` followed by the body.
The reference tooling uses the `*"` interface header in the file. A reference-format file is refused with
exit 2 (`STOP`). After a PUT, SAP re-renders the signature; ABAPReach compares the text of the PUT
reply, not the file bytes. Matrix: `func-python-file-rejected`, `func-deploy`, `bom-crlf-deploy`.

### 3. `CLAS` simulation does not save

`deploy CLAS --simulate` runs the syntax check through the checkrun and does not save. The matrix
checks that the active and inactive source are unchanged and that the output has one `live hash`
line. The reference function module writes the inactive version and then discards it. The transport
request entry is recorded as unobserved. Matrix: `clas-simulate-no-save`.

### 4. Source-free create

`create` makes an empty object (a skeleton) from the name, the text and the package or function
group. The reference `create` takes the file as an argument and writes the source with it. In
ABAPReach the source comes with `deploy`, after `create` and a simulation. Matrix: `create-*`
and `create-simulate`.

### 5. Uncertain create tokens

When a create POST outcome is unknown, ABAPReach reads the object and reports one of:

- `CREATE: PARTIAL` (exit 1): the object exists, or it cannot be read.
- `CREATE: REJECTED` (exit 1): the object does not exist; check the system before another run.

The reference tooling prints `CREATE status unknown` with no status token and does not read the object
back. Matrix: `create-uncertain-present`, `create-uncertain-unreadable`, `fault-create-drop` (RFC
paths). The `does not exist` branch is not exercised live.

### 6. Stricter name limits

ABAPReach checks the SAP limits per kind, before the create request:

| Kind | Name | Text |
| :--- | ---: | ---: |
| `PROG` | 40 | not applicable |
| `FUGR` | 26 | 40 |
| `FUNC` | 30 | 74 |
| `CLAS`, `INTF` | 30 | 60 |

Names for `create` must start with `Z` or `Y`. The reference tooling checks a single name limit of
40 for all kinds; its text limits are the same as above. Not exercised: the live matrix does not run the name or text limits.

### 7. `read --lines` writes to stdout only

`read ... --lines A-B` requires the output to be `-`. Any other value stops with exit 2
(`STOP: --lines requires OUT to be '-' (stdout)`). The reference `rfc-read source --lines` prints to
stdout with no output argument. The full source is read and hashed before the range is taken.
Matrix: `read-lines` and `read-lines-grammar`, both on `FUNC` only.

### 8. `--create-include`

The reference ADT tooling stops at an empty include. ABAPReach stops
with `INCLUDE_MISSING: <kind> (re-run with --create-include)`, exit 1, before any write. With
`--create-include` it sends one POST that creates the include, inside the class lock, and never
repeats it. The reference `rfc-deploy` has no local-include writer at all. Matrix: `include-missing`
and `include-create` (`CCAU`). The uncertain-POST branches are not exercised live.

### 9. Exit code 3 is unused

ABAPReach 0.13.0 never returns exit 3. Its exit codes are 0 (done), 1 (inspect the SAP state), 2
(`STOP`) and 130 (interrupt). The class metadata condition that would use exit 3
(`CLASS_METADATA_INCOMPLETE`) is not implemented, because the Class Builder check in the matrix
(`clas-verify4`) passed on the SAP 7.50 system.

### 10. Server-rendered FUNC compare and empty source

For a `FUNC`, the comparison is against the text SAP returns from the PUT, because SAP re-renders
the source (upper-case signature, blank lines). A fresh object's empty source is an empty body on
the SAP 7.50 system and a single NUL character on the SAP 7.40 system; both read as no lines, so
read and hash agree. A local file with no lines is refused (`STOP: source file is empty`), and no
empty PUT is sent. Matrix: `read-empty-canonical`, `func-deploy`, `bom-crlf-deploy`.

### 11. Where-used cap and package filter

A changed `FUNC` interface lists at most 50 callers, then `WHERE-USED ... <n> more`. Package entries
(`DEVC`) are not callers and are dropped; a caller that appears twice is listed once. Not exercised:
the 50-caller cap. The matrix (`func-signature-change`) checks on one caller that the list holds only
caller kinds and that no `more` line appears.

### 12. `where-used` goes through ADT first (0.18.0)

The reference `where-used` reads the standard cross-reference tables (`WBCROSSGT`, `WBCROSSI`) through
the internal data preview for every type. ABAPReach asks the ADT `usageReferences` search first and
tags each line `via=ADT`. Only for a DDIC type whose collection the release does not list, or that
answers HTTP 404 or 500, does it read the cross-reference tables (`WBCROSSGT`, plus `DD03L` for a data
element and `DD04L` for a domain), tags the line with the table (`via=<table>`) and prints a `W:` line
on stderr. A `TABL` takes the `tables` or the `structures` collection by its table class. The line
format is the reference one (`USED-BY <TYPE> <NAME> package=<P>`, sorted, each once, then
`WHERE-USED: <n>`) with the added `via=` field. It lists objects only, not lines of code.
[`MSAG`](getting-started.md#find-where-an-object-is-used) uses ADT only and can search for one
message with `--message NNN`. `TRAN` stops, and a reply over 64 MiB is refused.
`delete --simulate` keeps its own where-used (difference 11).
Matrix: `m8-where-used-func`, `m8-where-used-dtel` and `m8-where-used-struct` ran on `v0.18.0-rc.3` on the
7.50 and 7.40 systems (macOS arm64, Linux x64, Linux arm64, Windows x64 native, Windows x64 emulated on
arm64) and on the 758 system (macOS arm64, Linux x64), on ADT HTTP, RFC through the SAP GUI library and RFC
through the NW RFC SDK: 97 PASS, 0 FAIL, 11 UNSUPPORTED. The cells assert the exit code, the `via=` tag and
the fallback line, that the generated report is listed as a caller, and that the test objects are gone.
UNSUPPORTED: `m8-where-used-dtel` over ADT HTTP on the 7.40 system (5 cells, one per host), because the case
creates a temporary runner class and ADT HTTP is stateless there; and RFC through the SAP GUI library on
Linux arm64 (6 cells, 3 scenarios on each of the 7.50 and 7.40 systems), because SAP GUI for Java for Linux is
x86_64 only.

### 13. `dumps` reads `FLIST` to `FLIST08` and lists one user by default (0.18.0)

The reference reads the dump text from `FLIST` to `FLIST05` of table `SNAP`. ABAPReach reads
`FLIST` to `FLIST08`, so a dump whose tag stream is longer than `FLIST05` is complete. `dump` prints only the decoded tags (error, program, include, line), the user and
client, the short text from `SNAPT` and a source excerpt, never the raw stream. The reference lists
the dumps of every user. `dumps` lists the logon user's dumps unless `--all` or `--user` is given,
and `dump` of another user's dump needs `--all`. `--all` is a display filter: `SNAP` is not on the
`read_table_denied` list, so `read-table` and `sql` can read it where the data preview allows. On the
7.50 system the data preview refuses `SNAP`; the RFC paths then read it through `RFC_READ_TABLE`
(needs an English logon), and ADT HTTP stops with the hint `--backend rfc`. Matrix: `m8-dumps-list` and
`m8-dump-show` ran on `v0.18.0-rc.3` on the same systems, hosts and paths as the where-used cells: 57 PASS,
1 FAIL, 14 UNSUPPORTED. The cells raise a dump with a temporary runner class and assert the list format
(newest first, the logon user's entries, the row cap), the decoded fields of `dump`, that another user's
dump stops and that an unknown id is not found. On the 7.50 system the ADT HTTP cells (10 PASS) assert the
stop with the `--backend rfc` hint and the fallback of an unpinned backend. The RFC cells pass on the
7.50 system (8 on the SAP GUI library, 9 on the NW RFC SDK), on the 7.40 system (8 and 10) and on the 758
system (all three paths, 4 cells each). The one FAIL is `m8-dump-show` on the 7.50 system, RFC SDK, Windows
x64 native: the cell was rerun alone, without `m8-dumps-list` in the same run, and stopped with
`dump-id-missing`; the full run of the same cell passed. UNSUPPORTED: ADT HTTP on the 7.40 system (10
cells), where the dump-raising runner class needs a stateful session, and RFC through the SAP GUI library
on Linux arm64 (4 cells).

### 14. `sql` is a closed grammar (0.18.0)

There is no reference command: the earlier tooling reads one table at a time. The ADT freestyle data
preview runs open SQL as written, so ABAPReach does not pass your text on. It accepts one `SELECT`
(joins, `WHERE`, `GROUP BY`, `HAVING`, `ORDER BY`, five aggregates), parses it, and checks that the
request body matches the statement rebuilt from that parse. In 0.18.3, the rebuilt statement
stays on one line if it fits in 255 UTF-16 code units; longer statements wrap at spaces outside
string literals into lines of at most 255 units joined with CRLF, with no `*` token starting a line.
ABAPReach refuses tokens wider than 255 units before connecting, so a string literal can hold at
most 253 units between its surrounding quotes. Subqueries, `UNION`, `EXISTS`, `WITH`,
`INTO`, `UP TO`, host variables, path expressions, comments, `RIGHT` and `CROSS` joins and the client
options are refused with `STOP` (exit 2). Every entity in `FROM` and `JOIN` passes the
`read_table_denied` list and the dictionary check of difference 15. Matrix: `m8-sql-join-sap`,
`m8-sql-join-ytest`, `m8-sql-denied-join` and `m8-sql-cds-view` ran on `v0.18.0-rc.3` on the 7.50, 7.40 and
758 systems (hosts as for difference 12) on all three paths, so ADT HTTP, RFC through the SAP GUI library
and RFC through the NW RFC SDK each send the canonical rendering: 136 PASS, 0 FAIL, 8 UNSUPPORTED. The cells
assert a join of standard tables with the header, the rows and the row cap, a join that reads a
test row created for the cell, the `STOP` for a join with a denied table and the `STOP` for a
CDS entity. UNSUPPORTED: RFC through the SAP GUI library on Linux arm64 (8 cells, 4 scenarios on each of the
7.50 and 7.40 systems), because SAP GUI for Java for Linux is x86_64 only.

### 15. `read-table` fails closed on dictionary refusals (0.18.0)

Before 0.18.0 `read-table` checked the deny list against the named table only, so a DDIC view over a
denied table passed. Now the named entity goes through the dictionary: a table of class `TRANSP`,
`CLUSTER` or `POOL` is read; a DDIC database view is read only when `DD26S` lists its base tables
and each one passes in turn; a CDS entity, a generated CDS SQL view (`DDLDEPENDENCY`), a view without
base tables, a structure and an unknown name are refused. A refusal is `STOP` with exit 2; it was
`REJECTED` with exit 1. A dictionary lookup that fails stays `REJECTED` with exit 1. The check costs up
to 24 dictionary lookups, so a view with more than about 21 base tables is refused. This is a
behavior change from 0.17.x. Matrix: `read-table-view-denied`, `read-table-unknown`,
`read-table-denied-case` and `read-table-denied-default` ran on `v0.18.0-rc.3` on the 7.50, 7.40 and 758
systems (hosts as for difference 12) on all three paths: 116 PASS, 0 FAIL, 28 UNSUPPORTED. The cells assert
the `STOP`, the exit code and that no rows are returned. The view cell (`read-table-view-denied`) ran on
the 7.40 system only (14 PASS: five hosts, three paths, with the view `SBC_CLIENT` over the base table
`T000`); on the 7.50 and 758 systems it is UNSUPPORTED (20 cells) because no database view over a harmless
base table is known there. The other UNSUPPORTED cells (8) are RFC through the SAP GUI library on Linux
arm64.

### 16. `versions` lists the ADT version feed (0.18.4)

`versions` reads the ADT version feed of the object (`GET <source>/versions`) and prints one
`VERSION <id> <updated> <author> <request>` line for each entry that has an id, in the order SAP
returns them, then `VERSIONS: <n>` with the number of lines printed. It does not sort or number the
entries. An entry without an id is skipped, and one `W:` line counts the skipped entries. Every
field is printed as one line of text: control characters and invisible format characters are
removed, and each run of whitespace becomes one space, so the `<id>` is the text of the `id`
element after that cleanup. A field that SAP leaves out prints as `-`, and the title of the
transport request, when SAP gives one, follows the `<request>`. In 0.19.0, `read --version` reads
one version's source and `--diff` compares it with the active source. See
[Read an old version](getting-started.md#read-an-old-version). Neither `versions` nor
`read --version` has an MCP tool; `abap_read_source` has no `version` argument. The roadmap
names `rfc-read versions` as the reference command, and `rfc-read version` for reading one version.
This repository does not describe the output of those commands, so this entry states what
ABAPReach prints and makes no field-by-field comparison.

### 17. Text pool reads and writes

`read TEXT <NAME> <OUT>` writes the active text pool of a program, class or function group as XML
and prints its hash. It can [read over RFC without a class](getting-started.md#ddic-objects-and-transaction-codes).
If more than one object has the name, `--owner PROG|CLAS|FUGR` picks one. In 0.19.0, `abap_read_source`, `abap_simulate`, `abap_deploy`, `abap_create_simulate`
and `abap_create` take [`TEXT`](mcp.md#text-pool-text); the MCP delete tools do not.
In 0.19.0, `deploy TEXT <NAME> <FILE>` writes the file as the pool in the logon language.
`create TEXT <NAME> <FILE>` writes the first pool and refuses an owner with one in that language.
`delete TEXT:<NAME>` removes the pool in the logon language from a plan written by `--simulate`
and does not read the pool from a new session after the delete.
Use a separate `--simulate` to see the diff before deploying. The roadmap names
`rfc-deploy read TEXT` as the reference for the read. This repository does not describe the
reference command for the write or the output of the reference command for the read, so this entry
states what ABAPReach does and makes no field-by-field comparison.

Deploy and create use a temporary class on either backend, with no fallback from ADT HTTP to RFC
once the first run is sent. Both backends use the
[connection's `lang`](getting-started.md#languages-and-read-back-after-a-write) for the pool.

### 18. `check <dir>` has a time limit over ADT HTTP only (0.19.0)

ADT HTTP has a 60-second limit per HTTP exchange. A token refresh after a challenged POST is a
separate exchange. If the check request times out after sending, that object's files get
`UNCHECKED <file>: the check failed: no answer`. Files for later objects that would have been sent
get `UNCHECKED <file>: not checked: the connection failed`. Files already unchecked without a
request keep their reason. The RFC library has no call timeout, so the check waits for SAP to reply.

Both backends use the same check request, output format and exit codes. See
[Check a directory](getting-started.md#check-a-directory). There is no earlier command to compare.
Offline tests cover both backends. Live timing and any differences between ADT HTTP, RFC-GUI and
RFC-SDK are for the release checks.

### 19. Removing half-deleted class includes uses a temporary class (0.19.0)

In a probe before the release, the 7.50, 7.40 and 758 systems all refused this ADT lock request
with HTTP 403:

```text
POST /sap/bc/adt/programs/includes/<padded name>?_action=LOCK&accessMode=MODIFY
```

In the same probe, a snippet calling `RS_DELETE_PROGRAM` with `force_delete_used_includes = 'X'`
removed a method include from a half-deleted test class on all three systems: 7.50 and 758 over
ADT HTTP, and 7.40 over RFC SADT. Without that parameter, the 7.50 system returned `sy-subrc 1`
and kept the include.

The CLI uses data preview on the batch's backend to read the tables and one temporary class, as
in `run SNIPPET`, to run the removal. This repository describes no reference command for this
operation. Offline tests cover the CLI on a fake runner. The release plan calls for one live
check per path (ADT HTTP, RFC-GUI and RFC-SDK). Live checks used a seeded half-deleted class to
simulate and run `delete --remains` on all three paths on the 7.50 and 758 systems, and on
`rfc-gui` and `rfc-sdk` on the 7.40 system, where the runner does not run over ADT HTTP. Each
real run ended `DELETED`, and the table scan found nothing left.
The `remains` argument in `abap_delete_simulate` and `abap_delete` uses the same removal backend
and transport paths as the CLI. One live check on the 7.50 system over ADT HTTP used an MCP
client to simulate the deletion and run it through the confirmation form. The real run printed
`REMOVED` and ended `DELETED`.

In 0.19.0, cleanup could leave an inactive-only class-pool include behind. In one check after a
lock failure, the plan listed the `CS` include as `WILL REMOVE <include>`, but the run printed
`NOT_REMOVED <include>: RS_DELETE_PROGRAM sy-subrc 2 message E4 035` and ended `HALF_DELETED`.
A second run left the same include and directory entry in place.

In 0.19.1, when `RS_DELETE_PROGRAM` reports `sy-subrc 2`, cleanup also tries to remove the
inactive version. If source cleanup succeeds, it can remove the leftover `TADIR` entry in
`$TMP`. For a program with no `TRDIR` entry, `--remains` can remove inactive-only source,
a `$TMP` directory entry, or both. See
[Remove leftover class or program data](deploy-safety.md#remove-leftover-class-or-program-data).

In 0.20.0, `delete PROG:<NAME> --remains` also removes a complete program in any package when
`TRDIR` has `SUBC` 1, `TADIR` has no entry for it, and no `TSTC` row names it in `PGMNA`. No
transport request records the delete. See the
[program removal checks](deploy-safety.md#remove-the-remains-of-a-half-deleted-program).
On SAP_BASIS 758, a live check verified only the ABAP steps for removing the complete program;
it did not run the ABAPReach command. The ABAP steps remain unverified on SAP 7.50 and 7.40.

The 0.19.1 live `delete --remains` checks used test leftovers in `$TMP` on the 758 system and a
local build of `7529de3`:

| Leftover or object | Access path | Result |
| :--- | :--- | :--- |
| `CLAS`: active class-pool include with a directory entry | ADT HTTP, RFC SDK | `DELETED`; also removed the entry |
| `CLAS`: active class-pool include without a directory entry | ADT HTTP | `DELETED`; no entry to remove |
| `CLAS`: inactive-only include with a directory entry | ADT HTTP, RFC SDK | `NOT_REMOVED <include>: RS_DELETE_PROGRAM sy-subrc 2 ...`, then `REMOVED <include>: inactive version`; removed the entry and ended `DELETED` |
| `PROG`: inactive source only | ADT HTTP | `DELETED` |
| `PROG`: directory entry only | ADT HTTP | `DELETED` |
| `PROG`: inactive source and directory entry | ADT HTTP, RFC SDK | `DELETED` |
| `PROG`: program still exists | ADT HTTP | `--remains` refused; program unchanged |

The read after each real removal found no row left. These checks did not use RFC through the
SAP GUI library.

On the 7.50 system, a 0.19.1 build from before rc.1 ran the inactive-only include removal and
directory entry steps once on a leftover runner class. `PROG --remains` has not run on the
7.50 system.

### 20. Package export and drift use their own folder, manifest and statuses (0.20.0)

ABAPReach writes an export into `DIR/<package>` with lower-case names and `/` written as `#`,
using the file names listed in [Export a package](getting-started.md#export-a-package). The folder
layout and the file names differ from the reference tooling's export. The manifest is ABAPReach's
new `.abapreach-export.json`, and `.rfc-export.json` is not read: `drift` on a folder that holds
only `.rfc-export.json` stops because its manifest is missing.

Function module files are in the ADT server-rendered format, as in difference 2, not the
reference tooling's `*"` header format. Without `--runner`, `export` reads `DTEL`, `DOMA`,
`TABL`, `TTYP` and text pools over RFC on `SAP_BASIS` 758 when RFC is configured and
`--backend adt` is not set. If RFC is not configured or you pin ADT, these entries are skipped
with `not read (export without --runner)`. `--runner` reads them through one temporary class in
`$TMP`, so the system must allow repository changes and the user needs developer authorization.
`DDLS` and `ENHO` objects are not exported; they count under `SKIPPED <TYPE> <n>: no read for this type`.

`drift` uses the same RFC or class path as `export` for DDIC and text files in the manifest.
It adds a row that the reference tooling does not print: `UNCHECKED <key>` for a DDIC object or
text pool still in SAP and on disk when the run has no reader or the read is unavailable.
On the RFC path, `drift` reports the reasons in `NOTE:` lines on stderr. `drift --pull` writes
live content to each `SAP` file and updates its hash in the manifest without adding a
`pulled_at` field.
Matrix: not exercised.

### 21. `call FUNC` against the reference `rfc-call` (0.20.0)

`call FUNC` accepts standard modules too; the reference `rfc-call` takes only names that start with
`Z` or `Y`. It uses a plan file and `--simulate` instead of a dry run and `--yes`, so without
`--simulate` the command does call. A productive client is refused. A required `TABLES` parameter
must be given (`[]` for an empty table), where the reference checks only importing ones. A flat
object is not read as `IMPORTING`. Names match exactly, while the reference ignores the case of
parameter names. `--rows` defaults to 100 and takes 1 to 100000, with no 0 for all (the reference
defaults to 50, where 0 means all). A table is a plain array of row objects, not the reference's
`count` and `rows` object.
Matrix: not exercised.

### 22. `atc` and `abap_atc` limits (0.20.0)

`atc` accepts programs, classes and function groups with plain Z or Y names. It takes up to
100 objects per run; `abap_atc` takes up to 60. The check variant needs a global row in
`SCICHKV_HD`. The CLI defaults to the system check variant from ATC customizing; the MCP tool
always uses that variant and takes no `variant` argument.

An empty findings list does not prove that SAP checked an object. In a batch, a missing object gets
a `NOT-CHECKED` line. Any other error of an existence read ends the whole run before any object is
checked, with `ERROR:` or `REJECTED:` and exit 1. One exception: if ADT HTTP gives no reply, RFC is
configured and `--backend` is not set, `atc` starts again over RFC. This exception is for the CLI;
`abap_atc` does not switch backends after the confirmation.
For a method location `<name>:<start>`, count the line from the start of the method, not from the
start of the class source. A finding line longer than 400 characters keeps the first 400 and
adds `...`. The CLI exits 1 when it lists 10000 or more findings, because the list may be cut.

The run request has a 600 s limit on ADT HTTP only. If the first ADT HTTP reply shows a stateless
session, the CLI switches to RFC SADT when RFC is configured and `--backend` is not set. If the
command stays on stateless ADT HTTP, it can check an existing object. A 404 on the existence read
then gives `REJECTED:` with the hint `use --backend rfc`, because that session cannot show that the
object is missing. The MCP tool settles its backend before asking for confirmation and does not
switch afterwards.
Matrix: not exercised.

### 23. `gate` against the reference `rfc-gate` (0.20.0)

- `transport=incomplete` fails the gate. The reference reports only `ok` or `fail` for transport.
- The last line of the report adds `notchecked=`, the count of distinct `NOT-CHECKED` lines.
- A run section with no objects reports `skipped` instead of `0ok/0failed`.
- The key check includes whole-table entries (`R3TR TABU` without keys) from the request being
  checked. The reference includes whole-table entries only from the other side of the comparison.
- A technical error exits 1; the reference exits 3.

Matrix: not exercised.

## `create PROG` grammar (0.15.0)

The 0.15.0 grammar covers the create and delete cases of the reference test suite
(`test_create_missing_flags`, `test_create_text_too_long`, `test_create_bad_flag_combinations`,
`test_create_file_problems`). The intentional differences:

- `create PROG <NAME> --text T` needs no `--package`: ABAPReach defaults to `$TMP`, as it already
does for the M3 kinds (reference stops: `create PROG needs --package`).
- `create` takes no FILE for the M3 kinds (source-free create, difference 4);
`create PROG --subc I` refuses FILE with the reference message about deploying the source after the
`INCLUDE` statement exists in the parent program; `create PROG --subc 1 FILE` accepts the file and
runs a simulate deploy after `CREATE: ACTIVE`, never a source write (reference writes the source with
create). Matrix: `create-prog-file`.
- The create forms that the Rust grammar does not know are refused by the CLI parser instead of
by validation: `--remote`, `--base` and `--force` on any create. For the DDIC kinds, `--subc`,
`--fugr` and `--remote` stop with exit 2 before any connection (see [DDIC and TRAN](#ddic-and-tran-differences-0160)).

## DDIC and TRAN differences (0.16.0)

Data elements, domains, tables, table types and transaction codes use a temporary class for
writes and simulations. [Eligible RFC reads and `TRAN` data previews](getting-started.md#ddic-objects-and-transaction-codes)
can skip the class. The entries below compare ABAPReach with the reference commands.

- **a. Temporary class.** A class run creates, runs and removes a class in `$TMP` and reports it
  with a `RUNNER:` line. Reads that succeed without a class print no `RUNNER:` line. The CLI shares
  a class across both deploy runs or across a delete batch of two or more DDIC or `TRAN` rows.
  See [Deploy safety: DDIC and TRAN](deploy-safety.md#ddic-and-tran). The reference reads through
  one function module and touches no repository object.
- **b. Two runs for deploy.** Run 1 prints the diff and the live hash before any write; run 2 writes
  with `--base`. The reference makes one function-module call.
- **c. Where-used token.** A `WHERE-USED` line prints `(transparent)` for a transparent table. The
  reference prints a localized token.
- **d. `--text` that differs from the XML.** A DDIC `create` whose `--text` differs from the description
  in the XML stops with exit 2 before any connection. The reference ignores the text.
- **e. Preflight.** Reads and simulations that need a class stop with exit 2 if the system refuses
  repository changes. See [Deploy safety: DDIC and TRAN](deploy-safety.md#ddic-and-tran). Reads
  that succeed without a class skip the repository preflight; the reference `read` also runs
  where repository changes are refused.
- **f. Leftover runner class.** When the temporary class cannot be removed, the result carries the
  token `RUNNER_LEFTOVER` and exits 1. The text prints both delete commands if the class still
  exists, if cleanup could not check the class or its directory entry, or if only the directory
  entry remains. The normal delete commands do not remove a directory entry on its own.
  A half-deleted class gets the two `--remains` commands and a hint when at least one include
  remains and the list is complete; a half-deleted class whose include list reached the
  row limit and a class whose includes could not be checked get a hint without a command; see
  [runner cleanup in Deploy safety](deploy-safety.md#ddic-and-tran). A class
  shared by one CLI command prints its report as soon as the command closes the class. The `I:`
  line that named the class was printed before the create request. The `W:` notes and the `STOP:`
  line of the command are held until the result is printed, so the report comes before them.
- **g. Access paths.** ADT HTTP class runs are `UNSUPPORTED` on the tested 7.40 system: the temporary class
  needs a stateful session, and that system keeps none (`ADT HTTP session is stateless on this release;
  the temporary runner class needs a stateful session (use the RFC path)`). The RFC backend posts the
  classrun over `SADT_REST_RFC_ENDPOINT` on both systems.
- **h. Limits and subsets.**
  - The file size limit is 256 KiB.
  - `TABL` writes cover transparent tables (`TRANSP`) and structures (`INTTAB`) only. Other table classes
    can be read; a write or delete is `REJECTED` with `TABCLASS <x> not supported`.
  - Deleting a table type (`TTYP`) with a secondary key leaves its `DD43L` and `DD43T` rows, as
    observed on SAP_BASIS 758. SAP's `RS_DD_DELETE_OBJ` leaves those rows in place. ABAPReach
    calls that function and does not remove the rows separately.
  - `TRAN` has no `PARITY` line.
  - Under `mcp_write: off`, these reads can run without a class but cannot fall back to one.
    They take the write slot on either route; see [MCP server](mcp.md#ddic-and-tran-types).
  - `abap_read_source` keeps `readOnlyHint: false` because some reads can create a temporary class.

Entries that are not in the list above, decided by the maintainers:

- **i.** The XML travels in the payload of the temporary class. ABAPReach passes it as payload, not as a function module parameter.
- **ii.** Warnings (`W:`) go to stderr, as in every command since 0.11.0. Stdout carries only the result.
- **iii.** A class-based `read` whose live object is not active, or whose hash does not match, exits 1 (the operation
  failed after a connection). The reference exits 2, which is a stop before anything ran.
- **Simulate `CONVERSION` line.** The line carries one more field, `daction=`, the database action from the
  `DD_DECIDE` result for the table; an `MDF` whose `daction` is `ALT` is treated as `ALT`. Example:
  `CONVERSION <table>: action=ALT modeflag=F daction=ALT allowed=X rows=0`. The reference line has no
  `daction=`; the other fields are the same.

The conversion verdict follows the SAP activation rules (`DD_DECIDE`): a change SAP applies
directly, such as a new field, is activated; a change that needs an SE14 conversion is refused before
anything is written (`Table <name> (N rows) needs SE14 conversion; change rejected`). This holds on an
empty table too: removing a field from a table with 0 rows was refused in the rc.6 path comparison.
A table that holds rows is not deleted.

### TRAN (0.16.0)

A transaction code is created, read and deleted; it is not deployed. `deploy` refuses it with
`TRAN has no deploy; use create or delete`.

- `create` takes `--prog <REPORT>`: an existing executable `Z` or `Y` report program. The name is at most 20
  characters.
- `read` writes six lines: `TRAN <tcode>`, `program=`, `dynpro=`, `cinfo=`, `text=` and `package=`,
  and their hash. It reads the data preview and creates the temporary class only when the preview
  is refused; a read by preview creates no class and prints no `RUNNER:` line. The `text=` line
  uses the text in the language of `lang` (default `EN`), also over ADT HTTP; when the transaction
  has texts in other languages but none in that language, stderr gets
  `W: no text in language <lang>; the transaction has texts in: <list>`.
- `read` and `delete` do not check the transaction type. The delete plan prints `cinfo`. It has no
  `WHERE-USED` line, so the `WHERE-USED` token of the reference plan is not compared.
- The reference tool has `TRAN` methods but no test cases for them. The `TRAN` coverage is ABAPReach's own.

### Access path comparison (0.16.0-rc.6)

The three paths were compared on the 0.16.0-rc.6 binary, 2026-11-12. The paths are:

- classrun: ABAPReach's path.
- function module: a custom function module, not part of ABAPReach, that must be installed on the SAP system.
  It exists on the 7.50 system only.
- ADT built-in: the endpoints ADT provides for the type.

Each cell ran three times; the timings are medians. The results on the 7.50 system:

| Type | Operation | Classrun | Function module | ADT built-in |
| :--- | :--- | :--- | :--- | :--- |
| `DTEL` | read | PASS | PASS | PASS |
| `DTEL` | simulate | PASS | PASS | UNSUPPORTED: no simulate for DDIC objects |
| `DTEL` | deploy | PASS | FAIL | UNSUPPORTED: write returns HTTP 400 (search help element expected) |
| `DTEL` | create | PASS | FAIL | UNSUPPORTED: create returns HTTP 400 (search help element expected) |
| `DTEL` | delete | PASS | PASS | PASS |
| `DOMA` | read, simulate, deploy, create, delete | PASS | PASS | UNSUPPORTED: no ADT endpoint on 7.50 or 7.40 |
| `STRU` | read | PASS | PASS | PASS |
| `STRU` | simulate | PASS | PASS | UNSUPPORTED: only read is implemented |
| `STRU` | deploy | PASS | FAIL | UNSUPPORTED: only read is implemented |
| `STRU` | create | PASS | PASS | UNSUPPORTED: only read is implemented |
| `STRU` | delete | PASS | PASS | UNSUPPORTED: only read is implemented |
| `TABL` | read, simulate | PASS | PASS | UNSUPPORTED: no ADT endpoint on 7.50 or 7.40 |
| `TABL` | deploy | PASS | FAIL | UNSUPPORTED: no ADT endpoint on 7.50 or 7.40 |
| `TABL` | create | PASS | FAIL | UNSUPPORTED: no ADT endpoint on 7.50 or 7.40 |
| `TABL` | delete | PASS | PASS | UNSUPPORTED: no ADT endpoint on 7.50 or 7.40 |
| `TABL` | conversion guard (SE14, table with rows) | refused | refused | n/a |
| `TTYP` | read, simulate, deploy, create, delete | PASS | PASS | UNSUPPORTED: no ADT endpoint on 7.50 or 7.40 |
| `TRAN` | read, simulate, create, delete | PASS | PASS | UNSUPPORTED: no ADT endpoint on 7.50 or 7.40 |
| `TRAN` | deploy | not applicable | not applicable | not applicable |

On the 7.40 system only classrun runs: every applicable cell passes on the RFC path. The ADT built-in
endpoints do not exist there, and the function module is not installed.

Verdict: classrun stays. The function module path needs a custom function module installed on the SAP
system, which ABAPReach does not require anywhere. It is about 12 times faster on the 7.50 system (summed
median times 16.6 s against 205 s over the compared cells), but it fails five cells on correctness:
data element deploy and create, structure deploy, and table deploy and create. Those failures come from its strict
activation check, which reports that the active version does not match the file for files that are not
in SAP's canonical form.
In the first run classrun had one cell that did not match; after the table rerun it has no FAIL cell.
ABAPReach does not use the ADT DDIC endpoints. In this comparison, data element read and delete and
structure read worked over them on the 7.50 system; a data element create or deploy failed with HTTP 400
on the request the comparison sent (a missing `searchHelp` element), so it shows no limit of the endpoint
itself; structure writes were not attempted. The 7.40 system has none of these endpoints.

### 0.16.1 release checks (0.16.1-rc.2, 0.16.1-rc.4)

The rc.2 runs are from 2026-11-19 and the rc.4 runs from 2026-11-20. rc.2 has the full feature set. rc.3 was
never published (a test adapter failed in CI). rc.4 is rc.2 plus one transport fix: RFC SADT requests that
name no `Accept` header now send `Accept: */*`. The 0.16.1 release binaries are the rc.4 binaries. The
systems are the 7.50 system, the 7.40 system and the 758 system (S/4HANA).

| System | Run | Result |
| :--- | :--- | :--- |
| 7.50 | rc.2, full matrix, macOS arm64 | 541 PASS, 3 FAIL |
| 7.50 | rc.2, group m7 (0.16.1 cells) | 19 PASS, 0 FAIL |
| 7.50 | rc.2, smoke | 48 PASS, 0 FAIL |
| 7.50 | rc.4, smoke | 48 PASS, 1 UNSUPPORTED, 0 FAIL |
| 7.40 | rc.2, full matrix, Linux x64 | 267 PASS, 3 FAIL |
| 7.40 | rc.2, group m7 | 15 PASS, 0 FAIL |
| 7.40 | rc.2, smoke | 35 PASS, 0 FAIL |
| 7.40 | rc.4, smoke | 35 PASS, 16 UNSUPPORTED, 0 FAIL |
| 758 | rc.2, group m7 | 24 PASS, 4 UNSUPPORTED, 0 FAIL |
| 758 | rc.2, smoke | 46 PASS, 2 FAIL |
| 758 | rc.4, group m7 | 21 PASS, 4 UNSUPPORTED, 3 FAIL |
| 758 | rc.4, smoke | 48 PASS, 1 UNSUPPORTED, 0 FAIL |

- The 3 FAIL cells of each full matrix are older cells whose expectations predate 0.16.1.
  They are not product defects. On the 7.50 system, the m6-ddic group (67 PASS, 0 FAIL) and the MCP group on
  the RFC SDK (8 PASS, 0 FAIL) were rerun after a network timeout and a hung run, and passed.
- The 2 FAIL cells of the rc.2 smoke on the 758 system were the `doctor` runner leftover search over RFC
  (RFC SAP GUI library and RFC SDK). It answered HTTP 400 because the request had no `Accept` header. rc.4
  fixes this; the leftovers line passes on every path that runs classrun (all three paths on the 7.50
  and 758 systems, the two RFC paths on the 7.40 system).
- The 3 FAIL cells of rc.4 group m7 on the 758 system are the `doctor` orphan cell. Its fixture, a runner row
  that exists only in `TADIR`, was deleted after the rc.2 check passed, as planned, so the cell has nothing to
  find.
- The 758 system was covered by the smoke set and group m7 only. The full matrix on it is planned after
  this release.
- No live test object was left on any system after any run. A delete of a transportable object
  leaves a `TADIR` row flagged `DELFLAG = X` while its transport request is not released, and the
  test request is never released.
- Known gaps. `--tr` adding an object that is not yet recorded has no live test: no `YTEST` object can reach
  that state without releasing a test request. The 7.40 system has no stateful ADT HTTP session, so classrun
  there runs over RFC only (unchanged). Issue #13 (a data preview with a single-value `=` condition reported
  as unreliable on the 758 system) is out of scope: ABAPReach's own queries use `IN`.

### 0.17.0 release checks (0.17.0-rc.1 to rc.4)

The runs are from 2026-11-21 and 2026-11-22. The 0.17.0 release binaries are the rc.4 binaries. rc.4 differs
from rc.3 only in one more known dump text: the ADT HTTP page of the 758 system for a report that sends a
screen. rc.3 differs
from rc.2 only in the `run` reply mapping: a report that sends a screen now reads `RUN_FAILED` where the
reply carries the dump short text. rc.2 differs from rc.1 only in fault-injection code (`hold-post`); the
macOS release binary of rc.1 and rc.2 is byte-identical. The systems are the 7.50 system, the 7.40 system
and the 758 system (S/4HANA). All runs use the live harness on the three paths: ADT HTTP, RFC through the
SAP GUI library and RFC through the NW RFC SDK.

The full matrix runs once per release on each system. A later release candidate reruns only the cells its
change touches.

| System | Host | Run | Scope | PASS | UNSUPPORTED | FAIL |
| :--- | :--- | :--- | :--- | ---: | ---: | ---: |
| 7.50 | macOS arm64 | rc.2 | full matrix, 3 paths | 711 | 68 | 0 |
| 7.40 | macOS arm64 | rc.2 | full matrix, 3 paths | 491 | 288 | 0 |
| 758 | macOS arm64 | rc.1 | full matrix, ADT HTTP | 197 | 61 | 9 (explained below) |
| 758 | macOS arm64 | rc.1 | full matrix, RFC SAP GUI library | 220 | 44 | 2 (explained below) |
| 758 | Linux x64 | rc.2 | full matrix, RFC SDK | 171 | 35 | 0 |
| 758 | macOS arm64 | rc.2 | group m6-runner, ADT HTTP | 11 | 0 | 0 |
| 758 | macOS arm64 | rc.2 | group m6-runner, RFC SAP GUI library | 12 | 0 | 0 |
| 758 | macOS arm64 | rc.2 | groups m6-ddic and m6-delete, ADT HTTP | 67 | 5 | 0 |

- Why the 758 runs are split. The first full runs on the 758 system were rc.1 (ADT HTTP and RFC SAP GUI
  library). They had FAIL cells that rc.2 resolved, and the cells were rerun on rc.2 instead of repeating the
  full matrix. The RFC SDK path ran on Linux x64 on rc.2. Two outages of the network connection to the 758 system (a
  refused connection on the local port) cut runs on 2026-11-21 and 2026-11-22. The cut runs are kept as
  superseded logs and are not counted.
- The 11 FAIL cells of the rc.1 runs on the 758 system:
  - 7 cells of the ADT HTTP run were harness faults, not product defects. The harness helper that fills the test
    class posted the classrun from the session that had activated the class, and on the 758 system that
    session answers `Class does not implement if_oo_adt_classrun~main method!`; ABAPReach itself posts the
    classrun from a new session (see [Getting started: Run, Results](getting-started.md#results) and the
    0.16.1 entry of the [changelog](../CHANGELOG.md)). The harness also expected a conversion check where
    the 758 system has none (no `DD_DECIDE`, see below). Both are fixed in the harness. The rerun on rc.2
    (the m6 rows above) has 0 FAIL.
  - 4 cells were Ctrl-C timing cells (2 on ADT HTTP, 2 on the RFC SAP GUI library). rc.2 adds the fault `hold-post`, which pauses
    the runner after the classrun POST so that the Ctrl-C lands after it (see
    [Getting started: Fault injection](getting-started.md#fault-injection)). The rerun (m6-runner rows)
    has 0 FAIL.
- UNSUPPORTED cells of the 7.40 system (288): ADT HTTP is stateless there (160 cells), the system holds
  `$TMP` objects only, so no `--tr` or transportable-package cell can run (42), plus the cells that need
  the fault-injection ADT path, a second user, a 758-only fixture or a helper function module that is not
  installed there.
- Windows x64 and Linux arm64 had no live run in 0.17.0 (as in 0.16.1). CI builds and checks the release
  files for both.

#### 0.17 feature live cases

The cells of the 0.17 features ran as scripts: the Replay set on the rc.3 binary, the Extra set on the rc.4
binary. They use `$TMP` and `YTEST_ABAPREACH*`
objects only; every object was deleted and proved absent from a fresh session.

| System | Replay (0.17 cases) | Extra (8 cases added on 2026-11-22) |
| :--- | :--- | :--- |
| 7.50 | 66 PASS, 0 FAIL | 70 PASS, 0 FAIL |
| 7.40 | 53 PASS, 0 FAIL | 64 PASS, 0 FAIL |
| 758 | 61 PASS, 1 FAIL (script expectation, see below) | 70 PASS, 0 FAIL |

The Replay set covers:

- `run` of a class (classrun), of a report with parameters, and with an unknown parameter;
- ALV capture (`CL_SALV_TABLE`, `REUSE_ALV_GRID_DISPLAY`, `--alv-columns all`; hidden columns are not
  printed);
- `run SNIPPET`, and a snippet syntax error with its line;
- `aunit` of a program (one test passes, one fails) and of a class without tests;
- `inactive`, `activate --simulate`, `activate`, and a second `activate` that is refused;
- an inactive object made by the faults `drop-reply:PUT` and `skip-activate` (the 7.50 system, ADT HTTP and
  RFC);
- `delete FUGR` on the 758 system;
- the `TABL` conversion check (7.50 and 7.40 systems) and its refusal on the 758 system;
- `doctor` with `RUNNER leftovers: none`.

The Extra set covers:

- a report that sends a screen: `RUN_FAILED` on the 7.50 and 758 systems, where the reply carries the
  English dump text; on the 7.40 system the RFC connection closes without it and the run reads
  `RUN_UNKNOWN`;
- a snippet that raises an exception: `RUN_FAILED: exception CX_SY_NO_HANDLER ...`; the rollback is proven
  (the inserted row is absent, and the row of a control run is present). The table used for the proof is
  `YTEST_ABAPREACHL`, 16 characters, because a transparent table name has at most 16 characters;
- a report changed after the simulate: `REJECTED: plan changed since simulate (source hash); simulate again`;
- a run longer than 60 seconds on ADT HTTP (7.50 and 758 systems), on the RFC SAP GUI library and on the
  RFC SDK;
- `--timeout` per request: on ADT HTTP the run reads `RUN_UNKNOWN` (lost reply); over RFC it is refused
  with `STOP: --timeout is not supported over RFC ...`;
- a class `aunit` with one passing and one failing method;
- a parameter value of 45 characters (accepted) and of 46 characters (refused).

The one Replay FAIL on the 758 system is an outdated expectation of the script: it expected a source hash
after `create FUNC`, but a create without a source makes an empty skeleton and prints no hash (as `create
PROG` does). The output `CREATE: ACTIVE` is correct.

#### Differences between the three systems

- Classrun POST from a new session. On the 758 system the session that activated a class answers `Class does
  not implement if_oo_adt_classrun~main method!`, so ABAPReach posts the classrun from a new session (see
  [Getting started: Run, Results](getting-started.md#results)). The harness fill helper did not, which
  caused 7 of the rc.1 FAIL cells.
- No `DD_DECIDE` on the 758 system. A `TABL` change that needs the conversion verdict ends in a clean
  `REJECTED: The conversion check of <table> is not available on this release (no function module
  DD_DECIDE)`. The 7.50 and 7.40 systems return the verdict.
- A report that sends a screen. The 7.50 and 758 systems send an English dump text with the reply, so the
  run reads `RUN_FAILED: runtime error; see ST22 (dumps)`: `Screen output without connection to user` on
  7.50 (both backends) and on 758 over RFC, and `Sending of dynpro <program> <screen> not possible: No
  window system type specified` on the 758 ADT HTTP page. On the 7.40 system the RFC connection closes
  without it, and the run reads `RUN_UNKNOWN`.
- ADT HTTP is stateless on the 7.40 system, so `run` and the other runner operations use RFC there
  (unchanged).

#### No live test in 0.17.0 (covered offline)

These have no live cell. Offline tests cover them: Ctrl-C twice during `run` (the harness covers Ctrl-C
twice for `create`, not `run`); the server-side `BASE` check (reachable only by a change between the client
read and the POST); `RUN_UNKNOWN` from an ICM 5xx (a recorded body); the output budget with one-character
lines and non-ASCII text; an expired payload re-posted; a snippet with `ENDMETHOD` or `INCLUDE` in a colon
chain; a name that is not Z or Y without `--allow-standard`; a plan mismatch; the MCP policy matrix (`run:
off` with `mcp_run: confirm`, `mcp_run: off`, a name missing from `mcp_run_allow`, an aunit batch with one
object outside the allow list); and the selection-variant cell (it needs a variant made once in SE38 on
each system).

### 0.17.1 release checks (0.17.1-rc.1)

The runs are from 2026-11-25. 0.17.1 is the test and fault-build follow-up of 0.17.0, and the release
binaries are `v0.17.1-rc.1` (a single release candidate). The ordinary build behaves as in 0.17.0. The
fault-injection build's `hold-post:<ms>` also prints `FAULT: classrun POST sending` before the classrun POST
request starts. CI on rc.1 is green on all four runners (macOS arm64, Linux x64, Linux arm64, Windows x64).

| System | Path | Run | Result |
| :--- | :--- | :--- | :--- |
| 7.50 | ADT HTTP | Ctrl-C twice during `run` | PASS |
| 7.50 | RFC SAP GUI library | Ctrl-C twice during `run` | PASS |
| 7.50 | RFC SDK | Ctrl-C twice during `run` | PASS |
| 758 | RFC SDK | Ctrl-C twice during `run` | PASS |

The Ctrl-C cell ran from macOS arm64.

| System | Host | Run | PASS | UNSUPPORTED | FAIL |
| :--- | :--- | :--- | ---: | ---: | ---: |
| 7.50 | macOS arm64 | smoke | 48 | 1 | 0 |
| 7.50 | Linux x64 | smoke | 48 | 3 | 0 |
| 7.50 | Linux arm64 | smoke | 33 | 18 | 0 |
| 7.50 | Windows x64, native virtual machine | smoke | 48 | 1 | 0 |

- Ctrl-C twice during `run` (the 0.17.0 section lists it as covered offline only). The cell runs the
  snippet `WAIT UP TO 60 SECONDS` on the fault build. The first Ctrl-C comes on the POST marker, the second
  15 seconds after the waiting text. On every path above the command exits with 130, prints one
  `RUNNER_LEFTOVER: <class>` line with the two delete commands, and prints no outcome line. `doctor` lists
  the class, and the two commands remove it. Limit: that the POST had reached SAP rests on the 15 second
  delay (the POST session logon measured about 1 to 2 seconds), not on an observation.
- The smoke runs are the first live Windows x64 and Linux arm64 runs since 0.16.1 (0.17.0 had none). They
  are smoke only, not the full matrix. The UNSUPPORTED cells are structural: the ADT HTTP path loads no RFC
  library, and the OS trust store is already installed. SAP GUI for Java runs on x86_64 only, so Linux
  arm64 has no RFC SAP GUI library path.
- The 7.40 system was not run for 0.17.1.

### 0.18.0 release checks (0.18.0-rc.2 and rc.3)

The runs are from 2026-11-26 and 2026-11-27. The 0.18.0 release binaries are the rc.3 binaries. rc.3 differs
from rc.2 in two changes: `dump` stops on a single-byte RFC library, and server host values are not treated as
secret fragments. rc.2 differs from rc.1 in the read of the `RFC_SYSTEM_INFO` character fields of `ping`
(`RfcGetChars`). Cells that rc.3 does not change keep their rc.2 result: of the cells that carry a binary
version, 4844 ran on rc.3 and 1380 on rc.2; the other 2073 cells are UNSUPPORTED or housekeeping cells and
carry none. The three systems are the 7.50 system, the 7.40 system and the 758 system (S/4HANA), all on the
three paths: ADT HTTP, RFC through the SAP GUI library and RFC through the NW RFC SDK. The merged result has
290 scenarios (282 path scenarios and 8 housekeeping scenarios: sweeps, object setup and cleanup, runner
prefix, credential permission) in 8297 cells; where a cell ran more than once, the last result counts.

| System | Hosts | PASS | UNSUPPORTED | FAIL |
| :--- | :--- | ---: | ---: | ---: |
| 7.50 | macOS arm64, Linux x64, Linux arm64, Windows x64 native, Windows x64 emulated on arm64 | 2933 | 519 | 4 |
| 7.40 | the same five hosts | 2015 | 1265 | 1 |
| 758 | macOS arm64, Linux x64 | 1289 | 271 | 0 |
| All | | 6237 | 2055 | 5 |

The cells of the 0.18.0 features (group m8) are 648 of these cells: deploy by `edits` (5 scenarios,
`m8-edit-*`) 145 PASS and 35 UNSUPPORTED; `ping` 34 and 2; `search` (3 scenarios) 102 and 6; `sql`
(4 scenarios) 136 and 8; `where-used` (3 scenarios) 97 and 11; `dumps` and `dump` (2 scenarios) 57 PASS, 1 FAIL
and 14 UNSUPPORTED. All of them ran on rc.3. The per-difference results are under differences 12 to 15.

- Parallel lanes and the serial reruns. The first runs on rc.2 and rc.3 ran several lanes of one SAP user
  in parallel and had cells that failed in setup, in the generated runner class or in cleanup. On
  2026-11-27 those cells were rerun on rc.3, one lane at a time per system (7.40 and 7.50 systems): 34 cells,
  all PASS. Nine of them were FAIL before the rerun
  (a helper lock refused right after a create, a setup object that did not end active, an activation error of
  the generated runner class, a read-back that was not the new object, or a live definition that was not the
  deployed file). The two cleanup cells of the 7.40 system on Windows x64 emulated passed in the same
  reruns. `m6-dtel-inactive` was rerun serially on the 7.40 system, RFC SDK, Linux arm64, and passed on
  rc.3.
- No product defect is open. The 5 FAIL cells that remain:
  - `m6-dtel-inactive` on the 7.40 system, RFC SDK, macOS arm64, rc.2: the assertion `inactive-created`
    failed with the runner activation error `LINE 10035 ... (RFC code 1)` and the runner cleanup proof
    reported that the class still existed in a new session. It is the signature of the parallel-lane runner
    errors above (several lanes of one SAP user). The same cell passed in the serial rerun on Linux arm64,
    on RFC through the SAP GUI library on the macOS host (rc.3), on the 7.50 system and on the 758 system.
    The cell was not rerun on macOS arm64, so the FAIL stays in the merged result.
  - `object-cleanup`, `object-cleanup/transport` and `sweep-end` on the 7.50 system, macOS arm64 (3 harness
    housekeeping cells of one run): the cleanup verification and the end sweep of that run failed. The later
    7.50 runs on other hosts and the serial rerun pass these cells.
  - `m8-dump-show` on the 7.50 system, RFC SDK, Windows x64 native: a harness artifact, described under
    difference 13. The full run of the cell passed.
- Main UNSUPPORTED reasons (counts are cells). 7.50 system (519): RFC through the SAP GUI library on Linux
  arm64 (214; SAP GUI for Java for Linux is x86_64 only), fault injection (45; it drops RFC replies only, no
  ADT HTTP fault), cells that need the 758 system (28), ADT HTTP cells for a check of the RFC library loader
  (17), and cases that a live run cannot produce, which only an offline fake models (14 per case). 7.40 system
  (1265): ADT HTTP has no stateful session (339 cells run in their pinned and fallback form only, and 214
  more need the temporary runner class), RFC through the SAP GUI library on Linux arm64 (214), `$TMP` only so
  no `--tr` cell can run (132), fault injection (38), no second developer user (34), the helper function
  module of the reference tool is not installed (24), and cells that need the 758 system (24). 758 system
  (271): `$TMP` only (60), no second developer user (24), no transportable package (24), the helper function
  module of the reference tool is not installed (24), fault injection (18) and ADT HTTP cells for the RFC
  library loader (7).
- The 758 system ran on macOS arm64 and Linux x64 only; Linux arm64 and Windows x64 had no run on it.

### 0.19.1 release checks (rc.1)

The matrix used the `v0.19.1-rc.1` release binaries (commit `7529de3`) on the 758 system
(SAP_BASIS 758), with Linux x64 as the only host platform. The
[release CI run](https://github.com/mfh7/abapreach/actions/runs/51210906884) passed.

The run covered selected groups, not the full matrix: `core`, `create-prog`, `include`, `m5-mcp`,
`fault`, `delete`, `m6-ddic`, `m6-delete`, `m6-tran`, `m6-runner` and `m6-mcp`. The smoke test
before the matrix recorded 48 `PASS` and 3 `UNSUPPORTED`. Each of the three access paths ran in
two halves, for six runs in all. A cell is one test scenario on one access path. No cell was rerun.

| Path | `PASS` | `UNSUPPORTED` | `PENDING` | `FAIL` |
| :--- | ---: | ---: | ---: | ---: |
| `adt` (ADT HTTP) | 164 | 51 | 0 | 0 |
| `rfc-gui` (RFC through the SAP GUI library) | 176 | 37 | 1 | 0 |
| `rfc-sdk` (RFC through the SAP NetWeaver RFC SDK) | 177 | 37 | 0 | 0 |
| Total | 517 | 125 | 1 | 0 |

The `PENDING` cell was the final cleanup check (`sweep-end`) of one `rfc-gui` run. Its object
listing reached the 1000-row limit while other runs were still in progress. After all six
finished, a complete listing found no live test object. The original cell stays `PENDING`.

`UNSUPPORTED` cells had one of these reasons: the 758 system takes only `$TMP` objects, so the
run used no transportable objects; there was no second developer user; only the offline fake
could produce the fault; or the access path or SAP release could not run the test.

Only the matrix used the rc.1 release binaries. The two `check` tests below and the
[live `delete --remains` checks](#19-removing-half-deleted-class-includes-uses-a-temporary-class-0190)
used a local build of `7529de3`:

- `check` on include programs: a report include and a function group include each returned
  `OK` with exit 0 for unchanged source. Adding an unknown type gave `E` on the affected row
  and exit 1. This ran on the 758 system over ADT HTTP, RFC SDK and RFC GUI, and on the 7.40
  system over ADT HTTP.
- A namespaced include file next to an ordinary file: `check` reported `UNCHECKED` for the
  namespaced include and `OK` for the ordinary file, with exit 2. This ran on the 758 system
  over RFC SDK and RFC GUI.

The matrix did not run on the 7.40 or 7.50 system. On the 7.40 system, only the include program
check ran, over ADT HTTP; nothing ran there over RFC on `7529de3`. Nothing ran on the 7.50 system
on `7529de3`.

### 0.19.0 release checks (rc.4)

The matrix ran on `v0.19.0-rc.4` (commit `f07133b`) on three SAP systems over ADT HTTP (`adt`),
RFC through the SAP GUI library (`rfc-gui`), and RFC through the NW RFC SDK (`rfc-sdk`). The checks
ran selected test groups in two halves per path, with each half running as one lane. A cell is one
test scenario on one access path. The [release CI run 50624450338](https://github.com/mfh7/abapreach/actions/runs/50624450338)
passed for the same tag.

For the 7.40 system, the order is `PASS` / `UNSUPPORTED` / `FAIL`. The 758 and 7.50 runs did not
record `UNSUPPORTED`; their counts are `PASS` and `FAIL` only.

| System | Host OS | Path | Results |
| :--- | :--- | :--- | :--- |
| 7.40 | macOS arm64 | `adt` | Half 1: 10 / 57 / 0; half 2: 10 / 57 / 0 |
| 7.40 | macOS arm64 | `rfc-gui` | Half 1: 59 / 8 / 1; half 2: 59 / 7 / 1 |
| 7.40 | macOS arm64 | `rfc-sdk` | Half 1: 60 / 8 / 0; half 2: 59 / 7 / 1 |
| 758 | Linux x64 | All three paths | 356 `PASS`, 4 `FAIL` across six lanes |
| 7.50 | Windows x64 native | `adt` | Half 1: 65 / 1; half 2: 48 / 17 |
| 7.50 | Windows x64 native | `rfc-gui` | Half 1: 66 / 1; half 2: 46 / 20 |
| 7.50 | Windows x64 native | `rfc-sdk` | Half 1: 66 / 1; half 2: 49 / 17 |

Most second-half `FAIL` cells on the 7.50 system did not run because an earlier cell ended the
lane. Of the failed cells that did run, all passed on serial rerun except `m8-dump-show`. That
cell found no short dump to read on the 7.40 system (`rfc-gui` and `rfc-sdk`) or on the 758
system (4 cells, with the same result on the serial rerun). These are limits of the test setup.

- On the 7.40 system, the serial rerun of `rfc-gui` half 1 recorded 5 `PASS`. The reruns of
  `rfc-gui` half 2 and `rfc-sdk` half 2 each recorded 4 `PASS` and 1 `FAIL`.
  `m8-edit-clas-ccimp` failed only in parallel and passed serially, as on rc.2.
- On the 7.50 system, `m6-runner-leftover` passed serially on all three paths, as did
  `delete-plan-stale` on `rfc-gui`, `m6-delete-users-first` on `rfc-sdk`, and `m6-mcp-ddic-cycle`
  on `adt`. These failures came from the test harness or timing under six parallel lanes.
  `m6-runner-leftover` failed the same way on rc.3, before the fresh-name retry. The `rfc-gui`
  test helper also had one `RfcInvoke rc=3` error.
- The leftover check found nothing on the 7.40 and 758 systems. On the 7.50 system, only a
  half-deleted runner class remained after a lock failure. Its `CS` include is the
  [inactive-only include that cleanup could not remove in 0.19.0](#19-removing-half-deleted-class-includes-uses-a-temporary-class-0190).

The runner activation stress check on the 7.50 system ran six `adt` lanes at once. Each lane
repeated `create DOMA` followed by `delete DOMA` in `$TMP`. The check ran twice for 15 minutes
each. Across 69 deletes, 0 ended `failed after 3 retries` and 0 ended `runner lock failed`.
One run printed `Method "ACTION_ALLOWED" is not declared or inherited in class "<runner class>"`
once and succeeded on `retry 1 of 3`. Under the same load on rc.3, 4 of 39 deletes failed: 3
with that method message after 3 retries and 1 with `runner lock failed: HTTP 404`.

A network interruption in the first rc.4 stress run caused 6 creates to fail at once with a
connection error. The scan after the stress runs found one runner class left by the
interruption. After `delete` removed it, a second scan found none.

### 0.18.4 release checks (rc.1)

The full matrix ran on `v0.18.4-rc.1` (commit `8c5aa92`), on three systems and all three access
paths: ADT HTTP (`adt`), RFC through the SAP GUI library (`rfc-gui`), and RFC through the NW RFC
SDK (`rfc-sdk`). A cell is one test scenario on one access path. Each entry of the table is
`PASS` / `FAIL` / `UNSUPPORTED`.

The 0.18.4 release binaries are the `v0.18.4-rc.2` binaries (commit `b5b6110`). Apart from
documents, rc.2 differs from rc.1 only in the release-check script
(`.github/scripts/check-doc-only.sh`), one comment of the release workflow
(`.github/workflows/release.yml`) and one test file (`tests/release_workflow_test.rs`).
rc.2 has no change in `src`, `Cargo.toml` or `Cargo.lock`. The GitHub CI of rc.2 passed on macOS
arm64, Linux x64, Linux arm64 and Windows x64
([release run 48955099651](https://github.com/mfh7/abapreach/actions/runs/48955099651)). The live SAP
matrix ran on rc.1 and was not rerun on rc.2.

| System | Hosts | `adt` | `rfc-gui` | `rfc-sdk` |
| :--- | :--- | ---: | ---: | ---: |
| 7.40 | Linux arm64: `adt`, `rfc-sdk`; macOS arm64: `rfc-gui` | 71 / 0 / 217 | 241 / 0 / 44 | 242 / 0 / 43 |
| 758 | Linux x64 | 219 / 0 / 61 | 235 / 0 / 40 | 235 / 0 / 40 |
| 7.50 | Windows x64 native | 240 / 0 / 38 | 253 / 0 / 22 | 253 / 0 / 22 |

The total is 1989 `PASS`, 0 `FAIL` and 527 `UNSUPPORTED` in 2516 cells. Setup and sweep cells
are not counted.

- Every `FAIL` of a first run came from the setup of a test host (the wrapper scripts of the test
  harness) or from one Windows Update restart of the Windows host; each passed on rerun or became
  `UNSUPPORTED`. The table shows the merged result, in which a rerun replaces the first run of its
  cell.
- On the 7.40 and 758 systems, the cells `parity-delete`, `parity-delete-intf`,
  `m5-parity-create-incl` and `m5-parity-create-prog` are `UNSUPPORTED`. They compare ABAPReach
  with the reference tool, and that tool calls a deploy function module that belongs to the test
  tooling, not to ABAPReach. The module is not installed on those two systems and the call fails
  with `FU_NOT_FOUND`. This is a limit of the test setup, not a result about ABAPReach.
- On the 758 system, the cell `m7-tr-transportable` left 33 `TADIR` rows flagged `DELFLAG = X`.
  Such a row stays while its transport request is not released, and the test request is never
  released.

GitHub has the [release page of rc.1](https://github.com/mfh7/abapreach/releases/tag/v0.18.4-rc.1)
and the [release page of rc.2](https://github.com/mfh7/abapreach/releases/tag/v0.18.4-rc.2).
The live test logs are private.

### 0.18.3 release checks (rc.2 and rc.3)

All lanes of the full matrix ran in parallel on `v0.18.3-rc.2` (commit `a68acb7`);
`v0.18.3-rc.3` (commit `899537c`) adds only the `CHANGELOG.md` entry and had no matrix run.

The access paths are ADT HTTP (`adt`), RFC through the SAP GUI library (`rfc-gui`), and RFC through
the NW RFC SDK (`rfc-sdk`).

| System | Hosts and access paths | `PASS` | `UNSUPPORTED` | `FAIL` | `PENDING` |
| :--- | :--- | ---: | ---: | ---: | ---: |
| 7.50 | Windows x64 native: `adt` | 247 | 35 | 4 | 0 |
| 7.50 | Windows x64 native: `rfc-gui` | 261 | 19 | 5 | 0 |
| 7.50 | Windows x64 native: `rfc-sdk` | 258 | 19 | 8 | 0 |
| 7.50 | Windows x64 emulated on arm64: `rfc-sdk` | 266 | 19 | 0 | 0 |
| 7.40 | Linux arm64: `adt` | 71 | 217 | 0 | 0 |
| 7.40 | Linux arm64: `rfc-sdk` | 241 | 44 | 0 | 0 |
| 7.40 | macOS arm64: `rfc-gui` | 241 | 44 | 0 | 0 |
| 7.40 | macOS arm64: `rfc-sdk` | 241 | 44 | 0 | 0 |
| 758 | Linux x64: `adt` | 221 | 64 | 0 | 3 |
| 758 | Linux x64: `rfc-gui` | 238 | 44 | 0 | 3 |
| 758 | Linux x64: `rfc-sdk` | 236 | 44 | 0 | 5 |
| 7.50 | serial rerun of the 17 `FAIL` cells (setup and cleanup cells included) | 36 | 0 | 0 | 0 |
| 758 | serial rerun of the 11 `PENDING` cells (setup and cleanup cells included) | 22 | 6 | 0 | 0 |

GitHub has the release CI runs for [rc.2](https://github.com/mfh7/abapreach/actions/runs/47355204571)
and [rc.3](https://github.com/mfh7/abapreach/actions/runs/47424302413), and the release pages for
[rc.2](https://github.com/mfh7/abapreach/releases/tag/v0.18.3-rc.2) and
[rc.3](https://github.com/mfh7/abapreach/releases/tag/v0.18.3-rc.3).
The live test logs are private.

### 0.18.2 release checks (rc.1)

The access paths are ADT HTTP (`adt`), RFC through the SAP GUI library (`rfc-gui`), and RFC through
the NW RFC SDK (`rfc-sdk`).

| System | Release candidate and scope | Hosts and access paths | `PASS` | `UNSUPPORTED` | `FAIL` |
| :--- | :--- | :--- | ---: | ---: | ---: |
| 7.40 | rc.1, full matrix | Linux arm64: `adt` | 71 | 217 | 0 |
| 7.40 | rc.1, full matrix | Linux arm64: `rfc-sdk` | 241 | 44 | 0 |
| 7.40 | rc.1, full matrix | macOS arm64: `rfc-gui` | 240 | 44 | 1 |
| 7.40 | rc.1, full matrix | macOS arm64: `rfc-sdk` | 241 | 44 | 0 |

All four lanes ran at the same time on `v0.18.2-rc.1` (commit `2a5e717`). The final check on the
7.40 system found no test objects left by any lane. There were no runs on the 7.50 or 758 systems
for `v0.18.2-rc.1`. Version 0.18.2 changes only the RFC runner creation path.

The only `FAIL` was `m6-dtel-read` on macOS arm64 `rfc-gui`: it failed once under parallel load
(`read --force` exited 1) and passed in a serial rerun; the harness kept no error output, so the
cause is unknown. The serial rerun recorded 5 `PASS`, 0 `FAIL`, including setup and cleanup.

No RFC code 3 error occurred in any lane, so the 0.18.2 runner creation retry did not run live;
its evidence is the offline tests in [`tests/runner_cycle_test.rs`](../tests/runner_cycle_test.rs).

### 0.18.1 release checks (rc.1 to rc.3)

The access paths are ADT HTTP (`adt`), RFC through the SAP GUI library (`rfc-gui`), and RFC through
the NW RFC SDK (`rfc-sdk`).

| System | Release candidate and scope | Hosts and access paths | `PASS` | `UNSUPPORTED` | `FAIL` | `PENDING` |
| :--- | :--- | :--- | ---: | ---: | ---: | ---: |
| 7.50 | rc.1, full matrix | windows-x64 native: all three paths; windows-x64 emulated on arm64: `rfc-sdk` | 1046 | 92 | 3 | 0 |
| 758 | rc.1, full matrix | linux-x64: all three paths; macos-arm64: `rfc-sdk` | 925 | 196 | 22 | 0 |
| 7.40 | rc.1, full matrix | linux-arm64: `adt` and `rfc-sdk`; linux-x64: `adt`; macos-arm64: `rfc-gui` | 623 | 522 | 1 | 0 |
| 7.40 | rc.2, scoped to `v0.18.1-rc.1..rc.2` | linux-arm64 and linux-x64: `rfc-sdk`; macos-arm64: `rfc-gui` and `rfc-sdk` | 570 | 86 | 27 | 1 |
| 7.40 | rc.3, scoped to `v0.18.1-rc.2..rc.3` | linux-arm64: `adt` and `rfc-sdk`; macos-arm64: `rfc-gui` and `rfc-sdk` | 466 | 212 | 7 | 0 |

The rc.3 scoped check ran four lanes at once for one SAP user with the test harness's runner lock
turned off. Afterward, the failed cells were rerun one lane at a time.

- On the 7.50 system, the test harness recorded three findings on rc.1. On emulated windows-x64
  `rfc-sdk`, `m6-parallel-deploy` hit the harness's 300 s time limit (a test bound, not a product
  deadline), and `sweep-end` found and deleted 1 leftover. On native windows-x64, `m6-tabl-deploy`
  reported `write file failed on the Windows host (rc 125)`.
- On the 758 system, all 22 rc.1 failures were on linux-x64. In 20 cells, SSH exited with code 255 and
  no status, or the harness reported `the process closed its stdout`. `policy-doctor` printed no
  warning for a narrowed `read_table_denied` list, and `sweep-end` had to delete leftovers. The run
  notes attribute the failures to the harness transport, with three lanes sharing one SSH connection;
  the cause was not verified for each cell. The macos-arm64 `rfc-sdk` lane ran the same cells and
  recorded 241 `PASS`, 0 `FAIL`.
- On the 7.40 system, the sole rc.1 failure was `Class ... does not exist` during runner activation
  with parallel lanes. rc.2 added one retry when activation reports that another class does not exist.
- On rc.2, activation failed with `Method "ACTION_ALLOWED" is not declared or inherited` for the
  runner's own class. rc.3 added a retry for that case. A `TRAN` read in `m6-tran-lifecycle` on
  macos-arm64 `rfc-sdk` hit the runner creation error below; the harness then reported a missing
  `.read` output file. The other failures were harness findings: a lane name collision, test data for
  `m8-dump-show`, and an early lane stop.
- On rc.3, the test harness selected `m8-dump-show` without `m8-dumps-list`, which supplies the dump
  ID. That accounts for three failures. Two `object-cleanup` cells found one orphan interface pool
  per `rfc-sdk` lane. Both pools were removed after the run. They likely came from tests that
  deliberately interrupt interface operations, though the run did not establish which cells left
  them. The other two failures were rejections during runner creation.

In the first serial rerun, the linux-arm64 and macos-arm64 `rfc-sdk` lanes reran the two runner cells,
`m8-dumps-list` with `m8-dump-show`, and `object-cleanup`: 14 `PASS`, 0 `FAIL`, with a clean sweep.
The second rerun paired `m8-dumps-list` and `m8-dump-show` on macos-arm64 `rfc-gui`: 6 `PASS`,
0 `FAIL`, with a clean sweep. Together, the reruns covered every failed rc.3 cell and recorded
20 `PASS`, 0 `FAIL`.

#### SAP 7.40 runner creation

Starting with 0.18.2, if runner creation over RFC fails with
`protocol error: RfcInvoke: An exception has occurred that was not caught. (RFC code 3)`,
ABAPReach checks that the first runner class is gone before retrying once with a fresh class name.
The retry matches the exception text and RFC code 3 on any SAP release. The error was observed only
on SAP 7.40. ADT HTTP is unaffected.

The command prints `W: runner create retried once: <reason>` for the retry. If runner creation
fails again with the same exception, ABAPReach rejects the operation with the reason
`runner create failed after one retry: <reason>` and prints
`W: runner create failed after one retry: <reason>`. The rejection itself depends on the command:

| Command | Rejection output |
| :--- | :--- |
| DDIC or `TRAN` create | `CREATE: REJECTED` on one line, then the reason on the next |
| DDIC deploy or read | `REJECTED: <reason>` |
| `TRAN` read, `run PROG`, or `run SNIPPET` | `ERROR: <reason>` |

If opening a new session for the retry fails, the rejection reason is
`runner create failed after one retry: <reason>; a new session could not be opened: <error>`.
Without proof that the first class is gone, ABAPReach skips the retry and prints
`W: runner create not retried: the first runner class could not be proven gone: <error>`.
The error in that warning can be `unknown`.

Version 0.18.1 added one retry for certain failures when writing the runner source or activating
the runner class. In 0.18.2, runner creation shares that retry. If creation uses it and a later
write or activation fails in a way that would normally qualify for a retry, ABAPReach rejects the
operation with `runner <stage> failed after one retry: <reason>`, where `<stage>` is the failed step.

From 0.18.3, that same retry also covers an activation message that says the runner's own class
does not contain `IF_OO_ADT_CLASSRUN`. One retry may not be enough under heavy parallel load.

From 0.18.4, a run whose creation needed no retry retries such a write or activation failure up to
three times, under the same class name, with the one exception below. The three retries are one
budget for the source check (`source check (inactive)`) and the activation (`activate`) together.
The pause before a retry grows: 1 to 3 seconds, then 2 to 4, then 3 to 5. Each retry prints
`W: runner <stage> retry <n> of 3: <reason>`. If the third retry fails too, the operation is
rejected with `runner <stage> failed after 3 retries: <reason>`. If a retry needs a new session and
none can be opened, the reason is
`runner <stage> failed at retry <n> of 3: <reason>; a new session could not be opened: <error>`.
The one retry of runner creation is unchanged. A run whose creation used that retry has no retry
left for a write or activation failure: the operation is rejected at once with
`runner <stage> failed after one retry: <reason>`, as described above.

From 0.19.0, if a failed `source check (inactive)` or activation returns
`Method "<X>" is not declared or inherited in class "<name>"` for the runner's own class,
ABAPReach removes the old class and verifies that it is gone. It then opens a new session,
creates a runner class under a new name, writes its source and activates it. The match ignores
letter case. A message naming a different class does not trigger replacement, and all other
retried failures keep the same class name. The retry uses the same budget of 3, the same pause
and the same `W: runner <stage> retry <n> of 3: <reason>` line. If ABAPReach cannot verify that
the old class is gone, the row ends with
`runner <stage> failed at retry <n> of 3: <reason>; the runner class <OLD> could not be proven gone: <detail>`.
ABAPReach reports the old class as `RUNNER_LEFTOVER` without trying cleanup a second time. If
it cannot open the new session, the row ends with
`runner <stage> failed at retry <n> of 3: <reason>; a new session could not be opened: <error>`.
A command that shares a class across runs prints
`I: creating the temporary runner class <NAME> for this command ...` again with the new name
and uses that class for its later runs.

##### What happened in 0.18.1

Version 0.18.1 did not retry this error. In the rc.3 check on SAP 7.40, four lanes ran at once as the
same SAP user with the test harness's runner lock turned off. Each DDIC test case,
`m6-dtel-base-mismatch` and `m6-stru-text-mismatch`, ran on three RFC lanes. The ADT HTTP lane did
not run either case on this release.

Two of the six RFC runs failed during runner creation. The SAP short-dump log (`ST22`) showed
`UNCAUGHT_EXCEPTION` in the SAP standard class `CL_OO_CLIF_SOURCE`. The other four runs passed, and
both failed runs passed when rerun one at a time, with no classes left behind. The same error had
stopped a `TRAN` read in `m6-tran-lifecycle` on the macOS arm64 `rfc-sdk` lane in the rc.2 parallel
check.

- DDIC create (rc.3) printed `CREATE: REJECTED` and `runner create failed: <reason>` on separate lines.
- DDIC deploy (rc.3) printed `REJECTED: runner create failed: <reason>`.
- `TRAN` read (rc.2) printed `ERROR: runner create failed: <reason>`. `run PROG` and `run SNIPPET` use
  the same form, though neither hit this error in the 0.18.1 checks.

The DDIC commands also printed `W: runner create failed: <reason>`. The requested operation never
ran. ABAPReach tried to clean up the temporary class after the failure. The workaround in 0.18.1
was to run the commands one at a time for each SAP user or to rerun the rejected command.

## `create PROG` operation (0.15.0)

The create operation covers the `create PROG` cases of the reference test suite
(`test_create_no_file_active`, `test_create_with_file_prog_and_clas`, `test_create_rejected`,
`test_create_exception_unknown_status`, `test_create_failure_after_active_exit_1`,
`test_create_read_failure_after_active_exit_1`, `test_create_simulate_prog_exact_kwargs`).
The intentional differences:

- An existing name, as a program or as an include, is `CREATE: REJECTED` (exit 1) from a read of
`programs/programs` and `programs/includes` before any create request; both must answer 404.
`create --simulate PROG` is that read plus the local checks and the package and `--tr` rules; the
reference `CREATE_SIM` call to the function module has no ADT counterpart.
- `programs/validation` is called and shown as a `W: validation:` line when it objects, and never
decides anything: SAP answers `CHECK_RESULT X` even for a name outside `Z`/`Y`. The local `Z`/`Y`
and length checks are the guard.
- An include is created by one POST to `programs/includes` without a `containerRef`; its main
program is bound by the first deploy (`--main`). A transportable package always sends `corrNr`, and
`--tr` is required there (SAP otherwise generates a new request); the check is local, before any
request, with exit 2.
- A failed or lost create reply is settled by a read of the same properties: the object exists
(`CREATE: PARTIAL`), it does not (`CREATE: REJECTED`), the read fails (`CREATE: PARTIAL`); the
create is never repeated. The reference text `CREATE status unknown ...` (no status token) is
replaced by these tokens.
- With FILE, the simulate deploy after `CREATE: ACTIVE` runs on the same session and writes no
source. When it does not end well, the result is `CREATE: PARTIAL` (exit 1) followed by the deploy
output, replacing the reference text `object PROG <NAME> was created; source not yet deployed`.
reference also stops with exit 1 when the read before its simulate fails; the simulate deploy of
ABAPReach covers that read.
- Over ADT HTTP an include created on a 7.40 system may not be visible right after the create (the
HTTP session is stateless there); creates on that system run over the RFC path.

## Program includes and ADT HTTP logoff (0.15.0)

These differences were settled from the 0.15.0 matrix. Each entry names the
evidence it rests on; where the matrix did not produce a case live, the entry says so.

- **Include resolution.** A `PROG` name is read through `programs/programs/<name>` first. Only a
404 on `<program>/source/main` makes ABAPReach try the include URI `programs/includes/<name>`; the
program path keeps the request order of 0.14.0. When both answer 404, deploy prints
`NOT_FOUND: PROG <N> (no program or include of that name)` (exit 1), and read prints
`read PROG <N>: NOT_FOUND (no program or include of that name)`.
- **`--main`.** A read of an include needs no `--main`. `--main` with a program is a STOP:
`--main is only valid for an include; PROG <N> is a program` (exit 2). Deploy and simulate of an
include print `main <PROG>` with the program that was used.
- **Choosing the main program.** `--main` must be one of the programs that
`GET programs/includes/<n>/mainprograms` lists, when any are listed; otherwise it is a STOP with
`main program <P> is not a main program of include <I> (listed: ...)`. `--main` must also exist as a
program and its active source must hold the statement `INCLUDE <I>.`; the STOPs are
`main program <P> does not exist as a program` and
`main program <P> does not contain the statement INCLUDE <I>.` (exit 2). When none is listed,
`--main` supplies the program. Without `--main`, exactly one listed program is used; none listed
gives `include <I> has no main program; pass --main <PROG>`, and several give
`include <I> has several main programs (<list>); pass --main <PROG>`. Both are exit 2. A
`mainprograms` entry that is not `programs/programs/<name>` (for example a function group) is a
STOP.
- **Not-processed check.** A checkrun that answers `notProcessed` is never `SIMULATED_OK`:
`REJECTED: the check was not processed: <statusText>` (exit 1). The one exception is a new include
whose `mainprograms` is empty and whose `--main` is given: see the next entry.
- **New include.** The first simulate of a new include, with an empty `mainprograms` and `--main`,
prints `W: no syntax check before the first activation of a new include (main <PROG>)`, and the
deploy continues with the contextual activation as the check. The decision comes from the empty
`mainprograms`, never from SAP's `statusText`. On the
matrix systems this state was not produced live: activating a parent that holds `INCLUDE <name>.`
always fills the index, so the warning path is covered by offline fixtures only.
- **Activation worklist of an include.** Any worklist answer to an include activation ends
`INACTIVE` (exit 1) and is not sent again. The reference tooling may behave differently; this was not
compared.
- **Include create.** One `create PROG <NAME> --subc I` POST creates the include, without a
`containerRef`. Its source is a separate `deploy PROG <NAME> <FILE> --main <PROG>`; the parent
program that holds the `INCLUDE <name>.` statement is deployed on its own.
- **ADT HTTP logoff.** Every ADT HTTP stateful session ends with `GET /sap/public/bc/icf/logoff`,
on every exit path, one per session (each independent read session included). 0.14.0 ended with a
discovery GET and left enqueue locks in SM12. A failed logoff prints
`W: session close failed: <reason>`, is not retried, and does not change the status or exit code.
A call that never opened a session sends no logoff. RFC SADT is unchanged: its session ends with
the connection. SIGKILL cannot be caught and can still leave locks. The process-level signal test
runs on unix only; Windows console events (Ctrl-C) were not exercised live: the 0.15.0 matrix
has no interrupt cell. It checks that no enqueue lock remains after every ADT HTTP cell.
- **Delete batch over ADT HTTP.** After each row whose DELETE answered 2xx, the stateful session is
logged off and the next row runs in a new session. A row that deletes nothing keeps its session. RFC
SADT is unchanged. Within a batch, programs are deleted before their includes.
- **Include delete and where-used.** The program and include where-used of the delete plan runs
over RFC SADT as well, on both systems. SAP refuses to delete an include that a program still
references (HTTP 403, `Program <N> is referenced in other programs`).
- **Transportable packages.** Every POST, PUT and DELETE on an object in a transportable package
carries `corrNr`. A create without `corrNr` makes SAP generate a new request, so a create in a
non-`$TMP` package without `--tr` is refused before any request (exit 2).

## System change option guard

The system change option guard of the runner class (`TRAN` and DDIC write modes) rejects only
`EDTFLAG` `N`, the SAP standard rule in `TR_SYS_GET_EU_LOCK_STATUS`. The reference tool rejected any
non-empty value.

## DDIC proof after activation

The in-run comparison of the file with the active definition does not count the master language
(`DTELMASTER`, `DOMMASTER`, `MASTERLANG`) as a difference when the file leaves it empty: SAP fills
it with the original language. A value in the file must still match. A failed comparison names the
first differing component with the file value and the active value.

## DDIC `read`

`read DTEL|DOMA|TABL|TTYP <NAME> <OUT>` writes the XML of the active definition. See
[DDIC objects and transaction codes](getting-started.md#ddic-objects-and-transaction-codes) for when
it can read over RFC without a class. ABAPReach refuses `--lines` on either route (exit 2); the
reference has no such option.

A class-based read runs the repository preflight, runs one temporary class in `$TMP` and removes
it at the end of a completed run. The reference tool calls one function module and touches no
repository object. These differences apply to the class-based read:

- **Status exits.** A run that ends `NOT_FOUND` or `REJECTED` exits 1 and writes no file. The reference
  stops with exit 2. A client hash that differs from the hash the run reported is exit 1 with no
  file (reference: exit 2).
- **Confirmation from a new session.** The definition must have a row in the definition table and in
  `TADIR` when a new session reads them; a definite difference is `PARTIAL` (exit 1, no file). A
  preview that cannot be read is a `W:` note and does not stop the read.
- **Uncertain reply.** A lost, cut, or broken reply is exit 1 with no file and no reconciliation
  (a read changes nothing in SAP); the read is not resent.
- **Control characters.** A row of the XML with a control character other than a tab is refused,
  because the write side refuses it, so such a file could not be deployed again.
- **A failed XML transformation** is `REJECTED` with the error text.

## Observed parity notes

Source code (0.13.0): these results come from a run that deployed the same change with the
reference tooling and with ABAPReach to twin objects on the SAP 7.50 system. The final run gave
30 PASS, 6 EXPECTED and no FAIL. It did not compare on the SAP 7.40 system, because the reference
deploy function module is not installed there.

DDIC types and `TRAN` (0.16.0-rc.6): the same comparison on the 7.50 system gave 6 PASS,
24 EXPECTED (each an intended difference listed on this page), no FAIL and 3 UNSUPPORTED (a
restricted-authorization preflight, the cleanup-failure token that needs a fault-injection build,
and the `PARITY` line the reference prints only for function modules). The 7.40 system has no
reference side for the same reason as above.

- **Local includes.** The reference `rfc-deploy` has no local-include writer, so the `CLAS` with
  `CCIMP` row has no reference side (EXPECTED).
- **Change after the final `ENDCLASS`.** The reference tooling refuses a change appended after the
  final `ENDCLASS` of a class (`Active source content ... changed when inactive was discarded`).
  ABAPReach deploys it and reports `ACTIVE` only after the active class source it reads back equals
  the file. A reread with either tool afterwards shows the appended text in the active source.

## Transport requests

[`create TR`](getting-started.md#create-a-transport-request) uses ADT HTTP to create workbench
and customizing requests. Both RFC paths (the SAP GUI library and the SAP NetWeaver RFC SDK)
use the RFC SADT tunnel, which refuses the create POST before sending it to SAP.

The release test plan calls for about five real transport requests per system per release
candidate. That is planned coverage, not a measured count.

## Transport requests, inactive versions and related behavior

### Inactive version after a failed activation

The reference tooling discards the inactive
version when activation fails. The ADT paths of `abapreach` (HTTP and
RFC/SADT) do not: after a failed activation, the failed source remains as
the program's inactive version (an entry in `DWINACTIV`), the active source
is unchanged, and the status is `INACTIVE` with exit 1. Inspect the inactive
version before attempting another deploy.

### A transportable object whose lock reports no transport request needs `--tr`

When the lock of a transportable object (package not `$TMP`) answers 200
without a `CORRNR`, no modifiable request holds the object. Without `--tr`,
`abapreach` stops with `STOP: the object is not local but the lock returned no
transport request; pass --tr <request> to add the object to a modifiable request
of yours` (exit 2) after releasing the lock and before the syntax check and PUT.

With `--tr <request>` (0.16.1), `abapreach` first reads the request from `E070`
over the data preview (read-only) and stops, writing nothing, unless the
request exists, is a workbench request and not a task, is modifiable, and is
owned by the logon user or holds a modifiable task of that user. These are the
rules the classrun runner applies to its `--tr`. The write then carries
`corrNr=<request>` and SAP records the object in that request; `deploy` prints
`transport request <request> (object added)`, and `deploy --simulate` prints
`WILL ADD <TYPE> <NAME> to <request>`. `delete` over ADT follows the same rule at
execute time and prints no `object added` line. A `CORRNR` that the lock does name must
still equal `--tr`.

The reference tooling would still write there. For a transportable object it
requires `--tr`, checks that the request is a modifiable workbench request
owned by the user (`E070`) and that the object is not enqueued in another
request (`TLOCK`), then passes `--tr` as `IV_TRKORR`; the function module
locks with exactly that request (`set_lifecycle_corr`: `mo_lm->corrnr =
mv_trkorr`). The request of the write is therefore chosen by the client,
not read from the object lock.

`abapreach` does not read `TLOCK`: an object that another request already
holds answers a `CORRNR` at the lock, so this path is reached only for an
object that no open request holds. A write that SAP refuses for a wrong
request is reported as the SAP answer.

### Related behavior and comparison limits

- With the default `foreign_inactive: reject` policy, `abapreach` refuses
  another user's inactive version, matching the reference function module's
  verdict. The reference tooling always refuses; the `allow` and `ask`
  policies exist only in `abapreach`.
- `deploy --simulate` writes nothing in both tools (a syntax check only);
  the active hash, inactive entries, and enqueue table are equal afterward.
  For `CLAS`, see difference 2.
- Both Rust backends compute `--base` from the normalized active source, the
  same way as the reference tooling. A live comparison on SAP_BASIS 7.50 gave
  the same source and the same hash from Rust `read` and from the reference
  function module, so a hash from either tool is accepted by the other.
- `GET <source>?version=inactive` without an inactive version can answer
  200 with the active source, so reconciliation compares content rather than
  relying on that HTTP status alone.

### `read-table` against the reference `rfc-read table`

- `--rows 0` is refused (STOP, exit 2); the reference tool reads every row for
  `rows=0`. The ADT data preview has no "all rows" mode, so `--rows` is 1 to
  5000, the largest value the 7.40 data preview honours (MCP: 1 to 1000).
- The backend is the ADT data preview, on ADT HTTP and over RFC. The reference
  tool calls `RFC_READ_TABLE`; its 72-character `split_where` is ported
  (`split_where`, literal-safe) but not on the default path.
- `--where` accepts only the tokenized grammar: `field op literal` with
  `= <> < > <= >= LIKE IN BETWEEN IS [NOT] NULL`, `AND`/`OR`/`NOT` and
  parentheses. The reference tool sends the text through unchanged. Fields,
  second tables, `~`, `@`, comments, subqueries and joins are refused before
  any connection, because SAP runs a data preview body as written.
- A view is read only when it is a database view and none of its base tables
  (`DD26S`) is on the `read_table_denied` list. A name missing from `DD02L`,
  a failed dictionary lookup, a CDS/DDLS entity or another view type is
  `REJECTED` (exit 1) and nothing is read.
- If a data preview reply ends inside an XML element, ABAPReach returns
  `cannot read the data preview reply: the reply ends inside an element` instead of partial rows.
  The same check applies to `sql` and to previews used for repository checks, including runner cleanup.
- Each command uses a fresh connection; the data preview over RFC fails on
  the 37th call of one connection.

## `delete` (shared operation, 0.14.0)

The Rust delete operation covers the cases of the reference test suite that apply to
the ADT route (`tests/delete_operation_test.rs`). Intentional differences:

- The plan hash also covers the active source of every source object (`CLAS` main
  source plus each local include, `FUNC`, `INTF`, `PROG`), or the marker `NO_ACTIVE`. The
  reference plan hash covers only the plan lines. Where-used is reported and never hashed.
- A real delete reads each object again and compares its plan hash itself, because there
  is no function module to do it. A changed object is `REJECTED` with "Plan changed since
  simulate; simulate again", and the batch continues.
- `foreign_inactive` applies to source deletes (`reject` by default; `ask` prompts on a terminal
  and counts as `reject` under MCP). `MSAG` rows have no inactive-version check. The reference
  tooling has no such guard for delete.
- Not ported because there is no function-module call on the ADT route: the batch list
  (`IT_SOURCE`) sent to the function module, and the "empty plan hash" case (a hash is
  always computed locally).
- Not ported here because the CLI grammar is not part of this operation: duplicate-object
  and `--tr` syntax are checked by the operation, option combinations by `clap`.
- After a lost delete reply, ABAPReach never resends the delete. It opens a new session to
  check a source object once, read `E070` for a transport request and its tasks, or read a DDIC
  object or `TRAN` repeatedly until two consecutive reads agree or the wait gives up. It does
  not check a `TEXT` row after a lost reply. `DELETED (reconciled)` exits 1; the reference
  reports an unknown status and stops.
- `delete --simulate` prints the guards that apply and the function-module guards that
  do not apply on the ADT route (system change option, `CCNOCLIIND`, SE06 and software
  component).
- Backend fallback: without `--backend`, when ADT HTTP fails before sending (connect, DNS, TLS)
  while the batch only reads, the whole batch runs again on RFC SADT if configured and prints
  `falling back to RFC SADT`. This holds until the first LOCK or DELETE request starts. There is
  no fallback after that or after a post-send, authorization, conflict or validation failure.
  Ctrl-C or an expired MCP time limit ends the call instead of opening RFC. The CLI plan file
  records no backend, as in the reference. Simulation and deletion can use different backends
  unless you pass the same `--backend` to both. In an object batch, ABAPReach reads each object
  again before deleting it. If its hash differs from the plan, the row reports `REJECTED`.
  An MCP `plan_token` pins the backend for the delete, which never falls back.
- For [message classes (`MSAG`)](deploy-safety.md#what-delete-writes-and-verifies), the plan hash
  covers the master-language XML, package, author, request and long-text rows. It excludes
  translations and where-used results. After a lost reply or HTTP 5xx, ABAPReach checks for the
  class once in a new session without resending the DELETE. If a transportable class is gone,
  it checks the request too. Missing entries or a failed request check add a `W:` line to the
  reconciled result. Without `--backend`, if ADT HTTP cannot keep a stateful session, ABAPReach
  switches to configured RFC and prints a `NOTE:` before attempting the delete.

## MCP server and `read-table` (0.14.0)

- The reference tooling has an MCP server. `abapreach mcp` ports its tools and its plan-token gate
  to the Rust CLI; see [MCP server](mcp.md).
- The MCP write gate is stricter than the CLI: a `plan_token` is single-use and lives 15 minutes,
  `mcp_write` defaults to `off`, and a delete always needs a human confirmation through
  elicitation. The CLI has no token.
- `read-table` rows: CLI 1 to 5000, MCP 1 to 1000 (default 100). A value outside the range is a
  `STOP` with exit 2 on the CLI.
- `delete`: the reference tooling deletes through `rfc-deploy`. Without `--backend`, the Rust
  CLI tries ADT HTTP first when configured and can fall back to RFC SADT on eligible failures
  before sending. With `--backend`, it uses only the selected backend. The plan file records no
  backend. See [Deploy safety: Delete](deploy-safety.md#delete) for the fallback rules.
- Parity with the reference tooling: delete parity (batch and `INTF`) passes on every path on a 7.50
  system; on a 7.40 system without the reference deploy function module the reference side cannot run, so
  delete parity is not tested there. `read-table` parity passes on both.
