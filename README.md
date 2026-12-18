# ABAPReach

*Let AI reach your ABAP code.*

**Read and deploy ABAP source from the command line, over ADT HTTP or RFC, including
systems you can only reach through SAProuter.**

![version](https://img.shields.io/badge/version-0.18.4-blue) ![macOS arm64](https://img.shields.io/badge/macOS_arm64-SAP_GUI_for_Java_8.10-2ea44f) ![Windows](https://img.shields.io/badge/Windows_x64-tested-2ea44f) ![Linux](https://img.shields.io/badge/Linux_x64_%7C_arm64-tested-2ea44f) ![RFC library](https://img.shields.io/badge/RFC_library-SAP_GUI_7.53_%7C_7.54_%7C_NW_RFC_SDK_7.50-0a6ed1) ![SAP_BASIS](https://img.shields.io/badge/SAP__BASIS-7.40_%7C_7.50_%7C_758-0a6ed1) ![backends](https://img.shields.io/badge/backends-ADT_HTTP_%7C_RFC-0a6ed1)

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

The 0.19.0 command line adds [`create TR`](docs/getting-started.md#create-a-transport-request)
for SAP transport requests, `delete CLAS:<NAME>... --remains` to
[remove the class-pool includes](docs/deploy-safety.md#remove-the-remains-of-a-half-deleted-class)
of a half-deleted class, `deploy`, `create` and `delete` of
[`TEXT`](docs/getting-started.md#deploy-a-text-pool),
[`read --version`](docs/getting-started.md#read-an-old-version) with `--diff`, and
[`check <dir>`](docs/getting-started.md#check-a-directory). See the [roadmap](docs/roadmap.md)
for the rest of the release plan.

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

## ADT HTTP or RFC

Both backends run the same ADT operations, so a command gives the same result on either one.
They differ in what they need and where they reach.

<table>
  <tr>
    <th width="260" align="left">Operation</th>
    <th width="230" align="center"><div align="center">ADT HTTP</div></th>
    <th width="230" align="center"><div align="center">RFC</div></th>
  </tr>
  <tr>
    <td align="left"><code>read PROG</code></td>
    <td align="center">✓</td>
    <td align="center">✓</td>
  </tr>
  <tr>
    <td align="left"><code>deploy PROG --simulate</code></td>
    <td align="center">✓</td>
    <td align="center">✓</td>
  </tr>
  <tr>
    <td align="left"><code>deploy PROG</code></td>
    <td align="center">✓ ¹</td>
    <td align="center">✓</td>
  </tr>
  <tr>
    <td align="left"><code>--tr</code> check against the lock</td>
    <td align="center">✓</td>
    <td align="center">✓</td>
  </tr>
  <tr>
    <td align="left"><code>--base</code> recheck after the lock</td>
    <td align="center">✓</td>
    <td align="center">✓</td>
  </tr>
  <tr>
    <td align="left"><code>foreign_inactive</code> guard</td>
    <td align="center">✓</td>
    <td align="center">✓</td>
  </tr>
  <tr>
    <td align="left">Read-back after a timeout</td>
    <td align="center">✓</td>
    <td align="center">✓</td>
  </tr>
</table>

¹ Needs a stateful ADT session. Some 7.40 systems do not keep one; ABAPReach detects this
before it locks and deploys over RFC instead.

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
in ABAPReach; installing and licensing it is up to you. Where supported, `--backend adt|rfc`
pins the backend. `read-table`, `sql`, `search`, `where-used` and `delete` do not currently accept
this option: when both paths are configured, they start on ADT HTTP and move to RFC only if the
read or delete request has not been sent. `doctor` probes every configured path.
A connection without `host` and `port` runs on RFC only. `FUNC`, `CLAS` and `INTF`
use the same two paths; the result of each path is in
[Getting started: Tested environment](docs/getting-started.md#tested-environment).
The DDIC types and `TRAN` use a runner, a temporary helper class ABAPReach creates in SAP in `$TMP`
to run one step, then removes. They work over ADT HTTP on the 7.50 system and on the S/4HANA system
with SAP_BASIS 758, and over RFC on all three systems; the 7.40 system keeps no stateful ADT HTTP
session. On the 758 system the `v0.18.4-rc.1` matrix has 219 `PASS` test cells over ADT HTTP and 235
over each RFC path, with 0 `FAIL` (see
[Getting started: Results of the 0.18.4 release checks](docs/getting-started.md#results-of-the-0184-release-checks)).
Nothing is installed on the SAP system, but the user needs developer authorization for that class.
See [Deploy safety: DDIC and TRAN](docs/deploy-safety.md#ddic-and-tran).

## Platforms

Release 0.18.4 targets macOS arm64, Windows x64, Linux x64 and Linux arm64. The RFC
library lookup per OS, the release file checks, the Linux glibc baseline, the credential
file permission rules and the test matrix are in
[Getting started: Platforms and release binaries](docs/getting-started.md#platforms-and-release-binaries).
A cell is one test scenario on one access path. A lane is one test process for one access path on one host.
The 0.16.0 release matrix ran on `v0.16.0-rc.6`, the release binaries; its final runs have no FAIL
cell, and every UNSUPPORTED cell has its reason listed. The interactive group (prompts and Ctrl-C),
including the interrupt-while-locked cells, is from the 0.13.0 matrix and was not rerun. See
[Tested environment](docs/getting-started.md#tested-environment).

The 0.17.0 release checks ran on `v0.17.0-rc.1` to `v0.17.0-rc.4`; the release binaries are the rc.4
binaries. The full matrix runs once per release on each system, and a later release candidate reruns
only the cells its change touches. The full matrix passed with no FAIL cell on the 7.50 system (macOS
arm64, all three paths: 711 PASS) and on the 7.40 system (macOS arm64, all three paths: 491 PASS). On
the 758 system it ran on rc.1 (macOS arm64: ADT HTTP and RFC SAP GUI library) and on rc.2 (Linux x64:
RFC SDK, 171 PASS, 0 FAIL). The 11 FAIL cells of the rc.1 runs are explained (7 harness faults, 4 Ctrl-C
timing cells; the details are in the linked section) and the rerun on rc.2 has no FAIL cell. The 0.17
features (`run`, `activate`, `aunit`, `inactive`) also ran as live cases on all three
systems (the Replay set on the rc.3 binary, the Extra set on the rc.4 binary), in `$TMP` with `YTEST_ABAPREACH*` objects only: 66 and 70 PASS (0 FAIL) on the 7.50 system,
53 and 64 PASS (0 FAIL) on the 7.40 system, 61 and 70 PASS on the 758 system (its one Replay FAIL is an outdated script expectation, not a product defect). Every test
object was deleted and proved absent from a fresh session. Windows x64 and Linux arm64 had no live run in
0.17.0 (as in 0.16.1); CI builds and checks their release files. Some paths have no live test and are
covered offline only (for example the MCP policy matrix). See
[Behavior differences: 0.17.0 release checks](docs/behavior-differences.md#0170-release-checks-0170-rc1-to-rc4).

0.17.1 is the test and fault-build follow-up of 0.17.0. Its checks ran on `v0.17.1-rc.1`, and the
release binaries are the rc.1 binaries. The ordinary build behaves as in 0.17.0. CI is green on all
four runners (macOS arm64, Linux x64, Linux arm64, Windows x64). The one new live cell, Ctrl-C twice
during `run`, passed on the 7.50 system (all three paths) and on the 758 system (RFC SDK). The smoke
set ran on the 7.50 system on all four platforms (no FAIL cell); this is the first live Windows x64
and Linux arm64 run since 0.16.1, and smoke only, not the full matrix. The 7.40 system was not run
for 0.17.1. See
[Behavior differences: 0.17.1 release checks](docs/behavior-differences.md#0171-release-checks-0171-rc1).

The 0.18.0 release checks ran on `v0.18.0-rc.2` and `v0.18.0-rc.3`; the release binaries are the rc.3
binaries, and a cell that rc.3 does not change keeps its rc.2 result. The full matrix ran on the 7.50 and
7.40 systems on macOS arm64, Linux x64, Linux arm64, Windows x64 native and Windows x64 emulated on arm64,
and on the 758 system on macOS arm64 and Linux x64, on all three paths: 6237 PASS, 2055 UNSUPPORTED and
5 FAIL in 8297 cells (290 scenarios). Each UNSUPPORTED cell has its reason listed (for example, no RFC SAP GUI
library on Linux arm64). No product defect is open. The 5 FAIL cells are one rc.2 runner cell that failed with
several lanes of one SAP user running in parallel (`m6-dtel-inactive`, 7.40 system, RFC SDK, macOS arm64; the
same cell passed in a serial rerun on Linux arm64), three cleanup and sweep cells of one run on the 7.50
system, and one dump cell that was rerun without its list cell. 11 other cells that failed in the parallel
runs passed on serial reruns. The cells of the new features (group m8) ran on rc.3: 571 PASS, 76 UNSUPPORTED
and 1 FAIL (the dump cell). See
[Behavior differences: 0.18.0 release checks](docs/behavior-differences.md#0180-release-checks-0180-rc2-and-rc3).

For 0.18.1, the full matrix ran on rc.1: 1046 `PASS`, 92 `UNSUPPORTED`, 3 `FAIL` on the 7.50 system;
925 `PASS`, 196 `UNSUPPORTED`, 22 `FAIL` on the 758 system; and 623 `PASS`, 522 `UNSUPPORTED`,
1 `FAIL` on the 7.40 system. The scoped checks on the 7.40 system recorded 570 `PASS`, 86 `UNSUPPORTED`,
27 `FAIL`, 1 `PENDING` on rc.2 and 466 `PASS`, 212 `UNSUPPORTED`, 7 `FAIL` on rc.3. On the 7.40
system, a [runner creation error](docs/behavior-differences.md#sap-740-runner-creation) stopped one
transaction-code read on rc.2 and two of six RFC runs of two DDIC cells on rc.3. Every failed rc.3 cell
passed when rerun one lane at a time (20 `PASS`, 0 `FAIL`, including setup and cleanup).
Starting with 0.18.2, ABAPReach retries runner creation once for that RFC error after confirming
that the first class is gone.
See [Behavior differences: 0.18.1 release checks](docs/behavior-differences.md#0181-release-checks-rc1-to-rc3).

For 0.18.2, the full matrix ran on rc.1 on the 7.40 system only. In `PASS` / `UNSUPPORTED` / `FAIL`
order, the counts were 71 / 217 / 0 for Linux arm64 `adt`, 241 / 44 / 0 for Linux arm64 `rfc-sdk`,
240 / 44 / 1 for macOS arm64 `rfc-gui`, and 241 / 44 / 0 for macOS arm64 `rfc-sdk`. The only `FAIL`
was `m6-dtel-read` on macOS arm64 `rfc-gui`: it failed once under parallel load (`read --force`
exited 1) and passed in a serial rerun; the harness kept no error output, so the cause is unknown.
No RFC code 3 error occurred in any lane, so the 0.18.2 runner creation retry did not run live;
its evidence is the offline tests. See
[Behavior differences: 0.18.2 release checks](docs/behavior-differences.md#0182-release-checks-rc1).

For 0.18.3, the `v0.18.3-rc.2` matrix recorded, in `PASS` / `UNSUPPORTED` / `FAIL` / `PENDING` order,
1032 / 92 / 17 / 0 on the 7.50 system, 794 / 349 / 0 / 0 on the 7.40 system, and 695 / 152 / 0 / 11 on
the 758 system. Every `FAIL` and `PENDING` cell passed in a serial rerun.
See [Behavior differences: 0.18.3 release checks](docs/behavior-differences.md#0183-release-checks-rc2-and-rc3).

For 0.18.4, the full matrix ran on `v0.18.4-rc.1` on the 7.50, 7.40 and 758 systems, on all three
paths: 1989 `PASS`, 0 `FAIL` and 527 `UNSUPPORTED` in 2516 cells. Every `FAIL` of a first run came
from the setup of a test host or from one Windows Update restart, and each passed on rerun or
became `UNSUPPORTED`. The `UNSUPPORTED` parity cells on the 7.40 and 758 systems need a deploy
function module of the test tooling that is not installed there; that is a limit of the test
setup, not of the product. The release binaries are the `v0.18.4-rc.2` binaries (commit `b5b6110`).
Apart from documents, rc.2 differs from rc.1 only in the release-check script
(`.github/scripts/check-doc-only.sh`), one comment of the release workflow
(`.github/workflows/release.yml`) and one test file
(`tests/release_workflow_test.rs`). rc.2 has no change in `src`, `Cargo.toml` or `Cargo.lock`. The
GitHub CI of rc.2 passed on macOS arm64, Linux x64, Linux arm64 and Windows x64 (the
[release run](https://github.com/mfh7/abapreach/actions/runs/48955099651)). The live SAP matrix ran
on rc.1 and was not rerun on rc.2. The table of results is in
[Behavior differences: 0.18.4 release checks](docs/behavior-differences.md#0184-release-checks-rc1).

An explicit `ABAPREACH_RFC_LIBRARY` that cannot be loaded stops the command with an
error. ABAPReach does not fall back to another library in that case.

## Safety

Source deploys use these guards on both backends.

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
active and inactive source and reports what it finds. If an object create loses its reply,
ABAPReach checks for the object where supported. It does not resend the create or roll it back.

`create TR` sends the create POST once. On a CSRF-token refusal, ABAPReach fetches a fresh token
and resends the same request once, as with any ADT HTTP request. For any other lost or broken reply,
ABAPReach checks SAP in the same process without resending the create POST.
See [Deploy safety](docs/deploy-safety.md#create-a-transport-request) before rerunning.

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
    <td align="left">Text pool deploy</td>
    <td align="left"><b>0.19.0</b> <code>deploy TEXT</code>, <code>create TEXT</code> and <code>delete TEXT</code> write, create and delete the text pool of a program, class or function group in the logon language. MCP read, deploy and create tools take <code>TEXT</code>; MCP delete tools do not. See <a href="docs/getting-started.md#deploy-a-text-pool">Deploy a text pool</a>.</td>
  </tr>
  <tr>
    <td align="left">Messages</td>
    <td align="left">planned for 0.20.0</td>
  </tr>
  <tr>
    <td align="left">CDS, enhancements</td>
    <td align="left">planned</td>
  </tr>
  <tr>
    <td align="left">Reading and comparing an old version</td>
    <td align="left"><b>0.19.0</b> <code>read --version</code> reads an old version, and <code>--diff</code> compares it with the active source (CLI only). See <a href="docs/getting-started.md#read-an-old-version">Read an old version</a>.</td>
  </tr>
  <tr>
    <td align="left">Syntax check of files</td>
    <td align="left"><b>0.19.0</b> <code>check &lt;dir&gt;</code> checks the syntax of abapGit <code>*.abap</code> files under a directory without saving anything (CLI only). See <a href="docs/getting-started.md#check-a-directory">Check a directory</a>.</td>
  </tr>
  <tr>
    <td align="left"><a href="docs/getting-started.md#create-a-transport-request">Create a transport request</a></td>
    <td align="left">in 0.19.0 (CLI)</td>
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
    <td align="left"><b>0.14.0</b> (stdio; read tools, token and confirm write policies); <b>0.15.0</b> <code>subc</code> and <code>main</code> arguments; <b>0.16.0</b> DDIC and transaction code types; <b>0.17.0</b> <code>abap_inactive</code>, <code>abap_activate_simulate</code> and <code>abap_activate</code>, and <code>abap_run</code> and <code>abap_aunit</code> behind <code>mcp_run</code>; <b>0.18.0</b> read tools <code>abap_sql</code>, <code>abap_search</code>, <code>abap_where_used</code>, <code>abap_dumps</code>, <code>abap_dump</code> and <code>abap_ping</code>, deploy by <code>edits</code> and <code>base</code>, the whole-source hash of a partial read; <b>0.18.4</b> <code>runner_leftovers</code> in the data of a call that leaves temporary runner classes; <b>0.19.0</b> <code>remains</code> on the delete tools, type <code>TEXT</code> in the read, simulate, deploy and create tools (not in the delete tools), and an error result of <code>abap_ping</code> for a system id that differs from the configured one; see <a href="docs/mcp.md">MCP server</a></td>
  </tr>
  <tr>
    <td align="left">Windows x64, Linux x64 and arm64 binaries</td>
    <td align="left"><b>0.12.0</b></td>
  </tr>
</table>

Every planned row is part of 1.0.0; the rows marked 0.19.0 come first, then 0.20.0. The full
list, with the path each feature uses, is in [docs/roadmap.md](docs/roadmap.md).

## Command reference

```text
abapreach read PROG|FUNC|CLAS|INTF|DTEL|DOMA|TABL|TTYP|TRAN|TEXT <NAME> <OUT_FILE> [--force]
    [--include CCIMP|CCDEF|CCMAC|CCAU] [--fugr <GROUP>] [--lines A-B] [--main <PROG>]
    [--owner PROG|CLAS|FUGR] [--version <id> [--diff]] [--backend adt|rfc] --conn <SID>_<client>
abapreach deploy PROG|FUNC|CLAS|INTF|DTEL|DOMA|TABL|TTYP|TEXT <NAME> <FILE> [--simulate]
    [--base <hash>] [--tr <request>] [--include CCIMP|CCDEF|CCMAC|CCAU] [--create-include]
    [--fugr <GROUP>] [--main <PROG>] [--owner PROG|CLAS|FUGR]
    [--backend adt|rfc] --conn <SID>_<client>
abapreach create PROG|FUGR|FUNC|CLAS|INTF|DTEL|DOMA|TABL|TTYP|TRAN|TEXT <NAME> [FILE]
    [--text '<text>'] [--package <PACKAGE>] [--subc 1|I] [--fugr <GROUP>] [--prog <REPORT>]
    [--tr <request>] [--simulate] [--owner PROG|CLAS|FUGR] [--backend adt|rfc] --conn <SID>_<client>
abapreach create TR --text '<description>' --conn <id> [--customizing] [--package <pkg>] [--simulate]
abapreach delete TYPE:NAME... [--remains] [--simulate] [--tr <request>] [--owner PROG|CLAS|FUGR]
    --plan <FILE> --conn <SID>_<client>
abapreach check <DIR> [--backend adt|rfc] --conn <SID>_<client>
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

In `--conn <SID>_<client>`, `<SID>` is the `id` of the server when the server has one; see
[Two systems with the same SID](docs/getting-started.md#two-systems-with-the-same-sid).

`read` refuses to overwrite an existing file unless `--force` is set; with `--lines`, the output
must be `-` (stdout). `--base` and `--backend` both pin the backend, so a failed attempt never
switches to the other one. `--include` and `--create-include` apply to `CLAS` only. `--main` applies to
a `PROG` include only. `--subc` applies to `PROG` only. `--prog` is required for `TRAN` and applies to
`TRAN` only. `--text` is required except for `DTEL`, `DOMA`, `TABL` and `TTYP`, whose description is in
the XML file, and for `TEXT`, which takes none. `read TEXT` (0.18.4) reads the text pool of a
program, class or function group; see
[Getting started](docs/getting-started.md#ddic-objects-and-transaction-codes).
`deploy TEXT` (0.19.0) writes the pool in the logon language; see
[Getting started](docs/getting-started.md#deploy-a-text-pool).
`create TEXT` (0.19.0) writes the first pool of an owner that has none and refuses an owner that
has one; see [Create a text pool](docs/getting-started.md#create-a-text-pool).
`delete TEXT` (0.19.0) removes the pool of the logon language from a plan written by `--simulate`;
see [Delete a text pool](docs/getting-started.md#delete-a-text-pool).
[`check` (0.19.0)](docs/getting-started.md#check-a-directory) syntax-checks abapGit `*.abap` files
below a directory without saving anything and exits 0 on a pass, 1 on a syntax error, or 2 on a
refusal or unchecked files without a syntax error.

`read --version <id>` (0.19.0) reads an old version of a `PROG`, `FUNC`, `CLAS` or `INTF`, and
`--diff` compares it with the active source; see
[Read an old version](docs/getting-started.md#read-an-old-version).

`versions` (0.18.4) lists the version history of an object; see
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
