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
  <img src="https://img.shields.io/badge/version-0.18.4-blue" alt="version 0.18.4">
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
objects, inspect configuration and data, test-run programs, and deploy changes - over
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
  test scenario, and test-run the program - instead of guessing from a pasted fragment.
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
- **Same commands on both backends.** ADT HTTP is tried first. ABAPReach moves to RFC only
  when nothing has been sent yet, and never after an authorization error.

ABAPReach reads and deploys existing programs (`PROG`), function modules (`FUNC`), classes with
their local includes (`CLAS`) and interfaces (`INTF`). It creates function groups, function
modules, classes, interfaces, programs and program includes, and it deletes programs, function
groups, function modules, classes and interfaces. Later releases added:

- 0.16.0: data elements (`DTEL`), domains (`DOMA`), tables (`TABL`) and table types (`TTYP`), which
  it reads, simulates, deploys, creates and deletes, and transaction codes (`TRAN`), which it
  reads, creates and deletes (a transaction code has no deploy).
- 0.17.0: it lists inactive objects, activates your own inactive `Z` and `Y` objects, runs ABAP
  Unit, and runs a class, a report or a code snippet (`inactive`, `activate`, `aunit`, `run`).
- 0.18.0: it runs read-only SQL with joins, searches objects, lists where an object is used, shows
  short dumps and pings the system (`sql`, `search`, `where-used`, `dumps`, `dump`, `ping`).
- 0.18.4: it lists the version history of a program, function module, class or interface
  (`versions`) and reads text pools (`read TEXT`).

Every other feature of the earlier internal tool is scheduled for 1.0.0. Message classes, the text
pool deploy and the read of an old version come first, in 0.19.0; see the [roadmap](#roadmap).

## Quick start

1. Build from this checkout with a Rust toolchain that supports edition 2024:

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
   router, [Connect through SAProuter](docs/getting-started.md#connect-through-saprouter).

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

## ADT HTTP or RFC

Both backends run the same ADT operations, so a command gives the same result on either one.
They differ in what they need and where they reach. Every feature works on both lanes;
the differences are the session a write needs and whether the backend can be pinned.

| Feature | ADT HTTP | RFC | Backend selection |
| :--- | :---: | :---: | :--- |
| Read source (`PROG`, `FUNC`, `CLAS`, `INTF`), `versions` | ✓ | ✓ | `--backend adt\|rfc` pins it |
| Read DDIC and `TRAN`, read `TEXT` ¹ | ✓ ² | ✓ | `--backend adt\|rfc` pins it |
| Deploy and simulate source | ✓ ³ | ✓ | `--backend adt\|rfc` pins it |
| Deploy and simulate DDIC (`TRAN` has no deploy) ¹ | ✓ ² | ✓ | `--backend adt\|rfc` pins it |
| Create (including `FUGR`; DDIC and `TRAN` via runner ¹) | ✓ ² | ✓ | `--backend adt\|rfc` pins it |
| Delete | ✓ | ✓ | automatic, no pin |
| `inactive`, `activate` | ✓ ³ | ✓ | `--backend adt\|rfc` pins it |
| ABAP Unit (`aunit`) | ✓ | ✓ | `--backend adt\|rfc` pins it |
| `run CLAS` | ✓ | ✓ | `--backend adt\|rfc` pins it |
| `run PROG`, `run SNIPPET` ⁴ | ✓ ³ | ✓ | `--backend adt\|rfc` pins it |
| `read-table`, `sql`, `search`, `where-used` | ✓ | ✓ | automatic, no pin |
| `dumps`, `dump`, `ping` | ✓ | ✓ | `--backend adt\|rfc` pins it |
| `doctor` | probes it | probes it | every configured path |
| MCP server (`abapreach mcp`) | ✓ | ✓ | same tools and guards |

¹ DDIC and `TRAN` operations, including `read`, use a runner: a temporary helper class
ABAPReach creates in SAP in `$TMP` to run one step, then removes. Nothing is installed
on the SAP system, but the user needs developer authorization for that class, and the
system must allow repository changes. `TEXT` is read-only. See
[Deploy safety: DDIC and TRAN](docs/deploy-safety.md#ddic-and-tran).

² The runner needs a stateful ADT session. On the tested 7.50 and 758 systems ADT HTTP
works; a 7.40 system that keeps no stateful session cannot run the runner over ADT HTTP,
so those operations use RFC there.

³ A write over ADT HTTP needs a stateful session for its lock. Some 7.40 systems do not
keep one; ABAPReach detects this before anything is written and runs on RFC instead,
unless the backend is pinned with `--backend adt` or `--base`, which stops before
locking. The deploy guards work the same on both lanes: the `--tr` check against the
lock, the `--base` recheck after the lock, the `foreign_inactive` guard, and read-back
after a timeout.

⁴ `run PROG` and `run SNIPPET` use a temporary runner class, so they work on development
systems only. `run CLAS` needs no stateful session.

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
back. Commands without a pin start on ADT HTTP and move to RFC only before a request is
sent, and never after an authorization error. A connection without `host` and `port`
runs on RFC only. The result of each path in the live test matrix is in
[Getting started: Tested environment](docs/getting-started.md#tested-environment).

## Platforms

Release 0.18.4 targets macOS arm64, Windows x64, Linux x64 and Linux arm64. The RFC
library lookup per OS, the release file checks, the Linux glibc baseline and the
credential file permission rules are in
[Getting started: Platforms and release binaries](docs/getting-started.md#platforms-and-release-binaries).

ABAPReach is tested live against real SAP systems (SAP_BASIS 7.40, 7.50 and 758) on all
three access paths: ADT HTTP, RFC with the SAP GUI library, and RFC with the SAP
NetWeaver RFC SDK. A cell is one test scenario on one access path. The latest full
matrix (0.18.4) recorded 1989 `PASS`, 0 `FAIL` and 527 `UNSUPPORTED` in 2516 cells;
every `UNSUPPORTED` cell has its reason listed, and every first-run `FAIL` came from the
setup of a test host or from one Windows Update restart, and each passed on rerun or
became `UNSUPPORTED`. Results by platform and system are in
[Getting started: Tested environment](docs/getting-started.md#tested-environment). The
full release-by-release check history, from 0.16.0 to 0.18.4, is in
[Behavior differences](docs/behavior-differences.md#0161-release-checks-0161-rc2-0161-rc4).

An explicit `ABAPREACH_RFC_LIBRARY` that cannot be loaded stops the command with an
error. ABAPReach does not fall back to another library in that case.

## Safety

Every write goes through the same guards, on both backends.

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
</table>

`--base` is checked again after the lock, in the same session. `foreign_inactive` is `reject`
by default and can be set to `ask` or `allow` per system. After a timeout the tool reads the
active and inactive source and reports what it finds. Creating an object whose outcome is
uncertain is handled the same way: a read-only check, no second POST, and no automatic rollback.
[Deploy safety](docs/deploy-safety.md) has the details.

### Exit codes

Scripts can rely on four exit codes. Any result that needs a human look exits 1, including a
write that turned out active only after a read-back. An interrupt (Ctrl-C) exits 130; when a
deploy holds the lock, it exits 130 only after the lock is released. An interrupt that
arrives after the lock was released and the activation has started does not stop the
activation: the command reports the real result (for example `ACTIVE`, exit code 0).

<table>
  <tr>
    <th width="260" align="left">Outcome</th>
    <th width="488" align="center"><div align="center">Exit</div></th>
  </tr>
  <tr>
    <td align="left"><code>ACTIVE</code>, <code>SIMULATED_OK</code>, <code>no changes</code></td>
    <td align="center">0</td>
  </tr>
  <tr>
    <td align="left"><code>INACTIVE</code>, <code>REJECTED</code>, <code>PARTIAL</code>, <code>ACTIVE (reconciled)</code></td>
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
    <td align="left"><code>STOP: ...</code></td>
    <td align="center">2</td>
  </tr>
  <tr>
    <td align="left">interrupt (Ctrl-C), after the lock release when a deploy holds the lock</td>
    <td align="center">130</td>
  </tr>
</table>

## Roadmap

ABAPReach is a Rust CLI. It replaces an earlier internal tool that was used in daily SAP development.
1.0.0 ships when every feature of that tool runs in the Rust binary, behaves the same, and passes a
live test.

<table>
  <tr>
    <th width="260" align="left">Area</th>
    <th width="488" align="left">Status</th>
  </tr>
  <tr>
    <td align="left">Programs: read, deploy, <code>doctor</code></td>
    <td align="left"><b>0.11.0</b></td>
  </tr>
  <tr>
    <td align="left">Function modules, classes, interfaces</td>
    <td align="left"><b>0.13.0</b> (read and deploy)</td>
  </tr>
  <tr>
    <td align="left">Program includes: read, deploy, delete</td>
    <td align="left"><b>0.15.0</b></td>
  </tr>
  <tr>
    <td align="left">Create objects</td>
    <td align="left"><b>0.13.0</b> for function groups, function modules, classes and interfaces; <b>0.14.0</b> delete; <b>0.15.0</b> programs and includes; <b>0.16.0</b> DDIC and transaction codes</td>
  </tr>
  <tr>
    <td align="left">DDIC (data elements, domains, tables, table types), transaction codes</td>
    <td align="left"><b>0.16.0</b> read, simulate, deploy, create and delete (transaction codes: no deploy), classrun on the 7.50 and 7.40 systems</td>
  </tr>
  <tr>
    <td align="left">Transport requests, classrun and MCP connections</td>
    <td align="left"><b>0.16.1</b> <code>--tr</code> adds an object that no open request holds; the classrun runner works on newer releases (the <code>OUT</code> type comes from <code>SEOSUBCODF</code>, with <code>IF_OO_ADT_CLASSRUN_OUT</code>) and the classrun POST starts from a new session; the runner cleanup proof checks <code>TADIR</code> and <code>doctor</code> lists orphans; <code>read</code> creates the output parent directory; the MCP server re-reads connections on every call (policies stay frozen); RFC SADT requests get a default <code>Accept</code> (<code>*/*</code>) and source PUTs send <code>Accept: text/plain</code></td>
  </tr>
  <tr>
    <td align="left">Inactive objects, activation, ABAP Unit, run</td>
    <td align="left"><b>0.17.0</b> <code>inactive</code>, <code>activate</code>, <code>aunit</code>, <code>run CLAS</code>, <code>run PROG</code> and <code>run SNIPPET</code>, and MCP tools for each</td>
  </tr>
  <tr>
    <td align="left">Read-only SQL with joins, object search, where-used, short dumps (ST22), ping and the application server instance</td>
    <td align="left"><b>0.18.0</b> <code>sql</code>, <code>search</code>, <code>where-used</code>, <code>dumps</code>, <code>dump</code>, <code>ping</code>, the <code>instance</code> line of <code>doctor</code>, and MCP read tools for each</td>
  </tr>
  <tr>
    <td align="left">Version list, text pool read</td>
    <td align="left"><b>0.18.4</b> <code>versions</code> lists the version history of a program, function module, class or interface; <code>read TEXT</code> reads the text pool of a program, class or function group</td>
  </tr>
  <tr>
    <td align="left">Messages, text pool deploy</td>
    <td align="left">planned for 0.19.0</td>
  </tr>
  <tr>
    <td align="left">CDS, enhancements</td>
    <td align="left">planned</td>
  </tr>
  <tr>
    <td align="left">Reading and comparing an old version</td>
    <td align="left">planned for 0.19.0</td>
  </tr>
  <tr>
    <td align="left">Restore</td>
    <td align="left">planned</td>
  </tr>
  <tr>
    <td align="left">ATC, transport gate</td>
    <td align="left">planned</td>
  </tr>
  <tr>
    <td align="left">Export, drift, locks</td>
    <td align="left">planned</td>
  </tr>
  <tr>
    <td align="left">MCP server</td>
    <td align="left"><b>0.14.0</b> (stdio; read tools, token and confirm write policies); <b>0.15.0</b> <code>subc</code> and <code>main</code> arguments; <b>0.16.0</b> DDIC and transaction code types; <b>0.17.0</b> <code>abap_inactive</code>, <code>abap_activate_simulate</code> and <code>abap_activate</code>, and <code>abap_run</code> and <code>abap_aunit</code> behind <code>mcp_run</code>; <b>0.18.0</b> read tools <code>abap_sql</code>, <code>abap_search</code>, <code>abap_where_used</code>, <code>abap_dumps</code>, <code>abap_dump</code> and <code>abap_ping</code>, deploy by <code>edits</code> and <code>base</code>, the whole-source hash of a partial read; <b>0.18.4</b> <code>runner_leftovers</code> in the data of a call that leaves temporary runner classes; see <a href="docs/mcp.md">MCP server</a></td>
  </tr>
  <tr>
    <td align="left">Windows x64, Linux x64 and arm64 binaries</td>
    <td align="left"><b>0.12.0</b></td>
  </tr>
</table>

Every planned row is part of 1.0.0; the rows marked 0.19.0 come first. The full list, with the path
each feature uses, is in [docs/roadmap.md](docs/roadmap.md).

## Command reference

```text
abapreach read PROG|FUNC|CLAS|INTF|DTEL|DOMA|TABL|TTYP|TRAN|TEXT <NAME> <OUT_FILE> [--force]
    [--include CCIMP|CCDEF|CCMAC|CCAU] [--fugr <GROUP>] [--lines A-B] [--main <PROG>]
    [--owner PROG|CLAS|FUGR] [--backend adt|rfc] --conn <SID>_<client>
abapreach deploy PROG|FUNC|CLAS|INTF|DTEL|DOMA|TABL|TTYP <NAME> <FILE> [--simulate] [--base <hash>]
    [--tr <request>] [--include CCIMP|CCDEF|CCMAC|CCAU] [--create-include] [--fugr <GROUP>] [--main <PROG>]
    [--backend adt|rfc] --conn <SID>_<client>
abapreach create PROG|FUGR|FUNC|CLAS|INTF|DTEL|DOMA|TABL|TTYP|TRAN <NAME> [FILE] [--text '<text>']
    [--package <PACKAGE>] [--subc 1|I] [--fugr <GROUP>] [--prog <REPORT>] [--tr <request>] [--simulate]
    [--backend adt|rfc] --conn <SID>_<client>
abapreach delete TYPE:NAME... [--simulate] [--tr <request>] --plan <FILE> --conn <SID>_<client>
abapreach run CLAS|PROG|SNIPPET <NAME|FILE> [--simulate] [--plan <FILE>] [--param NAME=VALUE]...
    [--variant <V>] [--alv on|off] [--alv-columns visible|all] [--allow-standard] [--timeout <s>]
    [--max-output <bytes>] [--backend adt|rfc] --conn <SID>_<client>
abapreach read-table <TABLE> [--fields <A,B>] [--where '<condition>'] [--rows 1-5000] --conn <SID>_<client>
abapreach sql '<SELECT ...>' | --file <FILE> [--rows 1-5000] --conn <SID>_<client>
abapreach search <PATTERN> [--type <TYPE>] [--max 1-1000] --conn <SID>_<client>
abapreach versions PROG|FUNC|CLAS|INTF <NAME> [--include CCIMP|CCDEF|CCMAC|CCAU] [--fugr <GROUP>]
    [--backend adt|rfc] --conn <SID>_<client>
abapreach where-used PROG|FUNC|FUGR|CLAS|INTF|DTEL|DOMA|TABL|TTYP <NAME> [--max 1-5000] --conn <SID>_<client>
abapreach dumps [--date <YYYYMMDD>] [--user <USER> | --all] [--rows 1-1000] [--backend adt|rfc] --conn <SID>_<client>
abapreach dump <DATUM/UZEIT/AHOST/UNAME/MODNO> [--all] [--backend adt|rfc] --conn <SID>_<client>
abapreach ping [--backend adt|rfc] --conn <SID>_<client>
abapreach inactive [--all] [--backend adt|rfc] --conn <SID>_<client>
abapreach activate TYPE/SUBTYPE:NAME... [--simulate] [--backend adt|rfc] --conn <SID>_<client>
abapreach aunit PROG|CLAS|FUGR <NAME> | --package <PACKAGE> | --tr <request> [--backend adt|rfc]
    --conn <SID>_<client>
abapreach doctor --conn <SID>_<client>
abapreach mcp
```

`read` refuses to overwrite an existing file unless `--force` is set; with `--lines`, the output
must be `-` (stdout). `--base` and `--backend` both pin the backend, so a failed attempt never
switches to the other one. `--include` and `--create-include` apply to `CLAS` only. `--main` applies to
a `PROG` include only. `--subc` applies to `PROG` only. `--prog` is required for `TRAN` and applies to
`TRAN` only. `--text` is required except for `DTEL`, `DOMA`, `TABL` and `TTYP`, whose description is in
the XML file. `read TEXT` (0.18.4) reads the text pool of a program, class or function group;
`--owner` applies to `TEXT` only, and `TEXT` has no deploy, create or delete (see
[Getting started](docs/getting-started.md#ddic-objects-and-transaction-codes)). `versions` (0.18.4)
lists the version history of an object; see
[Getting started](docs/getting-started.md#list-the-versions-of-an-object). `sql`, `search`,
`where-used`, `dumps`, `dump` and `ping` (0.18.0) are read-only; see
[Getting started](docs/getting-started.md#run-sql-with-joins). `inactive`, `activate` and `aunit` are described in
[Getting started](docs/getting-started.md#inactive-objects-activation-and-abap-unit). `run` is not a
dry run: see [Getting started](docs/getting-started.md#run-a-class-a-report-or-a-snippet). `run PROG`
and `run SNIPPET` use a temporary runner class and so work on development systems only.
The grammar and the limits are in [Getting started](docs/getting-started.md#program-includes).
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

## Development

```sh
cargo test
```

The `test-support` feature is turned on for tests by the dev-dependency, so no flag is needed.
Mutation testing of the pure logic modules uses `cargo mutants`.

## License

MIT, see [LICENSE](LICENSE). The release binaries include third-party open source
components; their licenses are in [THIRD-PARTY-NOTICES](THIRD-PARTY-NOTICES).

ABAPReach reads and changes objects in SAP systems. You are responsible for the
authorization to do so, for your change and transport procedures, and for
backups; try it on a non-production system first.

SAP and ABAP are trademarks or registered trademarks of SAP SE. ABAPReach is not
affiliated with, endorsed by or sponsored by SAP SE.
