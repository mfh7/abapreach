# Deploy safety

This guide describes what ABAPReach checks before and after it writes an existing `PROG`,
`FUNC`, `CLAS` or `INTF`, and what it checks when it creates an object. Separate write rules apply
to [DDIC and transaction codes](#ddic-and-tran) and [message classes](#message-classes).
Review your local change and your SAP transport state before writing.

## Recommended sequence

1. `read` the object and keep the printed `hash`.
2. Review your local edits and the intended SAP target.
3. Run `deploy ... --simulate --base <hash>`.
4. Review the result, then run the deploy command with the same `--base`.
5. If the outcome is uncertain, use `read` and inspect SAP state before a retry.

`--simulate` runs through the syntax check without saving and releases its
lock. A deploy that reaches comparison prints a unified diff and the live
hash. `--base` checks that the active source still has the expected hash,
including after the lock. `--backend adt|rfc` selects a backend explicitly and
prevents automatic fallback. For `deploy`, `--base` also prevents fallback,
except for DDIC types and `TEXT`. If RFC is configured and you omit
`--backend`, those deploys can fall back to RFC before anything is written.

An MCP deploy by `edits` (0.18.0) keeps the base check and the `plan_token` binding (`base` and the
hash of the edits), and every MCP deploy has a secret guard: it is refused with
`REJECTED: payload contains a configured secret` when the live source holds one. See
[MCP server: Deploy by edits](mcp.md#deploy-by-edits-and-the-hash-of-a-partial-read-0180).

Once the lock is held, every exit path releases it in the same session: a
stop, a rejected check, a failed PUT, and Ctrl-C. If the release fails or its
result is unknown, the run stops before activation, names the lock that may
remain, and exits 1.

If SAP refuses the lock on ADT HTTP or RFC SADT, `deploy` and `deploy --simulate` exit 1 with
`REJECTED: lock failed: HTTP <code>: <SAP text>`. ABAPReach closes the session without writing
or unlocking. It collapses whitespace in SAP's `localizedMessage` to single spaces. It prints
the whole text up to 200 characters; for longer text, it cuts before the last space in the first
200. If character 200 or 201 is a space, it keeps the first 200 (trimmed). With no space at or
before that boundary it prints `(message cut)`. An empty, non-XML, malformed or truncated body,
or a missing or blank `localizedMessage`, gives `REJECTED: lock failed: HTTP <code>`. The line
names the owner only if SAP's text does; ABAPReach does not look it up separately.

## Inactive versions owned by another user

The `foreign_inactive` policy controls whether deploy may overwrite another
user's inactive version. The default is `reject`. Define a global policy in
`connections.json`; `servers[].policies` overrides individual keys:

```json
{
  "policies": {"foreign_inactive": "reject"},
  "servers": [
    {
      "systemId": "A4H",
      "host": "sap.example.com",
      "port": 443,
      "clients": ["001"],
      "rfc": {"ashost": "sap.example.com", "sysnr": "00"},
      "policies": {"foreign_inactive": "ask"}
    }
  ]
}
```

| Value | Another user's inactive version |
| :--- | :--- |
| `reject` (default) | refused before the lock: `REJECTED`, exit 1 |
| `allow` | overwritten, with a warning |
| `ask` | prompt; only `y` or `yes` continues |

`ask` refuses when stdin or stderr is not a terminal.

The prompt names the program, inactive-version owner, and number of changed
lines. **The full diff is buffered until the command finishes, so it is not
visible before you answer.** Review your local change before using `ask`.

Deploy and simulation read `GET <source>/versions` before the lock and again
right after it. A version created by another user in between is refused after
the lock and the lock is released; `ask` does not prompt while the lock is
held. Under `reject` and `ask`, an unreadable or unparseable version list is
refused. Only `allow` continues with a warning. An inactive version owned by
the logon user does not block deploy. Unknown policy keys or values stop
configuration loading with exit 2.

The matrix ran the `reject` and `allow` scenarios, and the `ask` prompt scenarios, on an
interface (`INTF`) on the SAP 7.50 system. The second developer user exists only on that system,
so the foreign-inactive scenarios did not run on the SAP 7.40 system.

## Function modules

**Inactive version of the same function module.** A `FUNC` with an inactive version
of any owner, including the logon user, is refused before the PUT:
`REJECTED: Function module <NAME> has an inactive version; activate or discard it first in SE37`,
exit 1. Activate or discard that version in SE37, then deploy again. Matrix: `func-inactive-own`.

**Inactive version of another object in the same function group.** The deploy is not
refused. ABAPReach prints `W: inactive objects in function group <GROUP>: <list>` and a second
warning that the syntax check of this function module may fail because of them. Matrix:
`func-inactive-sibling`, which passed on ADT HTTP and both RFC paths on the SAP 7.50 system and
on the RFC paths of the SAP 7.40 system.

**Interface change.** ABAPReach compares the signature in your file (the text before the first
`.` after `FUNCTION`, with spacing and keyword case normalized) with the live signature. If they
differ, a deploy or simulation prints:

- `INTERFACE CHANGED` and a unified diff of the parameters;
- `WHERE-USED <TYPE> <NAME>` for each caller, up to 50 callers, then `WHERE-USED ... <n> more`;
  or `WHERE-USED: none` when there are no callers;
- `W: where-used unavailable: <reason>` when the callers cannot be read; the deploy continues;
- `W: callers' syntax check does not catch missing CALL FUNCTION parameters; they dump at runtime`.

The where-used list is advisory. It never refuses a deploy. Package entries (`DEVC`) are not
callers and are left out of the list, and a caller that appears twice is listed once. The
matrix scenario `func-signature-change` (SAP 7.50 system) checks that the list holds only caller
kinds and that no `more` line appears for its single caller. The 50-caller cap is implemented but
is not exercised by a matrix scenario. The where-used failure branch (`func-where-used-unavailable`) has no live evidence.
An unchanged signature prints no interface report (`func-signature-unchanged`).

## Classes, local includes and interfaces

**Simulation does not save.** `deploy CLAS --simulate` runs the syntax check and releases the
lock. Result: `SIMULATED_OK`, exit 0. Matrix: `clas-simulate-no-save`, which passed on the SAP 7.50
system over ADT HTTP and both RFC paths and on the SAP 7.40 system over RFC. The matrix checks that
the active and inactive source are unchanged afterwards and that the output has one `live hash`
line. The transport request entry is not observable through a read-only endpoint, so it is recorded
as unobserved.

**Local include that does not exist.** Before the lock, ABAPReach reads the class structure. If the
named include (`CCIMP`, `CCDEF`, `CCMAC` or `CCAU`) is not there, the deploy stops with
`INCLUDE_MISSING: <kind> (re-run with --create-include)`, exit 1, and writes nothing. Matrix:
`include-missing`.

**Creating the include with `--create-include`.** The flag is valid only with `CLAS --include`.
ABAPReach then sends exactly one POST that creates the include, inside the same class lock, then
the source PUT, the unlock, and one class activation. A POST is never sent a second time. Matrix:
`include-create` (`CCAU`), which passed on the SAP 7.50 system over ADT HTTP and over both RFC
paths (the SAP GUI library cell on Linux arm64 is UNSUPPORTED). The matrix checks the include, the
source and the lock after the run; it cannot count write POSTs, so the one-POST rule is verified by
the code path, not by a live count.

If the include POST outcome is uncertain, ABAPReach reads the include and classifies it. It never
repeats the POST:

| Include state after the uncertain POST | Result | Exit |
| :--- | :--- | :---: |
| does not exist | `REJECTED`: nothing written; the run can be repeated | 1 |
| exists, inactive source equals your file | `PARTIAL`: re-run without `--create-include` to activate it | 1 |
| exists, inactive source differs | `PARTIAL`, with the line `INCLUDE_SOURCE_DIFFERS` | 1 |
| cannot be read | `PARTIAL`: the include cannot be read; the run is not retried | 1 |

The lock is released in every branch. **These branches have no live evidence:** the matrix
records them as UNSUPPORTED, because a live run cannot produce an uncertain include POST. Only
the offline fake exercises them.

**Transportable class activation.** Activating a class in a transportable package takes two
steps. When the first activation answers with an inactive-objects worklist, ABAPReach sends
every worklist entry again, method entries included, without a pre-audit request. It does this
only when every entry is under the class URI. Matrix: `clas-activation-worklist`, which passed on
the SAP 7.50 system over ADT HTTP and the NW RFC SDK, and on the SAP GUI library path except on
Linux arm64 (no library). The product prints no line for the resend; the matrix confirms the outcome
from the active and inactive readback. The 7.40 system has no transportable objects, so the scenario does not
run there. The warning-only and error responses of that activation (`clas-activation-messages-w`,
`clas-activation-messages-e`) and worklist entries outside the class URI
(`clas-activation-outside-class`) are UNSUPPORTED: they have no live evidence.

## Create

For source objects, `create` makes an empty object (a skeleton). The source comes afterwards with
`deploy`, after a simulation. `create ... --simulate` writes nothing and prints
`CREATE_SIM: SIMULATED_OK`, exit 0 (matrix: `create-simulate`).

- A name that already exists is refused: `CREATE: REJECTED`, exit 1 (`create-existing-name`).
  A second run of the same create is refused the same way (`create-second-run-rejected`).
- `--tr` for a `$TMP` package and a missing `--tr` for a transportable package stop with exit 2
  (`create-tr-on-tmp`, `create-transportable-no-tr`).
- Name and text limits are checked before the create request is sent. `PROG`: name 40, text 70.
  Names start with `Z` or `Y`. See
  [Getting started](getting-started.md#other-source-objects). The matrix does not exercise them.
- `create PROG --subc I` creates an include; see [Program includes](#program-includes).

**Uncertain create.** For source objects, ABAPReach uses read-only `GET` requests to check the
result and does not resend the create POST. A `PROG` name may need two requests: ABAPReach checks
the program URI first and checks the include URI only if the first request returns 404. For DDIC
and `TRAN`, see [Lost create and delete replies](#lost-create-and-delete-replies).

| Object after the uncertain create | Result | Exit |
| :--- | :--- | :---: |
| exists | `CREATE: PARTIAL` | 1 |
| cannot be read | `CREATE: PARTIAL`; the run is not retried | 1 |
| does not exist | `CREATE: REJECTED`; check the system before another run | 1 |

Matrix: `create-uncertain-present` and `fault-create-drop` (drop of the CREATE reply) and
`create-uncertain-unreadable` (drop of the CREATE reply and failed reconciliation read); the RFC paths
passed, the ADT HTTP cells are UNSUPPORTED because fault injection drops RFC replies only. The
`does not exist` branch (`create-uncertain-absent`) has no live evidence.

**No automatic rollback.** A failed or uncertain create is not rolled back. An object that was
created and left behind stays in SAP until someone removes it. Deleting objects is covered in
[Delete](#delete); there is no restore.

## Program includes

An include of an ordinary program (`PROG` with `--subc I`) is read, deployed and deleted as
`PROG <include>`. For a function group include, use `PROG <include>` to read, simulate or deploy.
Simulation and deploy need a main program for the syntax check and activation. Pass `--main`
or let ABAPReach use the only main program SAP lists for the include.

- `read` checks the main program only if you pass `--main`. The flag is refused on a program
  that is not an include (`STOP`, exit 2).
- Deploy and simulate print `main <PROG>`. If you omit `--main` and SAP lists none or more than one,
  the command stops with exit 2 and names any main programs found.
- For an ordinary program, `--main` must name an existing program whose active source contains the
  `INCLUDE <I>.` statement. Otherwise the command stops with exit 2:
  `main program <P> does not exist as a program` or
  `main program <P> does not contain the statement INCLUDE <I>.`.
- For a function group, use `--main SAPL<group>` or `--main /NS/SAPL<group>`. The group must
  exist and its active source must contain the `INCLUDE` statement. For an `L<group>U..` include,
  that statement names the group's `L<group>UXX`.
- Deploy and simulation refuse `L<group>U..` includes. SAP generates `L<group>UXX`; the others
  hold function modules, which you deploy with `deploy FUNC`.
- The include is never activated without its main program as context. A standalone activation
  would skip the check, so the contextual activation is the check.
- An include whose checkrun answers `notProcessed` is `REJECTED` (exit 1, `REJECTED: the check was
  not processed: <statusText>`), with one exception: a new include, whose `mainprograms` is empty and
  whose `--main` is given. Its first simulate prints
  `W: no syntax check before the first activation of a new include (main <PROG>)` and the deploy
  continues; the contextual activation is then the check. The exception is decided from the empty
  `mainprograms`, not from the SAP status text.
- A worklist on an include activation ends `INACTIVE` (exit 1). It is not sent again.
- The first-activation warning is covered by offline fixtures only. On the matrix systems, activating
  a parent that holds `INCLUDE <name>.` always fills the index, so the state never arose live.
- A transportable package carries `corrNr` on every request (see
  [Transport requests and failed activation](#transport-requests-and-failed-activation)). Creating
  in a transportable package without `--tr` is refused before any request.
- Delete: a program is deleted before the includes of its batch. An include that a program still
  references is refused by SAP (HTTP 403, `Program <N> is referenced in other programs`). Program and
  include where-used run over ADT HTTP and over RFC SADT. A transportable include delete over RFC
  SADT has fixture coverage only; the 0.15.0 matrix has no live run of it.

## Create a transport request

`create TR` sends the create POST once. On a CSRF-token refusal, ABAPReach fetches a fresh token
and resends the same request once, as with any ADT HTTP request. For any other lost or broken reply,
ABAPReach checks SAP in the same process without resending the create POST.

ABAPReach reads `E070` before the POST, then compares that list with `E070` after the POST. It
checks `E07T` for the description of any new requests. A match must be a modifiable request,
not a task. The owner, type and description must match the logon user, requested type and supplied
text. `CREATE: TR <number>` requires exactly one match and no refusal from SAP. A refusal with no
match gives `CREATE: REJECTED`; other uncertain results give `CREATE: UNKNOWN`.

ABAPReach uses a request number in the reply only as a check. If SAP has not refused the create
and the read-back finds exactly one match, any number in the reply must equal that match. If the
`Location` header or body names a different number, the verdict is `CREATE: UNKNOWN` and names
both numbers. A reply number never decides the verdict by itself.

Keep the description to 60 characters. A longer description or an initial read of 1,000 `E070`
rows stops the command before the POST. If the read-back after the POST reaches 1,000 `E070`
rows or 200 `E07T` rows, the verdict is `CREATE: UNKNOWN`.

ABAPReach does not lock or deduplicate creates. If two creates by the same user produce two new
matching numbers in the window both calls check, both report `CREATE: UNKNOWN` and list both
numbers. Run one `create TR` per user and system at a time.

If the process is killed between the POST and the verdict, it prints nothing. Before rerunning,
check transaction `SE09` for a request created by the logon user, or use `abapreach read-table E070`
and filter `AS4USER` to that user. A new process takes a fresh `E070` baseline, so it cannot tell
whether the previous run created a request.

## Delete a transport request

`delete TR:<TRKORR>` is CLI only. Pass one request number: exactly 10 characters from `A-Z`
and `0-9`, ignoring case. A second target or any of `--tr`, `--owner` and `--remains` gives
`STOP` (exit 2).

```text
abapreach delete TR:DEVK900001 --simulate --plan request.plan --conn DEV_100
abapreach delete TR:DEVK900001 --plan request.plan --conn DEV_100
```

Replace the example request number and connection ID with your own. ABAPReach checks these
rules during simulation and again before sending the DELETE. A failed check gives `STOP` (exit 2):

- `E070` must contain the number, and it must be a workbench or customizing request, not a task.
- The request and all its tasks must be modifiable (`TRSTATUS` is `D`) and owned by the logon user.
- The request may have at most 100 tasks. `E071` must have no row for the request or any of its tasks.
- ADT discovery must list the resource for deleting requests. If it does not, the message is
  `this system cannot delete a request over ADT`.

A failed read also gives `STOP`, except for a connectivity failure: the connection could not be
opened, or the ADT discovery GET got no answer. ABAPReach has not sent a DELETE at this point.
For such a failure on ADT HTTP, ABAPReach falls back to RFC only if RFC is configured and
`--backend` was omitted. Otherwise the command prints `ERROR:` and exits 1.

A successful simulation saves the plan and prints:

```text
DELETE TR <n> type <workbench|customizing> owner <user> target <system or -> objects 0
TASK <n> owner <user> status D objects 0
plan -> <file>
```

There is one `TASK` line per task. If the request fails a check when you run the second command,
ABAPReach reports that check. If it still passes but no longer matches the plan, it reports
`STOP: Plan changed since simulate; simulate again` (exit 2).

ABAPReach takes no lock and sends a single DELETE, apart from the transport's one CSRF-token
retry. It reads `E070` for the request and its tasks to determine the result. If the DELETE
reply was lost, it reads from a new session without sending DELETE again. SAP also deletes the
request's attributes (`E070A`) and documentation when it deletes the request.

If a connectivity failure prevents the DELETE from being sent, ABAPReach can fall back to RFC
only without `--backend`. If the command exits 1 with `ERROR: the DELETE was not sent:`, nothing
was deleted. Simulate again or retry.

| Result | Exit | What ABAPReach found |
| :--- | :---: | :--- |
| `DELETED TR <n>` | 0 | SAP replied with HTTP 2xx and the request and its tasks are gone. |
| `DELETED (reconciled) TR <n>` | 1 | The request and its tasks are gone, but SAP's reply was not 2xx or was lost. |
| `REJECTED TR <n>: <SAP message>` | 1 | SAP replied with a non-2xx status and the request and all its tasks are still there. |
| `PARTIAL TR <n>: <tasks still there, or none>` | 1 | The request is still there but at least one task is gone. The line lists the remaining tasks or prints `none`. |
| `UNKNOWN TR <n>: ...; check SE09` | 1 | The request and all its tasks remain after a 2xx or lost reply, tasks remain without the request, or the read-back failed. Check transaction `SE09` before retrying. |

Ctrl-C before the DELETE sends no DELETE and exits 130. Ctrl-C during the DELETE still prints
the result line and exits 130.

## Lost create and delete replies

On the CLI and through MCP, ABAPReach checks an uncertain create or delete without resending the
request or rolling back the change.

For source objects (`CLAS`, `INTF`, `PROG`, `FUNC`, `FUGR`), a create or delete is uncertain if
ABAPReach sends the request and gets no usable reply or gets an HTTP 5xx reply. After an uncertain
create, ABAPReach uses read-only `GET` requests as described in [Create](#create). The CLI exits 1,
or 130 after Ctrl-C. The result depends on what the read finds:

- Found: `CREATE: PARTIAL`, with `the create is not repeated; check whether the object exists and remove it manually if it is unwanted`.
- Not found: `CREATE: REJECTED`, with `was not found at read-back; verify before repeating`.
- Unreadable: `CREATE: PARTIAL`, with `the object cannot be read back (<reason>); check whether the object exists and remove it manually if it is unwanted`.

After an uncertain source delete, ABAPReach checks the object's status with one `GET` from a new
session. For a `FUNC`, it first uses the batch's session to look up the module's function group.
If the search returns no reference, ABAPReach counts the module as gone. If the search fails, it
reports `PARTIAL` with `the check failed`. In either case it skips the new-session check.

For DDIC objects (`DOMA`, `DTEL`, `TABL`, `TTYP`) and transaction codes (`TRAN`), a create or
delete is uncertain if ABAPReach sends the run and gets no usable reply (for example, after a
dropped connection, a timeout or an ABAP runtime failure over SADT). An HTTP 5xx reply,
truncated or broken run output, or an [ABAP authorization error after sending the POST over RFC](#runner-authorization)
also leaves the result uncertain.

ABAPReach starts the first read after 20 s and starts each later read 10 s after the previous one
ends. Each read uses several read-only data previews from a new session. ABAPReach compares the
object's definition and directory rows until two reads in a row agree. It gives up when a read
returns 120 s or more after the wait began and there is still no pair of matching reads. A matching
read can settle the wait even after 120 s. If the pair does not show whether the object exists,
ABAPReach makes one more `READ` run in a temporary class.

An uncertain DDIC or `TRAN` create prints one of these lines. The CLI exits 1 unless interrupted:

- `CREATE: PARTIAL; the object exists after an uncertain create; check with read before retrying`
- `CREATE: REJECTED; the object does not exist after an uncertain create; check with read before retrying`
- `PARTIAL: reconciliation incomplete; <reason>; check with read before retrying` if the state did
  not settle or ABAPReach could not read it.

Only the incomplete result adds this `I:` hint. Here, `<conn>` stands for the connection option:

- DDIC: `I: check with abapreach status <TYPE> <NAME> <conn>, abapreach locks <conn> and abapreach dumps <conn>`
- `TRAN`: `I: check with abapreach locks <conn> and abapreach dumps <conn>`

For a DDIC or `TRAN` create or delete, the first Ctrl-C does not stop the wait. A second Ctrl-C can
end it early. The CLI exits 130 after Ctrl-C.

For an uncertain source, DDIC or `TRAN` delete, ABAPReach reports `DELETED (reconciled)` if the
object is gone, or `PARTIAL` if it still exists or the check failed. The CLI exits 1 unless
interrupted. ABAPReach prints one of these warnings:

- `W: reply lost (<reason>); a new session no longer finds the object: check before retrying`
- `W: status unknown: reply lost (<reason>); the object still exists`
- `W: status unknown: reply lost (<reason>); the check failed: <failure>` (for example,
  `the check failed: the state did not settle within 120 s`)

It then prints `W: a lock may remain on the object`. If a `CLAS`, `PROG` or `INTF` is gone,
ABAPReach checks for remains: the row can report `HALF_DELETED` instead of `DELETED (reconciled)`.
The `W:` lines print either way. The batch stops after the uncertain row and marks later rows
`SKIPPED`.

`create TEXT` and `delete TEXT` are exceptions: ABAPReach does not read from a new connection.
A create reports `PARTIAL: reconciliation incomplete; ...` and a delete reports `PARTIAL` with
`W:` lines, both with exit 1. See [Create a text pool](getting-started.md#create-a-text-pool) and
[Delete a text pool](getting-started.md#delete-a-text-pool).

For a message class (`MSAG`), see [What delete writes and verifies](#what-delete-writes-and-verifies).
It checks once from a new session after a lost reply and also checks the transport request if the
class is gone and was transportable.

Read the object before any retry.

## Transport requests and failed activation

For a transportable object, ABAPReach relies on the `CORRNR` returned by the
SAP lock. If the lock returns no request, it stops before syntax check or PUT
unless `--tr` names a modifiable workbench request of yours, which it checks
first (0.16.1) and then adds the object to. It also refuses a mismatched `--tr`. See
[Behavior differences](behavior-differences.md#a-transportable-object-whose-lock-reports-no-transport-request-needs---tr)
for the difference from the earlier internal tool.

If activation fails after a PUT, the failed source may remain as the
program's inactive version while the active source stays unchanged. The tool
reports `INACTIVE` with exit 1. Inspect the inactive version before another
deploy; do not assume a failure rolled the write back.

## Uncertain write outcomes

A timeout or lost connection after a PUT or activation request leaves the
write outcome uncertain. ABAPReach does not retry that write or switch
backends. It only reads the active and inactive source and compares them with
the local file. Possible reports are `ACTIVE (reconciled)`, `INACTIVE`,
`PARTIAL: outcome unknown`, `PARTIAL: unexpected state`, and
`PARTIAL: reconciliation incomplete, inactive source unreadable (<reason>)`. **Every
reconciliation result exits 1**, including `ACTIVE (reconciled)`, and tells
you to check with `read` before retrying. ABAPReach never reconciles an uncertain `TEXT` deploy,
create or delete; see [Text pool deploy](#text-pool-deploy).

For uncertain source object creates, see [Create](#create) for `CREATE: PARTIAL` and
`CREATE: REJECTED`. For an uncertain `--create-include` POST, see
[Classes, local includes and interfaces](#classes-local-includes-and-interfaces).
`create TR` has its own [read-back and recovery rules](#create-a-transport-request).

Do not automate a retry solely from the exit code. Re-read the object and
inspect its active and inactive state in SAP. If an inactive version remains,
decide how to restore or activate it deliberately. The tool does not perform
an automatic rollback.

The matrix covers the PUT and activation reply drops on the RFC paths: a dropped PUT reply
reports `INACTIVE`, a dropped activation reply reports `ACTIVE (reconciled)`, both exit 1, and
neither is retried. ADT HTTP has no fault injection.

## Delete

`delete` removes objects only from a plan written by `--simulate`. Simulate reports the objects,
their transport request and where-used references; no object is changed. For `MSAG`-specific
simulation, backend and read-back rules, see [What delete writes and verifies](#what-delete-writes-and-verifies).

The CLI has a separate procedure to [delete an empty transport request](#delete-a-transport-request).

`delete --simulate` and `delete` reject the row with the message below when all of these hold:
the program's package is unknown, it has no `TADIR` entry, `TRDIR` lists it as `SUBC` 1, and no
transaction names it.
`cannot read PROG <NAME>: package is unknown; the program has no object directory entry; next step: delete PROG:<NAME> --remains`.

- **Confirmation.** A delete through MCP always needs a human confirmation: the typed object name
  (or `DELETE <n>` for a batch of n). In `token` and `confirm` mode alike. A client that cannot
  answer the form is refused. See [MCP server](mcp.md#mcp_write).
- **Ctrl-C at the inactive-version prompt.** For source objects, if `foreign_inactive = ask`
  prompts during a CLI delete, Ctrl-C takes effect after you answer. ABAPReach does not delete
  the object: it reports `SKIPPED` if you answer `y` or `yes`, or `REJECTED` otherwise. The rest of
  the batch is `SKIPPED` and the command exits 130.
- **Reconciliation.** After an uncertain delete of a source object, ABAPReach checks its status
  once from a new session. For a `FUNC`, it first looks up the module's function group in the
  batch's session and skips the new-session check if the search returns no reference or fails.
  For DDIC and `TRAN`, see the wait for matching reads in
  [Lost create and delete replies](#lost-create-and-delete-replies). ABAPReach never resends an
  uncertain delete. With `delete --remains`, a lost reply gives `RUN_UNKNOWN`; the
  [read after the run](#batch-limits-and-recovery) determines the row status.
  A TEXT row is the exception: ABAPReach does not read from a new session, reports `PARTIAL` with
  the reason `a text pool cannot be settled from a new session`, and does not resend the delete.
  The objects after the uncertain one are `SKIPPED`; the batch stops.
- **Half-deleted objects (0.18.3; interface 0.18.4).** If ADT does not find a class (`CLAS`),
  program (`PROG`) or interface (`INTF`), `delete --simulate` and `delete` check for its object
  directory entry in `TADIR` and source remnants in `REPOSRC` (for an interface also its `SEOCLASS`
  row). If the checks find either, the row reports `HALF_DELETED`, counts as `FAILED`, and makes
  the command exit with code 1. MCP reports the same status in `objects[].status`.
  With a normal delete (without `--remains`), the checks are read-only. ABAPReach removes nothing
  for that row and continues with the batch. To clean up a class or program, see
  [Remove leftover class or program data](#remove-leftover-class-or-program-data).
  The error is, for a `CLAS` whose remains hold a complete list of class-pool includes and no
  class definition row:

  `ERROR: CLAS <NAME> is half-deleted: <remains>; delete CLAS:<NAME> --remains removes the class-pool includes`

  For `PROG`, the error is:

  `ERROR: PROG <NAME> is half-deleted: <remains>; delete PROG:<NAME> --remains removes its inactive-only source, and its directory entry if its package is $TMP`

  The cleanup rules below also cover a program with only a directory entry, or with inactive
  source outside `$TMP`.

  `--remains` cannot clean up an `INTF`, a `CLAS` with only its `TADIR` entry, a `CLAS` whose
  include list reached the row limit (`<n> or more class-pool includes`), or a `CLAS` with a class
  definition row (`class definition row (SEOCLASS)`). The error for those rows is:

  `ERROR: <KIND> <NAME> is half-deleted: <remains>; ABAPReach cannot remove a half-deleted object yet; ask your SAP administrator to remove the remains`

  If a check fails, the row reports `NOT_FOUND` with the warning
  `W: cannot tell whether <KIND> <NAME> is half-deleted: <reason>`.
- **Remains after an OK (0.18.4).** After a delete that SAP answers OK and whose object a new
  session no longer finds, or that a new session settles as gone after a lost reply
  (`DELETED (reconciled)`), `delete` runs the same checks for a class, program or interface. An
  object that a new session still finds after an OK is `PARTIAL`, as before. If the checks find
  remains, the row reports `HALF_DELETED` instead of `DELETED`, with the same error, counts as
  `FAILED` and makes the command exit with code 1. The checks only read; the delete is never sent
  again. If a check fails, the row keeps its status and gets the same `W:` warning. A `TADIR` row
  flagged `DELFLAG = X` is not a remain. A delete of a transportable object leaves that row while
  its transport request is not released.
- **Backend.** On the CLI, `--backend adt|rfc` selects one backend with no fallback. If the
  connection lacks that backend, `delete` exits 2 before logging on. Use the same flag value for
  the simulation and the delete; the plan does not save it. Without `--backend`, ADT HTTP runs
  first if configured. When ADT fails before anything is sent (connect, DNS, TLS), the batch runs
  again on RFC SADT if configured. After the first LOCK or DELETE is sent, there is no fallback.
  The MCP delete tools take no backend argument; `plan_token` pins the backend for the delete.
  On the CLI and through MCP, ABAPReach never replays a batch that mixes ADT rows with DDIC or
  `TRAN` rows on the other backend once an ADT row starts its LOCK (even if nothing was deleted)
  or a DDIC or `TRAN` run starts. A second run would repeat the work and drop the batch report.
- **Sessions (ADT HTTP, 0.15.0).** A batch logs off the stateful session after each row it deleted
  and runs the next row in a new session (`W: session close failed: <reason>` if a logoff fails). A
  row that deletes nothing keeps its session. Within a batch, programs come before their includes.
- **Transport request.** A source object in your own request follows that request. An explicit
  `--tr` that differs from the request of the lock is rejected. A source object locked in another
  user's request is rejected. A transportable source object without a request is rejected unless
  `--tr` names a modifiable workbench request of yours (0.16.1). For `MSAG`, the request must be
  a modifiable workbench request that you own or in which you own a modifiable task.
  Transport-request checks run at execute time, because simulate does not lock the object.
- **Where-used of a program (0.15.0).** The simulate of a `PROG` lists the programs that include it,
  then the transactions that start it as `WHERE-USED TRAN <tcode>` (over ADT HTTP and over RFC SADT).
- **Rollback.** There is no automatic rollback and no restore step in this release. A deleted
  object is not restored by ABAPReach; restore is in the [roadmap](roadmap.md#lifecycle-and-quality)
  (`Restore an old version`).

### Remove leftover class or program data

Use `--remains` to clean up a half-deleted class or program. It can also remove a complete program
that has no object directory entry and meets the checks below. Simulate first to write the plan,
then use that plan to run the delete.

#### Remove the remains of a half-deleted class

A class must have no class definition in `SEOCLASS` and at least one class-pool include in
`REPOSRC` or `TRDIR`. The include list must be complete. A `CLAS` with only its `TADIR` entry
still reports `HALF_DELETED`; a class with nothing left reports `NOT_FOUND`.

```text
abapreach delete CLAS:ZCL_EXAMPLE --remains --simulate --plan remains.plan --conn A4H_001
abapreach delete CLAS:ZCL_EXAMPLE --remains --plan remains.plan --conn A4H_001
```

The simulation reads `TADIR`, `SEOCLASS`, `REPOSRC` and `TRDIR`. A failed read rejects that row.
The simulation lists `WILL REMOVE <include>` for each include. If it finds a directory entry, it
then lists `WILL REMOVE TADIR entry of <NAME> if its package is $TMP`. Without that line, the
cleanup does not touch the entry. The simulation accepts only include names that start with the
class name padded to 30 characters with `=` and end in a class-pool include suffix.
If the class still exists, the row is `REJECTED`:
`CLAS <NAME> still exists; --remains removes only the remains of a half-deleted class; delete it without --remains`.

During cleanup, ABAPReach calls `RS_DELETE_PROGRAM` with `force_delete_used_includes = 'X'` for
each listed include. If SAP reports `sy-subrc 2` (not found), ABAPReach tries to delete the inactive
version. That can remove an include that exists only as inactive source.

#### Remove the remains of a half-deleted program

Use `PROG:<NAME>` in place of `CLAS:<NAME>` in both commands. For each program, the simulation
reads the object directory (`TADIR`), source (`REPOSRC`), program directory (`TRDIR`) and
transaction table (`TSTC`). If any read fails, ABAPReach rejects the row.

With no `TRDIR` row, ABAPReach can plan removal of inactive-only source, a `TADIR` entry not
flagged `DELFLAG = X`, or both. It rejects source in any other state. If neither kind of remnant
is present, it reports `NOT_FOUND`. The plan prints `WILL REMOVE <NAME>` for inactive source and
`WILL REMOVE TADIR entry of <NAME> if its package is $TMP` for a directory entry.

With a `TRDIR` row, ABAPReach can remove a complete program in any package if `SUBC` is `1`,
there is no `TADIR` row for the program (even one flagged `DELFLAG = X`), and no `TSTC` row has
the program name in `PGMNA`. The `REPOSRC` read still has to succeed. Its reply must include
both the `PROGNAME` and `R3STATE` columns and contain fewer than three rows. The source state
values do not affect eligibility when there is a `TRDIR` row.

After the reads succeed, ABAPReach checks for these reasons to reject a program with a `TRDIR`
row, in order:

1. A `TADIR` row of any flag:
   `PROG <NAME> still exists; --remains removes only the remains of a half-deleted program; delete it without --remains`
2. A program type other than `SUBC` 1:
   `PROG <NAME> has TRDIR type SUBC <subc>; --remains removes only a complete program of type SUBC 1 without a directory entry`
3. A transaction with this program in `TSTC-PGMNA`:
   `PROG <NAME> has transaction <code>; --remains does not remove a program with a transaction`

For an eligible complete program, the plan prints just one removal line:
`WILL REMOVE program <NAME> (no object directory entry; no transport request records this delete)`.
The snippet first tries to lock the program with `ENQUEUE_ESRDIRE`. If the lock fails, it skips
that program and continues with the other rows. If the lock succeeds, the snippet calls
`RS_DELETE_PROGRAM`, prints the result, commits the step and releases the lock.

#### Batch limits and recovery

For both kinds, ABAPReach removes inactive source regardless of package. It removes a leftover
object directory entry (`TADIR`) only if the package is `$TMP` and no planned source removal
failed. A `TADIR` row flagged `DELFLAG = X` does not count as a remnant in the read after the run.

- The command takes one kind per batch (`CLAS` or `PROG`). The limit is 8 rows that pass the
  name and protected-object checks. Other kinds, names outside the `Z` or `Y` scope and the tool's
  own objects (including its protected `YCL` classes) do not count. A larger batch stops with
  `STOP: --remains takes at most 8 rows per command; split the batch`. A batch with both kinds
  after those checks stops with
  `STOP: --remains takes rows of one kind per command (CLAS or PROG); split the batch`.
  Both stop with exit code 2 before reading object data.
- A row of another kind that passes the name and protected-object checks prints this error and
  `DELETE_SIM: REJECTED`:
  `ERROR: cannot read <KIND> <NAME>: --remains removes only the remains of a half-deleted CLAS or PROG; <KIND> <NAME> is not a CLAS or PROG row`.
  The plan holds only rows the simulation could prepare. If you pass the original batch with
  an omitted row (`REJECTED`, `HALF_DELETED` or `NOT_FOUND`) to the delete, it stops with:
  `STOP: plan does not match the arguments (conn/objects/--tr); simulate again`
  Simulate again with just the rows you intend to delete and use exactly those rows and the same
  connection for the delete. `--tr` is accepted and has no effect on the run. The plan records it,
  so repeat the same `--tr` if you supplied one in the simulate.
- The delete reads the plan file before checking any object. If the file is missing or malformed,
  it stops with `STOP: plan file cannot be read: <path>: <error>`.
- ABAPReach checks one ABAP snippet for all planned rows without running it. Every planned row
  stores the same hash of the snippet.
- Before running the snippet, the delete reads the same tables again for each row.
  If any read fails or the check rejects a row for another reason, every row is `REJECTED` with:
  `the check before the run failed for <KIND> <NAME>: <reason>; nothing ran`
  If a row is no longer eligible for removal or any row's hash differs from the new snippet's
  hash, every row is `REJECTED` with `Plan changed since simulate; simulate again`. Neither case
  runs the snippet. In both the simulate and the delete, the batch stays on its backend after the
  first read. A failed ADT HTTP read does not trigger a retry of the batch over RFC.
- ABAPReach runs one snippet per batch in a temporary class in `$TMP`, as with `run SNIPPET`.
  It sends the classrun POST once. Over ADT HTTP, a CSRF-token refusal is the exception: the
  transport fetches a fresh token and resends the same request once. Any other lost or broken
  reply does not trigger a resend. The ADT HTTP classrun POST has a 600-second limit. The RFC
  library has no call timeout, so the command waits for SAP. If the run is refused before the
  snippet starts, every row is `REJECTED` with the run's reason.
- After the run, ABAPReach opens a new session. For `CLAS` it reads `TADIR`, `SEOCLASS`, `REPOSRC`
  and `TRDIR`; for `PROG` it reads `TADIR`, `REPOSRC` and `TRDIR`. It stops at the first read failure.
  A row prints any `REMOVED` or `NOT_REMOVED` messages before its status. For example,
  `REMOVED <name>: inactive version` and `REMOVED <name>: TADIR entry` report those steps separately.
  - For an include whose `RS_DELETE_PROGRAM` call reports `sy-subrc 2`, the fallback
    `DELETE REPORT ... STATE 'I'` decides what prints: when it succeeds, only
    `REMOVED <include>: inactive version` is printed; when it fails too, the
    `NOT_REMOVED <include>: RS_DELETE_PROGRAM sy-subrc 2 ...` line is printed first, then the
    `NOT_REMOVED <include>: DELETE REPORT STATE I sy-subrc ...` line.
  - For a complete program, the snippet prints one of these lines:
    - `NOT_REMOVED <NAME>: ENQUEUE_ESRDIRE sy-subrc <n>` if the lock fails.
    - `REMOVED <NAME>` if `RS_DELETE_PROGRAM` succeeds.
    - `NOT_REMOVED <NAME>: RS_DELETE_PROGRAM sy-subrc <n> message <id> <number>` if the call fails.

  These lines do not show whether anything is left. The read after the run determines the row status.
  A lost or timed-out reply after sending the POST gives `RUN_UNKNOWN`. If the run ended
  `RUN_FAILED` or `RUN_UNKNOWN`, ABAPReach adds this warning to each row it reports from the read:
  `W: the snippet run ended <verdict>; the answer comes from the read after the run`
  - `DELETED`: the read found no remnants.
  - `HALF_DELETED`: the error names what is left. If only a `TADIR` entry remains outside `$TMP`,
    remove it in SE03 (Change Object Directory Entries) or ask your SAP administrator.
  - `PARTIAL`: the read failed or a program still has a `TRDIR` row. A failed read gives:
    `status unknown: the read after the run failed for <KIND> <NAME>: <reason>; the run verdict was <verdict>; the batch members were <list>`
    If the program still has a `TRDIR` row, the message is:
    `status unknown: PROG <NAME> is still there after the run: <parts>`
    ABAPReach stops the batch and marks later rows `SKIPPED` without reporting their outcomes.
    It sent the snippet for the whole batch, so those rows may already have changed. Inspect
    them in SAP and simulate again to see what is left.
- The snippet commits each removal step separately. If the process stops during the run, some
  remnants may already be gone. A temporary class may also be left in `$TMP`; see
  [runner cleanup](#ddic-and-tran). After a crash or `PARTIAL`, inspect SAP and simulate again
  with `--remains` to see what is left. Do not reuse the old plan.
- No batch lock prevents two commands from passing the checks and running against the same
  objects. Run one `--remains` batch per system at a time.

Over MCP, `abap_delete_simulate` and `abap_delete` take the boolean `remains` for the same cleanup.
See [MCP tools](mcp.md#tools) for tokens, confirmation, the refusal under `run: off`, and time limits.

## DDIC and TRAN

This section covers data elements (`DTEL`), domains (`DOMA`), tables (`TABL`: transparent tables
and structures), table types (`TTYP`), transaction codes (`TRAN`) and text pools (`TEXT`).
[Eligible RFC reads and `TRAN` data previews](getting-started.md#ddic-objects-and-transaction-codes)
can run without a class. On 7.50 and 7.40, `read` needs the temporary class for DDIC and `TEXT`
reads. Without `--runner` on those releases, `export` skips these entries and `drift` reports
`UNCHECKED` for those still in SAP and on disk. See
[Export a package](getting-started.md#export-a-package) for the RFC read limits.

**Footprint.** Deploy, create, delete and their simulations use a temporary class in `$TMP`.
A read that succeeds without a class prints no `RUNNER:` line. When ABAPReach uses a class, it
creates and removes the class's `TADIR` entry without recording it on a transport request.
A deploy makes two runs: run 1 shows the
diff and the live hash, run 2 writes. The CLI runs both in one class (see below); MCP creates and
deletes a class for each run. Each result that uses the class prints a `RUNNER:` line with the
class name and the transport. If cleanup cannot confirm that the class and its directory entry
are gone, the result carries `RUNNER_LEFTOVER` with the class name and exits 1. If cleanup finds the class gone but its
`TADIR` entry still present, ABAPReach checks `REPOSRC` for the class-pool includes (the class's
source programs). The output depends on what the checks find:

- **Class still present or cleanup unconfirmed.** The text prints both `abapreach delete` commands
  if the class still exists or cleanup could not check the class or its directory entry.
- **Directory entry only.** The text still prints both commands, but they do not remove a directory
  entry on its own. The hint says:
  `hint: only the object directory entry (TADIR) is left; remove it in SE03 (Change Object Directory Entries) or SE80`
- **Half-deleted class, include list complete.** The text prints the two `--remains` commands and
  a hint that lists up to eight include names:

  ```text
  abapreach delete --simulate CLAS:<NAME> --remains --plan <FILE> --conn <ID>
  abapreach delete CLAS:<NAME> --remains --plan <FILE> --conn <ID>
  ```

  `hint: the class is half-deleted: its object directory entry (TADIR) and <count> class-pool includes remain<list>; the two commands remove the class-pool includes`

  For a connection `id` that starts with `-`, the commands print `--conn=<id>` with the full
  connection ID after the `=`. The commands can remove the listed includes and the `$TMP`
  directory entry, so the row can end `DELETED`. See
  [class remains cleanup](#remove-the-remains-of-a-half-deleted-class).
  The warning is `W: runner cleanup proof: <n> class-pool includes remain without the class`.
- **Half-deleted class, row limit reached.** The count in the hint is `<n> or more`. The text
  prints no delete command, because `delete CLAS:<NAME> --remains` refuses an include list that
  reached the row limit. The hint is:
  `hint: the class is half-deleted: its object directory entry (TADIR) and <n> or more class-pool includes remain<list>; ABAPReach cannot remove a half-deleted class yet; ask your SAP administrator to remove them`
  The warning is
  `W: runner cleanup proof: class-pool includes remain without the class (row limit 100 reached, <n> names seen)`.
- **Includes unknown.** If the include check cannot tell what remains, the text prints no delete
  command. The warning `W: runner cleanup proof failed: <reason>` gives the `REPOSRC` error.
  The hint says:
  `hint: the object directory entry (TADIR) remains and whether class-pool includes remain is unknown (<reason>); remove the entry in SE03 (Change Object Directory Entries) or SE80, or ask your SAP administrator`

**One class for a command (0.18.4).** The CLI shares one temporary class where one command makes
several runs: a `deploy` uses one class for both runs, and a `delete` or `delete --simulate` batch
with two or more DDIC or `TRAN` rows uses one class for all of its runs. The first run creates the
class, each later run rewrites and activates it under the same name, unless a retry replaced the
class (see the [runner retries in Behavior differences](behavior-differences.md#sap-740-runner-creation)),
and the end of the command removes it and proves it gone. If a retry replaces the class, the
command removes the replacement class at its end. The exception is a retired class (see
"Uncertain run"), which the command never removes. A class-based `read`, `create`, a standalone
deploy simulation, a delete of one DDIC or `TRAN` row and each MCP run that needs a class use a
separate class per run. What a shared class prints:

- **Name before create.** The command prints this line on stderr before the create request, so a
  process that is killed still leaves a name to look for:
  `I: creating the temporary runner class <NAME> for this command; the end of the command removes it or names it as left, and a process that is killed can leave it in SAP, where abapreach doctor may list it`
- **`RUNNER:` tail.** The line reads `RUNNER: <NAME> (temporary, $TMP, post via <http|sadt>, <tail>)`.
  The tail says what that run did with the class. It does not say how the command ends:
  - `kept for the command, removed at its end`: a run in a shared class, including the last run.
    The command removes the class when it ends, and that removal can fail. The kept lines already
    printed stay as they are, and the leftover report (see "Leftover reports") names the class.
  - `removed after the run`: the run removed the class itself.
  - `left in SAP`: the run could not remove the class or prove it gone. The class, only its
    directory (`TADIR`) entry, or a cleanup that could not be checked can remain. The
    `RUNNER_LEFTOVER` report names the class and says which.
  - `retired, left in SAP`: the run is retired (see "Uncertain run"), so the command does not
    touch the class.
- **Uncertain run.** A lost classrun reply, an unusable reply such as HTTP 5xx, or an
  [ABAP authorization error after sending the POST over RFC](#runner-authorization) leaves the
  run's status unknown. The class may have run or may still be running. ABAPReach sends nothing
  more to the class, never removes it, and reports it as `RUNNER_LEFTOVER` with the hint
  `hint: the classrun of this class may still be in progress; delete the class only after that run has ended`
  and no delete command. The `RUNNER:` line of that run ends with `retired, left in SAP`.
- <a name="leftover-reports"></a>**Leftover reports.** A class that stays is `RUNNER_LEFTOVER`,
  as above. The command exits 1, also when the write succeeded. A signal still gives 130.
  The printed status does not change.
- **When the reports print.** The command prints every report on stderr as soon as it closes the
  class, in the order the classes were left. The `I:` line that named the class was printed
  before the create request, so it comes first. The other stderr lines of the command are held
  until the result is printed: the `W:` notes of the runner and the `STOP:` line (the `W:` lines
  of a delete row are on stdout). The reports are not held, because a signal that arrives after
  the command ends its write guard ends the process before the result is printed, so a report that
  waited for the result could be lost. A class from the `READ` run of a reconciliation is
  reported after the class of the run before it.

If a run dumps on the server, the short dump stays in transaction `ST22`. The result reports the
failure. Read the dump in `ST22` before any retry. The rc.6 access path comparison counted no new dump on
either system; the release matrix does not read `ST22`.

**Modifiable system (SE06).** Creating the temporary class changes the repository. A read that
succeeds without a class skips the repository preflight. When a command needs a class and the
system change option forbids repository changes, the preflight stops with exit 2 before creating
it, with the message
`<operation> <TYPE> needs a temporary class; repository changes are not allowed on <system>/<client> (<reason>)`.
The reason is the SE06 setting or the client setting. Client restrictions such as `CCNOCLIIND`
and productive clients are refused the same way. `doctor` prints the preflight result for each
connection. Ask the system owner before you run these types on a productive system: the temporary
class is a repository change, and an audit can see it.

<a name="runner-authorization"></a>**Authorization.** The run uses the authorization of the logged-on user; nothing is escalated.
The prerequisites are:

- `S_DEVELOP` for `CLAS` in `$TMP`: create, change and activate of the temporary class;
- `S_ADT_RES` for the classrun URI;
- DDIC and CTS authorization for the target object.

An authorization refusal on class creation or activation is `REJECTED`, exit 1, with the SAP text
and the hint `the temporary runner class needs CLAS create/activate in $TMP and ADT classrun access`.
The same applies to HTTP 401 or 403 on the classrun POST, RFC logon or authorization failures
(codes 2 and 29), and authorization errors before the POST is sent. There is no fallback.

If a sent POST over RFC returns an ABAP error (RFC code 3, 4, 5 or 27) whose message contains
`authori` (ignoring case), the class may have run. ABAPReach treats the result as uncertain and
never resends the POST. `run` reports `RUN_UNKNOWN`. ABAPReach checks the result of a write the
same way it checks other uncertain runs. `doctor` checks that the handlers exist, not the
authorizations, and prints `authorization not probed`.
**Gap:** the rc.6 matrix ran as one user with full authorization. No restricted user was available,
so the authorization refusal is covered only by offline fixtures.

**Deploy.** Deploy of `DTEL`, `DOMA`, `TABL` and `TTYP` follows the sequence at the top of this guide:
simulate with `--base`, review the diff, then deploy. After activation the file is compared with the
active definition. The master language fields (`DTELMASTER`, `DOMMASTER`, `MASTERLANG`) do not fail
that check when the file leaves them empty; SAP fills them, and stderr shows
`W: active definition differs from the file (SAP canonical); run read again before the next edit`.

For `TABL` only, when that warning appears, stdout shows a unified diff from `file` to `active`
(if the diff is nonempty) and `active hash <hash>` before `ACTIVE`. ABAPReach adds neither if the
run returns no usable rows for the active definition or if their hash does not match the result
hash. An MCP deploy also leaves both out if those rows contain a configured secret.
Read the object again before the next edit, so the file holds the canonical form.

<a name="text-pool-deploy"></a>

**Text pool deploy (0.19.0).** Review the diff and `live hash` in a separate `--simulate`. The CLI
runs both deploy steps without pausing. Pass the reviewed hash as `--base`; ABAPReach checks it
after run 1 and again under the program lock. Use `--owner` if several objects share the name.
Only the write takes `--tr`; simulation refuses it. For a transportable package, the runner
records the pool with object class `ABAP` and the program as the key, then checks `E071` after the
insert for `LIMU REPT` of the program or `R3TR` of the owner. Other languages stay unchanged when
the write replaces the logon-language pool. Since no live check has measured an empty insert,
the CLI refuses it before connecting, with `STOP: XML file is empty` or
`STOP: the file has no text rows; use delete TEXT to remove the pool`.

The write prints `read-back hash <hash>` and `ACTIVE` only if the file hash and read-back hash each
contain exactly 64 hex digits and match ignoring case. If that proof fails, the CLI exits 1 and
prints this on stderr:

```text
ERROR: deploy TEXT <NAME>: the read-back text pool does not match the file (file hash <hash>, read-back hash <hash>); check with read before retrying
```

If class cleanup fails after a verified write, `ACTIVE` still prints, with exit 1 and a
`RUNNER_LEFTOVER` report. A rejection in run 2 does not prove nothing was written: the request
check follows `INSERT TEXTPOOL`. Before retrying, read the pool with `read TEXT` into a new file.
Match the deploy's `backend:` line with `--backend rfc` or `--backend adt`; an RFC-only entry needs
no flag. If the write reply is lost, the CLI exits 1 without resending or reconciling the write:

```text
PARTIAL: reconciliation incomplete; the reply of the write was lost and a text pool cannot be settled; check with read before retrying
```

See [Deploy a text pool](getting-started.md#deploy-a-text-pool) for the commands and recovery steps.

**Gap:** Offline runner and client fixtures cover the write on both backends. No live SAP run has
exercised the write yet. The following are to be covered by the release checks on ADT HTTP, RFC-GUI
and RFC-SDK: writes for a program, a class and a function group on a test request, the `LIMU REPT`
request entry, a write in `$TMP`, a changed base and an ambiguous owner. The checks also cover what
SAP does with an empty `INSERT TEXTPOOL`, which informs whether the refusal stays in later releases.
They cover killing the CLI before the POST, during run 2 and after the reply, then checking the
pool with `read TEXT`, the request entries and `doctor`. A killed CLI cannot print
`RUNNER_LEFTOVER`, and SAP may still commit the write.

**Conversion.** The verdict is the one SAP activation takes (`DD_DECIDE`), printed as a
`CONVERSION` line in the simulate output. A change SAP applies directly, such as a new field, is
activated. A change that needs an SE14 conversion is refused before anything is written, for example
a shorter field or a changed type on a table that holds rows, and also removing a field, even from an
empty table (rc.6 path comparison). Changing the table class (`TABCLASS`) is refused. A data element change that
reaches a transparent table prints a `WHERE-USED` line in the simulate output.

**Create.** `create` of a DDIC object needs the XML as `FILE`. `create TRAN` needs `--prog <REPORT>`.
A name that exists is `CREATE: REJECTED`. A failed activation after the create is `CREATE: INACTIVE`
(exit 1): the object exists and is inactive. A failed insert of a transaction code removes the
`TADIR` row it wrote; if that cleanup fails, the result is `CREATE: PARTIAL` (exit 1) and names the
left-behind `TADIR` entry; this path has offline evidence only (see
[Fixture-only cases](getting-started.md#fixture-only-cases)). For an uncertain create, see
[Lost create and delete replies](#lost-create-and-delete-replies).

**Delete.** A batch runs in this order: `TRAN`, `TTYP`, `TABL`, `DTEL`, `DOMA`. Before any delete, the
simulate checks that the object is not in use, that a table holds no rows, and that the plan is still
the same at execute time. Each refusal is `REJECTED` and the batch continues with the next object. An
object locked in your own transport request follows that request; an object in another user's request
is rejected. A transportable object needs `--tr`.

**Limits.** The file size limit is 256 KiB. `TABL` writes cover transparent tables and structures only.

## Message classes

### Before deploy

Start with [the XML from `read MSAG`](getting-started.md#read-a-message-class) and keep its hash.
Deploy deletes any message number you leave out of the file, along with its translations.
Changing a message text leaves its translations in place.

`deploy --simulate` compares the file with the live class and reads `T100`, `T100U` and `DOKIL`
to check translations, self-explanatory flags and long texts. It prints the proposed changes and
warns about affected long texts. It refuses a plan that would remove another object's documentation.
The simulation creates no temporary class and writes nothing in SAP. Use the live hash as `--base`
to check that the class has not changed. On the CLI, `--base` also prevents a backend switch, and
`--tr` is accepted only on the real deploy. See the [MCP rules](mcp.md#message-classes-msag) for
how a token binds the hash, backend and request.

The real deploy locks the class, reads it again and stops if the hash, plan or findings differ
from the initial comparison. If the lock names a transport request, the deploy uses it and any
`--tr` must match it. If there is no request on the lock for a transportable class, supply `--tr`.
A local class refuses `--tr`.

### What deploy writes and verifies

Changes are live as soon as SAP writes them. There is no activation step, and ABAPReach writes no
translated texts. One ADT PUT writes the changes, except for changed message texts whose
self-explanatory flag or long text the PUT would damage. ABAPReach writes those texts first through
a temporary class in `$TMP`, then sends the PUT if changes remain. The system must allow repository
changes, and the SAP user needs developer authorization for the temporary class, as for
[DDIC and TRAN](#ddic-and-tran). ABAPReach tries to remove the class after use and reports any
leftover. If the temporary class does not finish its writes, ABAPReach sends no PUT.

A text that needs the temporary class cannot contain a tab, `U+007F` to `U+009F`, `U+2028` or
`U+2029`. Simulate reports such a text as `REJECTED:` and deploy stops before writing anything.

After writing, ABAPReach reads the class back. If it used a transport request, it checks that SAP
recorded the class or the changes in the request or one of its tasks. It does not retry an
uncertain write.

| Result | Meaning |
| :--- | :--- |
| `ACTIVE` | SAP confirmed the write and the class matches the file. Check the exit code for items ABAPReach could not verify or clean up. |
| `ACTIVE (reconciled)` | SAP did not confirm the write, but the class matches the file. The exit code is 1. Check with `read` before retrying. |
| `PARTIAL` | The result differs from the intended change, the transport entry is missing, or the class could not be read back. Check the report and SAP state before retrying. |
| `REJECTED` | The plan or write was refused, or the class was read back unchanged after an unsuccessful write. |

A deploy exits 0 for `no changes` or a verified `ACTIVE` with cleanup complete. An unchecked
item, failed unlock or temporary class left in SAP gives exit 1, even when the class is active.

### What create writes and verifies

[`create MSAG`](getting-started.md#create-an-empty-message-class) sends one ADT POST for an empty
class and reads the result back. It does not repeat a POST that may have reached SAP.

- `CREATE: ACTIVE`: SAP confirms the create and the class matches.
- `CREATE: PARTIAL`: The class differs from what was requested, exists after a lost reply or HTTP
  5xx response, or could not be read back. A missing class entry in the transport request and its
  tasks also gives this result if you supplied `--tr`.
- `CREATE: REJECTED`: The create was rejected, for example because the class already existed.
  ABAPReach also reports this if it does not find the class at read-back, even after a lost reply
  or HTTP 5xx response. If the class was not found, check SAP before repeating the command.

If ABAPReach cannot check the transport entry, it prints a `W:` line and exits 1.

### What delete writes and verifies

[`delete MSAG:<NAME>`](getting-started.md#delete-a-message-class) takes effect immediately, with no
activation or restore step. The CLI and MCP accept several message classes in one batch, but stop
before connecting if any row is of another type.

A simulation reads each class in its master language without creating a temporary class. The CLI
saves the plan to `--plan <FILE>`. For each class, the report shows the package, author, request and
message count. It includes `W: translations of every message are deleted with the class` and this
line for each message with a long text:

```text
W: <number>: deleted, it has a long text: release 758 removes it, 740 keeps the rows
```

If a message number carries another object's documentation, ABAPReach rejects the whole row and
removes nothing. An unreadable long-text table also rejects the row. A missing class is `NOT_FOUND`.
The class where-used report includes `W: a class where-used may not list every message use`.
`WHERE-USED: unavailable (...)` does not reject the row. The delete does not repeat the search.

The plan hash covers the master-language XML, package, author, request and long-text rows. It
excludes translations and where-used results. During the delete, ABAPReach locks the class and
reads it again. If the hash has changed, it rejects the row before sending the DELETE.

A simulation ignores `--tr` for packages whose names start with `$` and prints a `W:` line.
For other packages, a simulation without `--tr` says that the lock will decide the request at
execution. During the delete:

- For a `$` package, SAP must confirm a local lock with no request. ABAPReach ignores `--tr`.
- For another package, if SAP reports a local lock with no request, omit `--tr` or the row is
  `REJECTED`. Without `--tr`, ABAPReach prints `W: SAP reports the object as local; no transport request records the delete`.
  If the package and lock reply otherwise disagree about whether the object is local, ABAPReach
  rejects the row.
- For a transportable class, ABAPReach uses the request from the lock, or `--tr` if the lock names
  none. A different `--tr`, or no request from either, is `REJECTED`. Before sending the DELETE,
  ABAPReach checks that the request is a modifiable workbench request that you own or in which you
  own a modifiable task.

After an HTTP 2xx reply, ABAPReach reads the class in a new session. If it is gone and was
transportable, ABAPReach also checks the request. A delete counts as recorded if the request or
its tasks contain `R3TR MSAG <CLASS>` or together contain `LIMU MESS` entries for every message in
the class. An empty class requires `R3TR MSAG <CLASS>`. The check shows that the entries are present;
entries from earlier edits count too, so it does not prove that this delete added them.

| Row status | When | CLI exit for the batch |
| :--- | :--- | :---: |
| `DELETED` | The class is gone and, if transportable, the request records the delete. | 0 if every row succeeds |
| `DELETED` with a `W:` line about the request | The class is gone, but ABAPReach could not check the request. | 1 |
| `DELETED (reconciled)` | ABAPReach sent the DELETE and got no reply or HTTP 5xx, and a new session finds the class gone. | 1 |
| `PARTIAL` | The class is still there, the read-back failed, or the request does not record the delete. | 1 |
| `NOT_FOUND`, `REJECTED` | The class was not found or the row was refused. | 1 |

If the request lacks entries, the row gives one of these reasons:

```text
not recorded in the request <request> (neither R3TR MSAG <CLASS> nor LIMU MESS for <numbers>); check the request before releasing it
not recorded in the request <request> (no R3TR MSAG <CLASS>); check the request before releasing it
```

After `DELETED (reconciled)` for a transportable class, a missing entry or a failed request check
adds a `W:` line without changing the status. ABAPReach never resends the DELETE. `PARTIAL`,
`DELETED (reconciled)` and `DELETED` with an unchecked request stop the batch; later rows are
`SKIPPED`. `REJECTED` and `NOT_FOUND` do not stop the batch. Ctrl-C during a CLI delete exits 130.

## Run

`run` is not a dry run. A class that `run CLAS` executes, a report that `run PROG` submits and a
snippet that `run SNIPPET` runs write to the database, send mail or call other systems exactly as
they do when Eclipse or SA38 starts them; the run request ends a dialog step, so the database
commits, and ABAPReach has no rollback for what the code committed itself (and none for the data a
report wrote and did not commit: it is committed with the end of the dialog step, as in SA38).
Only `--simulate` is free of effects: it reads the class or report (package, author, active source
hash, `SUBC`), the snippet hash and the client role, and writes the plan file. Use it first, and read
the output before the real run.

Safeguards, in the order they apply:

- Name rule: `Z` and `Y` names only, unless the CLI is given `--allow-standard`. A snippet has no
  name; MCP needs the exact report name on `mcp_run_allow` and `mcp_run_snippet: on` for a snippet.
- Productive client: `T000-CCCATEGORY = 'P'` refuses every `run`, simulate included; an unreadable
  client role refuses too. The runner modes check it again inside the class.
- Plan file: the run needs the file its simulate wrote under the default policy `run: plan`, and
  stops when the arguments (name, parameters, variant, ALV options, snippet text), the source hash,
  `SUBC` or the package differ from it. The class also compares the active source hash of a report
  with the plan right before `SUBMIT`.
- Policy: `run: off` refuses `run`, `call` and [`job`](#background-jobs) on the CLI and their MCP
  tools. On the CLI it also refuses `delete --remains` and [`unlock`](getting-started.md#remove-your-own-locks),
  including their simulations. `direct` allows `run`, `call` and `job submit` on the CLI without
  a plan.
- The run request is sent once. A lost reply is `RUN_UNKNOWN`, never a second request.
- `run PROG` and `run SNIPPET` create a temporary runner class in `$TMP`, so a system or client that
  does not allow repository changes stops them with the reason before any request that changes
  something. The class is generated from constant code; no value of yours is in the code except the
  snippet, which is your own code. The scan of the runner class refuses `SUBMIT` in every template
  except the two exact statements of the `RUN_PROG` template.
- The payload names the logon user and an expiry time; a runner class that stays behind (a second
  Ctrl-C) refuses to run for another user or after the expiry (`run payload expired or foreign
  user`), so a later classrun request from Eclipse does nothing.

A runtime error in the code is `RUN_FAILED: runtime error`: the server rolls back what the code had
not committed. A report that sends a screen (`Screen output without connection to user`, English logon
language) is one, on ADT HTTP and on RFC; on 7.40 the RFC connection closes without that text and
the run reads `RUN_UNKNOWN`. A catchable exception that reaches the runner (a snippet) is `RUN_FAILED: exception
<class>: <text>`: ABAPReach rolls back the work since the last `COMMIT WORK`. In a submitted report
an unhandled exception is a runtime error. Anything else that cuts the reply short (HTTP 5xx from the
ICM, a timeout of `--timeout`, a dropped connection, a reply without a status line) is
`RUN_UNKNOWN`: the work process may still be running the code. The `--timeout` limit ends the wait
of the client only; it does not stop the code. A sent classrun POST that returns an
[ABAP authorization error over RFC](#runner-authorization) also gives `RUN_UNKNOWN`, even for
RFC runtime failure code 3.

`read_table_denied` and the other read policies do not apply inside a report or a snippet: the code
reads with the authorizations of the logon user.

## Call a function module

`call FUNC` makes one typed RFC call to a remote-enabled function module. It is not a dry run:
ABAPReach calls the one module and sends no commit or rollback. A called module can change the
system also with `write: off`.

- RFC only: `call` needs an RFC connection and the SAP RFC library, and has no `--backend`.
  `run: off` refuses every form, `--describe` included. A productive client, or a client role that
  cannot be read, is `REJECTED`. `--simulate` and the call need an active source.
- Any remote-enabled module, standard or custom. `read_table_denied` does not cover `call` or
  `abap_call`: `RFC_READ_TABLE` called this way can read a denied table. `RFC_ABAP_INSTALL_AND_RUN`,
  which runs ABAP source given as an argument, can be called. Over MCP both points apply to a
  module on `mcp_run_allow`.
- Plan: under the default `run: plan`, `--simulate` needs `--plan` and so does the call; with
  `run: direct`, `--plan` is optional and checked when given. The plan binds the connection, client,
  module, active source hash and the hash of the bytes of the `--args` file; any change, adding or
  dropping `--args` included, is a `STOP`.
- One call, never retried. A lost reply is `RUN_UNKNOWN`; check in SAP before calling again. A reply
  whose result cannot be read is an `ERROR` that says the module has run; do not call again to read
  it. `--rows` (1 to 100000, default 100; `rows` in MCP) applies to each result table and the JSON
  is held to 1 MiB by dropping rows, each cut with a `W:` line. A result that holds a configured
  secret is `REJECTED`, nothing of it is shown, and the module has run.
- Question: with `write: off`, every real call asks on the terminal, for every module and under
  `run: plan` and `run: direct`; no flag skips it. Without a terminal it is a `STOP` before any
  request. Only `y` or `yes` counts; after a yes the source and plan are checked again. `--describe`
  and `--simulate` do not ask, and `write: on` does not ask.
- MCP: `abap_call` is listed when `mcp_run: confirm` and `run` is not `off`; every module needs its
  exact `FUNC:NAME` on `mcp_run_allow`. Every real call shows a form with every argument and asks
  the human to type the module name; no setting waives it, and a client that cannot answer a form is
  refused before any request. `describe` and `simulate` ask nobody. Simulate and call refuse a text
  over 6000 characters, control or invisible characters, and a configured secret; nothing is cut or
  cleaned, and nothing is called. After the yes the source is read again. `abap_call` takes the
  single in-flight slot; the RFC call has no timeout or cancel.
- Upgrade: every connection with an RFC connection whose `run` is `plan` (the default) or `direct`
  gains `call`, `write: off` connections included (there with the question). `run: off` refuses it.

## Background jobs

After checking the report and its selection arguments, ABAPReach logs on to XMI (XBP 3.0), opens
one job as the logon user, adds one ABAP step, closes the job, asks SAP to start it as soon as
possible, and logs off after a successful start request. ABAPReach never retries these calls or
deletes a job. A failure after the job opens leaves the job in SAP.

`SUBMITTED job <JOBNAME> <JOBCOUNT>` and exit 0 mean SAP accepted the start request. They do not
say whether the report ran or how it ended. A successful submit leaves the job, its spool request
and an XMI log entry in SAP. With selection parameters there is also a temporary variant. When
SAP returns the variant name, ABAPReach prints `W: temporary variant <name> stays in SAP`. If the
step call returned an RFC error after sending, or gave no variant name, ABAPReach prints
`W: a temporary variant may stay in SAP`.

These submit failures exit 1:

| Result | Meaning |
| :--- | :--- |
| `ERROR: <why>` | A failure before the job calls, for example a failed logon or fact read. |
| `ERROR: job submit: <why>` | A job call failed before ABAPReach obtained a job count. If the open may have run, ABAPReach also prints `W: job <JOBNAME> may have been opened`. A lost reply to the open prints `RUN_UNKNOWN` instead of `ERROR`, with the same warning. |
| `PARTIAL: job <JOBNAME> <JOBCOUNT> stays in SAP, not started: <why>` | SAP opened the job, but it was not started. |
| `PARTIAL: job <JOBNAME> <JOBCOUNT> stays in SAP; whether it started is unknown` | The reply to the start request was lost or unusable. Check the job in SAP (transaction `SM37`) before submitting again. |

Check `SM37` before retrying if the job may have been opened and you have no job count. See
[Background jobs](getting-started.md#background-jobs) for the commands to read the status, log and
spool when you have the count.

## Remove own locks

See [Remove your own locks](getting-started.md#remove-your-own-locks) for the CLI commands and
row statuses. In SAP, the run reads the logon user's locks again. It asks SAP to remove only
entries that match a plan row in all ten fields: `GNAME`, `GARG`, `GMODE`, `GUSR`, `GUSRVB`,
`GOBJ`, `GCLIENT`, `GUNAME`, `GTDATE` and `GTTIME`. An entry outside the plan or a lock taken
again with a later timestamp is left alone. The run then reads the entries once more.

The removal uses a temporary class in `$TMP`, like [`run SNIPPET`](#run). You need [authorization
for that class](#runner-authorization). The `RUNNER:` line on stderr names the class, the route for
the run request and what happened to the class. `RUNNER_LEFTOVER` means the class stayed behind
and normally means exit 1. Before changing anything, ABAPReach refuses a productive client or
one whose role it cannot read (`REJECTED`, exit 1), or a system that forbids repository changes
(`STOP`, exit 2). It prints the reason and, as with any run that did not start, no row lines.
`--simulate` does not check the client role or whether the system allows repository changes.

The run uses ADT HTTP when configured, or RFC SADT otherwise. If ABAPReach cannot reach ADT HTTP
before sending the request or the ADT session cannot keep state, it can switch to RFC SADT once,
provided RFC is configured and no temporary class is left behind:
`NOTE: ADT HTTP failed before anything was written; falling back to RFC SADT`.
Once ABAPReach sends the run request, it does not switch backends or send a second run request.

Every saved simulation, even one with `NO LOCKS`, and every run of a plan with rows, unless an
interrupt ends the process at once, prints this warning on stderr:

```text
W: the session or run that holds the lock may still be working and may still write; SAP does not tell it. The lock may also come from an editor you still have open.
```

See [Cancellation and SIGKILL](#cancellation-and-sigkill) for what was observed in one live check.

### Lost reply or missing confirmation

- If the reply was lost (`RUN_UNKNOWN`) or the run failed (`RUN_FAILED`), all rows print `UNKNOWN`
  and the exit is 1 without a Ctrl-C. The warning is
  `W: a lock removal is not rolled back; check with locks --name <NAME>`.
  The runner may also print `W: the work since the last COMMIT WORK was rolled back` for
  `RUN_FAILED`. That rollback does not restore a removed lock.
- If the first read in SAP fails, all rows print `UNKNOWN` and the warning is
  `W: the first read failed; nothing was removed; check with locks --name <NAME>`.
- If the run cannot confirm a row and neither of those cases applies, the warning is
  `W: check with locks --name <NAME>`.

To retry, run `abapreach locks --name <NAME> --conn <ID>` with the same name and connection, then
run `unlock --simulate` again to write a fresh plan.

### Ctrl-C during `unlock`

An interrupted `--simulate` removes nothing. During the removal, what Ctrl-C does depends on how
far the run has got:

- Before the temporary class run has its session, the first Ctrl-C can end the process at once
  with exit 130 and no `CANCELED:` line or lock-holder warning. Once the run has that session,
  it can report `CANCELED: interrupted before the classrun POST; nothing ran` and exit 130,
  even if it has not created the class yet. After a Ctrl-C, only that line confirms that
  nothing was removed. If in doubt, check with `locks --name <NAME>`.
- Once ABAPReach starts opening or logging on to the session for the run request, a Ctrl-C no
  longer prevents the run. With the request in flight, the first Ctrl-C waits for the reply, then
  ABAPReach prints the rows and cleans up. The exit is 130 unless SAP answered with a failure,
  which keeps exit 1. A lost reply (`RUN_UNKNOWN`) or an RFC runtime error (`RUN_FAILED`) after
  Ctrl-C exits 130, with all rows `UNKNOWN`.
- A second Ctrl-C while waiting leaves at once with exit 130. It prints `RUNNER_LEFTOVER` and no
  row lines. Check with `locks --name <NAME>` before making a new plan.

## Cancellation and SIGKILL

- A write cancelled while it runs ends at its safe point with exit 130: unlock and nothing
  further written. A cancel after the source PUT ends as
  `PARTIAL: the new source is saved inactive and nothing was activated`. Through MCP, the next
  tool result carries a `W:` line that ends with `check the object before retrying`.
- A cancel before the request starts sends nothing.
- In `job submit`, once the submission calls begin (including the selection screen read for the
  step), the first Ctrl-C prints
  `I: run in progress on the server; waiting for the reply (Ctrl-C again to leave)`.
  The submit continues and reports its result, with exit 130 in place of exit 0. A second Ctrl-C
  exits at once with 130 and prints `W: job <JOBNAME> may have been opened or started; check SM37`.
  For MCP, see [`abap_job` cancellation](mcp.md#cancellation).
- **Session logoff (0.15.0).** Every ADT HTTP stateful session ends with a logoff
  (`GET /sap/public/bc/icf/logoff`) on every exit path: success, error and interrupt. This releases the
  enqueue locks that 0.14.0 left in SM12. A failed logoff prints `W: session close failed: <reason>`;
  the status and exit code stay as they were, and the logoff is not retried. A call that never opened
  a session sends no logoff. RFC SADT is unchanged.
- SIGKILL cannot be caught. A write killed while it holds an ADT lock can leave that lock on the
  object. Check `SM12` before retrying. On SAP_BASIS 758, you can [remove your own lock with
  `unlock`](#remove-own-locks). In one live check on 758 involving a program lock, the ADT client
  that held the lock got HTTP 423 on its next source write after the lock was removed.
  The lock holder may still be working or writing. In the same check, a killed ADT HTTP process
  left its lock behind for about 30 minutes. Other holders, such as an open SAP GUI editor, were
  not checked.

## Status and exit summary

| Result | Exit | Meaning |
| :--- | :---: | :--- |
| `ACTIVE`, `SIMULATED_OK`, `no changes`; `call` `--describe` lines or a result JSON | 0 | done |
| `CREATE: ACTIVE`, `CREATE_SIM: SIMULATED_OK` | 0 | created, or simulated without a write |
| `CREATE: TR <number>`, `WILL CREATE TR` | 0 | request confirmed by read-back, or simulated without a POST |
| `CREATE: UNKNOWN` | 1 | request outcome uncertain; check SAP before rerunning |
| `DELETED TR <number>` | 0 | SAP replied with HTTP 2xx and the request and its tasks are gone |
| `UNKNOWN TR <number>: ...; check SE09` | 1 | request deletion uncertain; check transaction `SE09` before retrying |
| `INACTIVE`, `REJECTED`, `PARTIAL` | 1 | inspect the SAP state |
| `CREATE: REJECTED`, `CREATE: PARTIAL` | 1 | inspect the SAP state; read before retrying |
| `INCLUDE_MISSING: ...` | 1 | the class include does not exist; nothing written |
| `NOT_FOUND: PROG <N> ...` | 1 | no program or include of that name; nothing written |
| `DELETED` (`MSAG`, request unchecked) | 1 | the class is gone; check the transport request before releasing it |
| `DELETED (reconciled)`, `PARTIAL` (delete) | 1 | inspect the SAP state; read before retrying |
| `ACTIVE (reconciled)` | 1 | file is active; verify with `read` |
| `STOP: ...` | 2 | input, configuration, or guard |
| interrupt (Ctrl-C, or SIGTERM or SIGHUP on Unix) | 130 | a deploy that holds the lock releases it first, and exits 1 if the release fails; an interrupt after the activation started reports the real result; SIGKILL is not caught; see [Cancellation and SIGKILL](#cancellation-and-sigkill) and [Trace files and interrupts](getting-started.md#trace-files-and-interrupts) |
| `run CLAS` reply; `run PROG` and `run SNIPPET`: CLI stderr ends in `RAN` | 0 | code ran and answered |
| `RUN_FAILED`, `RUN_UNKNOWN`; `call` `ERROR` | 1 | runtime error, exception, or lost reply; `run` also reports `RUN_UNKNOWN` if a sent POST returns an [ABAP authorization error over RFC](#runner-authorization). See [Run](#run) and [Call a function module](#call-a-function-module). |
| `SUBMITTED job <JOBNAME> <JOBCOUNT>` | 0 | start request accepted; see [Background jobs](#background-jobs) |
| `job` `ERROR`, `RUN_UNKNOWN`, `REJECTED` or `PARTIAL` | 1 | see [job outcomes](#background-jobs) before retrying |
| `SNIPPET_ERROR: line <n>: ...` | 2 | the snippet does not compile; nothing ran |
| `unlock --simulate`: entries or `NO LOCKS` followed by `plan -> <file>` | 0 or 1 | the plan was saved; check stderr for skipped rows (exit 1) |
| `unlock`: `NO LOCKS` or all rows `UNLOCKED` with a successful class run | 0 | empty plan or every planned removal confirmed |
| `unlock --simulate`: `ERROR` without `plan -> <file>` | 1 | the logon, lock read or plan save failed |
| `unlock`: `GONE_OR_CHANGED`, `STILL_LOCKED`, `UNKNOWN`, `REJECTED` or `RUNNER_LEFTOVER` | 1 without an interrupt | check the [row statuses](getting-started.md#remove-your-own-locks) and [recovery steps](#remove-own-locks) |
| `unlock`: `STOP` | 2 | see [policy and plan checks](getting-started.md#remove-your-own-locks) |
| `unlock`: interrupt | 130 | see [Ctrl-C during `unlock`](#ctrl-c-during-unlock) for exceptions |

Exit code 3 is not used by this release.

The final backend and guard report appears in deploy output. `read` reports
line count and hash, not a backend/guard report. `doctor` has its own exit
meaning: 0 only when all its probes pass, 1 otherwise.
