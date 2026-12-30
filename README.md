<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/abapreach-readme-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/abapreach-readme-light.png">
    <img src="docs/assets/abapreach-readme-light.png"
         alt="ABAPReach - Let AI reach your ABAP code. One prompt, real SAP context: code, configuration, data and test runs, with human oversight."
         width="100%">
  </picture>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/version-0.19.1-blue" alt="version 0.19.1">
  <img src="https://img.shields.io/badge/macOS_arm64-SAP_GUI_for_Java_8.10-2ea44f" alt="macOS arm64 SAP GUI for Java 8.10">
  <img src="https://img.shields.io/badge/Windows_x64-tested-2ea44f" alt="Windows x64 tested">
  <img src="https://img.shields.io/badge/Linux_x64_%7C_arm64-tested-2ea44f" alt="Linux x64 and arm64 tested">
  <img src="https://img.shields.io/badge/RFC_library-SAP_GUI_7.53_%7C_7.54_%7C_NW_RFC_SDK_7.50-0a6ed1" alt="RFC library SAP GUI 7.53, 7.54, NW RFC SDK 7.50">
  <img src="https://img.shields.io/badge/SAP__BASIS-7.40_%7C_7.50_%7C_758-0a6ed1" alt="SAP_BASIS 7.40, 7.50, 758">
  <img src="https://img.shields.io/badge/backends-ADT_HTTP_%7C_RFC-0a6ed1" alt="backends ADT HTTP and RFC">
</p>

<p align="center">
  <a href="#quick-start">Quick start</a> ·
  <a href="docs/mcp.md">MCP server</a> ·
  <a href="docs/deploy-safety.md">Deploy safety</a> ·
  <a href="#documentation">Documentation</a> ·
  <a href="CONTRIBUTING.md">Contributing</a>
</p>

**AI-assisted SAP exploration, with guardrails.** ABAPReach gives developers and AI
assistants a controlled way to work with a real SAP system: read ABAP source and related
objects, inspect configuration and data, test-run programs, and deploy changes, over
ADT HTTP or RFC, including systems you can only reach through SAProuter. Use it as a
command-line tool, or as an MCP server from your AI assistant.

**Development. Troubleshooting. Analysis. Learning.** Not only for ABAP developers:
functional consultants, analysts, business users and people learning SAP can explore
with evidence from the system itself, while changes stay behind authorization,
simulation and human confirmation.

```text
$ abapreach deploy PROG ZDEMO ZDEMO.abap --base 63886692bf65... --conn A4H_001
backend: adt
reason: default ADT
guards: SAP lock/CSRF/transport/authorization, base hash, foreign inactive (policy reject)
not applied (FM guards): Z/Y name, productive client, system change option, SE06
--- live
+++ file
@@ -1,3 +1,3 @@
 REPORT zdemo.

-WRITE / 'v1'.
+WRITE / 'v2'.
live hash 63886692bf652fa419147f746d6b7760d6c991606fa9603d8ade3caf08ac7c64
ACTIVE
```

## Why ABAPReach

- **Real context instead of copy-paste.** Through the MCP server, an AI assistant can
  follow program logic, read the configuration and data behind it, find data that fits a
  test scenario, and test-run the program, instead of guessing from a pasted fragment.
  The workflow is **Reach, Explore, Analyze, Change**: test, change when needed, and
  verify, with human oversight throughout. MCP writes are off by default; enabling them
  requires a plan token or human confirmation, and deletes always need human
  confirmation. See [MCP server](docs/mcp.md).
- **It works where ADT tools stop.** Many landscapes expose a system only through RFC and
  SAProuter. ABAPReach sends the same ADT requests through `SADT_REST_RFC_ENDPOINT` and keeps
  lock, write and activation on one RFC connection, so a deploy activates over RFC too.
- **One binary, nothing else to install.** No Python, no JVM, no pyrfc. For RFC it loads the
  RFC library that ships with SAP GUI, or the SAP NetWeaver RFC SDK if you have it. No SAP
  binaries are bundled.
- **It does not guess.** The live source is hashed before and after the lock. Syntax is
  checked without saving. A write whose outcome is unknown is read back and reported, never
  retried. Another developer's inactive version is not overwritten unless you allow it.
- **Backend selection.** Where a command supports both backends, ABAPReach tries ADT HTTP
  first. It moves to RFC only before sending a write and never after an authorization error.

What it covers today:

- **Source and DDIC objects.** Read, simulate, deploy, create and delete programs,
  program includes, function groups (create and delete only), function modules, classes
  with their local includes, interfaces, data elements, domains, tables and table types;
  create and delete transaction codes; read, deploy, create and delete text pools;
  read, deploy, create and delete [message classes](docs/getting-started.md#message-classes);
  list version history, read and compare old versions, check a directory, create
  transport requests and [delete empty requests](docs/getting-started.md#delete-a-transport-request).
- **Run and test.** List inactive objects, activate your own inactive `Z` and `Y`
  objects, run ABAP Unit or ABAP Test Cockpit (ATC) checks, and run a class, a report or a
  code snippet.
- **Explore with evidence.** Read table data, run read-only SQL with joins, search
  objects, list where an object is used, show short dumps, and ping the system.
- **AI assistants.** The MCP server offers tools with writes off by default and human
  confirmation for deletes and code runs. It has no tool for `versions`, `read --version`,
  `check`, `create TR`, `delete TR:`, `delete TEXT`, `doctor`, `unlock`, `status`, `fields`, `export`,
  or `drift`. `abap_transport_check` runs the transport checks from `gate`; the ATC and ABAP
  Unit sections of `gate` are CLI only. The read, simulate, deploy and create tools take `TEXT`
  and [`MSAG`](docs/mcp.md#message-classes-msag); the delete tools also take `MSAG`.

The 0.19.0 command line adds [`create TR`](docs/getting-started.md#create-a-transport-request)
for SAP transport requests, `delete --remains` for leftover class-pool includes,
[`TEXT`](docs/getting-started.md#deploy-a-text-pool) deploy, create and delete,
[`read --version`](docs/getting-started.md#read-an-old-version) with `--diff`, and
[`check <dir>`](docs/getting-started.md#check-a-directory). In 0.19.1, `check` can identify
files by their declarations or use `--map`, and `delete --remains` also handles
[half-deleted programs](docs/deploy-safety.md#remove-the-remains-of-a-half-deleted-program).

See the [roadmap](#roadmap) for changes in 0.20.0 and plans for 1.0.0.

## Quick start

1. Download the archive for your platform from the
   [latest release](https://github.com/mfh7/abapreach/releases/latest), check it
   against its SHA256 value, and put the `abapreach` binary on your `PATH`. Or build
   from this checkout with a Rust toolchain that supports edition 2024:

   ```sh
   cargo build --release
   ./target/release/abapreach --version
   ```

2. Describe your system in `~/.config/abap-rfc/connections.json`:

   ```json
   {
     "servers": [
       {
         "systemId": "A4H", "host": "sap.example.com", "port": 443,
         "clients": ["001"],
         "rfc": {"ashost": "sap.example.com", "sysnr": "00"}
       }
     ]
   }
   ```

   The connection ID is `<SID>_<client>`: the system ID from `systemId` and one of its
   `clients`, here `A4H_001`. Credentials use the same name with `_USER` and `_PASS`:
   `A4H_001_USER` and `A4H_001_PASS`, from the environment or from `connections.local.json`
   next to the file. Leave out `host` and `port` for an RFC-only system. Details:
   [Getting started](docs/getting-started.md#configure-a-connection); for a system behind a
   router, [Connect through SAProuter](docs/getting-started.md#connect-through-saprouter); for
   two systems with one SID,
   [Two systems with the same SID](docs/getting-started.md#two-systems-with-the-same-sid).

3. Check the connection and read a program:

   ```sh
   abapreach doctor --conn A4H_001
   abapreach read PROG ZDEMO ZDEMO.abap --conn A4H_001
   ```

4. Edit the file, simulate, then deploy with the hash `read` printed:

   ```sh
   abapreach deploy PROG ZDEMO ZDEMO.abap --simulate --base HASH_FROM_READ --conn A4H_001
   abapreach deploy PROG ZDEMO ZDEMO.abap --base HASH_FROM_READ --conn A4H_001
   ```

`doctor` probes both backends and exits 1 if either fails. An RFC failure does not stop ADT
HTTP from working; read the probe lines to see which backend is usable.

For an AI assistant, run the same binary as an MCP server: `abapreach mcp`
(set `ABAP_CONNECTIONS` if the connection file is not at the default path). Client setup
for Claude Code, OpenCode, pi and Codex, and the write policies, are in
[MCP server](docs/mcp.md).

## ADT HTTP or RFC

Both backends run the same ADT operations, so a command gives the same result on either
one, except where a footnote below says otherwise. They differ in what they need and
where they reach. Every feature has a path on both backends except `create TR`, which
runs over ADT HTTP only, and `locks`, `call`, `job` and `unlock --simulate`, which run over RFC only.

| Feature | ADT HTTP | RFC | Backend selection |
| :--- | :---: | :---: | :--- |
| Read source (`PROG`, `FUNC`, `CLAS`, `INTF`), `versions` | ✓ | ✓ | `--backend adt\|rfc` pins it |
| [Message classes (`MSAG`)](docs/getting-started.md#message-classes): read, deploy ¹, create, delete, where-used | ✓ (deploy, create and delete need a stateful session) | ✓ | `--backend adt\|rfc` pins it |
| Read DDIC and `TRAN`, read `TEXT` ¹ | ✓ ² | ✓ | `--backend adt\|rfc` pins it |
| Deploy and simulate source | ✓ ³ | ✓ | `--backend adt\|rfc` pins it |
| Deploy and simulate DDIC (`TRAN` has no deploy) ¹ | ✓ ² | ✓ | `--backend adt\|rfc` pins it |
| Create (including `FUGR`; DDIC and `TRAN` via runner ¹) | ✓ ² | ✓ | `--backend adt\|rfc` pins it |
| Delete (DDIC and `TRAN` via runner ¹) | ✓ ² | ✓ | `--backend adt\|rfc` pins it |
| `inactive`, `activate` | ✓ ³ | ✓ | `--backend adt\|rfc` pins it |
| ABAP Unit (`aunit`) | ✓ | ✓ | `--backend adt\|rfc` pins it |
| ABAP Test Cockpit (`atc`) | ✓ | ✓ | `--backend adt\|rfc` pins it |
| [Check a transport request (`gate`)](docs/getting-started.md#check-a-transport-request) | ✓ | ✓ | `--backend adt\|rfc` pins it |
| `run CLAS` ⁵ | ✓ | ✓ | `--backend adt\|rfc` pins it |
| `run PROG`, `run SNIPPET` ⁴ ⁵ | ✓ ² ³ | ✓ | `--backend adt\|rfc` pins it |
| `read-table`, `sql`, `search`, `where-used` | ✓ | ✓ | `--backend adt\|rfc` pins it |
| `fields` | ✓ | ✓ | `--backend adt\|rfc` pins it |
| `locks` | no | ✓ | RFC only |
| `unlock` ¹ | ✓ ² (run only) | ✓ (simulate and run) | automatic, no pin |
| `call FUNC` | no | ✓ | RFC only |
| [`job`](docs/getting-started.md#background-jobs) | no | ✓ | RFC only |
| `status` ⁷ | ✓ | ✓ | `--backend adt\|rfc` pins the object read |
| `transport-log` ¹ | ✓ ² | ✓ | `--backend adt\|rfc` pins it |
| `export`, `drift` ¹ | ✓ ² | ✓ | `--backend adt\|rfc` pins it |
| `dumps`, `dump` ⁶, `ping` | ✓ | ✓ | `--backend adt\|rfc` pins it |
| `doctor` | probes it | probes it | every configured path |
| [MCP server (`abapreach mcp`)](docs/mcp.md#tools) | ✓ | ✓ | same guards; no tool for `versions`, `read --version`, `check`, `create TR`, `delete TEXT`, `doctor`, `unlock`, `status`, `fields`, `export`, `drift`, `delete TR:` or the ATC and ABAP Unit runs in `gate`. `abap_transport_check` runs the transport checks. |

¹ DDIC, `TRAN` and `TEXT` writes and their simulations, `transport-log`, and `unlock` without
`--simulate` use a runner: a temporary helper class ABAPReach creates in SAP in `$TMP`, runs and removes.
`export --runner` and `drift --runner` use one class for the DDIC objects and text pools they
read. Without `--runner`, [`export` and `drift`](docs/getting-started.md#export-a-package) use
RFC for eligible DDIC and text pool reads without a class, as `read` does. `read TRAN` tries
data preview first. See [DDIC read routes](docs/getting-started.md#ddic-objects-and-transaction-codes)
and [temporary class requirements](docs/deploy-safety.md#ddic-and-tran).
A message class deploy uses a temporary class only for text changes that need it to preserve
self-explanatory flags or long texts. See [Message class writes](docs/deploy-safety.md#message-classes).

² The runner needs a stateful ADT session. On the tested 7.50 and 758 systems ADT HTTP
works; a 7.40 system that keeps no stateful session cannot run the runner over ADT HTTP,
so those operations use RFC there.

³ Over ADT HTTP these commands need a stateful session; a write needs it for its lock.
Some 7.40 systems do not keep one; ABAPReach detects this before anything is written and
runs on RFC instead, unless the backend is pinned (`--backend adt`, or `--base` for a
deploy); a pinned command stops before anything is written. The deploy guards work the
same on both lanes: the `--tr` check against the lock, the `--base` recheck after the
lock, the `foreign_inactive` guard, and read-back after a timeout.

⁴ `run PROG` and `run SNIPPET` use a temporary runner class, so they work on development
systems only. `run CLAS` needs no stateful session.

⁵ `--timeout` bounds `run` (every kind) over ADT HTTP only; over RFC it stops with exit 2
before a connection opens.

⁶ On 7.50 the data preview refuses `SNAP`. Without a pin and with an RFC backend
configured, `dumps` and `dump` move to RFC (English logon needed). With `--backend adt`,
or with no RFC backend, they stop with exit 2.

⁷ `status` reads the object through the chosen backend. Its `LOCK:` lines always need RFC:
without an RFC connection or the SAP RFC library they print `LOCK: UNKNOWN`, and the command
exits 1.

<table>
  <tr>
    <th width="260" align="left"></th>
    <th width="230" align="left">ADT HTTP</th>
    <th width="230" align="left">RFC</th>
  </tr>
  <tr>
    <td align="left">Client needs</td>
    <td align="left">the binary only</td>
    <td align="left">SAP GUI or NW RFC SDK library</td>
  </tr>
  <tr>
    <td align="left">Network</td>
    <td align="left">HTTPS to the ICM</td>
    <td align="left">gateway or SAProuter</td>
  </tr>
  <tr>
    <td align="left">SAP side</td>
    <td align="left">ADT services in ICF</td>
    <td align="left"><code>S_RFC</code> for <code>SADT_REST_RFC_ENDPOINT</code></td>
  </tr>
  <tr>
    <td align="left">Best for</td>
    <td align="left">direct HTTPS access</td>
    <td align="left">RFC-only landscapes</td>
  </tr>
</table>

RFC sends the ADT requests through `SADT_REST_RFC_ENDPOINT` and keeps lock, write and
activation on one connection. The RFC library is loaded at run time and is not included
in ABAPReach; installing and licensing it is up to you. A pinned backend never falls
back. Commands that support both backends and have no pin start on ADT HTTP and move to RFC
only before sending a write and never after an authorization error. A connection without `host`
and `port` runs on RFC only. The result of each path in the live test matrix is in
[Getting started: Tested environment](docs/getting-started.md#tested-environment).

## Platforms

Release 0.19.1 targets macOS arm64, Windows x64, Linux x64 and Linux arm64. The RFC
library lookup per OS, the release file checks, the Linux glibc baseline and the
credential file permission rules are in
[Getting started: Platforms and release binaries](docs/getting-started.md#platforms-and-release-binaries).

ABAPReach is tested live against real SAP systems (SAP_BASIS 7.40, 7.50 and 758) on all
three access paths: ADT HTTP, RFC with the SAP GUI library, and RFC with the SAP
NetWeaver RFC SDK. A cell is one test scenario on one access path. The latest full
matrix (0.18.4, run on rc.1; rc.2 has no product code change) recorded 1989 `PASS`,
0 `FAIL` and 527 `UNSUPPORTED` in 2516 cells. Every `UNSUPPORTED` cell has its reason
listed. Every first-run `FAIL` came from the setup of a test host or from one
Windows Update restart, and each passed on rerun or became `UNSUPPORTED`.
For 0.19.1, selected matrix groups ran on `v0.19.1-rc.1` (commit `7529de3`)
on the 758 system only. The latest full matrix is still 0.18.4. See
[Getting started: Results of the 0.19.1 release checks](docs/getting-started.md#results-of-the-0191-release-checks)
and [Behavior differences: 0.19.1 release checks](docs/behavior-differences.md#0191-release-checks-rc1).
Results by platform and system are in
[Getting started: Tested environment](docs/getting-started.md#tested-environment). The
full release-by-release check history, from 0.16.1 to 0.19.1, is in
[Behavior differences](docs/behavior-differences.md#0161-release-checks-0161-rc2-0161-rc4).

An explicit `ABAPREACH_RFC_LIBRARY` that cannot be loaded stops the command with an
error. ABAPReach does not fall back to another library in that case.

## Safety

Source deploys use these guards on both backends. The plan row also covers `run`, `aunit`, `atc`,
`call`, `job submit` and the ATC and ABAP Unit runs in `gate`. The secret guard applies to MCP
deploys.

<table>
  <tr>
    <th width="260" align="left">Guard</th>
    <th width="488" align="left">Prevents</th>
  </tr>
  <tr>
    <td align="left"><code>--base &lt;hash&gt;</code></td>
    <td align="left">overwriting a source changed since you read it</td>
  </tr>
  <tr>
    <td align="left"><a href="docs/getting-started.md#syntax-check">Syntax check without save</a></td>
    <td align="left">saving a source that does not compile</td>
  </tr>
  <tr>
    <td align="left">Transport request from the lock</td>
    <td align="left">writing into the wrong request</td>
  </tr>
  <tr>
    <td align="left"><code>foreign_inactive</code> policy</td>
    <td align="left">overwriting another developer's inactive version</td>
  </tr>
  <tr>
    <td align="left">Unlock on every exit</td>
    <td align="left">objects left locked after an error or Ctrl-C</td>
  </tr>
  <tr>
    <td align="left">Read-back, no retry</td>
    <td align="left">a second write after a timeout</td>
  </tr>
  <tr>
    <td align="left">No fallback after sending</td>
    <td align="left">the same write on two backends</td>
  </tr>
  <tr>
    <td align="left">Plan and confirmation</td>
    <td align="left">an unreviewed delete, run or MCP write: <code>delete</code> needs a plan file, <code>run</code>, <code>aunit</code>, <code>atc</code>, the ATC and ABAP Unit runs in <code>gate</code>, <code>call</code> and <code>job submit</code> follow the run policy, MCP writes are off by default</td>
  </tr>
  <tr>
    <td align="left">Secret guard (MCP deploy)</td>
    <td align="left">deploying over a live source that holds a configured secret</td>
  </tr>
</table>

`--base` is checked again after the lock, in the same session. `foreign_inactive` is `reject`
by default and can be set to `ask` or `allow` per system. After a timeout the tool reads the
active and inactive source and reports what it finds. If an object create loses its reply,
ABAPReach checks for the object where supported. It does not resend the create or roll it back.

`create TR` sends the create POST once. On a CSRF-token refusal, ABAPReach fetches a fresh token
and resends the same request once, as with any ADT HTTP request. For any other lost or broken reply,
ABAPReach checks SAP in the same process without resending the create POST.
See [Deploy safety](docs/deploy-safety.md#create-a-transport-request) before rerunning.

On upgrade, RFC connections with `run: plan` (the default) or `run: direct` gain `call` and `job`.
This includes connections with `write: off`, where a real `call` or `job submit` asks for
confirmation before it can change SAP. `run: off` refuses both.
A successful submit leaves the job, its spool request, an XMI log entry and, with parameters, a temporary
variant in SAP. See [Background job outcomes](docs/deploy-safety.md#background-jobs).

### Exit codes

Scripts can rely on four exit codes. Any result that needs a human look exits 1, including a
write that turned out active only after a read-back. <code>doctor</code> has its own meaning:
0 only when all its probes pass, 1 otherwise. An interrupt (Ctrl-C, or SIGTERM or SIGHUP
on Unix) exits 130; when a deploy holds the lock, it exits 130 only after the lock is
released (exit 1 if the release fails). An interrupt that arrives after the lock was
released and the activation has started does not stop the activation: the command
reports the real result (for example `ACTIVE`, exit code 0).

<table>
  <tr>
    <th width="668" align="left">Outcome</th>
    <th width="80" align="center"><div align="center">Exit</div></th>
  </tr>
  <tr>
    <td align="left"><code>ACTIVE</code>, <code>SIMULATED_OK</code>, <code>no changes</code>, <code>CREATE: ACTIVE</code>, <code>CREATE_SIM: SIMULATED_OK</code>, <code>call</code> <code>--describe</code> lines or result JSON; <code>SUBMITTED</code> (SAP accepted a job start request)</td>
    <td align="center">0</td>
  </tr>
  <tr>
    <td align="left">reply of <code>run CLAS</code>, <code>RAN</code> of <code>run PROG</code> and <code>run SNIPPET</code></td>
    <td align="center">0</td>
  </tr>
  <tr>
    <td align="left"><code>DELETED</code> for all <code>MSAG</code> rows, with transport recording verified for any transportable class</td>
    <td align="center">0</td>
  </tr>
  <tr>
    <td align="left"><code>DELETED</code> for <code>MSAG</code> with a <code>W:</code> line that the request could not be checked</td>
    <td align="center">1</td>
  </tr>
  <tr>
    <td align="left"><code>INACTIVE</code>, <code>REJECTED</code>, <code>PARTIAL</code>, <code>ACTIVE (reconciled)</code>, <code>CREATE: REJECTED</code>, <code>CREATE: PARTIAL</code>, <code>DELETED (reconciled)</code>, <code>HALF_DELETED</code>, <code>ERROR</code> of <code>call</code> or <code>job</code></td>
    <td align="center">1</td>
  </tr>
  <tr>
    <td align="left"><code>RUN_FAILED</code>, <code>RUN_UNKNOWN</code> (runtime error, exception, or lost reply). <code>run</code> also reports <code>RUN_UNKNOWN</code> if a sent POST returns an <a href="docs/deploy-safety.md#runner-authorization">ABAP authorization error over RFC</a>.</td>
    <td align="center">1</td>
  </tr>
  <tr>
    <td align="left"><code>INCLUDE_MISSING: ...</code> (a class include that does not exist)</td>
    <td align="center">1</td>
  </tr>
  <tr>
    <td align="left"><code>NOT_FOUND: PROG ...</code> (no program or include of that name)</td>
    <td align="center">1</td>
  </tr>
  <tr>
    <td align="left"><code>STOP: ...</code>, <code>SNIPPET_ERROR: ...</code> (the snippet does not compile; nothing ran)</td>
    <td align="center">2</td>
  </tr>
  <tr>
    <td align="left">interrupt (Ctrl-C, or SIGTERM or SIGHUP on Unix), after the lock release when a deploy holds the lock; a <code>call</code> or <code>job submit</code> in flight waits after the first Ctrl-C and prints a successful result with exit 130; see <a href="docs/deploy-safety.md#cancellation-and-sigkill">cancellation</a></td>
    <td align="center">130</td>
  </tr>
</table>

## Roadmap

ABAPReach is a Rust CLI. It replaces an earlier internal tool that was used in daily
SAP development. 1.0.0 ships when every feature of that tool runs in the Rust binary,
behaves the same, and passes a live test.

Shipped through 0.19.1: programs, function modules, classes and interfaces (read,
deploy, create, delete); program includes; `doctor`; the MCP server; `read-table`;
DDIC objects and transaction codes; inactive objects, activation, ABAP Unit and `run`;
read-only SQL, object search, where-used, short dumps and ping; version history and
text pool read; release binaries for macOS arm64, Windows x64, Linux x64 and Linux arm64.

The CLI also deploys, creates and deletes the text pool of a program, class or function
group in the logon language (`TEXT`). `read --version` reads an old version, and `--diff`
compares it with the active source. `check <dir>` checks local `.abap` files without saving
anything in SAP. `create TR` creates a transport request. `delete --remains` cleans up leftover
class-pool includes. If a program is absent from the program directory (`TRDIR`), cleanup can
remove inactive-only source, a `$TMP` object directory entry, or both. In 0.20.0, it can also
remove a complete program of type `SUBC` 1 in any package if it has no object directory entry
(`TADIR`) and no transaction code. No transport request records that removal. See the
[cleanup rules](docs/deploy-safety.md#remove-leftover-class-or-program-data).
The MCP delete tools take `remains` for the same cleanup. The read, simulate, deploy and create
tools take `TEXT`; the delete tools do not. `abap_ping` returns an error if the system ID it
receives differs from the configured one.

In 0.20.0: own locks (`locks` and `abap_locks`), [CLI `unlock`](docs/getting-started.md#remove-your-own-locks),
`status`, `transport-log` and `abap_transport_log`, `fields`, `--backend` on `read-table`, `sql`,
`search`, `where-used` and `delete`, the [`write: off` connection setting](docs/getting-started.md#refuse-writes-on-a-connection),
`read --no-write`, a data-preview read of `TRAN`, [RFC reads of DDIC and `TEXT` without a class](docs/getting-started.md#ddic-objects-and-transaction-codes),
package export and drift (`export`, `drift`),
[transport checks with ATC and ABAP Unit (`gate`)](docs/getting-started.md#check-a-transport-request),
transport checks alone with [`abap_transport_check`](docs/mcp.md#tools), `call` and `abap_call`,
`atc`, message class (`MSAG`) read, create, deploy, delete and where-used, deletion of empty
transport requests (`delete TR:`), and [background jobs](docs/getting-started.md#background-jobs)
(`job` and [`abap_job`](docs/mcp.md#abap_job)).

Later, on the way to 1.0.0 (among others): CDS, enhancements and restore.

See the [roadmap](docs/roadmap.md) for feature coverage and the [changelog](CHANGELOG.md)
for release details.

## Command reference

```text
abapreach read PROG|FUNC|CLAS|INTF|DTEL|DOMA|TABL|TTYP|TRAN|TEXT <NAME> <OUT_FILE> [--force]
    [--include CCIMP|CCDEF|CCMAC|CCAU] [--fugr <GROUP>] [--lines A-B] [--main <PROG>]
    [--owner PROG|CLAS|FUGR] [--version <id> [--diff]] [--no-write] [--backend adt|rfc]
    --conn <SID>_<client>
abapreach deploy PROG|FUNC|CLAS|INTF|DTEL|DOMA|TABL|TTYP|TEXT <NAME> <FILE> [--simulate]
    [--base <hash>] [--tr <request>] [--include CCIMP|CCDEF|CCMAC|CCAU] [--create-include]
    [--fugr <GROUP>] [--main <PROG>] [--owner PROG|CLAS|FUGR]
    [--backend adt|rfc] --conn <SID>_<client>
abapreach create PROG|FUGR|FUNC|CLAS|INTF|DTEL|DOMA|TABL|TTYP|TRAN|TEXT <NAME> [FILE]
    [--text '<text>'] [--package <PACKAGE>] [--subc 1|I] [--fugr <GROUP>] [--prog <REPORT>]
    [--tr <request>] [--simulate] [--owner PROG|CLAS|FUGR] [--backend adt|rfc] --conn <SID>_<client>
abapreach read MSAG <NAME> <OUT_FILE> [--force] [--backend adt|rfc] --conn <SID>_<client>
abapreach deploy MSAG <NAME> <FILE> [--simulate] [--base <hash>] [--tr <request>]
    [--backend adt|rfc] --conn <SID>_<client>
abapreach create MSAG <NAME> --text '<text>' --package <PACKAGE> [--tr <request>] [--simulate]
    [--backend adt|rfc] --conn <SID>_<client>
abapreach create TR --text '<description>' --conn <id> (--package <pkg> | --customizing) [--simulate]
abapreach delete TYPE:NAME... [--remains] [--simulate] [--tr <request>] [--owner PROG|CLAS|FUGR]
    [--backend adt|rfc] --plan <FILE> --conn <SID>_<client>
abapreach delete MSAG:<NAME>... [--simulate] [--tr <request>]
    [--backend adt|rfc] --plan <FILE> --conn <SID>_<client>
abapreach delete TR:<TRKORR> [--simulate] [--backend adt|rfc] --plan <FILE> --conn <SID>_<client>
abapreach check <DIR> [--map <FILE>] [--backend adt|rfc] --conn <SID>_<client>
abapreach export --package <PACKAGE> <DIR> [--force] [--no-text] [--runner] [--backend adt|rfc]
    --conn <SID>_<client>
abapreach drift <DIR> [--pull] [--runner] [--backend adt|rfc] --conn <SID>_<client>
abapreach run CLAS|PROG|SNIPPET <NAME|FILE> [--simulate] [--plan <FILE>] [--param NAME=VALUE]...
    [--variant <V>] [--alv on|off] [--alv-columns visible|all] [--allow-standard] [--timeout <s>]
    [--max-output <bytes>] [--backend adt|rfc] --conn <SID>_<client>
abapreach call FUNC <NAME> --describe --conn <SID>_<client>
abapreach call FUNC <NAME> [--args <FILE>] --simulate [--plan <FILE>] --conn <SID>_<client>
abapreach call FUNC <NAME> [--args <FILE>] [--plan <FILE>] [--rows 1-100000] --conn <SID>_<client>
abapreach job submit PROG <NAME> [--variant <V> | --param NAME=VALUE ...] [--jobname <JOBNAME>]
    [--allow-standard] [--simulate] [--plan <FILE>] --conn <SID>_<client>
abapreach job status|log <JOBNAME> <JOBCOUNT> --conn <SID>_<client>
abapreach job spool <JOBNAME> <JOBCOUNT> [--step <N>] [--out <FILE>] [--force] --conn <SID>_<client>
abapreach read-table <TABLE> [--fields <A,B>] [--where '<condition>'] [--rows 1-5000]
    [--backend adt|rfc] --conn <SID>_<client>
abapreach sql '<SELECT ...>' | --file <FILE> [--rows 1-5000] [--backend adt|rfc] --conn <SID>_<client>
abapreach search <PATTERN> [--type <TYPE>] [--max 1-1000] [--backend adt|rfc] --conn <SID>_<client>
abapreach versions PROG|FUNC|CLAS|INTF <NAME> [--include CCIMP|CCDEF|CCMAC|CCAU] [--fugr <GROUP>]
    [--backend adt|rfc] --conn <SID>_<client>
abapreach where-used PROG|FUNC|FUGR|CLAS|INTF|DTEL|DOMA|TABL|TTYP <NAME> [--max 1-5000]
    [--backend adt|rfc] --conn <SID>_<client>
abapreach where-used MSAG <CLASS> [--message NNN] [--max 1-5000]
    [--backend adt|rfc] --conn <SID>_<client>
abapreach dumps [--date <YYYYMMDD>] [--user <USER> | --all] [--rows 1-1000] [--backend adt|rfc] --conn <SID>_<client>
abapreach dump <DATUM/UZEIT/AHOST/UNAME/MODNO> [--all] [--backend adt|rfc] --conn <SID>_<client>
abapreach ping [--backend adt|rfc] --conn <SID>_<client>
abapreach inactive [--all] [--backend adt|rfc] --conn <SID>_<client>
abapreach activate TYPE/SUBTYPE:NAME... [--simulate] [--backend adt|rfc] --conn <SID>_<client>
abapreach aunit PROG|CLAS|FUGR <NAME> | --package <PACKAGE> | --tr <request> [--backend adt|rfc]
    --conn <SID>_<client>
abapreach atc (PROG|CLAS|FUGR <NAME> | --package <PACKAGE> | --tr <request>)
    [--variant <V>] [--backend adt|rfc] --conn <SID>_<client>
abapreach locks [--name <NAME>] --conn <SID>_<client>
abapreach unlock --name <NAME> --plan <FILE> [--simulate] --conn <ID>
abapreach status PROG|FUNC|CLAS|INTF|DOMA|DTEL|TABL|TTYP <NAME> [--backend adt|rfc] --conn <SID>_<client>
abapreach transport-log <TRKORR> [--backend adt|rfc] --conn <SID>_<client>
abapreach gate <TRKORR> [--no-atc] [--no-aunit] [--variant <V>] [--backend adt|rfc] --conn <SID>_<client>
abapreach fields <NAME> [--backend adt|rfc] --conn <SID>_<client>
abapreach doctor --conn <SID>_<client>
abapreach mcp
```

In `--conn <SID>_<client>`, `<SID>` is the `id` of the server when the server has one; see
[Two systems with the same SID](docs/getting-started.md#two-systems-with-the-same-sid).

`read` refuses to overwrite an existing file unless `--force` is set; with `--lines`, the output
must be `-` (stdout). `--backend` prevents automatic fallback. For `deploy`, `--base` does too,
except for DDIC types and `TEXT`: if RFC is configured and `--backend` is omitted, those deploys
can still fall back to RFC before anything is written. `--include` and `--create-include` apply to
`CLAS` only. `--main` applies to a `PROG` include only. `--subc` applies to `PROG` only. `--prog` is
required for `TRAN` and applies to `TRAN` only. `--text` is required except for `DTEL`, `DOMA`,
`TABL` and `TTYP`, whose description is in the XML file, and for `TEXT`, which takes none.
`create MSAG` requires both `--text` and `--package`. For `MSAG` deploy, omit `--tr` from the
CLI simulation. See [Message classes](docs/getting-started.md#message-classes).
A batch that deletes `MSAG` can contain only message classes; see
[Delete a message class](docs/getting-started.md#delete-a-message-class).
`read TEXT` (0.18.4) reads the text pool of a program, class or function group; see
[Getting started](docs/getting-started.md#ddic-objects-and-transaction-codes). `--owner` applies to
`TEXT` only.
`deploy TEXT` (0.19.0) writes the pool in the logon language; see
[Getting started](docs/getting-started.md#deploy-a-text-pool).
`create TEXT` (0.19.0) writes the first pool of an owner that has none and refuses an owner that
has one; see [Create a text pool](docs/getting-started.md#create-a-text-pool).
`delete TEXT` (0.19.0) removes the pool of the logon language from a plan written by `--simulate`;
see [Delete a text pool](docs/getting-started.md#delete-a-text-pool).
With `--remains`, use a batch of either `CLAS` or `PROG` rows; see
[cleanup rules](docs/deploy-safety.md#batch-limits-and-recovery).
[`check`](docs/getting-started.md#check-a-directory) syntax-checks local `.abap` files below a
directory without saving anything. It exits 1 if any file has an error, 2 for a refusal or for
unchecked files with no errors, and 0 otherwise.

`read --version <id>` (0.19.0) reads an old version of a `PROG`, `FUNC`, `CLAS` or `INTF`, and
`--diff` compares it with the active source; see
[Read an old version](docs/getting-started.md#read-an-old-version).
`read --no-write` (CLI only) stops with exit 2 if a read needs a temporary class in SAP. It still
allows eligible RFC reads of DDIC and `TEXT` and data-preview reads of `TRAN`; see
[DDIC objects and transaction codes](docs/getting-started.md#ddic-objects-and-transaction-codes).

`locks` lists the logon user's own SM12 entries over RFC only. On SAP_BASIS 758, [`unlock`](docs/getting-started.md#remove-your-own-locks)
removes the locks listed in a saved plan. `status` shows the lock holders,
the inactive entry and the last change of one object; `transport-log` shows one transport request
and its log steps; `fields` prints the active fields of a table or structure. See
[Locks and object status](docs/getting-started.md#locks-and-object-status),
[Read a transport request log](docs/getting-started.md#read-a-transport-request-log) and
[Read a table and delete objects](docs/getting-started.md#read-a-table-and-delete-objects).

`versions` (0.18.4) lists the version history of an object; see
[Getting started](docs/getting-started.md#list-the-versions-of-an-object). `sql`, `search`,
`where-used`, `dumps`, `dump` and `ping` (0.18.0) are read-only; see
[Getting started](docs/getting-started.md#run-sql-with-joins). For `inactive`, `activate`, `aunit`
and `atc`, see [Getting started](docs/getting-started.md#inactive-objects-activation-and-abap-unit).
`run` is not a dry run: see [Getting started](docs/getting-started.md#run-a-class-a-report-or-a-snippet).
`run PROG` and `run SNIPPET` use a temporary runner class and so work on development systems only.
The program include grammar (`create PROG --subc I`, `--main`) and its limits are in
[Getting started](docs/getting-started.md#program-includes).
[Getting started](docs/getting-started.md#other-source-objects) has examples.

## Documentation

- [Getting started](docs/getting-started.md): build, connection setup, first read and deploy.
- [Deploy safety](docs/deploy-safety.md): guards, policies, exit codes, recovery.
- [MCP server](docs/mcp.md): `abapreach mcp`, client setup, write policies and support by client.
- [Behavior differences](docs/behavior-differences.md): where the Rust CLI differs from the
  earlier internal tool, and the access path comparison for the DDIC types.
- [Roadmap](docs/roadmap.md): every feature on the way to 1.0.0.
- [Changelog](CHANGELOG.md).
- [Contributing](CONTRIBUTING.md): branches, commits and checks before a pull request.
  Issues, discussions and pull requests are welcome.
- [Security](SECURITY.md): report a vulnerability privately; only the latest release
  receives security fixes.

## Development

```sh
cargo test
```

The `test-support` feature is turned on for tests by the dev-dependency, so no flag is needed.
Mutation testing of the pure logic modules uses `cargo mutants`.
Branch names, commit format and the checks before a pull request are in
[Contributing](CONTRIBUTING.md).

## License

MIT, see [LICENSE](LICENSE). The release binaries include third-party open source
components; their licenses are in [THIRD-PARTY-NOTICES](THIRD-PARTY-NOTICES).

ABAPReach reads and changes objects in SAP systems. You are responsible for the
authorization to do so, for your change and transport procedures, and for
backups; try it on a non-production system first.

SAP and ABAP are trademarks or registered trademarks of SAP SE. ABAPReach is not
affiliated with, endorsed by or sponsored by SAP SE.
