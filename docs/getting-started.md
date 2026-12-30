# Getting started

ABAPReach is a CLI for reading and deploying the active source of **ABAP programs** (`PROG`),
function modules (`FUNC`), classes (`CLAS`) and interfaces (`INTF`), and for creating function
groups, function modules, classes and interfaces. It runs on macOS arm64, Windows x64, Linux x64
and Linux arm64; see [Platforms and release binaries](#platforms-and-release-binaries) and the
[Tested environment](#tested-environment) for what was tested. You need a Rust toolchain that
supports edition 2024, an SAP user allowed to access the relevant ADT or RFC
services, and a reachable SAP system. Deploy also needs the SAP-side permissions
and transport state required for the target program. Check those with your SAP
administrator if a probe or deploy is refused.

## Build from source

From the repository root:

```sh
cargo build --release
./target/release/abapreach --version
./target/release/abapreach --help
```

The binary is `target/release/abapreach`. No SAP library is linked or bundled at
build time. The RFC backend needs a compatible SAP NetWeaver RFC library at run
time; ADT HTTP does not.

To replace an installed binary on macOS with a new build, see the update note under
[Release files](#release-files).

## Platforms and release binaries

The release targets and the paths each one offers. Test status for each cell is in
[Tested environment](#tested-environment).

| Target | ADT HTTP | RFC, SAP GUI library | RFC, NW RFC SDK |
| :--- | :--- | :--- | :--- |
| macOS arm64 | yes | yes (SAP GUI for Java) | yes |
| Windows x64 | yes | yes (SAP GUI for Windows, 64-bit) | yes |
| Linux x64 | yes | yes (SAP GUI for Java) | yes |
| Linux arm64 | yes | not available: SAP GUI for Java for Linux is built for x86_64 only | yes |

The Windows binary is x64. Windows on ARM runs it under x64 emulation together with
SAP GUI.

### Release files

Each release lists one archive per target, named `abapreach-<version>-<target>`:
a `.zip` for Windows and a `.tar.gz` for macOS and Linux. The archive holds three
entries: the executable (`abapreach`, or `abapreach.exe` on Windows), `LICENSE` (MIT)
and `THIRD-PARTY-NOTICES` (the licenses of the bundled open source components).
`<target>` is one of
`aarch64-apple-darwin` (macOS arm64), `x86_64-pc-windows-msvc` (Windows x64),
`x86_64-unknown-linux-gnu` (Linux x64) and `aarch64-unknown-linux-gnu` (Linux arm64).
Each archive has a SHA256 value on the release page and in a `.sha256` file next to
it. Check it before you run the binary:

```sh
shasum -a 256 abapreach-<version>-<target>.tar.gz
```

```sh
sha256sum abapreach-<version>-<target>.tar.gz
```

```text
certutil -hashfile abapreach-<version>-<target>.zip SHA256
```

- **Windows x64:** the binary links the C runtime statically, so no Visual C++
  redistributable is needed. The binary is not code-signed yet, so Windows
  SmartScreen can block or warn on the first start. Run it only from a release you
  checked against the SHA256 value.
- **macOS:** a file downloaded from a browser carries the quarantine attribute, which
  Gatekeeper checks. If the binary is blocked, remove the attribute:

  ```sh
  xattr -d com.apple.quarantine /path/to/abapreach
  ```

- **macOS, update:** replace the binary; do not overwrite it in place. Writing new bytes
  into the existing file, for example with `cp` onto the old path or with a download
  written over it, can make macOS kill the binary at every start. `abapreach --version`
  then exits with code 137, the crash report says `SIGKILL (Code Signature Invalid)`, and
  an MCP client fails to connect to the server. Copy the new file to a fresh temporary
  file in the same directory as the old one, then rename it over the old one:

  ```sh
  tmp=$(mktemp /path/to/abapreach.XXXXXX) &&
    cp /path/to/new/abapreach "$tmp" && chmod 755 "$tmp" &&
    mv -f "$tmp" /path/to/abapreach
  ```

  Each step runs only when the one before it worked, so a failed copy leaves the installed
  binary as it was. If a step fails, remove the leftover temporary file (`rm -f "$tmp"`).
  In [issue #36](https://github.com/mfh7/abapreach/issues/36), a binary that macOS killed this way
  started again after this replacement.

- **Linux:** the release binary needs glibc 2.28 or newer. It is built against glibc
  2.28. musl-based systems are not supported, because the SAP libraries need glibc.
  The `.tar.gz` keeps the executable bit. If the file is not executable after
  extraction, run `chmod +x /path/to/abapreach`. On a headless system, install the
  `ca-certificates` package; without it HTTPS connections fail certificate checks
  (see [TLS settings](#tls-settings)).

### RFC library lookup

Without an override, the loader tries these candidates in order and uses the first one
whose architecture matches the binary and that loads: SAP GUI library first, then the
NW RFC SDK library. A discovered candidate that fails moves on to the next one.

| Target | SAP GUI library (family `SAP GUI`) | NW RFC SDK library (family `NW RFC SDK`) |
| :--- | :--- | :--- |
| Windows x64 | `%ProgramFiles%\SAP\FrontEnd\SAPGUI\sapnwrfccm.dll` (64-bit install only) | `sapnwrfc.dll` in `lib` under `%SAPNWRFC_HOME%`, `%USERPROFILE%\sap\nwrfcsdk`, then `%ProgramFiles%\SAP\nwrfcsdk`; this SDK DLL needs the Microsoft Visual C++ 2015-2022 x64 Redistributable because it imports `MSVCP140.dll` and `VCRUNTIME140.dll` (the `abapreach.exe` binary itself does not) |
| macOS arm64 | `bin/unicode/libsapnwrfc.dylib`, then `bin/libsapnwrfccm.dylib`, inside each SAP GUI app bundle under `/Applications` (searched to four levels; the bundle with the highest version in its name is tried first) | `libsapnwrfc.dylib` in `lib` under `$SAPNWRFC_HOME`, `$HOME/sap/nwrfcsdk`, `/opt/sap/nwrfcsdk`, then `/usr/local/sap/nwrfcsdk` |
| Linux x64 | `bin/unicode/libsapnwrfc.so`, then `bin/libsapnwrfccm.so`, inside each root `$HOME/sapgui`, `/opt/sapgui`, then `/usr/local/sapgui`: first the root itself, then each versioned install folder directly below it (for example `SAPGUI8.10rev14`; the highest version, revision included, is tried first; a launcher-only `SAPGUI` folder is ignored) | `libsapnwrfc.so` in `lib` under `$SAPNWRFC_HOME`, `$HOME/sap/nwrfcsdk`, `/opt/sap/nwrfcsdk`, then `/usr/local/sap/nwrfcsdk` |
| Linux arm64 | Unsupported: SAP GUI for Java Linux is x86_64 only | `libsapnwrfc.so` in `lib` under `$SAPNWRFC_HOME`, `$HOME/sap/nwrfcsdk`, `/opt/sap/nwrfcsdk`, then `/usr/local/sap/nwrfcsdk` |

On Windows, a 32-bit SAP GUI under `Program Files (x86)` is skipped, because a 32-bit
library cannot load into this 64-bit binary; `doctor` prints the reason.

An explicit path always wins: set `ABAPREACH_RFC_LIBRARY` to the library file.
If that path cannot be loaded, ABAPReach stops and reports it. It does not try the
discovered candidates:

```text
could not load RFC library <path>: <reason>; an explicit path does not fall back to another candidate
```

When no candidate exists at all, the message is `RFC library not found; set ABAPREACH_RFC_LIBRARY`.
A library built for another architecture is refused before it is loaded, with
`architecture mismatch: the library is <found> but this binary is <expected>`, where
the labels are `x86-64`, `arm64`, `x86 (32-bit)` and `arm (32-bit)`.

On success, `doctor` prints the loaded library:

```text
RFC library: <path> version <version> architecture <architecture> family <SAP GUI or NW RFC SDK> source <explicit ABAPREACH_RFC_LIBRARY or discovered> chars <UTF-16 or single-byte>
```

On Linux, if an RFC library does not declare `$ORIGIN` in `RUNPATH` or `RPATH`, ABAPReach looks
in that library's own folder for one complete ICU set and maps it by absolute path in this order:
`libicudata*.so*`, `libicuuc*.so*`, then `libicui18n*.so*`. If several complete sets exist, it
uses the highest version. This is required for the NW RFC SDK, which opens ICU by bare SONAME at
run time; ABAPReach does not preload `libsapucum.so`. If no complete set is found, the candidate
still loads and doctor prints exactly `WARNING: RFC ICU libraries were not found beside the RFC
library; the NW RFC SDK may still find them through LD_LIBRARY_PATH.` Keep the SDK folder intact,
or set `LD_LIBRARY_PATH` to that folder so the SDK can find ICU itself. The parent process's
`LD_LIBRARY_PATH` is not changed.

On Windows, the loader searches the folder of the library for its static dependencies, but the NW
RFC SDK opens its ICU libraries later by bare name, and that folder is not on the search path. So
ABAPReach maps `icudt<N>.dll`, `icuuc<N>.dll`, then `icuin<N>.dll` (highest complete version, names
matched ignoring case) from the SDK folder by absolute path before it maps `sapnwrfc.dll`; a later
load by bare name finds the module that is already mapped. No `PATH` entry is needed. If no complete
set is found next to `sapnwrfc.dll`, the library still loads and doctor prints `WARNING: RFC ICU
libraries were not found beside the RFC library; the NW RFC SDK may still find them through PATH.`
Only a library named `sapnwrfc.dll` gets this treatment (and this line): the SAP GUI library
`sapnwrfccm.dll` needs no ICU, so nothing is mapped for it and it gets no such line.

The SAP GUI 8.00 for Windows library is a single-byte build: it reads every string as `char*`
instead of UTF-16. ABAPReach reads the width from the version text the library returns, passes
strings in that width, and prints it as `chars UTF-16` or `chars single-byte` on the library line.
Such a library accepts ASCII only in the request metadata (the URI, the headers, and the
connection parameters such as the password): a non-ASCII character there stops with `a single-byte
RFC library accepts ASCII only; the text contains other characters; use the NW RFC SDK library
(ABAPREACH_RFC_LIBRARY=...\sapnwrfc.dll) instead`. ABAP source is not affected: it travels as
XSTRING bytes, so non-ASCII source works through the single-byte library. The SDK library has no
limit on the metadata either.

SAP GUI for Java libraries declare `$ORIGIN`, so they are loaded without a preload step.

### Local credentials file permission

`connections.local.json` holds passwords. Keep it readable by your user only:

- **Unix and macOS:** no group or other permission bits, for example `chmod 600`.
  `doctor` prints `local credentials: user-only permission` for such a file. If the file
  is readable by group or other, `doctor` prints a `WARNING: local credentials are
  readable by group or other (mode ...)` line. The warning does not stop the command.
- **Windows:** `doctor` prints `local credentials: permission not checked; restrict the file
  to a user-only ACL`. Remove access for other accounts in the file's security settings
  yourself; ABAPReach does not check the ACL.

A missing file is reported as `local credentials: not present`.
If its metadata cannot be read on Unix, doctor prints a `WARNING: local credentials metadata
could not be read: ...` line. This is non-blocking and does not change doctor's exit status.

### Trace files and interrupts

The SAP library writes its trace file `dev_rfc.log` into the current directory unless
told otherwise. ABAPReach points it at the OS temporary directory: it sets `RFC_TRACE_DIR`
at startup, before any other thread exists, and calls `RfcSetTraceDir` when the library
exports it. On Windows it also writes the variable into the environment of the shared UCRT
(`ucrtbase.dll`): the SAP libraries read it through `getenv`, which does not see a variable set
only through the Win32 API, and a statically linked executable never fills that copy at start-up.
So the library's first call already logs to the temporary directory. A library without
`RfcSetTraceDir` relies on the environment variable alone. `doctor` records the outcome on the
line after the library line, one of:

```text
RFC trace directory: RfcSetTraceDir exported, set
RFC trace directory: RfcSetTraceDir not exported, environment only
RFC trace directory: RfcSetTraceDir exported, returned rc <rc>, environment only
RFC trace directory: RfcSetTraceDir exported, not called (the temp directory is not ASCII and the library uses single-byte characters), environment only
```

On Ctrl-C, ABAPReach normally exits with code 130. When a deploy holds the lock, the interrupt
is deferred: the deploy finishes its lock release, prints
`CANCELED: interrupted while the lock was held` (or `CANCELED: interrupted before the
activation` when the new source was already saved inactive), and exits with code 130. The
exit code is 130 only after the lock is released; if the release fails, the exit code is 1 and
the output says the lock may remain. An interrupt that arrives after the lock was released
and the activation has started does not stop the activation: the command reports the real
result (for example `ACTIVE`, exit code 0). On Unix, SIGTERM
and SIGHUP (for example a dropped SSH session) take the same path. On
Windows, CTRL_BREAK does too, but for CTRL_CLOSE, CTRL_LOGOFF and CTRL_SHUTDOWN the OS ends
the process as soon as the handler returns, so a lock may stay held in SAP. A `job submit` in
flight handles Ctrl-C [differently](deploy-safety.md#cancellation-and-sigkill).

### Runner trace

Set `ABAPREACH_RUNNER_TRACE=1` to see the time spent in each runner cycle (since 0.18.4). A CLI
command that uses a temporary class prints one summary line and a step line for each distinct
request of every cycle on stderr. An [RFC read of `TEXT` or a DDIC object](#ddic-objects-and-transaction-codes)
uses a class only if it falls back to one. The trace format is:

```text
RUNNER_TRACE: name=<class> backend=<adt-http|rfc-sadt> post=<sadt|http> end=<end> cycle_ms=<n> opens=<n> open_ms=<n> closes=<n> close_ms=<n> requests=<n> failed=<n> non2xx=<n> request_ms=<n> pauses=<n> pause_ms=<n>
RUNNER_TRACE_STEP: <METHOD> <path>[?<kept parameters>] count=<n> failed=<n> non2xx=<n> ms=<n>
```

- `name` is the last runner class name of the cycle, or `-` when none was generated. In a step line
  every runner class name is written as `<N>`.
- `end` is `posted`, `post-uncertain`, `rejected`, `stop`, `interrupted` or `not-started`.
- `cycle_ms` is the time of the whole cycle. `opens`, `closes` and `pauses` count the session
  opens, session closes and retry pauses, each with its total time in milliseconds. A session that
  fails to open counts as an open.
- `requests` and `request_ms` count the requests that the runner sends through its session, and
  add up their times. A CSRF token fetch and a logoff that the HTTP transport runs inside a request
  are not counted, and neither are the table reads and system information calls that go through
  the session.
- `failed` counts requests that met a transport error. `non2xx` counts replies with a status
  outside 200 to 299; such a reply is often the expected answer, for example HTTP 404 for a class
  that is gone, so the trace does not call it a failure.
- A step line stands for all requests with the same method, path and kept query parameters. It
  keeps only the `_action` and `version` query parameters, as `_action=<action>` and
  `version=<version>`, in the order of the request. Either one may be missing, and a request
  without both has no `?`. A lock and an unlock stay apart through `_action`.
- The lines hold the class name, the tokens above, the method and path of each request, and times
  and counts. They carry no payload, header, user, lock handle or class source.

Only the value `1` turns the trace on. Unset, empty or any other value leaves it off.

An MCP server traces too when it is started with the variable set, for example in the `env` of the
server in the client configuration (see [MCP server: Client setup](mcp.md#client-setup)). The lines
are then part of the notes of the result of each tool call that runs a runner cycle. The notes follow
the output in the text of the result, and they are also the `notes` field of its structured data. A
`plan_token` or the warnings of an earlier call can follow the notes in the text.

## Configure a connection

By default, ABAPReach reads `~/.config/abap-rfc/connections.json`. Set
`ABAP_CONNECTIONS` to use another path. A server needs an `rfc` block even when
you intend to use ADT HTTP; omit `host` and `port` together for an RFC-only
connection.

The connection ID names one client of one system: `<SID>_<client>`.

```text
A4H_001
 |   |
 |   +-- client: one of servers[].clients
 +------ SID: servers[].systemId, in upper case
```

`<SID>` is the `id` of the server when it has one, and `systemId` otherwise; see
[Two systems with the same SID](#two-systems-with-the-same-sid).

`--conn` accepts the SID in either case; `systemId` in the file must be upper case. An entry
that is not upper case, such as `dev` or `Dev`, stops the load at that entry. For example, the
CLI exits with code 2 and prints:

```text
STOP: /example/connections.json: systemId dev in servers[1] must be upper case
```

The `id` of each server, or its `systemId` when it has no `id`, must also be unique, so
ABAPReach stops loading the file at the second entry with the same one. Two servers with the
same SID need an `id`; see [Two systems with the same SID](#two-systems-with-the-same-sid).
For example:

```text
STOP: /example/connections.json: duplicate systemId DEV in servers[0] and servers[1]
```

The MCP server re-reads the file and returns the same `STOP:` message on the next call
that looks up a connection.

### Two systems with the same SID

Two landscapes can each have a system with the same SID. To keep both in one file, give one of
the servers an `id`. The `id` takes the place of `systemId` in the connection ID, in the
credential keys and in the SAProuter key. It also names the server in the MCP policies and in
the connection lists of the MCP tools. `systemId` stays the SID of the system:

```json
{
  "servers": [
    {
      "systemId": "S4D",
      "host": "s4d.example.com",
      "port": 443,
      "clients": ["100"],
      "rfc": {"ashost": "s4d.example.com", "sysnr": "00"}
    },
    {
      "systemId": "S4D",
      "id": "BSIM-S4D",
      "host": "s4d.bsim.example.com",
      "port": 443,
      "clients": ["100"],
      "rfc": {"ashost": "s4d.bsim.example.com", "sysnr": "00"}
    }
  ]
}
```

The second server is `--conn BSIM-S4D_100`, with the keys `BSIM-S4D_100_USER`,
`BSIM-S4D_100_PASS` and `BSIM-S4D_SAPROUTER`. An `id` is one or more upper-case letters,
digits, `_` and `-`; any other value stops the load. `"id": null` is the same as no `id`. The
`id` of each server, or its `systemId` when it has no `id`, must be unique, so an `"id": "S4D"`
next to the first server above stops the load:

```text
STOP: /example/connections.json: duplicate id or systemId S4D in servers[0] and servers[1]
```

A POSIX shell cannot export a key with `-`: zsh, sh and bash refuse the name in `export`. Put
the credentials of such a server in `connections.local.json`. Windows was not checked.

For an `id` that starts with `-`, use `--conn=-ALT_100`, because `--conn -ALT_100` reads as a
flag without its value. The cleanup commands ABAPReach prints use that form for such an ID.

Example `connections.json` for an ADT HTTP and RFC-capable system:

```json
{
  "servers": [
    {
      "systemId": "A4H",
      "host": "sap.example.com",
      "port": 443,
      "clients": ["001"],
      "rfc": {"ashost": "sap.example.com", "sysnr": "00"}
    }
  ]
}
```

For an RFC-only system, use the same server entry without `host` and `port`.

### Refuse writes on a connection

Set `write` to `off` under `policies` or `servers[].policies` to refuse repository writes on a
connection. The key takes `on` or `off`, and the default is `on`. A `servers[].policies` value
overrides the top-level value. Put the key only in those two policy blocks. A `write` key at the top
level of the file stops the load with `STOP: <path>: write: move it to policies.write`; directly in
a `servers[]` entry it stops the load with
`STOP: <path>: servers[<n>].write: move it to servers[<n>].policies.write`. A `write` key inside
`rfc` or `adt` is ignored. A 0.19.1 binary rejects the `write` key inside `policies` as an unknown
field, so remove the key before you use that binary.

The guard lives in the configuration only; nothing on the SAP system turns it on. Set it on a
quality system.

With `write: off`, the command line refuses the following commands with
`STOP: <command> is refused for <conn> (policy write: off)` and exit 2. It stops before opening
a connection unless it first tries a read without a class:

- `deploy` and `deploy --simulate`, except `deploy --simulate MSAG`.
- `create` without `--simulate`, and `create --simulate` for `DTEL`, `DOMA`, `TABL`, `TTYP`,
  `TRAN`, `TEXT` and extension types.
- `delete` without `--simulate` or with `--remains`.
- `activate` without `--simulate`.
- `transport-log`.
- [`unlock`](#remove-your-own-locks), including `--simulate`.
- `export --runner` and `drift --runner`.
- `read` of extension types, and [reads of `DTEL`, `DOMA`, `TABL`, `TTYP` and `TEXT`](#ddic-objects-and-transaction-codes)
  when they need a temporary class.
- `run PROG` and `run SNIPPET`, also with `--simulate`.

The command line still allows these commands with `write: off`:

- `deploy --simulate MSAG`.
- `activate --simulate`.
- `create --simulate` of `PROG`, `FUGR`, `FUNC`, `CLAS`, `INTF`, `TR` and `MSAG`.
- `delete --simulate` without `--remains`, but only for rows of `PROG`, `FUGR`, `FUNC`, `CLAS`,
  `INTF`, `TR` or `MSAG`. Rows of `DTEL`, `DOMA`, `TABL`, `TTYP`, `TRAN`, `TEXT` or an extension type
  are refused.
- Reads of other types, including `TRAN` by data preview, and [RFC reads of `DTEL`, `DOMA`,
  `TABL`, `TTYP` and `TEXT`](#ddic-objects-and-transaction-codes). None can fall back to a class
  with `write: off`.
- `export` and `drift` without `--runner`, which write nothing in SAP.
- [`call`](#call-a-function-module) in every form: `--describe` and `--simulate` do not ask; every
  real call asks on the terminal. Without a terminal it stops with exit 2 before any request.
- [Background jobs](#background-jobs): all four `job` commands stay allowed under the run policy.
  Only a real submit asks on the terminal. Without a terminal it stops with exit 2 before any
  SAP request. The prompt says `the report can change the system, also with write: off`.

`run CLAS`, `aunit`, `atc` and the runs in [`gate`](#check-a-transport-request) follow the `run`
policy even with `write: off`. `run CLAS` and ABAP Unit run code that can change data. ATC creates
check runs on the SAP system. `call` asks on the terminal every time with `write: off`: a called
module can change the system even with that setting.

ADT HTTP and RFC SADT also check every ADT request. They refuse every request that is not an
allowed read, an allowed check run (the ATC check run is one) or the run of an existing class,
including `LOCK`, `PUT`, `DELETE` and the run of a temporary runner class. This check does not
stop the native RFC function calls that `call` and `job` use.

`doctor` prints `policy write: on` or `policy write: off`. For a connection with `write: off`, the
deploy capability line is `capability deploy PROG: none (write: off)`.

A temporary runner class left in `$TMP` on a `write: off` connection stays, because `delete` is
refused. Set `write` to `on`, run the printed delete commands, then set `write` back to `off`.

### Connect through SAProuter

Many systems are reachable only through a SAProuter. Keep the application
server in `ashost` as the router sees it, and give the route once per system.

A route without a password may stay in the server entry as `saprouter` inside
`rfc`:

```json
{
  "servers": [
    {
      "systemId": "A4H",
      "clients": ["001"],
      "rfc": {
        "ashost": "sap.example.com",
        "sysnr": "00",
        "saprouter": "/H/saprouter.example.com/S/3299"
      }
    }
  ]
}
```

| Part | Meaning |
| :--- | :--- |
| `/H/<host>` | SAProuter host |
| `/S/<port>` | SAProuter port, usually `3299` |
| `/W/<password>` | route password, only if the router asks for one |

For a chain of routers, repeat `/H/.../S/...` for each hop. Your SAP Basis team
or the SAP Logon entry of the system (connection string) gives the exact route.
ABAPReach passes the string unchanged to the RFC library as `SAPROUTER`.

A route with `/W/` carries a password. Put such a route in
`connections.local.json` (or the environment) under `<SID>_SAPROUTER` instead
of in `connections.json`, so the password stays in the file you already keep
out of version control:

```json
{
  "A4H_001_USER": "your-user",
  "A4H_001_PASS": "your-password",
  "A4H_SAPROUTER": "/H/saprouter.example.com/S/3299/W/route-password"
}
```

The key is per system, not per client: it has no client part, and one route
serves every client of that system. Lookup follows the credentials keys, so an
`A4H_SAPROUTER` environment variable wins over `connections.local.json`, which
wins over `servers[].rfc.saprouter` in `connections.json`. A route set there
replaces the config value for every client of the system; when neither holds a
route, no `SAPROUTER` parameter is passed.

ADT HTTP does not travel through a SAProuter, so this example has no `host`
and `port`: the connection runs on RFC only. If the system is also reachable
over HTTPS, add `host` and `port` and both backends are available.

ABAPReach never prints the route, because it may contain a route password.
`doctor` reports only where the route came from, and the route is scrubbed from
command output like a password:

```text
SAProuter: configured (from connections.local.json)
```

Credentials use the connection ID with `_USER` and `_PASS`. Provide
`A4H_001_USER` and `A4H_001_PASS` in the environment, or put a flat
JSON object named `connections.local.json` next to `connections.json`:

```json
{
  "A4H_001_USER": "your-user",
  "A4H_001_PASS": "your-password"
}
```

Keep the local credentials file out of version control and limit its file
permissions; the per-OS rules are in
[Local credentials file permission](#local-credentials-file-permission). Environment
variables take precedence over values in the file.
The connection file and the local credentials file must be readable by the
process. ABAPReach does not print passwords.

For a custom connections file:

```sh
export ABAP_CONNECTIONS=/path/to/connections.json
```

### TLS settings

HTTPS certificate verification is on by default. Certificates are checked against the
operating system's trust store. On a headless Linux system, install `ca-certificates`
first.

For a custom CA, add an `adt` block to the server entry:

```text
"adt": {"scheme": "https", "ca_file": "/path/to/ca.pem"}
```

`ca_file` is a PEM file; its certificates are added as trusted roots for that
connection, on top of the operating system's trust store, not in place of it. ABAPReach stops with `cannot read CA file <path>: <reason>` when the file
cannot be read, and with `no certificate found in CA file <path>` when it holds no
certificate.

The `adt` block also accepts `"insecure": true` or `"scheme": "http"` as
per-connection settings. Those modes print a warning on command output and in
`doctor`; there are no command-line flags for them.

## Check the connection

```sh
./target/release/abapreach doctor --conn A4H_001
```

`doctor` checks configuration and credential availability locally, then probes
ADT HTTP discovery and the RFC library and ping. It makes no ABAP object
changes, and it logs on at most once per backend, so a wrong password cannot
lock the SAP user through repeated attempts. It reports each probe even if another probe failed. An RFC library
failure skips the RFC ping, **but the overall exit code is still 1**. If ADT
HTTP passes and RFC fails, ADT reads may still work; inspect the probe lines
instead of treating exit 1 as proof that every backend is unusable.

For RFC, set `ABAPREACH_RFC_LIBRARY` to the library path if automatic lookup
does not find it. The lookup order per OS, and what happens when an explicit path
fails, are in [RFC library lookup](#rfc-library-lookup). `doctor` also reports
whether ADT HTTP has a stateful session, which deploy needs for its lock.

Since 0.18.0, `doctor` also prints one `instance ...` line: the application server instance that
answered, read on the session that passed (ADT HTTP, else RFC). On a release without
`/system/information` (the 7.40 system over ADT HTTP) it prints
`instance unknown (no /system/information on this release)`. The line never changes the verdict.
`doctor` masks the host part of the name: `instance ***_<SID>_<NN>`, or `instance ***` for a name that
does not have the form `<host>_<SID>_<NN>`.
See [Ping the system](#ping-the-system).

`doctor` also reports four RFC capabilities. Each line shows one of the values listed after its colon:

```text
capability call and job: RFC | none (run: off) | none (no RFC path)
capability locks: RFC | none (no RFC path)
capability unlock --simulate: RFC | none (run: off) | none (write: off) | none (no RFC path)
capability DDIC and text pool reads without a temporary class: RFC | unknown (release not read) | none (release) | none (no RFC path)
```

`RFC` means the connection has the RFC path. It does not tell you whether your SAP user has
permission to use it. `none (no RFC path)` means the RFC probe did not pass; `none (release)`
means the reported release is not 758.

With `write: off`, `call` and `job submit` ask for confirmation on a terminal before they run.
The `call and job` line still shows `RFC` if the RFC probe passed and `run` is not `off`.

When the RFC probe passes, a successful ADT HTTP probe makes the DDIC and text pool line show
`unknown (release not read)`: `doctor` uses the ADT information, which does not include the
release. The read can still work.

## Read an existing program

```sh
./target/release/abapreach read PROG ZDEMO ./ZDEMO.abap --conn A4H_001
```

`read` writes the active source, prints its line count and a `hash` value, and
refuses to overwrite an existing output file unless you add `--force`. Keep
that hash for a later `--base` check. The hash is ABAPReach's normalized
content hash; do not substitute a hash produced by an unrelated file utility.

Use `read <KIND> <NAME> <OUT> --version <id>` to [read an old version](#read-an-old-version).

For `PROG` (including includes), `FUNC`, `CLAS`, `INTF`, `DTEL`, `DOMA`, `TABL`, `TTYP`,
`TEXT` and `TRAN`, `read` prints `package <PACKAGE>` before `hash`. If the package cannot be
read, the command still succeeds and prints `W: package not read: <reason>` on stderr instead.
`read --version`, `dump` and `read MSAG` do not print a `package` line.

The successful output has this shape (values below are illustrative):

```text
42 lines -> ./ZDEMO.abap
package ZDEMO_PACKAGE
hash 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef
```

## Simulate, then deploy

Edit a copy of the file you read. Review the change locally before sending
it to SAP. Replace `HASH_FROM_READ` with the exact value printed by `read`:

```sh
./target/release/abapreach deploy PROG ZDEMO ./ZDEMO.abap --simulate --base HASH_FROM_READ --conn A4H_001
./target/release/abapreach deploy PROG ZDEMO ./ZDEMO.abap --base HASH_FROM_READ --conn A4H_001
```

Simulation checks syntax without saving and releases the lock. If the live
source has changed, `--base` stops the run. If `doctor` reports that ADT HTTP
has no stateful session, add `--backend rfc` to both commands after checking
the RFC probe; `--base` prevents automatic backend fallback. A transportable
object may require `--tr <request>`; the request must agree with the SAP lock
response, and for an object that no open request holds, `--tr` names the modifiable request of
yours that takes it. Deploy can leave an inactive version after failed activation. Read
[Deploy safety](deploy-safety.md) and [Behavior differences](behavior-differences.md)
before the first write.

ABAPReach also runs as an MCP server; see [MCP server](mcp.md). An AI tool may invoke the CLI
as part of a user-controlled workflow, but the CLI does not grant the AI any SAP
permissions of its own.

## Syntax check

`deploy --simulate` checks one source file against one existing object in SAP. It saves nothing
and then tries to release the lock. Use [`check <DIR>`](#check-a-directory) to check the
source files below a directory.

```sh
./target/release/abapreach deploy PROG ZDEMO ./ZDEMO.abap --simulate --conn A4H_001
```

The object must exist in SAP, because the check runs on that object with your file as the source.
A `PROG` that does not exist prints `NOT_FOUND: PROG <NAME> (no program or include of that name)`
and exits 1. A `CLAS` or `INTF` that does not exist stops with
`STOP: cannot read live source: HTTP 404` and exits 2. If your file is the same as the live source,
the run prints `no changes`, exits 0 and does not run the check.

### Check a source for an object that does not exist yet

Create an empty object (a skeleton) in `$TMP`, check your source on it, then delete the skeleton.
Give the skeleton a name that nobody else uses. The examples use `DEV01` for your user name.
`create` refuses a name that exists, and the delete must never remove someone else's object.

For a `PROG`, `create` takes your source as its FILE. Right after `CREATE: ACTIVE` it runs a
simulate deploy of that file and never writes the source, so the create and the check are one call:

```sh
./target/release/abapreach create PROG ZSYNTAX_DEV01 --text 'Syntax check' --package '$TMP' --simulate --conn A4H_001
./target/release/abapreach create PROG ZSYNTAX_DEV01 ./ZDEMO.abap --text 'Syntax check' --package '$TMP' --conn A4H_001
./target/release/abapreach delete --simulate PROG:ZSYNTAX_DEV01 --plan delete.plan --conn A4H_001
./target/release/abapreach delete PROG:ZSYNTAX_DEV01 --plan delete.plan --conn A4H_001
```

The first command is optional. It writes nothing, prints `CREATE_SIM: SIMULATED_OK` and does not
check the file. The second creates the skeleton and checks the file. The last two remove the
skeleton again.

The second command prints the `backend:` and `reason:` lines, then `CREATE: ACTIVE` and the line
`PROG <NAME> created (empty skeleton; deploy supplies the source)`. The output of the check
follows, without its own `backend:`, `reason:`, `guards:` and `not applied` lines (see
[Read the result](#read-the-result)). The exit is 0. If your file is the same as the skeleton,
`no changes` follows instead and no check runs.

If the simulate deploy ends with an exit other than 0, `CREATE: PARTIAL` comes after the `reason:`
line instead. This happens when the check rejects the file, when the check cannot run, and when the
lock is not released. The next line is `PROG <NAME> was created; the simulate deploy of the file
ended with exit <n>, so the source is not deployed`. The output of the check follows, and the exit
is 1. The skeleton stays in `$TMP`, so delete it.

A `CLAS` or `INTF` takes no FILE (and neither does a `PROG` include, `--subc I`). Create the
skeleton, run `deploy --simulate` on it, then delete it. In your file, give the class the name of
the skeleton:

```sh
./target/release/abapreach create CLAS ZCL_SYNTAX_DEV01 --text 'Syntax check' --package '$TMP' --conn A4H_001
./target/release/abapreach deploy CLAS ZCL_SYNTAX_DEV01 ./zcl_syntax_dev01.clas.abap --simulate --conn A4H_001
./target/release/abapreach delete --simulate CLAS:ZCL_SYNTAX_DEV01 --plan delete.plan --conn A4H_001
./target/release/abapreach delete CLAS:ZCL_SYNTAX_DEV01 --plan delete.plan --conn A4H_001
```

For an interface, write `INTF` in place of `CLAS` and use an interface name such as
`ZIF_SYNTAX_DEV01`.

The create and the delete are writes to SAP. Delete a skeleton only when your own create made it:
after `CREATE: ACTIVE`, or after a `CREATE: PARTIAL` that says the object was created or exists.
After `CREATE: REJECTED`, do not delete: the object was there before, or the create did not happen.
Before the delete, read the line `DELETE <TYPE> <NAME> package <package> author <user> TR <request>`
that `delete --simulate` prints: the package must be `$TMP` and the author must be you.

A `delete` runs only from a plan that its own `--simulate` wrote (see
[Deploy safety: Delete](deploy-safety.md#delete)). Through MCP, `abap_create` and `abap_delete` are
listed only when some connection has `mcp_write` `token` or `confirm` and `write` is `on`, and
`abap_delete` always needs a human confirmation (see
[MCP server: `mcp_write`](mcp.md#mcp_write) and [`write`](mcp.md#write)).

### Read the result

On stdout, the check first prints the `backend:`, `reason:` and `guards:` lines and a line that
starts with `not applied (FM guards):`. The diff of your file against the live source and the line
`live hash <hash>` follow. Then it prints one line for each SAP message, in the order SAP gives
them. The last line is the status. ABAPReach notes go to stderr: the lines that start with `W:`, the
`UNLOCK FAILED` note, and the `ERROR:` and `STOP:` lines.

| Line | Meaning |
| :--- | :--- |
| `E row N: <text>` | An error that the SAP syntax check found. |
| `W row N: <text>` | A warning that the SAP syntax check found. |
| `<letter> row N: <text>` | Any other SAP message type, printed with its own letter, for example `I`. |

`N` is the line of your file that SAP names, counted from 1. When SAP gives no line, `N` is `0`.
Only the type `E` rejects the source. A warning or another type does not change the status.

| Last line | Exit | Meaning |
| :--- | :---: | :--- |
| `SIMULATED_OK` | 0 | The check found no `E` message and the lock was released. Warnings can be above it. |
| `REJECTED: the check found errors` | 1 | At least one `E` message. Nothing is saved. |
| `REJECTED: the check was not processed: <text>` | 1 | SAP did not run the check of a program include. See [Program includes](#program-includes). |
| `PARTIAL: the check passed but the lock was not released` | 1 | The check found no `E` message, but the unlock failed. |

After a `REJECTED` line, ABAPReach still releases the lock. When an unlock fails, stderr has the
note `UNLOCK FAILED (<reason>); the lock on <NAME> may remain` and the exit is 1.

When the check does not run to the end, stdout has no status line:

- `STOP: the check without save is unavailable: HTTP <code>` (SAP answered the check with another
  HTTP status) or `STOP: cannot read the check result: <reason>` on stderr, and exit 2.
- When the check reply is lost, for example after a timeout, stderr has `ERROR: <reason>`
  and the exit is 1. ABAPReach then tries to release the lock, as above.

ADT HTTP and RFC run the same check and print the same lines. A deploy without `--simulate` prints
the messages of the activation in the same form (`E row N: <text>`). For the DDIC types and `TRAN`,
`--simulate` works another way: it creates and deletes a temporary class in `$TMP`; see
[DDIC objects and transaction codes](#ddic-objects-and-transaction-codes).

### Check a directory

`check` sends local `.abap` files to SAP for a syntax check. It takes no lock, writes no source
and creates no object, so you can use it as a test command in a CI job or for a coding agent.

```sh
abapreach check ./src --conn A4H_001
```

The command walks the directory and its subdirectories. It does not enter subdirectories whose
names start with `.` or follow symbolic links to files or directories. It considers only names
ending in lowercase `.abap`. Files such as `x.prog.ABAP` and `.xml` files are not read or counted.

| File name | SAP source |
| :--- | :--- |
| `<name>.prog.abap` | Program |
| `<name>.intf.abap` | Interface |
| `<name>.clas.abap` | Main source of a class |
| `<name>.clas.locals_def.abap` | Local definitions include |
| `<name>.clas.locals_imp.abap` | Local implementations include |
| `<name>.clas.macros.abap` | Macros include |
| `<name>.clas.testclasses.abap` | Test classes include |

The suffixes in the table must be lowercase. `<name>` can be in any case: ABAPReach converts it to
uppercase and replaces `#` with `/`. The object must already exist in SAP. ABAPReach sends all
files for one class in one request. It assigns a message to the file whose SAP source URI is a
prefix of the message location. Without a match, the message goes to the main source, or to the
first file in path order if there is no main source file.

For other `.abap` names, ABAPReach reads the source to find a declaration: `REPORT` or `PROGRAM`,
`CLASS <name> DEFINITION PUBLIC` (the main source of a global class), `INTERFACE <name> PUBLIC`,
or `FUNCTION <name>`. Without a map entry, a `<fg>.fugr.<...>.abap` file must declare a function
module; other objects in these files are skipped. ABAPReach checks a function module under the
function group found in SAP and converts its `*"` header in memory, leaving the local file alone.
For a `<fg>.fugr.<fm>.abap` file, the function group in the name must match SAP's.

`SKIPPED <file>: <reason>` means no check is attempted for that file:

- `cannot tell the object from the source; a class include or an include program needs --map`
  means there is no suitable declaration for the file. `the source declares more than one object`
  means there is more than one distinct object, so the command cannot choose one.
- `cannot read: <error>` means a file with an unrecognized abapGit name could not be read as UTF-8.
- `file name is not UTF-8` applies to a non-UTF-8 directory name or a non-UTF-8 name ending in
  `.abap`. Each counts as one file. ABAPReach does not enter that directory and ignores other
  non-UTF-8 names that do not end in `.abap`.

#### Map a file to an object

Use `abapreach check ./src --map objects.txt --conn A4H_001` to override how a file is matched to
an object. Write one entry per line in the UTF-8 map file:

```text
<path>.abap <KIND> <NAME> [<include>]
```

Use `PROG`, `CLAS`, `INTF` or `FUNC`. Only `CLAS` takes `<include>`: `CCDEF`, `CCIMP`, `CCMAC`
or `CCAU` for local definitions, local implementations, macros or test classes, respectively.
Blank lines are ignored. Use the exact path on disk relative to the checked directory, with `/`
as the separator, not the path as printed in the output. A map entry cannot name a path that is
not UTF-8, contains a line feed, starts with whitespace, or contains `.abap` followed by
whitespace before the end of the path. A bad line stops the command with exit 2 before it connects.

#### Check an include program

For a `.prog.abap` file or a file mapped as `PROG` without a `REPORT` or `PROGRAM` declaration,
ABAPReach makes up to three extra GET requests before the syntax check to identify the object and
look up an include's context. It checks the include under the first usable program in name order,
or, if there is none, the first usable function group in name order. Names must contain only
`A-Z`, `0-9` and `_` after conversion to uppercase. If neither is usable, the file is `UNCHECKED`.
`check` has no `--main` option.

For a namespaced include, `check` sends no request, marks the file `UNCHECKED`, and continues
with the other files.

#### Read the directory results

Stdout has one block per file, sorted by relative path, with `/` as the separator. For a checked
file, SAP messages come before `OK <file>` or `ERROR <file>`. The message formats are
`E row N: <text>`, `W row N: <text>` and `I row N: <text>`; see [Read the result](#read-the-result)
for `N`. Only an `E` makes a file `ERROR`. The messages come from SAP, so even an unchanged SAP
standard object can show `ERROR`.

When checking an include program, ABAPReach omits `W` and `I` messages from other objects. An
error from another object prints as `E <OBJECT> row N: <text>` and makes the include file `ERROR`.
This rule applies only when the message location contains a `/source/main` path for another object.
Messages without such a path use the usual format.

After 100 messages for a file, the line `... <n> more messages not shown` stands for the rest.
Omitted errors still make the file fail.
ABAPReach replaces control characters and Unicode line and paragraph separators with spaces in
per-file output. It displays invalid UTF-8 in names as `U+FFFD`. The last line counts skipped
files too: `SUMMARY: <n> files, <e> with errors, <u> unchecked`.

```text
OK report-copy.abap
E ZEXAMPLE row 4: <text>
ERROR zexample_top.prog.abap
SKIPPED zexample_top_copy.abap: cannot tell the object from the source; a class include or an include program needs --map
UNCHECKED zorphan.prog.abap: the include has no main program
SUMMARY: 4 files, 1 with errors, 1 unchecked
```

`UNCHECKED <file>: <reason>` means the file has no syntax verdict. If a file cannot be sent, the
command leaves all files for its object unchecked so SAP does not check a class with a part missing.

| Reason before sending a request | When it applies |
| :--- | :--- |
| `cannot read: <error>` | ABAPReach could not read a file matched by an abapGit name or a map entry as UTF-8. |
| `source file is empty` | Nothing remains after normalizing a main source. An empty class include is checked as the one comment line `*`, and the file on disk is left as it is. |
| `line <n> length <length> > 255 characters (no automatic wrap)` | A line exceeds 255 characters after removing its trailing carriage return and spaces. |
| `same object file as <path>` | Another file maps to the same source or include. |
| `<path> of the same object is not checked` | Another file for this object cannot be sent. |
| `a namespaced CLAS name has no verified source path yet: <NAME>` | The class is namespaced. Interfaces and function modules give the same reason with `INTF` or `FUNC`. |
| `a namespaced include has no verified source path yet: <NAME>` | A program file or a `PROG` map entry has a namespaced name, and its source does not identify one program: it has no `REPORT` or `PROGRAM` declaration, or it declares more than one object. |

An invalid or too-long object name also leaves the object unchecked. Once SAP answers, the reason
can be one of these:

| Reason after a reply | When it applies |
| :--- | :--- |
| `object does not exist` | SAP marks the check `notProcessed` and its reason contains `does not exist`. ABAPReach does not create a temporary object. |
| `not processed: <text>` | SAP reports that it did not process the check for another reason. |
| `the check answered HTTP <n>` | The reply had a status other than 200. The command continues checking other objects. |
| `unreadable reply` | The include context reply or syntax check reply did not pass the XML checks. A syntax check reply must have at least one report, with status `processed` or `notProcessed`, and every message must be `E`, `W` or `I`. |
| `the reply is larger than 4194304 bytes` | ABAPReach reads the whole reply before applying this limit to parsing. |
| `cannot resolve the function group of <NAME>: HTTP <n>` or `cannot resolve the function group of <NAME>: the search returned no reference` | SAP did not return a usable function group. |
| `search response is not UTF-8: <error>` or `cannot parse the search response: <error>` | ABAPReach could not read the function group search reply. |
| `the file name says function group <FG>, but <NAME> is in <GROUP>` | The name of the function module file disagrees with SAP. |
| `cannot resolve PROG <NAME>: HTTP <n>` or `cannot read the main programs of include <NAME>: HTTP <n>` | SAP returned an unexpected status during an include lookup. |
| `the include has no main program` or `the include has no usable main program` | SAP returned no context references, or none that `check` can use. |

| Reason when a request stops the run | When it applies |
| :--- | :--- |
| `the check failed: <reason>` | A syntax check request failed after sending or after an earlier reply. The reason is `no answer`, `not authorized`, `HTTP <n>` or `request failed`. |
| `the check failed: the include lookup failed` | An include lookup request fails and stops the run. A lost GET reply always stops the run; a failure before sending can allow fallback as described below. |
| `the check failed: the function group search failed` | The search request fails and stops the run, for example if the reply is lost after an earlier reply. |
| `the check failed: not authorized` | A lookup fails authorization after an earlier reply. |
| `not checked: the connection failed` | A failed request stopped the run before this object could be sent. |

When a failed request stops the run, the command does not resend it or switch backends. Files
that need no request keep their own reason, and the run still prints its summary.

| Exit | Meaning |
| :---: | :--- |
| 0 | No `ERROR` or `UNCHECKED` files. `SKIPPED` never changes the exit code. An empty directory prints `SUMMARY: 0 files, 0 with errors, 0 unchecked`. |
| 1 | At least one `ERROR`, even if other files are `UNCHECKED`. |
| 2 | At least one `UNCHECKED` and no `ERROR`, a command-line usage error, a refusal before checking, or backend attempts that end without a result. |

Since 0.19.1, files without a recognized abapGit name can be matched by their contents. A run that
used to exit 0 can now exit 1 or 2 if one of those files gets `ERROR` or `UNCHECKED`. If such a
file's contents aren't UTF-8, it still reports `SKIPPED` and does not affect the exit code.

For example, an unreadable starting directory gives `STOP: cannot read <DIR>/: <error>` on stderr.
This line shows the path without replacing control characters. When there is an object to send and
ABAPReach refuses the backend before any request, stderr starts with `STOP: <message>`.

If ADT HTTP is configured, ABAPReach tries it first. Otherwise it uses RFC SADT if configured.
If RFC SADT is available, ABAPReach can fall back when ADT HTTP cannot connect or when the first
syntax check request fails with a connectivity error before sending and no earlier request got
a reply. An include lookup GET that fails with a connectivity error before sending also allows
fallback if no earlier object got a reply. Replies to earlier GETs in the same lookup do not
prevent it. For a function group search over ADT HTTP, a lost reply before any SAP answer also
allows fallback. Stderr prints
`NOTE: ADT HTTP failed before anything was written; falling back to RFC SADT`.
`--backend adt|rfc` selects one backend and disables fallback.

When backend attempts produce no result, stdout has no `SUMMARY:` line. Stderr has
`ERROR: <reason>` and the exit code is 2. This includes both backends failing before a result, a
pinned backend failing before a result, or an authorization failure before the transport reports
sending the first request. For example, a connection failure with `--backend adt` gives:

```text
ERROR: pre-send connectivity failure: <cause>
NOTE: check cannot fall back after pre-send connectivity: --backend pins the backend
```

If no object needs a request, ABAPReach opens no SAP connection. This includes an empty directory or
one with only skipped files and files that are unchecked before sending. The command keeps results
in memory and prints them at the end. It saves no checkpoint, so a new run walks the directory
again. An abrupt kill before cleanup prints no results and may leave a session open. Two runs can
go at the same time: each uses its own session if needed and takes no lock.
Beyond the source line and reply limits above, the command sets no limit on file count or tree size.
The MCP server has no `check` tool.

## Export a package

`export` writes the objects of one package into a local folder. It is available on the command
line only; there is no MCP tool for it.

```sh
abapreach export --package ZPROJECT ./export --conn A4H_001
abapreach export --package ZPROJECT ./export --runner --conn A4H_001
```

`<DIR>` is the parent directory: the export goes into `DIR/<package>`, with the package name in
lower case and `/` written as `#`. An existing `DIR/<package>` folder stops with exit 2 before any
connection unless you add `--force`. With `--force` an existing path must be a directory. Old
files stay. A file that the old manifest names and the new run does not write is listed in one
`W:` line on stderr. A file that no manifest names is not listed by name. An unreadable old
manifest also gives one `W:` line, without listing files by name.

`export` reads these objects:

- `PROG`, including program includes
- `INTF`
- `CLAS`, with its local includes (`CCDEF`, `CCIMP`, `CCMAC`, `CCAU`)
- the function modules (`FUNC`) of the package's function groups, in the ADT format
- message classes (`MSAG`)

`export` also reads the DDIC types `DTEL`, `DOMA`, `TABL` and `TTYP` and the text pools of
programs (`PROG`), classes (`CLAS`) and function groups (`FUGR`). It uses RFC or a temporary
class as described below. `--no-text` leaves the text pools out. Subpackages, function group
includes and all other types are not exported. The object list comes from tables `TDEVC`,
`TADIR` and `TFDIR` through data preview. An unknown package, or a connection policy that denies
one of those tables, is a `STOP` with exit 2.

The files in the folder are:

| Object | File name |
| :--- | :--- |
| Program (`PROG`) | `<name>.prog.abap` |
| Interface (`INTF`) | `<name>.intf.abap` |
| Class (`CLAS`) | `<name>.clas.abap` |
| Class include `CCDEF` | `<name>.clas.locals_def.abap` |
| Class include `CCIMP` | `<name>.clas.locals_imp.abap` |
| Class include `CCMAC` | `<name>.clas.macros.abap` |
| Class include `CCAU` | `<name>.clas.testclasses.abap` |
| Function module (`FUNC`) | `<group>.fugr.<name>.abap` |
| Message class (`MSAG`) | `<name>.msag.xml` |
| `DTEL`, `DOMA`, `TABL`, `TTYP` | `<name>.dtel.xml`, `<name>.doma.xml`, `<name>.tabl.xml`, `<name>.ttyp.xml` |
| Text pool of `PROG`, `CLAS` or `FUGR` | `<name>.prog.text.xml`, `<name>.clas.text.xml`, `<name>.fugr.text.xml` |

Names are lower case and `/` in a name is written as `#`. The folder also holds
`.abapreach-export.json`, the manifest, with one entry and hash for each written file, the
connection and package, and the failed and skipped entries. `check DIR/<package>` checks the
`.abap` files in the folder; it ignores the manifest and the XML files.

Without `--runner`, `export` and `drift` use RFC for DDIC objects and text pools when the
connection has an `rfc` block and you have not passed `--backend adt`. This includes unpinned
runs, `--backend rfc` and RFC-only connections. These reads use no temporary class, print no
`RUNNER:` line and work with `write: off`. The RFC reader has the same limits as
[`read`](#reading-without-a-temporary-class): it works only on `SAP_BASIS` 758, reads texts in
`lang` and reads a data element only if its master language matches `lang`. Unlike `read`,
`export` and `drift` do not fall back to a temporary class if the reader is unavailable. On this
RFC path the export manifest has `runner: false`. It has `text: true` unless you pass
`--no-text`, which sets `text: false`.

With `--runner`, the command creates one temporary class in `$TMP` to read DDIC objects and
text pools, then removes it. If there are no such entries to read, it creates no class. The
system must allow repository changes and the user needs developer authorization for that class.
On a connection with `write: off`,
`export --runner` is refused before any connection opens:
`STOP: export --runner is refused for <conn> (policy write: off)`.

The command prints one `FAILED <key>: <reason>` line for each object that failed and one
`SKIPPED` line for each group of entries it did not read:

- `SKIPPED <TYPE> <n>: not read (export without --runner)` for DDIC objects and text pools when
  you omit `--runner` and either the connection has no `rfc` block or you pass `--backend adt`.
  `--no-text` leaves text pools out of this count.
- `SKIPPED <TYPE> <n>: not read over RFC without --runner (<reason>)` when the RFC reader cannot
  read those entries. The manifest records each entry and its reason under `skipped`. These
  skips do not change the exit code.
- `SKIPPED <TYPE> <n>: no read for this type` for repository types the export does not read.
- `SKIPPED FUGR <n>: function group includes are not exported` when the package has function
  groups.

The last line of a written export is `SUMMARY: <n> files, <f> failed, <s> skipped, folder <DIR>/<package>`.
An object failure usually does not stop the other reads. With `--runner`, an uncertain run,
a temporary class the command could not remove, or a runner `STOP` other than the stateless ADT
case below stops all later DDIC and text pool reads. The read that left a class can still succeed.

An uncertain run has the reason
`read <TYPE> <NAME>: the runner status is uncertain (<cause>); nothing was written; run the read again`.
The later objects whose reads did not run have the reason
`not read: the runner reads stopped at <TYPE> <NAME>`. ABAPReach prints both reasons in
`FAILED <key>: <reason>` lines and records them under `failed` in `.abapreach-export.json`,
alongside the entries for the files it wrote.

A failed listing, a refused logon on the main backend or a lost connection that ends the
attempt leaves no new file or manifest for that attempt. A refused logon in the master language
of a message class is only a `FAILED` line for that class; the other files are still written
and the run exits 1.

The RFC reader makes one logon attempt per run when it first needs to read a DDIC object or
text pool. It does not retry that logon, even if the run switches backends. If that logon fails,
all DDIC and text entries due to be read are unavailable; `export` still writes the source files.
The reason `the RFC logon failed` can mean the RFC library is missing or the connection failed.
Run `doctor` to tell them apart: look for `RFC library: not found: ...` or
`RFC SADT probe: failed: ...`. A refused logon gives `authorization failed: ...` instead.

Before reading a text pool over RFC, ABAPReach uses data preview on the run's backend to find
its owner program. If SAP rejects the lookup (for example, HTTP 403 or 500), `export` reports
`SKIPPED` with the reason and `drift` reports `UNCHECKED` with a `NOTE:` on stderr. Other
non-fatal lookup failures (for example, HTTP 409) give `FAILED` in `export` and an `ERROR` row in
`drift`. A lookup that gets HTTP 401, fails to connect before sending, or cannot confirm whether
SAP received the request ends the attempt. The backend fallback rules below still apply.

A message class file holds the master language only. Translations, long texts and
self-explanatory flags are not in it; `read MSAG` counts them. When the export writes a message
class, stderr has the warning
`W: the files hold the master language only; translations, long texts and self-explanatory flags are not in them; read MSAG counts them`.

With or without `--runner`, `export` reads DDIC texts and text pools in the
[connection's `lang`](#languages-and-read-back-after-a-write). When the export writes a DDIC
object or a text pool, stderr has the warning
`W: DDIC texts and text pools are in the logon language only`.

Without `--backend`, the command uses ADT HTTP first when that path is configured and RFC SADT
when ADT HTTP cannot connect; an RFC-only connection runs on RFC SADT. `--backend adt|rfc` pins
one path, and a pinned path never falls back. Without `--runner`, `--backend adt` also turns off
the RFC reads of DDIC objects and text pools. Exit is 0 when no object failed, 1 when an object
failed or the run ended in `ERROR`, and 2 on a `STOP`.

With `--runner`, a signal gives exit 130. Otherwise, exit is 1 if `RUNNER_LEFTOVER` reports that
the temporary class stayed in SAP, or the normal exit above if it did not.

If ADT HTTP cannot keep a stateful session, that attempt ends without a `FAILED` or `SKIPPED`
line, an export file or a manifest. The command repeats the whole export over RFC only if you
did not pass `--backend`, the connection has RFC configured, no signal arrived and no class
stayed in SAP. Otherwise it prints `STOP: ...` and exits 130 after a signal, 1 if a class stayed,
or 2 otherwise.

## Compare an export with the system

`drift` compares an export folder with the live package and prints what changed. It is available
on the command line only; there is no MCP tool for it.

```sh
abapreach drift ./export/zproject --conn A4H_001
abapreach drift ./export/zproject --pull --runner --conn A4H_001
```

`<DIR>` is the package folder itself, `DIR/<package>`, not its parent. A missing or unreadable
manifest, or a manifest from another connection, is a `STOP` with exit 2 before any connection
opens. `drift` lists the package again and compares the live content, the hash in the manifest
and the file on disk. It prints a line only for rows that are not `OK`:

- `SAP <key>`: changed in SAP only.
- `LOCAL <key>`: changed in the file only.
- `BOTH <key>`: changed on both sides; `BOTH <key> (same content)` when SAP and the file agree.
- `NEW-SAP <key>`: in SAP but not in the manifest.
- `MISSING-SAP <key>`: in the manifest but gone from SAP.
- `MISSING-LOCAL <key>`: the file that the manifest names is gone.
- `ERROR <key>: <reason>`: the entry failed at export (`failed during export: <reason>`), the
  read or comparison failed, or a `--pull` write failed for it.
- `UNCHECKED <key>`: the entry was not read live.
- `PULLED <key>`: `--pull` wrote the live source into the file.

After the rows come the same `SKIPPED` lines as in an export, then the summary
`DRIFT: <n> OK, ...` with the counts of the other statuses that occur.

For DDIC objects and text pools, `drift` reads only the entries that the manifest holds as
files and that are still in SAP. Without `--runner` it uses the same RFC reader as
[`export`](#export-a-package).
With `--runner` it uses one temporary class in `$TMP` when there are such entries. An entry that
the export skipped is never compared. A new DDIC object in SAP is `NEW-SAP` and is not read.
A new text pool has no row.

If the RFC read is unavailable for an entry still in SAP and on disk, the row is `UNCHECKED`
(exit 1).
For these rows `drift` prints one line on stderr per distinct reason:
`NOTE: <n> entries not read over RFC without --runner (<reason>)`.
Without `--runner`, if you pass `--backend adt` or the connection has no `rfc` block, these
entries are `UNCHECKED` without an RFC `NOTE:`. An entry gone from SAP (for a text pool, its
owner is gone) is `MISSING-SAP`. A deleted file of an object still in SAP is `MISSING-LOCAL`.

`--pull` handles DDIC objects and text pools the same way as source files. For each `SAP` row,
it writes the live content to the file, updates the hash in the manifest and prints
`PULLED <key>`. It changes nothing else. With `--runner`, a signal stops the run before any file
changes.

`drift` uses the same backends, runner rules and language rules as `export`. Without `--runner` it
writes nothing in SAP and stays allowed on a connection with `write: off`. With `--runner` it
uses one temporary class in `$TMP` and is refused on a connection with `write: off` before any
connection opens: `STOP: drift --runner is refused for <conn> (policy write: off)`. With
`--runner`, a signal gives exit 130, else 1 when the class stayed (`RUNNER_LEFTOVER`), else the
normal exit. On an ADT HTTP session that keeps no state, an unpinned run with RFC configured
repeats the whole run over RFC; otherwise the run ends with `STOP`, with exit 2 unless a signal
or a stayed class gives 130 or 1. There is no switch to RFC after a signal or when a class
stayed. Exit is 0 when every row is `OK` or `PULLED`, 1 otherwise or on `ERROR`, and 2 on a
`STOP`.

## Other source objects

Besides programs, ABAPReach reads and deploys function modules (`FUNC`), classes with their
local includes (`CLAS`), and interfaces (`INTF`). It also creates function groups (`FUGR`),
`FUNC`, `CLAS` and `INTF` objects, and programs and includes (`PROG`);
see [Program includes](#program-includes). The commands take the same guards and status tokens as
`PROG` (see [Deploy safety](deploy-safety.md)).

```sh
./target/release/abapreach read FUNC ZDEMO_FM - --lines 1-20 --conn A4H_001
./target/release/abapreach read CLAS ZCL_DEMO ./ZCL_DEMO.abap --conn A4H_001
./target/release/abapreach read CLAS ZCL_DEMO ./ZCL_DEMO_CCIMP.abap --include CCIMP --conn A4H_001
./target/release/abapreach read INTF ZIF_DEMO ./ZIF_DEMO.abap --conn A4H_001
```

`read --lines A-B` prints the inclusive line range `A` to `B` (one-based) to stdout. The
output file must be `-`; any other value stops with exit 2. ABAPReach reads and hashes the
whole source first, so the `live hash` line on stderr is the hash of the full source, not of
the range. The matrix exercises `--lines` on `FUNC` only.

```sh
./target/release/abapreach deploy FUNC ZDEMO_FM ./ZDEMO_FM.abap --simulate --base HASH_FROM_READ --conn A4H_001
./target/release/abapreach deploy CLAS ZCL_DEMO ./ZCL_DEMO_CCIMP.abap --include CCIMP --simulate --base HASH_FROM_READ --conn A4H_001
./target/release/abapreach deploy INTF ZIF_DEMO ./ZIF_DEMO.abap --simulate --base HASH_FROM_READ --conn A4H_001
```

`--include` is accepted only for `CLAS`: `CCIMP`, `CCDEF`, `CCMAC` or `CCAU` (test classes).
Without `--include`, `CLAS` means the main source.

The file format of a `FUNC` is the ADT format: `FUNCTION <name> IMPORTING ... .` followed by
the body. A file in the reference format, whose first line is the `*"` interface header, is
refused with exit 2 (`STOP`). An unchanged signature is not reported; a changed
signature prints `INTERFACE CHANGED`, the parameter diff and the callers (see
[Deploy safety](deploy-safety.md#function-modules)).

A `CLAS` local include that does not exist yet stops the deploy with
`INCLUDE_MISSING: <kind> (re-run with --create-include)` and exit 1, before any write. Add
`--create-include` to create it. The create runs once, in the same class lock, before the
source PUT. The flag is only valid with `CLAS --include`.

```sh
./target/release/abapreach deploy CLAS ZCL_DEMO ./ZCL_DEMO_TESTS.abap --include CCAU --create-include --simulate --base HASH_FROM_READ --conn A4H_001
```

Create takes a name, a text and a package, and creates an empty object (a skeleton); the source
follows with `deploy`:

```sh
./target/release/abapreach create FUGR ZDEMO_FG --text 'Demo function group' --package ZDEMO --simulate --conn A4H_001
./target/release/abapreach create FUNC ZDEMO_FM --fugr ZDEMO_FG --text 'Demo function module' --simulate --conn A4H_001
./target/release/abapreach create CLAS ZCL_DEMO --package ZDEMO --text 'Demo class' --conn A4H_001
```

Create accepts names that start with `Z` or `Y` only. Limits, checked before the create
request: names up to 40 characters for `PROG`, 26 for `FUGR` and 30 for `FUNC`, `CLAS`
and `INTF`; texts up to 70 for `PROG`, 40 for `FUGR`, 74 for `FUNC` and 60 for `CLAS`
and `INTF`. A `FUNC` is created inside an existing
function group named with `--fugr`; `--package` is not valid for `create FUNC`. `--tr` is refused
for a `$TMP` package, and a transportable package requires `--tr`. The live matrix does not
exercise the name and text limits.

## Program includes

`create PROG` makes a program (`--subc 1`, the default) or an include (`--subc I`). `--package`
defaults to `$TMP`; a transportable package needs `--tr`.

```sh
./target/release/abapreach create PROG ZEXAMPLE --text 'Demo program' --simulate --conn A4H_001
./target/release/abapreach create PROG ZEXAMPLE --text 'Demo program' --conn A4H_001
./target/release/abapreach create PROG ZEXAMPLE_INC --subc I --text 'Demo include' --conn A4H_001
```

For an include of an ordinary program, use `PROG` and the include's own name to read, deploy or
delete it. Simulation and deploy need a main program for the syntax check and activation. Pass it
with `--main`, or leave the flag out when SAP lists only one main program:

```sh
./target/release/abapreach read PROG ZEXAMPLE_INC ./ZEXAMPLE_INC.abap --conn A4H_001
./target/release/abapreach deploy PROG ZEXAMPLE_INC ./ZEXAMPLE_INC.abap --main ZEXAMPLE --simulate --base HASH_FROM_READ --conn A4H_001
./target/release/abapreach delete --simulate PROG:ZEXAMPLE_INC --plan delete.plan --conn A4H_001
```

- `--main` is only valid for a `PROG` include. On a program it stops with exit 2. `read` does not
  need `--main` and checks the main program only if you supply one.
- Deploy and simulate print `main <PROG>` with the main program they used. If SAP lists several
  main programs and you omit `--main`, the command stops with exit 2 and names them.
- A new include has no main program list yet, so its first simulate cannot run a syntax check. It
  prints `W: no syntax check before the first activation of a new include (main <PROG>)`; the
  contextual activation of the deploy is then the check. On the matrix systems this state did not
  arise live, so the warning path is covered by offline fixtures only.
- A `delete` of a program deletes it before the includes of the same batch. SAP refuses to delete an
  include that a program still references.

For a function group include, use `PROG <include>` to read, simulate or deploy. To simulate or
deploy, pass the function pool as `--main SAPL<group>` (or `--main /NS/SAPL<group>` for a
namespaced group). You can omit `--main` if the pool is the only main program SAP lists. When
you pass it, the function group must exist and its active source must contain the `INCLUDE`
statement. For an `L<group>U..` include, the statement names the group's `L<group>UXX`.

Deploy and simulation refuse `L<group>U..` includes. SAP generates `L<group>UXX`; the others
hold function modules, which you deploy with `deploy FUNC`.

`create` with a FILE is accepted only for `PROG --subc 1`. It runs a simulate deploy after
`CREATE: ACTIVE` and writes no source; the source is deployed afterwards with `deploy`. `create PROG
--subc I` takes no FILE: deploy the include source after the `INCLUDE` statement exists in the parent
program.

## List the versions of an object

`versions` (0.18.4) lists the version history of a program (`PROG`), function module (`FUNC`),
class (`CLAS`) or interface (`INTF`). It only reads: it takes no lock and writes nothing.

```sh
./target/release/abapreach versions PROG ZEXAMPLE --conn A4H_001
./target/release/abapreach versions FUNC ZDEMO_FM --fugr ZDEMO_FG --conn A4H_001
./target/release/abapreach versions CLAS ZCL_DEMO --include CCIMP --conn A4H_001
```

Each version is one line, in the order SAP returns them. SAP returned the newest version first on
every release that was probed:

```text
VERSION <id> <updated> <author> <request> [<request text>]
VERSIONS: <n>
```

A field that SAP leaves out prints as `-`; the request text is added only when SAP gives one. An
entry with a blank or missing id is skipped and counted in one stderr line, for example
`W: 1 version entries without an id skipped`. The last line, `VERSIONS: <n>`, is the number of
`VERSION` lines printed.

- `--include CCIMP|CCDEF|CCMAC|CCAU` picks a local include of a `CLAS`; without it, `versions`
  lists the main source. For any other type `--include` stops with exit 2.
- `--fugr` names the function group of a `FUNC`. ABAPReach finds the group through the ADT object
  search and stops with exit 2 if `--fugr` names a different one:
  `--fugr <GROUP> does not match function group <GROUP> of the function module`. A function module
  in a namespaced function group is refused with exit 1.
- If the version feed of the object answers HTTP 404, the result is
  `ERROR: <TYPE> <NAME> not found`, exit 1. Any other status gives
  `ERROR: the version list answered HTTP <status>`, and a reply that is not a version feed gives
  `ERROR: cannot read the version list: <reason>`, both with exit 1. A `FUNC` is looked up first
  in the ADT object search, which gives its function group. If that search answers an HTTP status
  other than 200 or 401, the result is `ERROR: cannot resolve the function group of <NAME>: HTTP <status>`.
  If it finds no function module of that name, the result is
  `ERROR: cannot resolve the function group of <NAME>: the search returned no reference`. Both
  end with exit 1 before any feed is requested.
- ADT HTTP runs first. If it cannot connect or gets no reply, and the connection has an `rfc`
  block, the command runs again over RFC SADT with the usual `NOTE:` line. A connection without an
  `rfc` block has no fallback: the command ends with the ADT `ERROR:` line,
  `NOTE: RFC SADT is not available for versions` and exit 1. `--backend adt` or `--backend rfc`
  pins one backend, and a pinned backend never falls back.
- `versions` is a CLI command; the MCP server has no tool for it. Use `read --version` to
  [read one of the listed versions](#read-an-old-version).

## Read an old version

`read <KIND> <NAME> <OUT> --version <id> --conn <ID>` writes the selected version from the
`versions` list to `<OUT>` instead of the active source. For example, if the list for `ZDEMO`
contains `00013`:

```sh
abapreach read PROG ZDEMO ./ZDEMO-00013.abap --version 00013 --conn A4H_001
abapreach read PROG ZDEMO ./ZDEMO-00013.abap --version 00013 --diff --conn A4H_001 --force
```

The command reads the version list, then sends one `GET` for the selected source. It takes no lock
and writes nothing to SAP. As with an active read, stdout shows `<n> lines -> <OUT>` followed by
`hash <hash>`, here the hash of the version source. Use `--include` and `--fugr` as with `versions`.
The same backend rules apply; see [List the versions of an object](#list-the-versions-of-an-object).

`--version 99999` writes the inactive source and prints this warning on stderr, even with `--diff`:
`W: version 99999 is the inactive version (not activated yet)`. The `versions` entry ends in
` inactive`.

- Copy the five-digit ID from `versions`. Other values get exit 2 with
  `` a version is five digits as `versions` prints it, for example 00013 ``.
- For types other than `PROG`, `FUNC`, `CLAS` and `INTF`, the command stops before connecting:
  `STOP: --version applies only to PROG, FUNC, CLAS and INTF`.
- `--lines` or `--main` stops before connecting:
  `STOP: --version reads the whole source; it takes no --lines or --main`.
- If `<OUT>` already exists, the command stops before connecting unless you use `--force`:
  `STOP: <OUT> already exists; use --force to overwrite`.
- If the version is not in the list, the command exits 1:
  `ERROR: version <id> is not in the version list of <KIND> <NAME>`.
  With `--include`, the label at the end is `<KIND> <NAME> <include>`.

`--diff` requires `--version`. On its own it is a usage error (exit 2), before any connection or
file write. With both options, stdout shows the two read lines, then a unified diff from the
selected version to the active source, with headers `--- version <id>` and `+++ active` and
three lines of context:

```text
--- version 00013
+++ active
@@ -1,4 +1,4 @@
-a
+A
 b
 c
 d
```

If the sources match, the diff line is `DIFF: none`. The comparison ignores the same differences
as the hash: a carriage return and trailing blanks at the end of a line, and empty lines at the
end of the source. Either result exits 0 and writes the same version source to `<OUT>` as a read
without `--diff`.

If the active read fails, the command leaves `<OUT>` untouched and prints no diff. A `PROG`,
`FUNC` or `INTF` source read that fails with an HTTP status error exits 1 with
`ERROR: read <KIND> <NAME>: HTTP <status>`. If a `CLAS` source returns HTTP 500, ABAPReach reads the
class structure. The command exits 1 and, if the structure returns 200, prints:
`ERROR: read CLAS <NAME>: source unavailable (HTTP 500); the class exists but has no readable source yet (structure read: 200)`.
With `--include`, that message has ` <include>` after the name.
If the structure read returns HTTP 401, the message is `ERROR: authorization failed: HTTP 401`.
For a status other than 200 and 401 the message is
`ERROR: read CLAS <NAME>: object not found (source 500, structure <status>)`.

The version and active reads use the same session over ADT HTTP or RFC SADT. `--diff` is a CLI
option, and the MCP `abap_read_source` tool has no `version` argument.

## Read a table and delete objects

`read-table` reads rows of one table through the ADT data preview:

```text
abapreach read-table T000 --fields MANDT,MTEXT --rows 3 --conn A4H_001
```

`--rows` takes 1 to 5000 (default 100). `--where` takes a condition with fields, comparison
operators, `AND`, `OR`, `NOT`, parentheses and literals. Tables on the read-table deny list are
refused; see [MCP server: Trust boundaries](mcp.md#trust-boundaries).

Since 0.18.0 `read-table` also asks the ABAP dictionary about the table before it reads it, with
the fail-closed rules of [`sql`](#run-sql-with-joins): a table or a DDIC database view whose base
tables are all allowed is read, and a view over a denied table, a generated CDS SQL view, a CDS
entity, a structure or an unknown name is refused. A refusal is now `STOP` with exit 2 (it was
`REJECTED` with exit 1), for example
`STOP: view V reads table USR02 (read_table_denied); nothing was read`. A lookup that fails stays
`REJECTED` with exit 1.

`fields <NAME>` prints the field list of a table or structure through the data preview. The command
is available on the CLI only. It takes `--backend adt|rfc`; a pinned backend does not fall back.

```text
abapreach fields ZEXAMPLE_TABLE --conn A4H_001
```

The first line is the header, then one line per active field:

```text
FIELDNAME|KEY|DATATYPE|LENG|DECIMALS|DESCRIPTION
KEYFIELD|X|NUMC|4|0|Key field
FIELD1||CHAR|10|0|First field
```

`KEY` is `X` for a key field and empty otherwise. `LENG` and `DECIMALS` print as numbers without
leading zeros. The description comes from the English text of the data element (`DD04T`) or of the
directly typed field (`DD03T`); a field with no English text prints an empty description. Fields
whose name starts with `.` are left out. A name that is not a DDIC identifier stops with exit 2
before connecting. A table or structure with no active field in `DD03L` is an error; so is a
field list that may be cut at 5000 rows.

`delete` removes objects only from a plan written by `--simulate`:

```text
abapreach delete --simulate PROG:ZEXAMPLE --plan delete.plan --conn A4H_001
abapreach delete PROG:ZEXAMPLE --plan delete.plan --conn A4H_001
```

For source objects, use `--tr TRKORR` if the object is transportable and the lock does not name a
request. See [Deploy safety: Delete](deploy-safety.md#delete) for recovery and
[Delete a message class](#delete-a-message-class) for `MSAG`.

To clean up a half-deleted class or program, simulate with `--remains` first. Use one kind
(`CLAS` or `PROG`) per command, with up to 8 rows that pass the name and protected-object checks.
Cleanup can remove inactive-only source in any package. It deletes a leftover object directory
entry (`TADIR`) only in `$TMP` and only after the planned source cleanup succeeds. It cannot
remove a class that has only its directory entry left. It can also remove a complete program
of type `SUBC` 1 in any package if it has no `TADIR` entry and no transaction code. No transport
request records that removal. See
[Remove leftover class or program data](deploy-safety.md#remove-leftover-class-or-program-data)
for the checks and recovery steps.

```text
abapreach delete CLAS:ZCL_EXAMPLE --remains --simulate --plan remains.plan --conn A4H_001
abapreach delete CLAS:ZCL_EXAMPLE --remains --plan remains.plan --conn A4H_001
```

To use ABAPReach from an AI assistant, see [MCP server](mcp.md).

## Run SQL with joins

`sql` runs one read-only `SELECT` through the ADT freestyle data preview. It is the multi-table
counterpart of `read-table`:

```text
abapreach sql "SELECT a~obj_name, b~dlvunit AS unit FROM tadir AS a INNER JOIN tdevc AS b ON a~devclass = b~devclass WHERE a~obj_name LIKE 'ZEXAMPLE%'" --rows 20 --conn A4H_001
abapreach sql --file query.sql --conn A4H_001
```

Give the statement as one argument, or in a file with `--file` (at most 4000 characters; the
command takes exactly one of the two). `--rows` takes 1 to 5000 (default 100). The columns of a
joined table are written `alias~field`.

SAP runs a freestyle body as written. ABAPReach parses your statement and rebuilds it with upper
case names, one space between tokens and string literals unchanged. It sends one line if the result
fits in 255 UTF-16 code units. For longer statements, it fits as many tokens as it can on each
line, wrapping only at spaces outside string literals. The lines are joined with CRLF. Each line
is at most 255 units long and none starts with a `*` token. Before sending a request, ABAPReach
checks that its body matches this rendering.

A token wider than 255 UTF-16 code units stops `sql` before it connects to SAP. A string literal
can contain at most 253 units between its surrounding quotes, counting doubled quotes as written.
For example, a literal of 254 lowercase `x` characters produces:

```text
STOP: sql: a token is longer than 255 characters (UTF-16 code units), the longest line SAP takes: 'xxxxxxxxxxxxxxxxxxxxxxxxxxxxx...
```

Accepted:

```text
SELECT [DISTINCT] item {, item} | *
FROM entity [AS alias]
{[INNER | LEFT [OUTER]] JOIN entity [AS alias] ON col = col {AND col = col}}
[WHERE condition] [GROUP BY col {, col}] [HAVING condition]
[ORDER BY col [ASCENDING | DESCENDING] {, ...}]
```

An item is a column (with an optional `AS` alias) or an aggregate: `COUNT`, `SUM`, `MIN`, `MAX` or
`AVG` over one column, or `COUNT( * )`. A condition follows the `read-table` rules. A statement has
at most 10 tables and views in `FROM` and `JOIN` together.

Refused with exit 2 and nothing sent: subqueries, `UNION`, `EXISTS`, `WITH`, `INTO`, `UP TO` (use
`--rows`), host variables (`@`), path expressions, CDS parameters, comments, backquote literals,
parenthesized joins, `RIGHT` and `CROSS` joins, `USING CLIENT` and `CLIENT SPECIFIED`. The message
names the first refused construct, for example `STOP: sql: INTO is not supported (the rows are
returned as a table)`.

**Which entities may be read.** The `read_table_denied` list applies to every table and view in
`FROM` and `JOIN`. Before any statement is sent, ABAPReach asks the ABAP dictionary (`DD02L`,
`DDLDEPENDENCY` and `DD26S`, through data previews) about each entity and fails closed:

- A transparent, pool or cluster table is allowed.
- A DDIC database view is allowed only when its base tables are listed in `DD26S` and each one is
  allowed in turn. A view over a denied table is refused, for example
  `STOP: view V reads table USR02 (read_table_denied); no statement was sent`.
- Everything else is refused: CDS entities (a DDL name is not in `DD02L`), generated CDS SQL
  views, views without `DD26S` rows, structures and unknown names.
- The check follows views down to a view of a view. A deeper nesting, more than 500 base tables of
  one view, or more than 24 lookups in one statement is refused, so a view with more than about 21
  base tables cannot be read.
- A refusal exits with 2. A dictionary lookup that fails (the system did not answer) exits with 1,
  `REJECTED: cannot read ...`, and sends nothing.

The output is the same as `read-table`: one header line with the column names, then one
tab-separated line per row, at most 1 MiB (`W: output cut at 1048576 bytes; N rows left out` on
stderr). The 7.50 data preview answers one row more than asked; ABAPReach drops it. The 7.40 data
preview stops at 5000 rows. A configured secret in the output is masked.

The 7.50 and 758 systems list the freestyle data preview in their ADT discovery. The 7.40 system
has an empty HTTP discovery but still answers `sql` over ADT HTTP (checked live on the 7.40 test
system).

## Search objects

`search` finds objects by name through the ADT object search (`quickSearch`):

```text
abapreach search 'ZEXAMPLE*' --type CLAS --max 20 --conn A4H_001
```

`*` is the only wildcard. A pattern without `*` names exactly one object. A pattern has at most 40
characters: letters, digits and `_`, plus `*` and an optional namespace at the start (`/NS/NAME`).
It is converted to upper case. `--type` limits the search to one type: `PROG`, `FUNC` (function
module), `FUGR`, `CLAS`, `INTF`, `DTEL`, `DOMA`, `TABL` (transparent tables), `TTYP`, `TRAN`, `DDLS` or
`MSAG`. `--max` takes 1 to 1000 (default 50).

One line per object, then a count:

```text
CLAS/OC ZCL_EXAMPLE package=ZEXAMPLE Example class
SEARCH: 1 object
```

The first field is the ADT object type as SAP names it (`PROG/P`, `FUGR/FF` for a function module,
`CLAS/OC`, `TABL/DS` for a structure). Without `--type`, the search also returns structures and
other types; `--type TABL` returns transparent tables only. Exit 0 also when nothing matches
(`SEARCH: 0 objects`).

If any result in a typed search lacks a package, `search` makes one extra quick search with the
main type for `PROG/P`, `FUGR/F`, `DTEL/DE`, `DOMA/DD`, `TABL/DT`, `TTYP/DA`, `TRAN/T`, `DDLS/DF`
or `MSAG/N`. For each match without a package, the lookup fills in the package and any missing
description it finds. Classes (`CLAS/OC`) and interfaces (`INTF/OI`) report their packages in the
first reply. There is no extra lookup for function modules (`FUGR/FF`), so a missing package
stays `package=?`.

If the extra lookup fails, the package stays `package=?` and `search` prints a warning to stderr.
For example, if the lookup returns HTTP 500:

```text
W: the package lookup failed (HTTP 500); package=? stays
```

A release that ignores the type filter answers objects of other types. ABAPReach drops them, and
every object whose name does not match the pattern, and says so on stderr:
`W: the reply held objects of other types; N left out (the result may hold fewer than --max objects)`.
A system without the search route answers `the object search answered HTTP 404: this system does
not offer the object search on this route`. The 7.50 and 758 systems list the search in their ADT
discovery. The 7.40 system has an empty HTTP discovery but still answers the search over ADT HTTP
(checked live on the 7.40 test system).

## Find where an object is used

`where-used` lists the objects that use one object:

```text
abapreach where-used FUNC ZEXAMPLE_FM --max 100 --conn A4H_001
```

`TYPE` is `PROG`, `FUNC`, `FUGR`, `CLAS`, `INTF`, `DTEL`, `DOMA`, `TABL`, `TTYP` or `MSAG`.
`--max` takes 1 to 5000 (default 200). `TRAN` stops with
`where-used of TRAN is not supported: no ADT where-used path exists for a transaction`.
For `PROG`, `FUNC`, `FUGR`, `CLAS`, `INTF` and `MSAG`, names can contain only letters, digits
and `_`. A namespaced name stops with `a namespaced <TYPE> name is not supported yet: <name>`.
DDIC types still accept namespaced names and use the cross-reference tables for them.

For message classes, use `where-used MSAG <CLASS> [--message NNN]`. The class name can have up to
20 characters, with no namespace, and does not have to start with `Z` or `Y`. The search uses ADT
without a cross-reference table fallback. On SAP 758, searching by class mostly finds objects that
name the class. Use `--message` with exactly three digits, such as `007`, to search for uses of one
message. A missing class is an error. If the class does not list that number in the logon language,
ABAPReach prints a `W:` line and still searches. The MCP tool `abap_where_used` takes `type: MSAG`
and the optional `message` argument.

One line per using object, sorted, each once, then a count:

```text
USED-BY PROG ZEXAMPLE_REPORT package=ZEXAMPLE via=ADT
WHERE-USED: 1
```

Exit 0 also with no hit. `--max` cuts the sorted list and prints
`W: N objects found; the first M are shown (--max)` on stderr. Only the objects are listed, not the
lines of code that use the object.

**ADT first, cross-reference tables as the fallback.** `PROG`, `FUNC`, `FUGR`, `CLAS` and `INTF`
always go through the ADT `usageReferences` search, and `via=ADT` marks each line. A DDIC type goes
through it only when the discovery document of the release lists the collection of the type. On the
7.40 system no DDIC type is listed, on the 7.50 system data elements and structures are, and the
758 system lists all of them. Otherwise `where-used` reads the standard cross-reference tables
through the data preview, as `read-table` does: `WBCROSSGT` (type use), `DD03L` for the tables that
use a data element and `DD04L` for the data elements that use a domain. The line says which table
it came from (`via=WBCROSSGT`, `via=DD03L`, `via=DD04L`), and stderr gets one of:

- `W: no ADT where-used for <TYPE> on this release; using cross-reference tables`
- `W: the ADT where-used for <TYPE> answered HTTP <n>; using cross-reference tables`
- `W: no ADT where-used path for a namespaced <TYPE> name; using cross-reference tables`

**`TABL`: tables and structures.** ADT has one collection for transparent tables and another for
structures. ABAPReach reads the table class from `DD02L` and picks the collection. A transparent,
pool or cluster table uses `tables`, a structure uses `structures`, and any other class uses the
cross-reference tables.

The fallback maps an include to its main object (a class pool include to `CLAS`, a function group
include to `FUGR`, otherwise the master `PROG`) and reads the packages from `TADIR` in a few
bounded reads. Where it reaches a limit it says so with a `W:` line, for example the packages of
some objects were not looked up (`package=?`).

**The 64 MiB reply cap.** `usageReferences` has no result limit: a widely used structure such as
`BAPIRET2` answers 15 to 29 MB. ABAPReach reads the reply and refuses one over 64 MiB with exit 1,
`REJECTED: the where-used reply is <n> bytes, over the limit of 67108864 bytes; --max cannot help,
because the system sends the whole list before it is cut`. `--max` only shortens the printed list.

`delete --simulate` keeps its own where-used check and is not changed.

## Locks and object status

`locks` lists the enqueue entries (SM12) of the logon user in the logon client:

```text
abapreach locks --conn A4H_001
abapreach locks --name ZEXAMPLE --conn A4H_001
```

Each entry prints on one line:

```text
ZEXAMPLE ZEXAMPLE mode E transaction SE38 since 2026-01-02 03:04:05
```

The fields are the lock object, the lock argument, the mode, the transaction (or `-`) and the date
and time. A control character prints as `?`. `--name` keeps only the entries whose lock argument
contains the text, ignoring ASCII case. When no entry is left, stdout is `NO LOCKS` and the exit
code is 0.

`locks` needs an RFC connection and the SAP RFC library; it has no `--backend` option. Without an
RFC block on the connection or without the library it stops before any logon with exit 2:
`STOP: locks needs an RFC connection; connection <id> has none` or
`STOP: locks needs the SAP RFC library: <reason>`. A failed logon or call prints
`ERROR: <reason>` and exits 1. The MCP tool `abap_locks` takes `conn` and `name`, runs the same
checks, is always listed and carries `locks` and `count` in its data.

`status <KIND> <NAME>` shows the lock holders, the inactive entry and the last change of one
object:

```text
abapreach status CLAS ZCL_EXAMPLE --conn A4H_001
```

`KIND` is `PROG`, `FUNC`, `CLAS`, `INTF`, `DOMA`, `DTEL`, `TABL` or `TTYP`. The first lines are
the `LOCK:` lines, one per holder, with the entry, the user and the client:
`LOCK: ZPROG ZPROG mode E transaction SE38 since 2026-01-02 03:04:05 user ALICE client 100`. Then
come the `INACTIVE:` lines (whether SAP's list of inactive objects holds an entry, and the entries)
and the `LAST CHANGE active:` and `LAST CHANGE inactive:` lines with date, time and user.

`status` only reads the system and cannot prove that a run finished. When no lock entry matches
the name it prints
`LOCK: none seen (not proof that there is no lock: the lock argument layout is not proven)`.
The lock read asks for the entries of every user and every client by sending `GUNAME` and
`GCLIENT` empty; whether SAP returns the entries of every user and client this way has not been
run against a live system.

`status` reads the object itself through the backend that `--backend adt|rfc` pins, or through ADT
HTTP first with the RFC fallback when no backend is pinned. The `LOCK:` lines always need RFC,
whatever `--backend` says: without an RFC connection or when the RFC call fails, the line is
`LOCK: UNKNOWN: <reason>`. When the object read succeeds, any `LOCK: UNKNOWN:`,
`INACTIVE: UNKNOWN:` or `LAST CHANGE: UNKNOWN:` line makes the exit code 1; without such a line
it is 0. A connection without RFC therefore never ends `status` with 0. There is no MCP tool for
`status`.

After a `run` command that ends `RUN_UNKNOWN`, an unsettled `TRAN` create, or an unsettled `create` or
`deploy` of a DDIC object or `TEXT`, an `I:` line on stderr names the checks to run:
`I: check with abapreach status <KIND> <NAME> --conn <id>, abapreach locks --conn <id> and abapreach dumps --conn <id>`.
When there is no object to name, the line names only `locks` and `dumps`:
`I: check with abapreach locks --conn <id> and abapreach dumps --conn <id>`. That happens for a
`TRAN` create or a `TEXT` create or deploy, and for a report or snippet run whose temporary class
is not named. `TRAN` has no deploy. `unlock` uses [its own recovery warnings](deploy-safety.md#lost-reply-or-missing-confirmation)
instead of this `I:` hint.

### Remove your own locks

`unlock` removes your own SM12 locks. It is supported only on SAP_BASIS 758, where a separate
SAP check verified removal of a program lock. Removal has not been verified on 7.50 or 7.40.
ABAPReach does not check the release.

```text
abapreach unlock --name <NAME> --plan <FILE> [--simulate] --conn <ID>
```

Use the CLI; there is no MCP tool. Both `--name` and `--plan` are required, even with `run: direct`.
There is no `--backend`, `--base` or `--no-write` option. A blank name stops with exit 2:
`STOP: unlock needs a non-blank name; it would plan every own lock`.

Both forms stop before connecting to SAP and exit 2 if either policy is off. With `run: off`, the
message is `STOP: run is off for <conn> (policy run)`. With `write: off`, it is
`STOP: unlock is refused for <conn> (policy write: off)`. If both are off, the `run` message wins.

First save a plan, replacing `<ID>` with your connection ID:

```text
abapreach unlock --name ZEXAMPLE --plan unlock.json --simulate --conn <ID>
```

Review the entries and the [warning about the lock holder](deploy-safety.md#remove-own-locks)
before running the removal:

```text
abapreach unlock --name ZEXAMPLE --plan unlock.json --conn <ID>
```

`--simulate` removes nothing. It reads the logon user's entries in the logon client over RFC and
keeps entries whose lock argument contains the name, ignoring ASCII case. A short name can match
locks on several objects. Without an RFC connection or the SAP RFC library, it exits 2 with
`STOP: unlock needs an RFC connection; connection <id> has none` or
`STOP: unlock needs the SAP RFC library: <reason>`. A failed logon or call prints `ERROR: <reason>`
and exits 1.

When `--simulate` saves a plan, stdout lists one line per included entry:
`<GNAME> <GARG> mode <GMODE> since <date> <time>` (lock object, argument, mode, date and time).
If the plan has no entries, stdout says `NO LOCKS`. Either way, the last line is `plan -> <file>`
and the exit is 0 unless an entry was skipped as unsafe.
If a matching entry contains a control character, a trailing blank or a value too long to use in
the removal code, ABAPReach leaves it out and prints `ERROR: row <GNAME> <GARG>: <FIELD> is not a safe literal`
on stderr. It still writes the plan and exits 1, even if it skipped every match and stdout says
`NO LOCKS`. Read the errors before trusting `NO LOCKS`. If ABAPReach cannot save the plan, it
prints `ERROR: plan file cannot be written: ...` and exits 1.

Without `--simulate`, ABAPReach uses the plan without asking. The plan does not expire. Before
connecting, the command stops with exit 2 if it cannot read the plan (`STOP: plan file cannot be read: ...`),
if a row contains an unsafe value or if the connection ID or name differs
(`STOP: plan file is for other arguments`). An empty
plan prints `NO LOCKS` and exits 0 without connecting or printing a warning.

When the removal runs, stdout has one line per plan row:
`<STATUS> <GNAME> <GARG> mode <GMODE> since <date> <time>`.

| Status | Meaning |
| :--- | :--- |
| `UNLOCKED` | SAP was asked to remove the entry and the second read no longer found it. |
| `GONE_OR_CHANGED` | The first read found no equal entry, so nothing was removed for this row. |
| `STILL_LOCKED` | SAP was asked to remove the entry, but the second read still found it. |
| `UNKNOWN` | No result could be confirmed for this row. |

A nonzero return from SAP's lock removal also prints `UNLOCK_DELETE_SUBRC <n>`. If the temporary
class run returns a nonzero exit code, `unlock` keeps it. Otherwise `unlock` exits 0 only when
every row is `UNLOCKED`, and 1 if any row has another status. See [Remove own locks](deploy-safety.md#remove-own-locks)
for how the run matches entries and what to do after an interrupt or a lost reply.

## Short dumps

`dumps` lists the ST22 short dumps from table `SNAP`, newest first, and `dump` shows one of them:

```text
abapreach dumps --date 20260101 --rows 10 --conn A4H_001
abapreach dump 20260105/101500/apphost_A4H_00/DEVUSER/001 --conn A4H_001
```

`dumps` shows the dumps of the logon user from the last 7 days (one more day covers the time
zone). `--date YYYYMMDD` starts on that day. `--user U` shows another user's dumps, `--all` shows
every user's, as ST22 does, and the two cannot be combined. `--rows` takes 1 to 1000 (default 20).
One line per dump, or `(no dumps)` when there is none:

```text
20260105 101500 DEVUSER 001 error=COMPUTE_INT_ZERODIVIDE program=ZEXAMPLE include=ZEXAMPLE line=12 id=20260105/101500/apphost_A4H_00/DEVUSER/001
```

`id` is the argument of `dump`: `DATUM/UZEIT/AHOST/UNAME/MODNO`. `dump` prints the error, program,
include, line, user and client, the short text from `SNAPT` (in English, else in the logon
language, else in the first language the table has) and the source lines from five before to five
after the failing line, with `>` on it. It prints only these decoded fields, never the raw dump
content. A class method include (a name with `=`) cannot be read, and the excerpt says so
(`(source <name> not read: not a program or include name)`). A dump of another user needs `--all`
(`STOP: the dump belongs to user X, not to the logon user; a dump of another user needs --all`).
A dump that does not exist is `REJECTED: dump not found: <id>` (exit 1).

**`--all` is a display filter, not an access boundary.** `SNAP` is not on the default
`read_table_denied` list, so `read-table SNAP` and `sql` can already read every user's dumps where
the data preview allows it. Which dumps a user can read is decided by the SAP authorizations of the
logon user. A dump can hold the values of variables; the output is masked for configured secrets,
but nothing else is removed.

**Release differences.**

- **7.50.** The data preview refuses `SNAP`. ABAPReach recognises the refusal by its English
  text (`You cannot display SNAP with the standard tools`). Over ADT HTTP, it then tries RFC if
  configured, unless you pinned `--backend adt`. The MCP tools `abap_dumps` and `abap_dump` also
  try RFC when configured. If the CLI cannot fall back because ADT is pinned or RFC is not
  configured, it stops with exit 2:
  `SAP does not show SNAP in the data preview of this release; use --backend rfc to read it through RFC_READ_TABLE`.
  The RFC paths read `SNAP` through the standard function module `RFC_READ_TABLE`, a field group at a time.

  For `dump` and `dumps`, ADT HTTP logs on in the SAP user's default language, while RFC uses the
  server entry's `lang` (default `EN`). In another logon language, ABAPReach shows the preview
  error as SAP returned it. On the CLI, use `--backend rfc` with `lang` set to `EN` if you get
  that error.
- **7.40 and 758.** The data preview reads `SNAP` directly.
- **Dump content.** A dump is stored in the columns `FLIST` to `FLIST08` (eight columns of 200
  characters). ABAPReach reads all of them; the reference tooling reads `FLIST` to `FLIST05` only.
  On the RFC fallback, a column group the release does not have is skipped.
- **Limits.** `dumps` reads at most 5000 matching rows and refuses a larger match
  (`5000 or more dumps match; narrow the list with --date or --user`). `dump` refuses a dump of
  1000 rows or more as too large.

## Ping the system

`ping` shows the system, the application server instance that answered and the round trip time:

```text
abapreach ping --conn A4H_001
abapreach ping --backend rfc --conn A4H_001
```

```text
backend ADT HTTP
instance apphost_A4H_00
system id A4H
kernel 753
database DB6
os Linux
round trip 142 ms (includes logon)
```

Without `--backend`, `ping` tries ADT HTTP first and moves to RFC only if the ping request was not
sent. The first line names the backend that answered. `--backend adt` and `--backend rfc` pin the
path (`rfc` is the SAP GUI library or the NW RFC SDK), so you can see the instance each path
reaches. A line with no value on a path is left out.

`read-table`, `sql`, `search`, `where-used`, `fields`, `status`, `transport-log` and `delete` take
`--backend adt|rfc`. With the flag, the command never falls back. When both paths are configured
and no backend is pinned, the commands start on ADT HTTP and can move to RFC when ADT HTTP cannot
be reached. `transport-log` also moves when the ADT HTTP session keeps no state. In both cases
nothing has been written, and a run that was sent is never repeated. See
[Deploy safety: Delete](deploy-safety.md#delete) for the delete fallback rules. For `status`,
`--backend` pins the object read only; the lock lines always need RFC. `doctor` probes every
configured path.

| | ADT HTTP | RFC |
| :--- | :--- | :--- |
| Source | `GET /sap/bc/adt/system/information` | `RFC_SYSTEM_INFO` |
| Instance | `ApplicationServerName` | `RFCDEST` |
| Lines | system id, kernel, database, os | system id, release, kernel, database |
| Round trip | the call, with the logon | the call alone, after the logon |

The round trip is the time of that one call. Over ADT HTTP it is the first request of the
session, so it includes the TLS connect and the logon, and the line says
`(includes logon)`. Over RFC it is the time of the function call alone. Exit 0 when the system
answered; otherwise the usual connection failure.

`ping` and `doctor` compare the configured `systemId` with the SID the system reports, ignoring
case. On a mismatch, `ping` prints `ERROR: systemId <configured> but the system answers <real>` on
stderr and exits 1. `abap_ping` returns that line as an error result. With no SID, `ping` prints
`W: SID not checked: <reason>` on stderr without changing its exit code. The reason is
`no system id in the reply` or the reason the reading failed, such as
`no /system/information on this release`. `doctor` puts the same error or warning on stdout after
its `instance` line. A mismatch makes `doctor` exit 1; a missing SID does not fail the check. If
the reading fails, `doctor` prints `instance unknown (<reason>)` before the warning.

The 7.40 system has no `/system/information` (HTTP 404). `ping` over ADT HTTP then prints
`instance unknown (no /system/information on this release)` and still exits 0; use
`--backend rfc` to see the instance. HTTP 406 gives `instance unknown (HTTP 406)`. The host address
and the database server of the reply are never printed.

`ping` prints the instance name with the host, as SAP reports it (`<host>_<SID>_<NN>`).
`doctor` prints the same reading from the one session that answered, with the host masked:
`instance ***_<SID>_<NN>`, or `instance ***` for a name that does not have that form. A failed
reading shows `instance unknown (<reason>)` in both and does not change the verdict of `doctor`.
The reason is one of a fixed set: `no /system/information on this release`, `HTTP 406`, `HTTP <status>`, `request failed`, `no answer`, `not authorized` or `unreadable reply`; it is never the text
of an error. Over MCP, `abap_ping` prints the name with the host like `ping`; see
[MCP](mcp.md#new-read-tools-0180).

ABAPReach hides a configured secret (the password or the SAProuter route) in the values that
`ping`, `doctor` and `abap_ping` print. Three rules apply:

- A secret inside a value is replaced in place by `***` when the letter case matches exactly:
  a kernel text `a secret-pw b` prints `kernel a *** b`.
- A value that is a secret, or a part of one, prints as `***`, letter case ignored: `release ***`.
  The host and the SID of the instance name follow this rule on their own. They also print `***`
  when they overlap an occurrence of a secret in the name. A SID that is part of the password
  gives `instance appx_***_00` and `system id ***`. The instance number is not tested on its own,
  but the scrub of rule 1 still runs on the whole line. `doctor` already masks the host; when the
  SID is masked too, its line is `instance ***`.
- A value is cut at 64 characters after the scrub, so a name longer than that loses its end,
  which can hold the SID and the number.

The SID check above is not affected: it compares the SID as SAP reported it, before any masking.

## Inactive objects, activation and ABAP Unit

`inactive` lists the inactive objects of the logon user, one line `<ADT type> <name> <user>` each
(`PROG/P`, `PROG/I`, `CLAS/OC`, `INTF/OI`, `FUGR/F`, `FUGR/FF`, DDIC types, and so on). An include also
names its main program. Methods and other parts of a class are not listed, only the class. A reply that
names no user (the flat 7.40 feed) prints `?` as the user; the person responsible for the object that
feed may carry is never read as the owner of the inactive version. An entry that marks an inactive
deletion ends with ` deleted`.

```text
abapreach inactive --conn A4H_001
abapreach inactive --all --conn A4H_001
```

`--all` asks the system for every user's entries (`?USERNAME=*`). A release that does not offer the
filter answers with an error and the command says so.

`activate` activates inactive objects by the tokens `inactive` prints. It runs one `POST
/sap/bc/adt/activation` per object, then reads the inactive list again: an object counts as active only
when it is no longer listed. The exit code is 0 only when every object is active.

```text
abapreach activate --simulate PROG/P:ZEXAMPLE CLAS/OC:ZCL_EXAMPLE --conn A4H_001
abapreach activate PROG/P:ZEXAMPLE CLAS/OC:ZCL_EXAMPLE --conn A4H_001
```

- Accepted types: `PROG/P`, `PROG/I` (activated under its main program), `CLAS/OC`, `INTF/OI`, `FUGR/FF`.
  `FUGR/F` and every other type stop with the reason; DDIC objects go through the DDIC deploy.
- Only Z and Y objects of the logon user. The user comes from the inactive list; when the list names none
  (7.40), the author of the inactive version in the version feed decides. An object that is not listed,
  belongs to someone else or has an unknown owner rejects the whole call before any activation. An
  entry marked `deleted` is refused with the reason: activating it would complete the deletion.
- ABAPReach reads `T000` first and refuses a productive client (`CCCATEGORY P`). A client that `T000`
  does not list or that cannot be read is refused too.
- `--simulate` runs every check above and prints `SIMULATED_OK <token> user <user>` per object.
- A transportable class answers the first request with a worklist and activates nothing; ABAPReach sends
  the second request with exactly that list, as the deploy does, and only when the list stays inside the
  class.

`aunit` runs ABAP Unit with harmless tests of every duration (no coverage):

```text
abapreach aunit CLAS ZCL_EXAMPLE --conn A4H_001
abapreach aunit --package ZEXAMPLE --conn A4H_001
abapreach aunit --tr A4HK900001 --conn A4H_001
```

Each alert prints `<kind> <level> <prog> <class>-><method>: <text>`, then `TESTS: <n> methods, <m> alerts`
and `AUNIT: ACTIVE` (no alert) or `AUNIT: REJECTED`. The exit code is 0 only without alerts. A
`--package` or `--tr` batch prints a block `== <TYPE> <NAME> ==` per object, `SUMMARY: <n> OK, <m> FAILED`
and a `FAILED <TYPE> <NAME>: <reason>` line each; an error on one object counts as failed and the batch
goes on. An `aunit` batch without objects exits 1.

- Test code runs on the SAP system, so `aunit` counts as running code: the policy `run` (`off`, `plan`,
  default `plan`, or `direct`) must not be `off`, and a productive client is refused. `aunit` needs no
  plan file under `plan` or `direct`: it runs the test classes of the named objects only.
- Types `PROG`, `CLAS` and `FUGR`; plain Z and Y names. An object that does not exist is rejected.
- `--package` takes the programs, classes and function groups of the package (`TADIR`, not deleted);
  program includes are skipped. `--tr` takes the request and its tasks: `R3TR` programs, classes and
  function groups, and the parts of a class (`LIMU METH`, `CPUB`, `CPRO`, `CPRI`, `CLSD`, `CINC`,
  `CDEF`, `CIMP`), which stand for the class. `LIMU FUNC` stands for its function group. `LIMU REPS`
  and `REPT` stand for their class, function group or program. In a transport batch, `aunit`
  reports `NOT-CHECKED INTF <name>`, `NOT-CHECKED DDLS <name>`, `NOT-CHECKED ENHO <name>` and
  `NOT-CHECKED PROG <include>` for those entries. It also prints `NOT-CHECKED` for an object
  without a plain `Z` or `Y` name or a `LIMU FUNC`, `LIMU REPS` or `LIMU REPT` entry it cannot map.
  Only other `LIMU` parts count toward `W: N request entries (other LIMU parts) are not mapped
  to an object`. If the request's `E071` read returns 5000 rows, the command stops with
  `the E071 read returned 5000 rows and may be cut; nothing was run`. `abap_aunit` uses the same
  transport rules for its `tr` argument. A batch holds at most 100 objects on the CLI. The MCP
  tools `abap_aunit` and `abap_atc` refuse batches of more than 60 objects so the confirmation
  form can show the full list.

`atc` runs ABAP Test Cockpit checks by sending ADT requests over ADT HTTP or RFC SADT. It requires
`--conn` and needs no plan file. Choose one `PROG`, `CLAS` or `FUGR` by name, a package, or a
transport request:

```text
abapreach atc CLAS <NAME> --conn <CONN>
abapreach atc --package <PACKAGE> --variant <V> --conn <CONN>
abapreach atc --tr <request> --backend rfc --conn <CONN>
```

- As with `aunit`, only plain Z and Y object names qualify, and a batch holds up to 100 objects.
  `--package` takes the programs, classes and function groups in that package, skipping program
  includes and leaving out subpackages. `--tr` uses the request and task rules above.
- Without `--variant`, `atc` uses the system check variant from ATC customizing. If the variant
  has no global row in `SCICHKV_HD`, `atc` prints `REJECTED:` and runs no check.
- A missing single object gives `REJECTED:`. In a batch it gives `NOT-CHECKED <TYPE> <NAME>`.
  Unlike `aunit`, any other error when checking whether an object exists ends the whole run: no
  object is checked, and the command prints `ERROR:` or `REJECTED:` and exits 1. One exception: if
  ADT HTTP gives no reply, RFC is configured and `--backend` is not set, `atc` starts again over
  RFC. If no objects remain, the command exits 1 and reports
  `W: no PROG, CLAS or FUGR object (Z/Y) to check` without a `REJECTED:` prefix.
- Each finding prints `<priority> <TYPE> <NAME> <location> <check title>: <message>`.
  A line longer than 400 characters keeps the first 400 and adds `...`. The location is
  `<name>:<start>`, `<start>`, `<name>` or `-`. For a method location `<name>:<start>`, the line
  number counts from the start of the method, not the class source. The report omits exempted
  findings. An empty list does not prove that SAP checked an object.
- The report ends with `ATC: <n> findings (<a> priority 1, <b> priority 2, <c> priority 3)`.
  The command exits 1 if it lists a priority 1 finding, if it lists 10000 or more findings
  (the list may be cut), or if SAP does not mark the worklist complete. Otherwise it exits 0.
  It prints the report in either case, without an `ERROR:` or `REJECTED:` prefix on the report.
  If SAP's finding count differs from the list or is missing, that alone adds only a `W:` line.
- The run request has a 600 s limit over ADT HTTP and no limit over RFC. If the reply is lost,
  ABAPReach does not send the run again. When the check itself fails or is refused, the command
  exits 1 with `ERROR:` or `REJECTED:`, except for the empty batch described above.
- The `run: off` policy blocks `atc` with `STOP` and exit 2. Both `run: plan` and `run: direct`
  allow it, including with `write: off`. ABAPReach refuses a productive client or one whose
  role it cannot read.

`inactive`, `activate`, `aunit`, `atc` and `gate` take `--backend adt|rfc` like `deploy`. Without
it they start on ADT HTTP if configured, or RFC SADT otherwise. If the first ADT HTTP reply
shows a stateless session and RFC is configured, the command starts again over RFC before any
write. This stateless-session fallback does not apply to `gate --no-atc --no-aunit`. On fallback,
the command prints
`NOTE: ADT HTTP failed before anything was written; falling back to RFC SADT`. If the RFC attempt
exits 0, the first diagnostic is `NOTE: ADT HTTP session is stateless on this release`; otherwise
it keeps its `ERROR:` prefix. Over RFC, these commands print `backend: rfc` and `reason: <why>`
ahead of their output. `gate` with both skip flags does not print those lines.

With `--backend adt` or without an RFC route, `atc` can check an existing object on a stateless
session. A 404 on such a session does not prove that an object is missing. On an existence check,
`atc`, `aunit` and the run sections of `gate` give a reason with the hint `use --backend rfc`
instead of treating the object as missing. `run PROG` does the same for its report when the
connection has no RFC route.

`run PROG` and `run SNIPPET` choose the backend the same way; `run CLAS` needs no stateful session
and stays on ADT HTTP. The plan file of a run records the backend its simulate used, and the run
keeps to it.

## Check a transport request

Pass a transport request number as `<TRKORR>`. `gate` checks that request for object conflicts,
table key conflicts and inactive objects. By default it follows those checks with ABAP Test
Cockpit (ATC) and ABAP Unit in a second session on the same backend. It releases nothing.

```text
abapreach gate <TRKORR> [--no-atc] [--no-aunit] [--variant <V>] [--backend adt|rfc] --conn <ID>
```

- `--no-atc` skips ATC; `--no-aunit` skips ABAP Unit. Use both flags to run only the transport
  checks, without running code. This works with `run: off` and in a productive client.
- `--variant` selects the ATC check variant. The default is the system check variant. Combining
  `--variant` with `--no-atc` stops with exit 2 before connecting.
- `--backend` pins the command to ADT HTTP (`adt`) or RFC SADT (`rfc`). Without it, a gate with
  either run enabled switches from stateless ADT HTTP to RFC when RFC is configured, as described
  above. Over RFC, it prints `backend:` and `reason:` first unless both skip flags are set.

With either run enabled, `run: off` stops the command before connecting, and a productive
client causes a rejection before the transport checks (exit 1, no transport report). The run
sections accept up to 100 `PROG`, `CLAS` or `FUGR` objects with Z or Y names. ATC checks one
object per run. Over the limit, each enabled section prints `REJECTED:` and reports `failed`;
neither run starts.

If the request has no eligible objects, `gate` opens no run session. Its run sections are
`skipped` and the gate can still pass. In that case `aunit --tr` and `atc --tr` exit 1. If the
run session cannot open, `gate` keeps the transport report, prints a `REJECTED:` line in each
enabled section, marks those sections `failed` and exits 1.

### Exit codes and the `GATE:` line

| Exit code | Meaning |
| :--- | :--- |
| 0 | The transport checks passed, and no run failed. |
| 1 | A check or run failed, the transport checks were incomplete, or a technical error prevented a report. |
| 2 | The command stopped, for example on `run: off` with a run enabled. No `GATE:` line. |

Except on exit 2 or after an interrupt (exit 130), the last line on stdout has one of these forms:

```text
GATE: PASS transport=ok atc=<section> aunit=<section> notchecked=<N>
GATE: FAIL transport=<state> atc=<section> aunit=<section> notchecked=<N>
GATE: FAIL transport=incomplete atc=skipped aunit=skipped
```

In a report, `<state>` is `ok`, `fail` (conflicts or inactive objects) or `incomplete`
(the transport checks could not finish). Each `<section>` is `skipped`, `failed` (the section
could not start), or `<n>ok/<m>failed`, where `<n>` and `<m>` count successful and failed objects.
For `PASS`, each section must be `skipped` or report `0failed` in its count. The last form has
no `notchecked=` field and means the command failed without producing a report.

A `NOT-CHECKED` line names an entry the gate did not check. These lines do not cause failure.
`notchecked` counts distinct `NOT-CHECKED` lines, including `NOT-CHECKED KEY` and
`NOT-CHECKED INACTIVE`. Two lines that differ only by `R3TR` immediately after `NOT-CHECKED`
count once.

## Create a transport request

Use `create TR` to open a transport request for the SAP logon user over ADT HTTP. SAP assigns
the request number. The command is available on the CLI only; the MCP create tool does not accept `TR`.

```text
abapreach create TR --text '<description>' --conn <id> (--package <pkg> | --customizing) [--simulate]
```

Replace `<id>` with your connection ID and use a description of at most 60 characters. Pass
exactly one of `--package <pkg>` or `--customizing`. A workbench request needs `--package <pkg>`
to name its package. A customizing request uses `--customizing` and takes no package.

Start with `--simulate`. It prints `WILL CREATE TR` with the request type, owner and description,
and sends no POST. Remove `--simulate` to create the request. A confirmed create prints
`CREATE: TR <number> (workbench)` or `CREATE: TR <number> (customizing)` and exits 0.

The CLI stops with `STOP` and exit 2 if you pass `--tr`, combine `--package` with `--customizing`,
or supply an object name, `--fugr`, `--subc` or a `FILE` argument to `create TR`. Using
`--customizing` with any other create kind also gives `STOP` and exit 2. If you pass neither
`--package` nor `--customizing`, the CLI stops with `STOP: a workbench request needs --package <package>`
and exits 2. The CLI checks for the missing option before sending any request, even with `--simulate`.

`CREATE: REJECTED` and `CREATE: UNKNOWN` both exit 1. If the result is unknown or the command stops
after sending the POST without printing a verdict, check SAP before rerunning. See
[Deploy safety](deploy-safety.md#create-a-transport-request) for the recovery steps.

## Delete a transport request

To delete an empty transport request you own, simulate first. Use your request number and
connection ID in both commands:

```text
abapreach delete TR:DEVK900001 --simulate --plan request.plan --conn DEV_100
abapreach delete TR:DEVK900001 --plan request.plan --conn DEV_100
```

See [Deploy safety: Delete a transport request](deploy-safety.md#delete-a-transport-request)
for the checks and what to do if the result is uncertain.

## Read a transport request log

`transport-log <TRKORR>` shows one transport request and the steps of its log from the connected
system:

```text
abapreach transport-log DEVK900001 --conn A4H_001
```

The request number is checked before any connection: three letters or digits, `K`, six digits
(`[A-Z0-9]{3}K[0-9]{6}`). A malformed number, a number that SAP does not know and a task number
stop with exit 2. The command reads the request line from `E070` through the data preview, then
the log through a temporary class in `$TMP` that it creates and removes. It reads the connected
system only.

The output starts with the `REQUEST` line, then one line per log action, then one `SUMMARY:` line
per system:

```text
REQUEST DEVK900001 status R target QAS owner USER
DEV E Export 2024-01-15 10:20:30 rc=0
QAS I Import NOT DONE
QAS H Import of Dictionary Objects 2024-01-16 09:15:00 rc=8
PRD I Import 2024-01-16 10:00:00 RUNNING
SUMMARY: DEV EXPORTED rc=0
SUMMARY: QAS FAILED rc=8
SUMMARY: PRD RUNNING rc=-
```

An action line ends in `rc=<n>`, `NOT DONE` or `RUNNING`. The status of a `SUMMARY:` line is one of
`EXPORTED`, `IMPORTED`, `NOT EXPORTED`, `NOT IMPORTED`, `FAILED` or `RUNNING`; `rc=-` means no action
carried a return code. When the request has no log action, the output is the `REQUEST` line and
`NO LOG`. The exit code is 0 when the log was read, also when an import failed.

`transport-log` takes `--backend adt|rfc` and a pinned backend never falls back. It creates a
temporary class, so the command is refused on a productive client (`T000` category `P`) and on a
system that does not allow repository changes; on a connection with `write: off` it is refused
before any connection. `run: off` does not refuse it.

The MCP tool `abap_transport_log` takes `conn` and `tr`, is always listed, creates and removes the
same temporary class and applies the same checks. Under `mcp_write: off` the call is refused. It
takes the single in-flight write slot and runs without a question and without a token.

## Message classes

A message class (`MSAG`) groups numbered SAP messages. Read an existing class to get an editable
abapGit XML file. To start a new class, create it empty and then deploy its messages.

### Read a message class

```text
abapreach read MSAG <NAME> <OUT_FILE> [--force] [--backend adt|rfc] --conn <ID>
```

You can read SAP standard and custom message classes, except for namespaced names. Do not pass
`--include`, `--fugr`, `--main` or `--lines`. The read opens a session in the class's master
language and writes only that language to the XML. The last line on stdout is `hash <hex>`; save
that value for `deploy --base`.

On stderr, the `W: not in the file: ...` line counts translations, numbers that exist only in other
languages, self-explanatory flags, long texts and numbers that are not three digits. A count can
say `not checked`. Keep the XML for editing message texts, not as a backup of everything in the
class. The read needs no temporary class and works with `--no-write` or `write: off`.

### Deploy messages

```text
abapreach deploy MSAG <NAME> <FILE> [--simulate] [--base <hash>] [--tr <request>]
    [--backend adt|rfc] --conn <ID>
```

Deploy accepts only names that start with `Z` or `Y`. In the XML from `read`, keep the root's
`serializer="LCL_OBJECT_MSAG"` attribute. All message rows must use the live class's master language.
Use three-digit numbers. The limit is 73 UTF-16 units per message text and 60 for the description.
An added or changed text must not be empty or end with a blank. A changed description must not
end with a blank either.

Deploy treats the file as the whole class and deletes any message you leave out.
Do not trim the file down to just the messages you want to change. Run `--simulate`
without `--tr` and read the report before deploying. It compares the file with the live class
without writing to SAP. It shows the changes, which translations stay or would be lost, and
warnings about long texts. A passing plan prints `live hash <hex>` and `SIMULATED_OK`; a rejected
plan can give `REJECTED:` lines. If there is nothing to deploy, it prints `no changes`. If the
plan needs more SELECT statements than one SAP session allows, change fewer messages at a time
and keep the other messages in each file.

Use `--base` to require that the live hash still matches and prevent automatic backend fallback.
If ADT HTTP cannot keep a stateful session, ABAPReach can switch to RFC if it is configured and
you supplied neither `--backend` nor `--base`. Without that switch, a simulation can still pass
with a note, but a deploy that needs to write stops. If you switch backends yourself, read and
simulate again on the chosen backend.

A deploy locks the class and checks it again before writing. For a transportable class, use
`--tr` if the lock does not already name a request. If it does, any `--tr` you supply must match
it. Do not supply `--tr` for a local class. Changes go live without an activation step, and the
XML supplies no translations. See [Message classes in Deploy safety](deploy-safety.md#message-classes)
for when a deploy needs a temporary class and what the read-back status means.

### Create an empty message class

```text
abapreach create MSAG <NAME> --text <TEXT> --package <PACKAGE> [--tr <request>]
    [--simulate] [--backend adt|rfc] --conn <ID>
```

Use a name that starts with `Z` or `Y` and a description of 1 to 60 UTF-16 units without a
trailing blank. A transportable package requires `--tr`; do not pass it for a package whose name
starts with `$`. There is no file argument. The connection's `lang` becomes the master language,
and `deploy` adds the messages after creation.

Create rejects an existing class. Use `--simulate` to check whether the class can be created
without sending a write. If ADT HTTP cannot keep a stateful session, create and its simulation
fall back to RFC when configured, unless you pin `--backend adt`. ABAPReach sends the create
request once and checks the result by reading the class back. See
[Deploy safety](deploy-safety.md#message-classes) for the result and transport checks.

### Delete a message class

```text
abapreach delete MSAG:<NAME>... [--simulate] [--tr <request>] [--backend adt|rfc] --plan <FILE> --conn <ID>
```

Use names that start with `Z` or `Y` and have at most 20 characters. You can delete several
message classes in one batch. ABAPReach reads each in its own master language. Do not mix `MSAG`
with other types. A mixed batch stops before connecting:

```text
STOP: a delete batch with MSAG holds MSAG rows only; delete <others> with a second delete command
```

Run with `--simulate` first. It reads SAP without creating a temporary class and saves a local
plan. Review the message count, translation and long-text warnings, and where-used results before
running the same command without `--simulate`. A delete takes effect immediately. It removes the
translations of every message, and ABAPReach cannot restore the class.

For a transportable class, use `--tr` if the SAP lock does not name a request. If it names one,
any `--tr` you supply must match it. For the local-package rules, what goes into the plan, and
how to read the result, see [What delete writes and verifies](deploy-safety.md#what-delete-writes-and-verifies).

`--backend adt|rfc` pins the backend with no fallback. Use the same value for both commands.
Without `--backend`, if ADT HTTP cannot keep a stateful session, ABAPReach switches to configured
RFC and prints a `NOTE:`. If ADT is pinned or RFC is not configured, an otherwise passing
simulation still reports `SIMULATED_OK` with a `NOTE:`, but the delete is `REJECTED`.

With [`write: off`](#refuse-writes-on-a-connection), deploy, create and delete are refused, but all
three simulations are allowed. For the same operations over MCP, see
[Message classes in MCP](mcp.md#message-classes-msag).

## DDIC objects and transaction codes

Data elements (`DTEL`), domains (`DOMA`), tables (`TABL`: transparent tables and structures), table
types (`TTYP`) and transaction codes (`TRAN`) use the same commands. The source of a DDIC object is its
XML, which `read` writes; `TRAN` has no source and is created with `--prog`:

```sh
abapreach read DTEL ZDE_EXAMPLE ./ZDE_EXAMPLE.xml --conn A4H_001
abapreach deploy DTEL ZDE_EXAMPLE ./ZDE_EXAMPLE.xml --simulate --base HASH_FROM_READ --conn A4H_001
abapreach deploy DTEL ZDE_EXAMPLE ./ZDE_EXAMPLE.xml --base HASH_FROM_READ --conn A4H_001
abapreach create TRAN ZEXAMPLE --prog ZEXAMPLE_REPORT --text 'Example transaction' --simulate --conn A4H_001
abapreach delete --simulate TRAN:ZEXAMPLE --plan delete.plan --conn A4H_001
```

Deploy, create, delete and their simulations use a runner: a temporary helper class ABAPReach
creates in SAP in `$TMP`, runs and removes. The system must allow repository changes and the user
needs developer authorization for that class. Reads can use the class or run without it.

`read TRAN` reads the transaction through the data preview (tables `TSTC`, `TSTCT` and
`TADIR`) and creates the class only when the preview is refused, with
`NOTE: read TRAN by data preview failed (<reason>); using the temporary class`. A read by preview
creates no class and prints no `RUNNER:` line. It takes the text in the language of `lang` (the
server entry, default `EN`), also over ADT HTTP; when there is no text in that language but the
transaction has texts in other languages, stderr gets
`W: no text in language <lang>; the transaction has texts in: <list>`. Simulate, create and delete
still use the temporary class.

### Reading without a temporary class

For `DTEL`, `DOMA`, `TABL`, `TTYP` and `TEXT`, `read` tries the RFC reader first when the connection
has an `rfc` block, unless you specify `--backend adt`. This includes `--backend rfc` and RFC-only
connections. `abap_read_source` has no backend argument and tries the reader on every connection
with an `rfc` block.

The reader works only on SAP release 758 and returns the active definition. On other releases,
including 7.40 and 7.50, the reader falls back to the class unless a guard blocks it. For `DTEL`,
the object's master language must match the connection's `lang`. A successful RFC read prints the
hash and skips the class and repository preflight. There is no `RUNNER:` line. The package preview
adds a `package` line; if that preview fails, the read still succeeds with a `W:` line.

If the reader is unavailable, ABAPReach prints
`NOTE: read <TYPE> over RFC is not available (<reason>); using the temporary class`. Reasons include
an unavailable RFC library, a connection failure during RFC logon, an unsupported release, a
missing or refused function module, no active definition, or a value the reader cannot write. A refused RFC logon instead gives
`ERROR: <error>` (exit 1 on the CLI), with no class. Without a write guard, an unavailable reader
falls back to the class on the backend the command selects. A missing object still ends `NOT_FOUND`
if the class can check it.

Write guards allow the RFC reader but stop the fallback after the `NOTE:`:

| Guard | Result when the read needs a class |
| :--- | :--- |
| CLI `--no-write` | `STOP: read <TYPE> needs a temporary class in $TMP, which --no-write refuses` (exit 2) |
| `write: off` | `STOP: read <TYPE> is refused for <conn> (policy write: off)` (exit 2 on the CLI); takes precedence over `--no-write` |
| MCP `mcp_write: off` | `STOP: reading <TYPE> needs a temporary class; mcp_write is off for <conn>`; takes precedence over `write: off` |

With one of these guards, a missing object that makes the RFC reader unavailable gives `NOTE:`
and `STOP:`, not `NOT_FOUND`. Without an `rfc` block, or with `--backend adt`, the command goes
straight to the class route. In that case a guard stops it before connecting, with no `NOTE:`.
Extension types also stop before connecting under `--no-write` or `write: off`. `read TRAN` still
tries data preview under `--no-write` and stops only if the preview is refused, after its `NOTE:`.
`--no-write` does not affect reads of `PROG`, `FUNC`, `CLAS`, `INTF` or `MSAG`.

`TRAN` has no deploy; use `create` and `delete`. The `DDIC` conversion rules, the footprint and the
authorizations are in [Deploy safety: DDIC and TRAN](deploy-safety.md#ddic-and-tran). The path each
type takes on the 7.50 and 7.40 systems is in
[Behavior differences: Access path comparison](behavior-differences.md#access-path-comparison-0160-rc6).

### Read a text pool

`read TEXT` writes the active text pool of a program, class or function group as XML and prints
its hash. A pool contains text symbols, selection texts and list headings. The RFC reader and
class-based reads both use the [connection's `lang`](#languages-and-read-back-after-a-write).

```sh
abapreach read TEXT ZEXAMPLE_REPORT ./ZEXAMPLE_REPORT_TEXT.xml --conn A4H_001
abapreach read TEXT ZCL_DEMO ./ZCL_DEMO_TEXT.xml --owner CLAS --conn A4H_001
```

Before trying the RFC reader, ABAPReach uses data preview to find the program that holds the pool.
Without a backend pin it uses ADT HTTP if configured and retries over RFC if ADT HTTP cannot be
reached before sending the request. A refused logon, a lost reply or another failed lookup ends the
read without a class. No matching object, multiple owners, a refused preview or an inactive version
of the pool makes the reader unavailable and follows the fallback rules above.

If the read reaches the class, a missing owner gives `NOT_FOUND` and an ambiguous name gives
`TEXT <NAME> names more than one owner: <list>; give --owner`. If a guard blocks the fallback,
ABAPReach prints the reason in the `NOTE:` and stops instead. Use `--owner PROG`, `CLAS` or `FUGR`
to pick one owner. The flag applies only to `read TEXT`, `deploy TEXT --simulate`, `deploy TEXT`,
`create TEXT` and `delete TEXT`. For other types, the CLI gives `STOP: --owner applies only to TEXT`.
An existing owner with no rows in the selected language can return a successful read with `<TPOOL/>`.
See [TEXT in MCP](mcp.md#text-pool-text) for the tools that accept it.

### Languages and read-back after a write

Set `lang` in the server entry to choose the language (default `EN`). For `DTEL`, `DOMA`, `TABL`,
`TTYP`, `TRAN` and `TEXT`, ABAPReach uses `lang` for reads through the temporary class and for
`deploy`, `create` and `delete` where supported, including simulations. ABAPReach sends `lang`
as `sap-language` over ADT HTTP and as the logon language over RFC SADT. The RFC reader also uses
`lang` and can only read `DTEL` if its master language matches `lang`.

After upgrading, if the SAP user's default language differs from `lang`, ABAPReach can reject a
`--base` hash (MCP `base`) or delete plan from an earlier version, even for a delete batch where
only `TRAN` objects need the class. Read the object again for a fresh hash or simulate the delete
again for a new plan.

To see which backend ran a command:

- CLI `deploy`, `create` and their simulations print `backend: rfc` or `backend: adt`, even when
  the reply is lost. RFC is used when pinned, on an RFC-only entry, or when the command reports
  `NOTE: ADT HTTP failed before anything was written; falling back to RFC SADT` or
  `NOTE: ADT HTTP is stateless on this release; the RFC path is used`.
- CLI `delete` takes `--backend adt|rfc` and prints no `backend:` line for these types. Without the
  flag, it uses RFC on an RFC-only entry or when it prints
  `NOTE: ADT HTTP failed before anything was written; falling back to RFC SADT`
  (also the note for stateless ADT HTTP). Otherwise it runs over ADT HTTP.
- An MCP write uses the backend of its simulation, pinned by the plan token. The write does not
  print a fallback note. `abap_deploy` and `abap_create` print `backend:`; for `abap_delete`, use
  the fallback note from `abap_delete_simulate` or check whether the entry is RFC-only. MCP delete
  does not accept `TEXT`.

### Temporary class creation retry

Starting with ABAPReach 0.18.2, if runner creation over RFC fails with
`protocol error: RfcInvoke: An exception has occurred that was not caught. (RFC code 3)`,
ABAPReach retries once under a fresh class name after confirming that the first class is gone.
The command prints `W: runner create retried once: <reason>` for the retry. This error was
observed only on SAP 7.40, but the retry applies to matching RFC errors on any SAP release.

If the same error happens twice, the rejection reason is
`runner create failed after one retry: <reason>`. See the
[rejection output for each command](behavior-differences.md#sap-740-runner-creation).
You no longer need to run commands one at a time to work around this error. Rerun the command only
if it ends in a rejection.

### Deploy a text pool

`deploy TEXT <NAME> <FILE>` replaces the logon-language pool of the named program, class or
function group. It removes rows absent from the file and leaves other languages alone.

```sh
abapreach read TEXT ZEXAMPLE_REPORT ./ZEXAMPLE_REPORT_TEXT.xml --conn A4H_001
abapreach deploy TEXT ZEXAMPLE_REPORT ./ZEXAMPLE_REPORT_TEXT.xml --simulate --base HASH_FROM_READ --conn A4H_001
abapreach deploy TEXT ZEXAMPLE_REPORT ./ZEXAMPLE_REPORT_TEXT.xml --base HASH_FROM_READ --tr DEVK900001 --conn A4H_001
```

Edit `ZEXAMPLE_REPORT_TEXT.xml`: change, add or remove `TEXTPOOL` rows. Keep the `abapGit` envelope
and the eight leading blanks in a selection text. Pass the hash from `read TEXT` as `--base`
(`HASH_FROM_READ` in the example). The simulation prints the hash of the same live rows as `live hash`.

The `abapGit` envelope wraps `asx:abap`, with one `TEXTPOOL` element per row inside `TPOOL`.
The row fields are `ID`, `KEY`, `ENTRY` and `LENGTH`. SAP looks up `<NAME>` as for `read TEXT`;
the file names no object. A duplicate `ID` and `KEY` pair gives this rejection:
`TEXT file has more than one row with the same ID and KEY`.

`read TEXT` has no `Z` or `Y` prefix requirement. `deploy TEXT` uppercases the name and accepts
only names starting with `Z` or `Y`. `deploy TEXT /UI2/SDTX FILE --simulate` exits 2 before connecting:

```text
STOP: write and delete accept only Z and Y names: /UI2/SDTX
```

Both modes refuse a file with no text rows before connecting (exit 2). A zero-byte file or one with
only blank lines gives `STOP: XML file is empty`. XML with an empty pool, such as `<TPOOL/>` inside
the `abapGit` envelope, gives:

```text
STOP: the file has no text rows; use delete TEXT to remove the pool
```

A row counts only at `ABAPGIT/ABAP/VALUES/TPOOL/TEXTPOOL` or `ABAP/VALUES/TPOOL/TEXTPOOL`, from the
XML root. Stray `TEXTPOOL` elements and pools under an extra outer element do not count. No live
SAP check has measured an empty `INSERT TEXTPOOL`, so deploy cannot remove a whole pool. The
message names `delete TEXT`, which removes the pool; see [Delete a text pool](#delete-a-text-pool).

`--simulate` stops after run 1 and writes no pool. Its unified diff compares the live rows with the
file rows. A live row missing from the file appears as a `-` line:

```text
--- live
+++ file
...
live hash <hash>
TEXT ZPROG: 1 row for program ZPROG in the logon language
SIMULATED_OK
```

The info line uses `rows` for plural counts. An unchanged file prints `live hash <hash>` and
`no changes`. Both results exit 0 if class cleanup succeeds. A program or class without a pool is
compared with an empty pool. Simulation resolves no package or request; `--tr` stops it before
connecting (exit 2):

```text
STOP: --tr does not apply to this operation
```

If `--base` differs from the current hash, the simulation stops after run 1 with exit 2:

```text
STOP: live changed: live hash <live> != --base <base> (--base takes the hash that read prints, not the sha256 of a file)
```

A deploy that writes makes two runs in one temporary class without a pause. The CLI prints run 1's
diff and `live hash` with the result of run 2 when the command ends. Review the diff with a separate
`deploy TEXT <NAME> <FILE> --simulate`, then pass its `live hash` as `--base` on the deploy. Run 1
repeats the simulation. A base mismatch gives the same `STOP:` line and prevents run 2. Without
`--base`, the hash from run 1 becomes the base. An unchanged file ends run 1 without a write.

Run 2 locks the program and, for a transportable package, records the pool on the request. It reads
the pool under the lock and checks the base before `INSERT TEXTPOOL`. It reads the pool back and
compares it with the file. A changed base stops the write before the insert (exit 2):

```text
STOP: Base changed since the diff was shown; run deploy again
```

A lock held by an edit in SE38 or SE80 prevents the write. A failed lock gives
`Lock of TEXT <NAME> failed (rc=<n>): <SAP text>`. If no object has the name, the output is
`REJECTED: TEXT <NAME>: no program, class or function group of that name`.
Both `REJECTED: <reason>` and `PARTIAL: <reason>` print on stdout with exit 1.

Use `--tr` only on the write. The owner's object directory entry (`TADIR`) gives its package.
A package starting with `$` is local and takes no request. For a transportable package, supply a
modifiable workbench request that you own or that contains a modifiable task of yours. Run 2
checks these rules before locking or writing. The package rejections are:

```text
Package <package> is local: a request does not apply
Package <package> is transportable: a request is required
```

For a transportable package, the runner records the pool with object class `ABAP` and the program
as the key. After the insert and read-back, it checks the request and its tasks in `E071` for either
`LIMU REPT` for the program or `R3TR` for the owner. If neither is there, the rejection reason is
`Text pool <program> is not recorded in <request>; nothing was written`. A run-2 rejection does
not prove that nothing was written. The insert can fail, and the read-back comparison and request
check follow the insert. If run 2 ends without `ACTIVE`, follow the recovery steps below.

When a program, class or function group shares the name with another owner, use
`--owner PROG|CLAS|FUGR` on both the separate simulation and the deploy. The CLI passes the chosen
owner to both runs of the deploy. The ambiguity message is the same as for `read TEXT`.

For a successful write, the runner reports the file hash (`FILE_HASH`) and the hash of the pool it
read back (`RESULT_HASH`). Each must contain exactly 64 hex digits in the reply, with no surrounding
blanks, and they must match ignoring case. Only then does the CLI print `read-back hash <hash>`
followed by `ACTIVE`. There is no definition table to check in a new session. If the checks fail,
the CLI omits both lines, exits 1 and prints this on stderr (`missing` for an absent hash):

```text
ERROR: deploy TEXT <NAME>: the read-back text pool does not match the file (file hash <hash>, read-back hash <hash>); check with read before retrying
```

A verified write exits 0 if class cleanup succeeds. If the class cannot be removed, the pool was
still written: the status remains `ACTIVE`, but the command exits 1 with a `RUNNER_LEFTOVER` report
on stderr. See [Leftover reports](deploy-safety.md#leftover-reports).

If the reply to run 2 is lost, broken or cut short, the CLI does not resend the write or check its
outcome from a new session. It exits 1 and prints this on stdout:

```text
PARTIAL: reconciliation incomplete; the reply of the write was lost and a text pool cannot be settled; check with read before retrying
```

The write warns on stderr, for example `W: runner POST failed: post-send outcome uncertain: reply lost`.
ABAPReach retires the class as for any uncertain run, without a reconciliation notice.

Before retrying, run `read TEXT <NAME> <NEW_FILE>` with the same connection and owner, if specified.
Use `--backend rfc` or `--backend adt` to match the deploy's `backend:` line. An RFC-only entry
needs no flag. Choose a new path: `read TEXT` refuses an existing file with
`<path> already exists; use --force to overwrite`. Using `--force` on the deployed file would
overwrite your edits. Compare the new file with the deployed file. If another write is needed,
edit either file and use the hash from the recovery read as the new `--base`.

Both deploy runs need a system that allows repository changes and developer access for the class.
See [Deploy safety: DDIC and TRAN](deploy-safety.md#ddic-and-tran) and
[Text pool deploy](deploy-safety.md#text-pool-deploy).

### Create a text pool

`create TEXT <NAME> <FILE>` writes the whole file as the first text pool in the logon language of
an existing program, class or function group. Use `deploy TEXT` if that pool exists. Other languages
stay unchanged. Use the XML from `read TEXT`: `TEXTPOOL` rows in `TPOOL` inside `abapGit`. The file
names no object, so you can edit a file read from another program and use it here.

```sh
abapreach create TEXT ZEXAMPLE_REPORT ./ZEXAMPLE_REPORT_TEXT.xml --simulate --tr DEVK900001 --conn A4H_001
abapreach create TEXT ZEXAMPLE_REPORT ./ZEXAMPLE_REPORT_TEXT.xml --tr DEVK900001 --conn A4H_001
```

Before connecting, the CLI checks the `--tr` format and stops with exit 2 for errors such as:

- `STOP: create TEXT needs FILE (XML)`
- `STOP: a created name must start with Z or Y: <name>`
- `STOP: --text and --package do not apply to TEXT: the owner decides`
- `STOP: --owner applies only to TEXT`

A pool takes its owner's package and has no description of its own. Empty files and XML with no
text rows give the same `STOP:` messages as in [Deploy a text pool](#deploy-a-text-pool). There is
no `--base` because there is no live pool to compare.

`--simulate` runs once and writes no pool, but it creates and removes a temporary class in `$TMP`.
It accepts `--tr` (unlike a deploy simulation) and needs it for a transportable owner. The plan
comes first, then a unified diff against an empty pool. Each XML line starts with `+` in the diff:

```text
CREATE TEXT <NAME> program <program> package <package> TR <request>
--- live
+++ file
@@ -0,0 +1,<n> @@
+<file line>
WILL CREATE TEXT <NAME> in package <package> (request <request>)
CREATE_SIM: SIMULATED_OK
validated; nothing was written
```

Without a request, the plan shows `TR -` and `WILL CREATE` omits the parentheses. A successful
simulation exits 0 if the class is removed, or 1 with `RUNNER_LEFTOVER` on stderr if it stays.
Both modes use the owner's package (`TADIR`) and the request rules and package rejections in
[Deploy a text pool](#deploy-a-text-pool): a local package (starting with `$`) takes no request;
a transportable one needs `--tr` with a modifiable workbench request you own or that contains
one of your modifiable tasks.

If objects share the name, use `--owner PROG|CLAS|FUGR` as for `read TEXT`, with the same ambiguity
message. If no object has the name, `create` rejects it with the same reason as deploy:
`TEXT <NAME>: no program, class or function group of that name`.

An empty pool counts as no pool. With a nonempty pool in the logon language, either mode exits 1
without writing a pool. A create rejection prints `CREATE: REJECTED` and its reason on stdout:

```text
CREATE: REJECTED
<NAME> already has a text pool in <language>; use deploy TEXT
```

`<language>` is the one-character SAP key for the logon language, such as `E`. The write locks
the program and records the owner on any request before reading the pool again. A failed lock
(`Lock of TEXT <NAME> failed (rc=<n>): <SAP text>`) or request check can stop it before that read.
If a pool appeared after the simulation, the check under the lock rejects it with the same
message. None of these failures replaces a pool, and a rejection ends without a commit.

A successful write prints the plan and then:

```text
read-back hash <hash>
CREATE: ACTIVE
TEXT <NAME> created (request <request>)
```

Without `--tr`, the last line omits the parentheses. As in
[Deploy a text pool](#deploy-a-text-pool), `FILE_HASH` and `RESULT_HASH` must each be exactly 64 hex
digits in the reply and match ignoring case. There is no definition table to check from a second
session. If the runner reports `ACTIVE` but the hash check fails, the CLI exits 1 and prints this
on stdout instead of `read-back hash` (`missing` for an absent hash):

```text
CREATE: PARTIAL
the run reported ACTIVE but the read-back text pool does not match the file (file hash <hash>, read-back hash <hash>); check with read before retrying
```

A successful write exits 0 only if the class is removed. If the class stays, the command exits 1
with `RUNNER_LEFTOVER` on stderr even though the pool was written. A signal gives exit 130.

A lost, cut or broken write reply, a timeout after sending (ADT HTTP allows 60 seconds per request),
or an HTTP 5xx status leaves the outcome uncertain. The CLI neither resends the write nor checks
from a new session. It prints this on stdout and exits 1 even if the class stays (130 on interrupt):

```text
PARTIAL: reconciliation incomplete; the reply of the create was lost and a text pool cannot be settled; check with read before retrying
```

A lost reply and a timeout after sending add these respective lines on stderr. A broken or empty
body or an HTTP 500 response adds no `W:` line for the reply itself.

```text
W: runner POST failed: post-send outcome uncertain: reply lost
W: runner POST failed: post-send outcome uncertain: HTTP timeout after request send
```

SAP may still be running the create after a lost reply. Wait for it to finish, then run
`read TEXT <NAME> <NEW_FILE>` with the same connection and owner. Match the create's `backend:`
line with `--backend rfc` or `--backend adt`; an RFC-only entry needs no flag. Use a new path as in
[Deploy a text pool](#deploy-a-text-pool) and compare the rows with the input file. Another
user may have created the pool. If the rows match, use `deploy TEXT` for further changes. If no
pool exists, the create did not take effect and you can retry. A hard kill can leave a class that
`abapreach doctor` may list; see [Leftover reports](deploy-safety.md#leftover-reports).

`create TEXT` runs once through the temporary class, under the same class rules as `deploy TEXT`.
See [Deploy safety: DDIC and TRAN](deploy-safety.md#ddic-and-tran).

### Delete a text pool

`delete TEXT:<NAME>` removes the whole text pool in the logon language of a program, class or
function group. The owner and other languages stay. Run `--simulate` first to write the plan.

```sh
abapreach delete --simulate TEXT:ZEXAMPLE_REPORT --plan delete.plan --tr DEVK900001 --conn A4H_001
abapreach delete TEXT:ZEXAMPLE_REPORT --plan delete.plan --tr DEVK900001 --conn A4H_001
```

The CLI checks `TYPE:NAME` and the `--tr` format before connecting. These errors exit 2:

- `STOP: write and delete accept only Z and Y names: <NAME>`
- `STOP: --owner applies only to TEXT` (the batch contains no `TEXT` row)
- `STOP: a TEXT row cannot share a batch with an extension type; delete the pool in its own command`

`--simulate` runs once and does not change the pool. It creates and removes a temporary class in
`$TMP` and checks the package and request, so a transportable owner needs `--tr`. For one pool:

```text
== TEXT <NAME> ==
DELETE TEXT <NAME> program <program> package <package> TR <request>
SOURCE TEXTPOOL <hash>
ROW <id> <key> <entry>
plan hash <hash>
DELETE_SIM: SIMULATED_OK
SUMMARY: 1 OK, 0 FAILED, 0 SKIPPED
plan -> <file>
```

Without a request, the plan line shows `TR -`. After up to 50 `ROW` lines, the preview adds
`<n> rows, the first 50 are listed` if there are more. The hash covers every row. The plan stores
one hash per object, so its size does not depend on the pool. Success exits 0 if the class is
removed, or 1 with `RUNNER_LEFTOVER` on stderr if it stays.

A missing owner or empty pool gives `DELETE_SIM: NOT_FOUND` and `FAILED TEXT <NAME>: NOT_FOUND`
with exit 1. A lost or broken simulation reply gives `REJECTED` with
`the simulation status is uncertain: <reason>`. The CLI still writes a plan, with only ready rows.

As in [Deploy a text pool](#deploy-a-text-pool), the owner's package decides: local (`$` prefix)
takes no request; transportable needs a modifiable workbench request you own or that holds one of
your modifiable tasks. Supply `--tr` to both commands when required. The package errors are
`Package <package> is local: a request does not apply` and
`Package <package> is transportable: a request is required`.
Use the same connection, objects and `--tr` in both commands. Naming an omitted row or changing
those arguments gives `STOP: plan does not match the arguments (conn/objects/--tr); simulate again`.

For a shared name, use `--owner PROG|CLAS|FUGR` as for `read TEXT`, with the same ambiguity message.
Give it to both commands: the plan does not store it. Choosing another program fails the hash check,
or gives `NOT_FOUND` if that owner has no pool.

The class reads the pool first. If it is gone, the CLI exits 1 with `DELETE: NOT_FOUND` before
locking. The class checks the package and request, locks the program and, for a transportable
owner, records the pool on the `--tr` request. A failed check stops the write before the second
read. A refused lock gives `Lock of TEXT <NAME> failed (rc=<n>): <SAP text>`.

Under the lock, the class reads the pool again and hashes the program, logon language and all rows.
If this differs from the plan, even if the pool is now empty, the class rejects the write with
`Plan changed since simulate; simulate again`. If the owner disappears under the lock, the reason
is `TEXT <NAME>: no program, class or function group of that name`. A single rejected write exits 1:

```text
ERROR: <reason>
DELETE: REJECTED
SUMMARY: 0 OK, 1 FAILED, 0 SKIPPED
FAILED TEXT <NAME>: <reason>
```

The class checks the `DELETE TEXTPOOL` return code, then reads the pool again. For a transportable
owner, it checks the request and its tasks for the program's `LIMU REPT` or the owner's `R3TR`
entry. A different program on either locked read also stops the write. Rejection reasons include:

```text
DELETE TEXTPOOL <program> failed (rc=<n>)
The owner of TEXT <NAME> resolved to another program during the delete; nothing was deleted
The text pool of <program> is still there after the delete; nothing was deleted
Text pool <program> is not recorded in <request>; nothing was deleted
```

A rejected write ends without a commit. On success, the class reads back an empty pool in that run.
There is no definition table to check from a second session and no `read-back hash` line. For a
single success the CLI prints `DELETE: DELETED` and `SUMMARY: 1 OK, 0 FAILED, 0 SKIPPED`. It exits
0 if the class is removed, or 1 with `RUNNER_LEFTOVER` on stderr if it stays despite the deletion.
A signal gives exit 130. See [Leftover reports](deploy-safety.md#leftover-reports).

The reply failures in [Create a text pool](#create-a-text-pool) also leave a delete uncertain.
The CLI does not resend the delete or check from a new session. It exits 1, marks the rest of the
batch `SKIPPED` and prints these lines on stdout:

```text
W: status unknown: reply lost (<reason>); the check failed: a text pool cannot be settled from a new session; check with read before retrying
W: a lock may remain on the object
DELETE: PARTIAL
```

For a lost reply, `<reason>` can be `post-send outcome uncertain: reply lost`, with stderr line
`W: runner POST failed: post-send outcome uncertain: reply lost`. HTTP 500 adds no such warning.

Wait for the run to end in SAP. Run `read TEXT <NAME> <NEW_FILE>` with a new path and the same
connection and owner. If you passed `--backend` to `delete`, pass the same value to `read`.
If you omitted it, use `--backend rfc` when the delete printed
`NOTE: ADT HTTP failed before anything was written; falling back to RFC SADT`. On an RFC-only
entry no flag is needed; otherwise use `--backend adt`. A file with no rows on that backend means
the pool in the language used for the delete is gone, though another user may have removed it.
If rows remain, run `--simulate` again and delete from the new plan.

Each `TEXT` row runs once through the temporary class, under the runner rules above. In a batch,
the pool runs before its owner and `--owner` applies to every `TEXT` row. The MCP delete tools still
refuse `TEXT`. See [Deploy safety: DDIC and TRAN](deploy-safety.md#ddic-and-tran) and
[Deploy safety: Delete](deploy-safety.md#delete).

`--simulate` writes directly to `--plan`, replacing a plan at that path. Use separate paths for
concurrent simulations. The file errors are `plan file cannot be written: <path>: <error>` and
`plan file cannot be read: <path>: <error>` (also for a parse error). The CLI checks the arguments
and hash, not the plan's age. After a crash or kill during simulation, simulate again: the file
may be old or incomplete. After a sent write, read the pool on the write backend as above. A kill can leave a class that
`abapreach doctor` may list; see [Leftover reports](deploy-safety.md#leftover-reports).
ADT HTTP times out after 60 seconds per request. After sending, a timeout leaves the run uncertain.

## Run a class, a report or a snippet

`run` executes ABAP code on the SAP system with the authorizations of the logon user and prints its
output. It is **not a dry run**: whatever the code writes to the database or elsewhere stays
written, exactly as when you start it in SA38 or Eclipse. `--simulate` reads and checks and never
executes anything.

| Command | What runs | Where it works |
| :--- | :--- | :--- |
| `run CLAS <class>` | an existing class that implements `IF_OO_ADT_CLASSRUN` | any system where the class exists |
| `run PROG <report>` | an active executable report (type 1), with parameters and a variant | development systems only |
| `run SNIPPET <file>` | the ABAP statements of the file | development systems only |

`run PROG` and `run SNIPPET` create a temporary runner class in `$TMP`, run it once and delete it
(the same cycle as the DDIC types), so the system and client must allow repository changes and the
user needs developer authorization for that class. On a quality or production system they stop
with the reason before any request that changes something. A productive client (`T000-CCCATEGORY =
P`) refuses every `run` mode.

### Run a class

```sh
abapreach run CLAS ZCL_EXAMPLE --simulate --plan run.plan --conn A4H_001
abapreach run CLAS ZCL_EXAMPLE --plan run.plan --conn A4H_001
```

The simulate checks that the class exists, is active and implements `IF_OO_ADT_CLASSRUN` (the class
itself or a superclass), reads its package, author and active source hash, and checks that the
client is not productive (`T000-CCCATEGORY` is not `P`; a client whose role cannot be read is
refused too). The plan file holds the connection, client, backend, class name, source hash and
package. The run executes only when its arguments match the plan file (a mismatch is a `STOP`,
exit 2, before any connection) and the live facts still match (otherwise `REJECTED: plan changed
since simulate (source hash); simulate again`, exit 1). A plan pins the backend it was written on.
The class reply is printed as the server returns it.

The plan binds the **active main source** of the class (`source/main`) and its package, not the local
class includes (`CCDEF`, `CCIMP`, `CCMAC`) that the main source can call. A local include that changes
between the simulate and the run does not change the plan, so the run still goes ahead. Simulate
again after any change to the class, and read the includes before you trust an old plan file. (`run
PROG` has the same limit: its plan covers the main program, not its includes.)

### Run a report

```sh
abapreach run PROG ZREPORT --param P_DATE=20261101 --param S_BUKRS=1000 --variant V_DAILY \
  --simulate --plan run.plan --conn A4H_001
abapreach run PROG ZREPORT --param P_DATE=20261101 --param S_BUKRS=1000 --variant V_DAILY \
  --plan run.plan --conn A4H_001
```

The report runs inside the runner class with `SUBMIT ... EXPORTING LIST TO MEMORY AND RETURN`; its
list is read from memory and printed as text lines. The class contains two fixed `SUBMIT` shapes
(with and without a variant) and no value of yours: the report name, the parameters and the
variant travel in the encoded payload.

- `--param NAME=VALUE` (repeatable) sets a parameter or the single value of a select-option, by its
  selection-screen name (at most 8 characters of `A-Z 0-9 _`). A value has at most 45 characters
  (the length of `RSPARAMS-LOW`) and no control character, and is in the internal format of the
  field (`20261101` for a date). A select-option takes one `I EQ` row. A name that is not on the
  selection screen is `REJECTED: parameter <NAME> is not on the selection screen of report
  <REPORT>` and the report does not run. A parameter overrides the same field of a variant.
- `--variant <NAME>` uses an existing selection variant of the report (`REJECTED` when it does not
  exist). Create the saved variant in SE38 or SA38.
- The simulate reads the report: it exists, is active, has `TRDIR-SUBC = 1` (other types such as
  module pools are refused), its package, author and active source hash. The plan binds the report
  name, its source hash, `SUBC`, package, every `--param`, `--variant`, `--alv` and `--alv-columns`.
- Right before `SUBMIT` the runner reads the active source of the report again and compares its
  hash with the one of the simulate. A difference is `REJECTED: report changed since the simulate`
  and the report does not run. The hash covers the main program, not its includes.
- The runner checks `AUTHORITY-CHECK OBJECT 'S_PROGRAM'` for the report's authorization group with
  action `SUBMIT`, as SA38 does.
- Only `Z` and `Y` report names run; `--allow-standard` allows a standard report. A namespaced name
  is accepted as a report name.

**ALV output.** Most reports show an ALV grid, which a background `SUBMIT` cannot display. By
default the runner captures the grid (`CL_SALV_BS_RUNTIME_INFO`: data and field catalog) instead:
the output is one header line with the column texts and one line per row, tab-separated, then the
list text if the report also wrote one.

- Only the columns the field catalog shows are printed (not the technical ones and not the ones
  marked `NO_OUT`), in field-catalog order. `--alv-columns all` (CLI only, never MCP) prints every
  column of the table.
- An amount is written with the currency of its reference field, a quantity with its unit, so the
  decimals are the ones SA38 shows (no decimals for `JPY`). The notation of the number (decimal
  separator) follows the user settings of the logon user, and thousands separators are left out. A
  value without a reference is printed in its internal form, with a point as decimal separator.
  A tab or a line break in a value becomes a blank.
- `--alv off` keeps the plain list behaviour. A report that shows no grid is a normal run with the
  list only.
- Limits: one grid per run is captured (when a report shows two, only one of them; the live check
  decides which); hierarchical, tree and docking-container ALVs are not captured; a report that
  tests `SY-BATCH` or needs an interaction with the grid may behave differently.

**Other limits.** A report that sends a screen or a popup, or calls the front end, ends in an ABAP
runtime error (for example `DYNPRO_SEND_IN_BACKGROUND`): that cannot be detected before the run, and
it is `RUN_FAILED` below. `WRITE` output of a report is its list; classic output of the runner itself
is not used.

### Run a snippet

```sh
abapreach run SNIPPET snippet.abap --simulate --plan run.plan --conn A4H_001
abapreach run SNIPPET snippet.abap --plan run.plan --conn A4H_001
```

The file holds ABAP statements. They become the body of its own method `run_snippet` in the runner
class, so one snippet compiles on every release:

```abap
DATA(lv_count) = lines( VALUE string_table( ( `a` ) ( `b` ) ) ).
print( |count: { lv_count }| ).
```

- The only output is `print( iv_text )`, which takes a string and prints one line. Do not use `out`:
  its type differs between releases. A classic `WRITE` is not captured.
- If `run SNIPPET --simulate` passes and finds a `WRITE` statement, it prints one line on stderr:
  `W: snippet line <n>: WRITE output is not captured; use print( ) to return text`.
  `<n>` is the line in the snippet file where the first `WRITE` starts. The check ignores case
  and recognizes colon syntax such as `write: / 'a'.`. It skips comments, text literals, string
  templates, method calls like `lo_out->write( 'a' )` and names such as `WRITE_TEXT` or `lv_write`.
  It checks the first word of each statement, so an assignment like `write = 1.` also warns.
  The warning changes neither the snippet nor the simulation's stdout, exit code or plan, and it
  does not block the run.
- Every statement ends with a period; the snippet is the body of one method. Refused before
  anything is sent, statement by statement (colon chains and several statements on one line
  included): `METHOD`, `ENDMETHOD`, `METHODS`, `CLASS`, `ENDCLASS`, `INTERFACE`, `ENDINTERFACE`,
  `FORM`, `ENDFORM`, `DEFINE`, `END-OF-DEFINITION` and `INCLUDE`. A line has at most 255
  characters and no control character (a tab counts). A text literal, a string template or a
  statement left open at the end is refused.
- The simulate prints the whole snippet and its plan binds the snippet text by its hash. A changed
  file is `STOP: plan does not match the arguments (snippet)`.
- A snippet that does not compile is `SNIPPET_ERROR: line <n>: <text>` (exit 2), with `n` the line
  of your file. Nothing ran and the runner class is removed. It is not a bug of ABAPReach.
- The snippet is your own code and runs inside the runner, so it can also call the methods of the
  runner class or write protocol lines of the run. ABAPReach does not defend against that: the code
  is yours, and it is shown in full in the simulate and in the MCP confirmation.

### Rules before anything is sent

- The name rule: only `Z` and `Y` names run; `--allow-standard` allows a standard class or report.
  A namespaced class name is refused: its classrun path is not verified. A snippet has no name.
- A temporary runner class is never run: a name that is the connection's `runner_prefix` or the
  default `YCL_ABAPREACH_RUN_` followed by exactly eight characters of `0-9` and `A-Z` (the shape
  ABAPReach generates) is a `STOP` (`a temporary runner class is not run; delete it (doctor)`). A
  class that only starts with the prefix, such as `YCL_ABAPREACH_RUN_HELPER`, is an ordinary class.
  A leftover of a crashed operation carries its own payload; remove it with the commands `doctor`
  prints. The `runner_prefix` of a server entry starts with `Y` or `Z`, has at most 22 characters
  of `A-Z`, `0-9` and `_`, and defaults to `YCL_ABAPREACH_RUN_`; a runner class is that prefix plus
  the eight generated characters (at most 30 characters).
- The connection policy `run` decides how: `plan` (the default) needs the two steps above;
  `direct` lets the CLI run without `--plan`. On the CLI, `off` refuses `run`, `aunit`, `atc`,
  `call`, all [background job commands](#background-jobs), `unlock` and `delete --remains`,
  including simulations. It also refuses [`gate`](#check-a-transport-request) unless you pass
  both `--no-atc` and `--no-aunit`. See [MCP server: `mcp_run`](mcp.md#mcp_run) for the run tools
  and how to enable them.
- `--timeout <seconds>` (default 600, at most 3600) bounds the run request over ADT HTTP. The
  connect timeout stays at 45 s. The RFC library has no call timeout and no cancel, so `--timeout`
  on RFC is `STOP: --timeout is not supported over RFC` and an RFC run waits until SAP answers,
  bounded by the dialog work process limit. The ICM processing timeout or the dialog work process
  limit of the server may end a run first.
- `--max-output <bytes>` (PROG and SNIPPET; default 6 MiB, at most 6 MiB) limits the output. The
  runner counts the bytes it writes (the marker, the nonce, the hex text and the framing of every
  line) and stops before the limit with `W: output cut after <n> lines`; the outcome stays `RAN`.
  The limit keeps the reply under the 8 MiB the parser accepts. MCP uses 1 MiB.
- The payload carries the logon user and an expiry time (UTC): the generation time plus `--timeout`
  plus 20 minutes (over RFC: plus 75 minutes). The runner class refuses to run when `SY-UNAME`
  differs or the time has passed (`REJECTED: run payload expired or foreign user`). A runner class
  that a second Ctrl-C left behind therefore cannot be started again from Eclipse.

### Results

The run request is sent once, from a new session, and never repeated. The runner class is deleted
after every outcome (and its `TADIR` entry proven gone); a class that stays is `RUNNER_LEFTOVER` as
for every runner operation.

| Result | Exit | Meaning |
| :--- | :---: | :--- |
| class reply as is; report and snippet: CLI stderr ends in `RAN` | 0 | ran to its end; no rollback, as in SA38 |
| `RUN_FAILED: exception <class>: <text>` | 1 | a catchable exception reached the runner (snippet); ABAPReach rolled back the work since the last `COMMIT WORK` |
| `RUN_FAILED: runtime error; see ST22 (dumps)` | 1 | SAP returned an ABAP runtime error (HTTP 500 with a dump page or an RFC runtime failure other than the authorization case below). This includes a report that sends a screen (dump `DYNPRO_SEND_IN_BACKGROUND`) when the reply carries the English short text `Screen output without connection to user`. SAP rolled back to its last commit. |
| `RUN_UNKNOWN: the reply was lost; the code may have run` | 1 | Any other HTTP 5xx (an ICM timeout can answer while the work process still runs), a timeout, a lost connection, a reply without a status line, or a sent classrun POST that returns an [ABAP authorization error over RFC](deploy-safety.md#runner-authorization). Check the effects in SAP before running again. |
| `SNIPPET_ERROR: line <n>: <text>` | 2 | the snippet does not compile; nothing ran |
| `REJECTED: ...` | 1 | a check or the server refused; the code did not run |
| `STOP: ...` | 2 | input, configuration or policy; or the system has no classrun (HTTP 404) |

No outcome of a report or snippet is reconciled afterwards (there is no object state to compare);
the cleanup and its proof run after every outcome. A `W:` line on the stderr carries the cut note,
messages of the runner and the runner name. When a report or snippet runs to its end, the CLI
prints `RAN` as the last stderr line, after any `RUNNER:`, `W:` and `I:` lines. A class run
keeps its reply and prints no `RAN`. No other outcome prints `RAN`. Stdout, exit codes and the
MCP result are unchanged.

Ctrl-C while the run is in flight: the first one prints `I: run in progress on the server; waiting
for the reply (Ctrl-C again to leave)` for a class, and `I: run in progress on the server; waiting
for the reply to clean up (Ctrl-C again to leave the runner class behind)` for a report or a
snippet, and waits for the reply, which is printed; the exit code is then 130 when the run
succeeded, and the exit of the outcome otherwise (1 for `RUN_FAILED` and `RUN_UNKNOWN`). A second Ctrl-C
leaves at once (exit 130); the code keeps running on the server, and for a report or snippet the
`RUNNER_LEFTOVER` lines on the stderr name the runner class and the commands that delete it (it also
shows in `doctor`).

The 0.17.0 release checks ran `run` live on the 7.50, 7.40 and 758 systems (see
[Tested environment](#tested-environment)); the paths without a live test are listed there. The selection
screen is read through
`RS_REPORTSELECTIONS_INFO` (table `FIELD_INFO`; interface verified on 7.40, 7.50 and 758). A report
without a selection screen gives `REJECTED: parameter <NAME> is not on the selection screen of
report <REPORT>` for every `--param`; a screen that cannot be read gives `REJECTED: the selection
screen of report <REPORT> cannot be read`, and a run without parameters is not affected. The live
cases do not cover which grid is captured when a report shows more than one. An HTTP 500 body marks a
runtime error (`RUN_FAILED`) when it matches the text `runtime error`, `short dump` or `ST22`, or the
English short text of a known dump (a report that sends a screen: `Screen output without connection to user`
on the 7.50 system, or on the ADT page of the 758 system
`Sending of dynpro <program> <screen> not possible: No window system type specified`; seen live with
an English logon language); any other 500 counts as `RUN_UNKNOWN`.

## Call a function module

`call` works with a remote-enabled function module over RFC: `--describe` prints its parameters,
`--simulate` checks the arguments and the source, and the plain form calls it once. It needs an RFC
connection and the SAP RFC library, and has no `--backend` option. `run: off` refuses every form.
The three forms are:

```sh
abapreach call FUNC Z_EXAMPLE_FM --describe --conn DEV_100
abapreach call FUNC Z_EXAMPLE_FM --args call.json --simulate --plan call.plan --conn DEV_100
abapreach call FUNC Z_EXAMPLE_FM --args call.json --plan call.plan --rows 50 --conn DEV_100
```

Any remote-enabled module can be called, standard or custom. A productive client, or a client role
that cannot be read, is `REJECTED`. `--simulate` and the call also need an active source. Under the
default policy `run: plan`, `--simulate` needs `--plan` to write the plan file and the call needs
that file. With `run: direct`, `--plan` is optional and is checked when given.

`--describe` prints one line per parameter (section, name, type, length, decimals, optional or
required for input parameters, `UNSUPPORTED: <reason>`) and one indented line per field.

`--args` names a JSON file; without it the arguments are `{}`. The object holds the sections
`IMPORTING`, `CHANGING` and `TABLES`:

```json
{
  "IMPORTING": { "IV_KEY": "A1" },
  "TABLES": { "ET_ITEMS": [] }
}
```

A required parameter must be given, `TABLES` included; the message is `parameter <NAME> is
required; an empty table is []`. Section, parameter and field names match exactly what `--describe`
prints; another case is refused. Values are text or integers; write a fraction or exponent as text,
and `true`, `false` and `null` are refused. `RAW` and `XSTRING` take hex text. A structure is an
object and a table an array of objects with at most 100000 rows; a field left out is not set.
Unknown sections, parameters and fields, a parameter in the wrong section, a repeated key and a
value that is too long are refused. Scalars, flat structures and tables of flat structures are
supported. A module with an exporting, changing or tables parameter of another type cannot be
called; an unsupported importing parameter matters only when it is given.

`--simulate` checks the arguments and the active source, calls no module, and prints
`SIMULATED_OK call FUNC <NAME>`, `HASH` and `CLIENT <n> (not productive)`. It adds
`plan -> <file>` only when `--plan` is given, so `run: direct --simulate` without `--plan` prints no
plan line.

The plan file binds the connection, client, module, source hash and the hash of the bytes of the
`--args` file. Any byte change in that file, or adding or dropping `--args`, needs a new simulate.
The plan holds no argument value, is replaced by the next simulate and is not used up by a call. A
mismatch is a `STOP`: `plan does not match the arguments (<field>); simulate again` or `plan changed
since simulate (source hash); simulate again`.

The call sends the request once and never retries. It is not a dry run: ABAPReach calls the one
module and sends no commit or rollback. The result is one JSON object with `EXPORTING`, `CHANGING`
and `TABLES` (empty sections are left out); numbers are text and bytes are hex. On stderr it prints
`W: call is not a dry run: what the module writes stays written`.

`--rows` takes 1 to 100000 (default 100) and applies to each result table. The JSON is also held to
1 MiB by dropping rows. Each cut prints `W: table <NAME>: <n> rows left out by the row limit` or
`byte limit`; if still over the limit the command prints `ERROR` and `the module has run`. A result
that holds a configured secret, rows cut by a limit included, gives `REJECTED: payload contains a
configured secret; the module has run` and nothing of the result.

An ABAP exception or runtime error gives `ERROR:` with the SAP text. A lost reply gives
`RUN_UNKNOWN: the reply was lost; the code may have run`: check in SAP before calling again. A reply
that arrived but whose result cannot be read (for example, a table over 100000 rows) is an `ERROR:`
saying `the module has run and the result cannot be read`, not `RUN_UNKNOWN`; do not call again to
read it. The module runs with the logon user's authorizations: `read_table_denied` does not cover
`call`, and any remote-enabled module can be called, including `RFC_READ_TABLE` and
`RFC_ABAP_INSTALL_AND_RUN`, which runs ABAP source given as an argument.

Exit codes are 0 for `--describe`, `SIMULATED_OK` or a printed result; 1 for `REJECTED`, `ERROR` or
`RUN_UNKNOWN`; 2 for `STOP`, including a bad arguments file or `--rows`; 130 for an interrupt. With
`write: off`, every real call asks, for every module and under `run: plan` and `run: direct`; no
flag skips the question. `--describe` and `--simulate` do not ask, and `write: on` does not ask.
stdin and stderr must be a terminal, else the command stops with exit 2 before any request:
`STOP: call on <id> asks before it calls and needs a terminal (policy write: off)`.

The prompt shows the connection, SAP system and client, backend, logon user, module, source hash,
the arguments text with a configured secret shown as `***` and hidden characters shown escaped,
`the module can change the system, also with write: off` and `Call? [y/N]`. Only `y` or `yes` (any
case) counts; anything else gives `REJECTED: call declined at the prompt; nothing was sent`, with
exit 1. After a yes the source and the plan file are checked again; a change is a `STOP` without a
call. The arguments sent are the bytes of the `--args` file as first read.

While the call is in flight, the first Ctrl-C prints `I: run in progress on the server; waiting for
the reply (Ctrl-C again to leave)` and waits. A successful result is printed and the exit is 130;
an error keeps exit 1. Both add `I: interrupted; the call had finished before the reply was read`,
except after `RUN_UNKNOWN`. A second Ctrl-C leaves at once with 130, and the module may keep
running.

`abap_call` is the MCP tool for the same operation; see [MCP server: `mcp_run`](mcp.md#mcp_run).

## Background jobs

All four `job` commands take `--conn` and need an RFC connection and the SAP RFC library. They
have no `--backend` option and use no temporary class. `run: off` gives `STOP` for all four. A productive
client or an unreadable client role is `REJECTED`; a connection or authorization failure during the
role check can instead give `ERROR`. The SAP function modules that `job` uses were checked on
SAP_BASIS 758 only.

### Submit a report

`job submit PROG` adds one report step and asks SAP to start the job as soon as possible.
A successful submit leaves the job, its spool request and an XMI log entry in SAP. If you pass
selection parameters, it also leaves a temporary variant.

With the default `run: plan`, simulate first and pass the saved plan to the submit. Use the same
report, job name and selection arguments on both commands:

```sh
abapreach job submit PROG Z_SAMPLE_TOTALS --param P_YEAR=2026 --jobname SAMPLE_TOTALS --simulate --plan job.plan --conn QAX_100
abapreach job submit PROG Z_SAMPLE_TOTALS --param P_YEAR=2026 --jobname SAMPLE_TOTALS --plan job.plan --conn QAX_100
```

The report needs an active version and must be executable (type 1). Only names starting with `Z`
or `Y` are allowed unless you pass `--allow-standard`. Use `--variant <NAME>` for a saved selection
variant or repeat `--param NAME=VALUE` for distinct fields; do not combine the two. The arguments
otherwise use the same syntax as [`run PROG`](#run-a-report). ABAPReach sends each parameter with
the field kind from the selection screen and a single inclusive equality (`SIGN I`, `OPTION EQ`),
so a select-option takes one value. A parameter not on the screen, or a screen
that cannot be read, gives `REJECTED` before any job call. `--jobname` takes 1 to 32 printable ASCII
characters after trimming; if omitted, it uses the first 32 characters of the report name.

`--simulate` creates no job. It prints `SIMULATED_OK job submit PROG <NAME>`, `JOBNAME`, `HASH` and
`CLIENT`, and warns what a successful submit leaves in SAP. See
[Background job outcomes](deploy-safety.md#background-jobs).
Under `run: plan`, both commands need `--plan <FILE>`: the simulation writes it and the submit reads it.
Under `run: direct`, a submit can run without a plan. If you supply a plan and the arguments or
source hash no longer match, the submit gives `STOP`; simulate again.

With [`write: off`](#refuse-writes-on-a-connection), a real submit asks `Submit? [y/N]` on the
terminal. After a yes, ABAPReach reads the plan (if supplied) and checks the client role, active
source and report type again. With `write: on`, it does not ask. A simulation and the job reads
never ask. See [Background job outcomes](deploy-safety.md#background-jobs) for what `SUBMITTED`
means and what to check before retrying.

### Read the status, log or spool

Use the job name and eight-digit job count from `SUBMITTED`. These commands can read only jobs
scheduled by the logon user; a job scheduled by someone else is `REJECTED`.

```sh
abapreach job status SAMPLE_TOTALS 00001234 --conn QAX_100
abapreach job log SAMPLE_TOTALS 00001234 --conn QAX_100
abapreach job spool SAMPLE_TOTALS 00001234 --step 1 --out totals.txt --conn QAX_100
```

- `status` prints the state (scheduled, released, ready, running, finished or aborted) and any
  available scheduled, start and end dates and times.
- `log` prints the log lines or `NO LOG`. The CLI does not cut the log and masks configured
  secrets with `***`.
- `spool` prints the output of one step (default 1) or `NO SPOOL`. Use `--out <FILE>` to save the
  output; without it, output over 1 MiB gives `ERROR`. An existing file gives `STOP` before
  connecting unless you pass `--force`, which has no effect without `--out`. If there is no spool,
  the command prints `NO SPOOL` without writing a file. If the spool contains a configured secret,
  the command prints `REJECTED: payload contains a configured secret` and writes no file.

For MCP, see [`abap_job`](mcp.md#abap_job).

## Tested environment

The 0.16.0 release matrix ran on `v0.16.0-rc.6` (the release binaries of 0.16.0), with the release and
the fault-injection builds, on each platform and path, against two systems. The final runs have no FAIL
cell and no leftover test object. The matrix covers the core, platform, fault-injection, delete,
read-table, policy, MCP and reference-comparison groups, and the 0.16.0 scenarios for the DDIC types and
`TRAN` (read, simulate, deploy, create, delete, and the conversion guard). Some runs were repeated because
the test environment failed, not the product: on Windows x64 native, the 7.40 system's `rfc-gui` group
had 4 VM transport errors in its first run and passed on rerun (166 cells), and the 7.50 system's
`rfc-sdk` group was rerun to complete its cleanup cells (185 cells). The rc.6 changes are in the test
harness only; no product change was needed.
The interactive group (prompts and Ctrl-C) is from the 0.13.0 matrix (`v0.13.0-rc.4`) and was not
rerun for 0.16.0. The two systems:

- a SAP 7.50 system with a stateful ADT HTTP session, a second developer user and transport
  requests;
- a SAP 7.40 system with local objects only (`$TMP`), no stateful ADT HTTP session.

The 0.16.1 release checks also used a third system, an S/4HANA system with SAP_BASIS 758 (the 758 system),
on `v0.16.1-rc.2` and `v0.16.1-rc.4` (the release binaries). On 0.16.1 it was covered by the smoke set and
group m7 only. The results are in
[Behavior differences: 0.16.1 release checks](behavior-differences.md#0161-release-checks-0161-rc2-0161-rc4).

The 0.17.0 release checks ran on `v0.17.0-rc.1` to `v0.17.0-rc.4` (the release binaries are the rc.4
binaries), on the same three systems. The full matrix runs once per release on each system; a later
release candidate reruns only the cells its change touches. This is the first full matrix on the 758
system. The final runs have no FAIL cell, and no test object was left on any system. The 0.17 features
(`run`, `activate`, `aunit`, `inactive`) also ran as live cases on all three systems (rc.3 and rc.4 binaries).
Windows x64 and Linux arm64 had no live run in 0.17.0 (as in 0.16.1); CI builds and checks their release
files. The runs are listed per system in
[Behavior differences: 0.17.0 release checks](behavior-differences.md#0170-release-checks-0170-rc1-to-rc4).

The 0.17.1 release checks ran on `v0.17.1-rc.1` (the release binaries). The smoke set ran live on the 7.50
system on all four platforms, which is the first live Windows x64 and Linux arm64 run since 0.16.1. The
results are in [Results of the 0.17.1 release checks](#results-of-the-0171-release-checks).

The 0.18.0 release checks ran on `v0.18.0-rc.2` and `v0.18.0-rc.3` (the release binaries are the rc.3
binaries; a cell that rc.3 does not change keeps its rc.2 result). The full matrix ran on the three systems
and the three paths: the 7.50 and 7.40 systems on macOS arm64, Linux x64, Linux arm64, Windows x64 native and
Windows x64 emulated on arm64, and the 758 system on macOS arm64 and Linux x64. The result is 6237 PASS,
2055 UNSUPPORTED and 5 FAIL in 8297 cells; the FAIL cells are explained in
[Results of the 0.18.0 release checks](#results-of-the-0180-release-checks).

Each cell has one of three results:

- **PASS**: the scenario ran on that platform and path and its checks held.
- **UNSUPPORTED**: the scenario could not run there, for the reason the cell gives. It is not
  a failure. It is also not evidence that the feature works in that case.
- **FAIL**: the scenario ran on a supported path and a check did not hold. No cell failed in the
  0.16.0 matrix on its final run.

### Results by platform and system

Each cell is the PASS and FAIL count of the final rc.6 run for that platform and system. The final
runs have no FAIL cell. UNSUPPORTED counts are not listed for rc.6; the reasons are in
[Unsupported cells](#unsupported-cells).

| Platform | SAP 7.50 system | SAP 7.40 system |
| :--- | :---: | :---: |
| macOS arm64, ADT HTTP / RFC SAP GUI library / RFC SDK | 228 / 243 / 243 PASS | 58 / 218 / 218 PASS |
| Windows x64, native | 520 PASS, plus 185 PASS on the RFC SDK rerun ¹ | 372 PASS, plus 166 PASS on the RFC SAP GUI rerun ¹ |
| Windows x64, emulated on an ARM64 virtual machine | 523 PASS | 376 PASS |
| Linux x64 | 525 PASS | 378 PASS |
| Linux arm64 | 348 PASS | 218 PASS |

¹ On the 7.50 system, a test-environment alarm cut the native run during its cleanup phase, so the RFC SDK
group was rerun to complete the cleanup. On the 7.40 system, the first run had 4 VM transport errors, and
the RFC SAP GUI group was rerun. Every cell in both reruns passed.

Every lane reported no leftover test object. The sweeps at the start and at the end passed on every
final run, each verified in a fresh session. The 7.50 system's fresh listing after the last run showed
only the three test objects the matrix keeps.

**Reference comparison.** The DDIC and `TRAN` operations were compared with the reference behavior on
the 7.50 system: 6 cells PASS, 24 EXPECTED (the intentional differences in
[Behavior differences](behavior-differences.md#ddic-and-tran-differences-0160)), 0 FAIL, and 3 cells
UNSUPPORTED: the preflight refusal (the test user has every authorization), the leftover check (it needs
a build with fault injection), and the `TRAN` parity check (the reference prints parity only for function
modules). On the 7.40 system the reference operations cannot run, because the reference deploy function
module is not installed there.

The MCP cells drive the server with a scripted client that reproduces each client's advertised
capabilities. The real clients were tested separately (see
[MCP server: Support by client](mcp.md#support-by-client)).

### Results of the 0.17.0 release checks

Each row is one full-matrix run (or a rerun of the cells that failed on rc.1). Every final run has 0 FAIL;
the 9 and 2 FAIL cells of the 758 rc.1 runs are explained below.

| System | Run | PASS | UNSUPPORTED |
| :--- | :--- | ---: | ---: |
| SAP 7.50 system | rc.2, macOS arm64, three paths | 711 | 68 |
| SAP 7.40 system | rc.2, macOS arm64, three paths | 491 | 288 |
| SAP 758 system | rc.1, macOS arm64, ADT HTTP | 197 | 61 |
| SAP 758 system | rc.1, macOS arm64, RFC SAP GUI library | 220 | 44 |
| SAP 758 system | rc.2, Linux x64, RFC SDK | 171 | 35 |
| SAP 758 system | rc.2, macOS arm64, m6-runner, ADT HTTP | 11 | 0 |
| SAP 758 system | rc.2, macOS arm64, m6-runner, RFC SAP GUI library | 12 | 0 |
| SAP 758 system | rc.2, macOS arm64, m6-ddic and m6-delete, ADT HTTP | 67 | 5 |

The 758 rc.1 runs had 9 FAIL cells on ADT HTTP and 2 on the RFC SAP GUI library: 7 harness faults and 4
Ctrl-C timing cells. The cells are explained in
[Behavior differences](behavior-differences.md#0170-release-checks-0170-rc1-to-rc4) and the rerun on rc.2
has no FAIL. The live cases
of the 0.17 features: 66 and 70 PASS on the 7.50 system, 53 and 64 PASS on the 7.40 system, 61 and 70
PASS on the 758 system (one Replay FAIL there is an outdated script expectation), on the rc.3 (Replay)
and rc.4 (Extra) binaries.

Not run live in 0.17.0 (offline tests cover them): Ctrl-C twice during `run`, the server-side `BASE`
check, `RUN_UNKNOWN` from an ICM 5xx, the output budget with one-character lines and non-ASCII text, an
expired payload re-posted, a snippet with `ENDMETHOD` or `INCLUDE` in a colon chain, a non-Z/Y name
without `--allow-standard`, a plan mismatch, the MCP policy matrix and the selection-variant cell.
0.17.1 ran Ctrl-C twice during `run` live (next section); the other cases are still offline only.

### Results of the 0.17.1 release checks

0.17.1 is the test and fault-build follow-up of 0.17.0. The release binaries are `v0.17.1-rc.1` (a single
release candidate). The ordinary build behaves as in 0.17.0. The fault-injection build's `hold-post:<ms>`
now also prints `FAULT: classrun POST sending` before the classrun POST request starts (see
[Fault injection](#fault-injection)). CI on rc.1 is green on all four runners (macOS arm64, Linux x64,
Linux arm64, Windows x64). The 7.40 system was not run for 0.17.1.

**Live cell, 2026-11-25.** The new cell "Ctrl-C twice during `run`" ran from macOS arm64 on the rc.1 fault build
with the snippet `WAIT UP TO 60 SECONDS`. The first Ctrl-C comes on the POST marker, the second 15 seconds after
the waiting text. It passed on the 7.50 system over ADT HTTP, RFC (SAP GUI library) and RFC (NW RFC
SDK), and on the 758 system over the RFC SDK. Each run exited with 130 and printed one
`RUNNER_LEFTOVER: <class>` line with the two delete commands and no outcome line; `doctor` listed the
class, and the two commands removed it. Limit: that the POST had reached SAP rests on the 15 second
delay (the POST session logon measured about 1 to 2 seconds), not on an observation.

**Smoke set on the 7.50 system, rc.1.**

| Host | PASS | UNSUPPORTED | FAIL |
| :--- | ---: | ---: | ---: |
| macOS arm64 | 48 | 1 | 0 |
| Linux x64 | 48 | 3 | 0 |
| Linux arm64 | 33 | 18 | 0 |
| Windows x64, native virtual machine | 48 | 1 | 0 |

The UNSUPPORTED cells are structural: the ADT HTTP path loads no RFC library, and the OS trust store is
already installed. SAP GUI for Java runs on x86_64 only, so Linux arm64 has no RFC SAP GUI library path.
This is smoke only, not the full matrix.

### Results of the 0.18.0 release checks

The release binaries are `v0.18.0-rc.3`. rc.3 differs from rc.2 in two changes: `dump` stops on a single-byte
RFC library, and server host values are not treated as secret fragments. The runs are from 2026-11-26 and
2026-11-27. Where a cell ran more than once, the last result counts. The merged matrix has 290 scenarios in
8297 cells (4844 cells ran on rc.3, 1380 on rc.2, and 2073 UNSUPPORTED or housekeeping cells carry no binary
version).

| System | Hosts | PASS | UNSUPPORTED | FAIL |
| :--- | :--- | ---: | ---: | ---: |
| SAP 7.50 system | macOS arm64, Linux x64, Linux arm64, Windows x64 native, Windows x64 emulated on arm64 | 2933 | 519 | 4 |
| SAP 7.40 system | the same five hosts | 2015 | 1265 | 1 |
| SAP 758 system | macOS arm64, Linux x64 | 1289 | 271 | 0 |
| All | | 6237 | 2055 | 5 |

Linux arm64 has no RFC SAP GUI library path (214 cells on each of the 7.50 and 7.40 systems). The cells of
the 0.18.0 features (group m8, 648 cells) ran on rc.3: 571 PASS, 76 UNSUPPORTED and 1 FAIL.

The first runs on rc.2 and rc.3 ran several lanes of one SAP user in parallel and had 16 FAIL cells in the
merged result. On 2026-11-27 the failing cells were rerun on rc.3, one lane at a time (34 cells, all PASS),
which cleared 11 of the 16. No product defect is open. The 5 FAIL cells that remain:

- `m6-dtel-inactive` on the 7.40 system, RFC SDK, macOS arm64 (rc.2): the runner failed with several lanes of
  one SAP user in parallel (the runner cleanup proof reported that the class still existed in a new session).
  The same cell passed in the serial rerun on Linux arm64 (rc.3), on RFC through the SAP GUI library on macOS
  arm64, on the 7.50 system and on the 758 system. It was not rerun with the RFC SDK on macOS arm64.
- `object-cleanup`, `object-cleanup/transport` and `sweep-end` on the 7.50 system, macOS arm64: harness
  housekeeping cells of one run, which later runs on the system pass.
- `m8-dump-show` on the 7.50 system, RFC SDK, Windows x64 native: a harness artifact. The cell was rerun
  without its list cell (`m8-dumps-list`) and stopped with `dump-id-missing`; the full run passed.

The per-difference results are in
[Behavior differences: 0.18.0 release checks](behavior-differences.md#0180-release-checks-0180-rc2-and-rc3).

### Results of the 0.18.3 release checks

These counts are from the parallel matrix run on `v0.18.3-rc.2`.

| System | Hosts | `PASS` | `UNSUPPORTED` | `FAIL` | `PENDING` |
| :--- | :--- | ---: | ---: | ---: | ---: |
| SAP 7.50 system | Windows x64 native, Windows x64 emulated on arm64 | 1032 | 92 | 17 | 0 |
| SAP 7.40 system | Linux arm64, macOS arm64 | 794 | 349 | 0 | 0 |
| SAP 758 system | Linux x64 | 695 | 152 | 0 | 11 |

See [Behavior differences: 0.18.3 release checks](behavior-differences.md#0183-release-checks-rc2-and-rc3) for results by access path and the serial reruns.

### Results of the 0.18.4 release checks

These counts are from the full matrix run on `v0.18.4-rc.1`. Each entry is
`PASS` / `FAIL` / `UNSUPPORTED`, counted per cell (one test scenario on one access path).

| System | Hosts | `adt` | `rfc-gui` | `rfc-sdk` |
| :--- | :--- | ---: | ---: | ---: |
| SAP 7.40 system | Linux arm64: `adt`, `rfc-sdk`; macOS arm64: `rfc-gui` | 71 / 0 / 217 | 241 / 0 / 44 | 242 / 0 / 43 |
| SAP 758 system | Linux x64 | 219 / 0 / 61 | 235 / 0 / 40 | 235 / 0 / 40 |
| SAP 7.50 system | Windows x64 native | 240 / 0 / 38 | 253 / 0 / 22 | 253 / 0 / 22 |

The total is 1989 `PASS`, 0 `FAIL` and 527 `UNSUPPORTED` in 2516 cells. Setup and sweep cells are
not counted.

- Every `FAIL` of a first run came from the setup of a test host (the wrapper scripts of the test
  harness) or from one Windows Update restart of the Windows host; each passed on rerun or became
  `UNSUPPORTED`. The table shows the merged result, in which a rerun replaces the first run of its
  cell.
- The `UNSUPPORTED` cells `parity-delete`, `parity-delete-intf`, `m5-parity-create-incl` and
  `m5-parity-create-prog` on the 7.40 and 758 systems compare ABAPReach with the reference tool.
  That tool calls a deploy function module that belongs to the test tooling, not to ABAPReach, and
  the module is not installed on those two systems. This is a limit of the test setup, not of the
  product.

The 0.18.4 release binaries are the `v0.18.4-rc.2` binaries (commit `b5b6110`), not the rc.1
binaries of this matrix. Apart from documents, rc.2 differs from rc.1 only in the release-check
script, one comment of the release workflow and one test file, and it has no change in `src`,
`Cargo.toml` or `Cargo.lock`. The GitHub CI of rc.2 passed on macOS arm64, Linux x64, Linux arm64
and Windows x64 (the [release run](https://github.com/mfh7/abapreach/actions/runs/48955099651)). The
live SAP matrix ran on rc.1 and was not rerun on rc.2.

See [Behavior differences: 0.18.4 release checks](behavior-differences.md#0184-release-checks-rc1).

### Results of the 0.19.0 release checks

The checks ran selected test groups on `v0.19.0-rc.4` (commit `f07133b`), in two halves per
access path. Each half ran as one lane. The counts are per cell, meaning one test scenario on
one path. For the 7.40 system, entries are `PASS` / `UNSUPPORTED` / `FAIL`. The 758 and 7.50
runs did not record `UNSUPPORTED`, so their entries give `PASS` and `FAIL` only.

| System | Host OS | Path | Results |
| :--- | :--- | :--- | :--- |
| SAP 7.40 system | macOS arm64 | `adt` | Half 1: 10 / 57 / 0; half 2: 10 / 57 / 0 |
| SAP 7.40 system | macOS arm64 | `rfc-gui` | Half 1: 59 / 8 / 1; half 2: 59 / 7 / 1 |
| SAP 7.40 system | macOS arm64 | `rfc-sdk` | Half 1: 60 / 8 / 0; half 2: 59 / 7 / 1 |
| SAP 758 system | Linux x64 | All three paths | 356 `PASS`, 4 `FAIL` across six lanes |
| SAP 7.50 system | Windows x64 native | `adt` | Half 1: 65 / 1; half 2: 48 / 17 |
| SAP 7.50 system | Windows x64 native | `rfc-gui` | Half 1: 66 / 1; half 2: 46 / 20 |
| SAP 7.50 system | Windows x64 native | `rfc-sdk` | Half 1: 66 / 1; half 2: 49 / 17 |

- Most second-half `FAIL` cells on the 7.50 system did not run after an earlier cell ended the
  lane. The failed cells that did run passed when rerun one at a time, except `m8-dump-show`
  on the 7.40 and 758 systems, where the test found no short dump to read.
- The matrix left one half-deleted runner class on the 7.50 system after a lock failure. The
  7.40 and 758 systems had no leftovers.

See [Behavior differences: 0.19.0 release checks](behavior-differences.md#0190-release-checks-rc4)
for the serial reruns and the runner activation stress check.

### Results of the 0.19.1 release checks

Selected groups from the test matrix ran on the 758 system only, using the `v0.19.1-rc.1`
binaries (commit `7529de3`) on Linux x64. The smoke test recorded 48 `PASS` and 3 `UNSUPPORTED`.
The matrix counts combine both halves of each access path:

| Path | `PASS` | `UNSUPPORTED` | `PENDING` | `FAIL` |
| :--- | ---: | ---: | ---: | ---: |
| `adt` | 164 | 51 | 0 | 0 |
| `rfc-gui` | 176 | 37 | 1 | 0 |
| `rfc-sdk` | 177 | 37 | 0 | 0 |
| Total | 517 | 125 | 1 | 0 |

The final cleanup check on one `rfc-gui` run reached the listing's 1000-row limit. A complete
listing after all runs found no live test object. The cell stays `PENDING`; no cell was rerun.

The following checks used a local build of `7529de3`; only the matrix used the rc.1 release
binaries:

- `check` on include programs: a report include and a function group include returned `OK`
  (exit 0) unchanged and `E` on the affected row (exit 1) after adding an unknown type. This ran
  on all three paths on the 758 system and over ADT HTTP on the 7.40 system.
- A namespaced include file next to an ordinary file: `check` returned `UNCHECKED` and `OK`,
  respectively, and exited 2 on the 758 system over RFC SDK and RFC GUI.
- Live `delete --remains` checks on the 758 system removed leftover class-pool includes and
  program data in `$TMP` over ADT HTTP and RFC SDK. No row remained after any real removal. The
  command refused to remove a program that still existed and left it unchanged. These checks did
  not use RFC through the SAP GUI library.

The matrix did not run on the 7.40 or 7.50 system. Only the include program check ran on the 7.40
system, over ADT HTTP. No checks on `7529de3` ran over RFC on the 7.40 system or at all on the
7.50 system. See [Behavior differences: 0.19.1 release checks](behavior-differences.md#0191-release-checks-rc1)
for the groups, the reasons for `UNSUPPORTED`, and the full cleanup results.

### Unsupported cells

An UNSUPPORTED cell has one of these reasons:

- **Availability.** The SAP 7.40 system holds only `$TMP` objects, so `--tr` and
  transportable-package cells are UNSUPPORTED there.
- **No ADT endpoint.** In the access path comparison, the ADT built-in endpoints were exercised for data
  element read and delete and structure read on the 7.50 system (see
  [Behavior differences](behavior-differences.md#access-path-comparison-0160-rc6)). The two data element write cells read `HTTP 400` (the comparison's request lacked a `searchHelp`
  element); the other cells read `UNSUPPORTED: no ADT
  endpoint on 7.50 or 7.40`, or `structures endpoint: only read is implemented here (write not attempted)`.
  Classrun runs these operations on both systems, so this affects only the ADT built-in path, which
  ABAPReach does not use for DDIC writes.
- **Operation not defined.** `deploy` of `TRAN` does not exist: a transaction code is created and deleted
  only (`TRAN has no deploy; use create or delete`). The ADT path has no simulate for DDIC objects.
- **Stateful session.** The SAP 7.40 system has no stateful ADT HTTP session. ADT HTTP cells for the DDIC
  types and `TRAN` are UNSUPPORTED there with the reason `ADT HTTP session is stateless on this release;
  the temporary runner class needs a stateful session (use the RFC path)`. The other ADT HTTP write cells
  run there only in their pinned and fallback form. The RFC paths cover the same scenarios.
- **Platform.** SAP GUI for Java for Linux is x86_64 only, so Linux arm64 has no SAP GUI library.
  `LD_LIBRARY_PATH` is a Linux loader variable and does not apply on macOS or Windows.
- **Console.** The prompt (`ask`) and Ctrl-C need a terminal. This applies to the interactive group
  of the 0.13.0 matrix, which the 0.15.0 matrix did not rerun. There, the emulated Windows host's
  remote execution gave the process none, so that group ran over ssh with a pseudo-terminal. The
  native Windows host ran it over a pseudo-terminal as well.
- **Fault injection.** Fault injection drops RFC replies only. ADT HTTP has no fault cell.
- **Reference comparison.** The comparison cells run the same operation through the reference tool. Its
  deploy function module belongs to the test tooling, not to ABAPReach, and it is not installed on the
  7.40 and 758 systems, so the comparison runs on the 7.50 system only, except `read-table`, which
  passes on the 7.50 and 7.40 systems.
- **Testability.** A condition that a live run cannot produce is covered only by an offline fake.
  Those cells carry no live evidence (see [Fixture-only cases](#fixture-only-cases)).

### Fault injection

The fault-injection build (`--features fault-injection`) reads `ABAPREACH_FAULT`, a
comma-separated list. Its targets are `drop-reply:PUT`, `drop-reply:ACTIVATE`,
`drop-reply:CREATE`, `drop-reply:DELETE` and `fail-read:RECONCILE`. Each drops one RFC
reply or fails one reconciliation read. The matrix runs these cells on the RFC paths of the SAP 7.50 system; the ADT HTTP cells are UNSUPPORTED. Results on the RFC paths of the matrix:

| Target | Result | Exit |
| :--- | :--- | :---: |
| `drop-reply:PUT` | `INACTIVE`: the PUT reached SAP but the activation did not | 1 |
| `drop-reply:ACTIVATE` | `ACTIVE (reconciled)`: the active source equals the file | 1 |
| `drop-reply:CREATE` | `CREATE: PARTIAL`: the created object is present | 1 |
| `drop-reply:CREATE,fail-read:RECONCILE` | `CREATE: PARTIAL`: the reconciliation read failed, so the state is unknown | 1 |
| `drop-reply:DELETE` | `DELETED (reconciled)`: a new session no longer finds the object; the batch stops | 1 |
| `drop-reply:DELETE,fail-read:RECONCILE` | `PARTIAL`: the reconciliation read failed, so the state is unknown; the batch stops | 1 |

`fail-read:RECONCILE` is matrix-tested only combined with `drop-reply:CREATE` or `drop-reply:DELETE`. Each
reconciliation result exits 1, and none is retried. ADT HTTP cannot be fault-injected, so
these targets are UNSUPPORTED on ADT HTTP. The `CREATE: REJECTED` branch for an object that is
absent after an uncertain create, and the uncertain-POST branches of `--create-include`, have no
live evidence (see below).

The same `ABAPREACH_FAULT` list also takes `hold-lock:<ms>`, with `<ms>` from 1 to 60000. It
pauses the deploy after LOCK until the time is up or Ctrl-C arrives. The interrupt-while-locked
cells use it to test an interrupt while the lock is held, deterministically: the harness waits for
the stderr marker `FAULT: lock held, pausing N ms` and then sends Ctrl-C. `hold-lock` is not a
reply drop, so it does not change the results in the table above.

`hold-post:<ms>` (same bounds) pauses the runner right after the classrun POST has returned, before
its outcome is mapped, and prints `FAULT: classrun POST done, pausing N ms` on stderr; it exists
only for the live Ctrl-C cells and, like `hold-lock`, drops no reply. As with `hold-lock`, the pause ends
early when Ctrl-C arrives. Right before the POST request starts it also prints
`FAULT: classrun POST sending` on stderr (the POST session may still log on after it), which the
Ctrl-C cells wait for. There is no pause when the POST session cannot be opened (the run ends in
`REJECTED: runner POST failed: cannot open the POST session` before any POST).

### Carve-outs

The carve-outs below are the items the release had to cover. Each shows the matrix result and the
limitation that stays documented where the result is not PASS.

| Carve-out | Result | Documented limitation |
| :--- | :--- | :--- |
| Namespaced source-URI path encoding on a registered namespace | UNSUPPORTED | No test object in a registered namespace exists. Objects in registered namespaces are not covered. |
| FUNC rendering beyond the known forms | PASS for the known forms (`func-deploy`, `bom-crlf-deploy`) | Only those forms are covered. Other server re-rendering forms are not. |
| Empty FUNC source on the 7.50 system | PASS (`read-empty-canonical`) | An empty local file is refused before any write (`STOP: source file is empty`). No empty PUT is sent. |
| CLAS/INTF version-entry semantics on the 7.50 system | Documentation limitation | Exercised only through the deploy flows (`tr-clas`, `clas-deploy`, `foreign-inactive*`). Not tested as a separate case. |
| Transportable create, PUT, include POST and delete over ADT HTTP | PASS for create and PUT on the 7.50 system (`create-transportable`, `tr-func`, `tr-clas`, `tr-without-tr`) | A transportable include POST over ADT HTTP was not tested. Transportable delete passes on every path on the 7.50 system (`delete-transportable`). |
| Transportable CLAS activation resend over ADT HTTP and NW RFC SDK | PASS (`clas-activation-worklist`) on ADT HTTP, NW RFC SDK and SAP GUI library | The Linux arm64 SAP GUI cell is UNSUPPORTED (no library). The 7.40 system has no transportable objects, so this scenario does not run there. |
| v5 repeatability | PASS on the SAP GUI library path (`clas-activation-v5-rerun`) | Linux arm64 is UNSUPPORTED (no SAP GUI library). Not tested over ADT HTTP or NW RFC SDK. |
| Out-of-class worklist entries | UNSUPPORTED (fixture-only) | Not tested live. Offline fake only. |
| CLAS with a non-trivial method implementation | PASS (`clas-deploy`) | Covers the shape used by `clas-deploy`. |
| Transportable function group activation | PASS on the 7.50 system (transport setup creates and activates a function group on the test request) | Not run on the 7.40 system (no transportable objects there). |
| NW RFC SDK coverage | PASS: the NW RFC SDK path ran every scenario group on every platform | Its UNSUPPORTED cells are the cases listed under unsupported cells and fixture-only cases, plus the 7.40 system cases that need a transportable object or a second developer user. |
| Create disposition over ADT HTTP on the 7.40 system | Create PASSES over ADT HTTP (`create-fugr`, `create-func`, `create-clas`, `create-intf`). Uncertain-create cells are UNSUPPORTED on ADT HTTP and PASS on both RFC paths | Uncertain-create reconciliation over ADT HTTP is not tested: no ADT HTTP fault injection, and no stateful session on that system. |
| Class Builder DB-level checks | PASS (`clas-verify4`, `4 CHECKS: PASS`) on the 7.50 system; UNSUPPORTED on the Linux arm64 SAP GUI cell | The check is a read-only verification run by the test harness on CLAS objects. ABAPReach does not run it during deploy and never returns exit 3 (`CLASS_METADATA_INCOMPLETE` is not implemented). |
| Ctrl-C while a FUNC lock is held | PASS on every host and path that exists (`v0.13.0-rc.4`, fault-injection build); Linux arm64 SAP GUI cell UNSUPPORTED (no library) | Interrupt-while-locked was proven with the fault-injection build (`hold-lock`), not the release build. |
| Ctrl-C while a CLAS include lock is held | PASS on every host and path that exists (`v0.13.0-rc.4`, fault-injection build); Linux arm64 SAP GUI cell UNSUPPORTED (no library) | Same as above. |

Not observed in the matrix: the transport object list (E071), the TADIR duplicate count and the
number of write POSTs have no read-only endpoint. The matrix records them as unobserved, not as
proved.

### Fixture-only cases

These cases are UNSUPPORTED because a live run cannot produce their condition. The offline fake
models them, so they carry no live evidence:

- `func-where-used-unavailable`: a failing where-used request.
- `clas-activation-messages-w` and `clas-activation-messages-e`: a warning-only and an error
  activation response.
- `clas-activation-outside-class`: a worklist entry outside the class URI.
- `m6-tran-insert-failure`: a transaction code insert that fails after its `TADIR` row was written
  (the `TADIR` cleanup and `CREATE: PARTIAL`); a live run cannot force it without writing a `TSTC` row
  behind the product or racing it.
- `include-uncertain-absent`, `include-uncertain-same`, `include-uncertain-differs` and
  `include-uncertain-unreadable`: the uncertain `--create-include` POST, in each reconciliation state.
- `create-uncertain-absent`: the object-absent branch after an uncertain create.
- `tr-owner-mismatch`: a lock owned by another request owner.
- The first-activation warning of a new include (`W: no syntax check before the first activation of a
  new include`): the state (empty main program list with `--main`) did not arise on the matrix
  systems, because activating a parent that holds the `INCLUDE` statement fills the list.
- A transportable include delete over RFC SADT: covered by fixtures; the 0.15.0 matrix has no live run.

The `--create-include` uncertain-POST tokens (`PARTIAL`, `REJECTED`, `INCLUDE_SOURCE_DIFFERS`)
therefore have no live evidence. The implementation does not send the include POST again in that
state.

### 0.11.1 record (macOS arm64)

ABAPReach 0.11.1 was tested live on three paths: ADT HTTP, RFC with the
library from SAP GUI, and RFC with the NW RFC SDK. Each path ran `doctor`,
`read`, `deploy --simulate`, `deploy`, an unchanged deploy, a base hash
mismatch, a syntax error, a wrong password, and (on 7.50) another user's
inactive version under the `reject` and `allow` policies.

### Workstation

| Component | Version |
| :--- | :--- |
| Operating system | macOS 27.0.1, arm64 |
| SAP GUI for Java | 8.10 revision 15 (bundle version `810.4.1500`), macOS aarch64 |
| RFC library from SAP GUI | `libsapnwrfc.dylib` 7.53 patch level 1629, with ICU 50 |
| NW RFC SDK | `libsapnwrfc.dylib` 7.50 patch level 20, with ICU 57 |
| Rust | 1.99.1 |

ABAPReach uses the SAP GUI library when it finds one. Point
`ABAPREACH_RFC_LIBRARY` at the SDK library to use the SDK instead. `doctor`
prints the path and version of the library it loaded.

### SAP systems

| SAP_BASIS | SAP_ABA | ADT HTTP | RFC, SAP GUI library | RFC, NW RFC SDK |
| :--- | :--- | :--- | :--- | :--- |
| 7.50 SP 13 | 7.50 SP 13 | all scenarios | all scenarios | all scenarios |
| 7.40 SP 17 | 7.40 SP 17 | read only ¹ | all scenarios ² | all scenarios ² |

¹ This system keeps no stateful ADT HTTP session. A deploy with `--base` or
`--backend adt` stops before locking; a deploy without them detects this and
runs on RFC.
² Without the inactive-version scenario: no second test user on that system.

Both RFC paths reached the systems through SAProuter.

### Timing

Median cell time in milliseconds from the rc.6 matrix on macOS arm64. The cells are the ones that
pass on all three paths of each system, so the paths run the same operations. Each RFC cell opens its
own RFC connection through SAProuter, which is most of the gap to ADT HTTP.

| System | ADT HTTP | RFC, SAP GUI library | RFC, NW RFC SDK | Cells compared per path |
| :--- | ---: | ---: | ---: | ---: |
| 7.50 system | 1028 | 1315 | 1350 | 219 |
| 7.40 system | 183 | 669 | 655 | 49 |

On the 7.40 system, ADT HTTP has fewer common cells because its HTTP session is stateless; see
[Unsupported cells](#unsupported-cells).

### Also tested on the RFC paths

- A lost reply after a write, with the reply dropped by a test-only build
  (`--features fault-injection`, `ABAPREACH_FAULT=drop-reply:PUT|ACTIVATE`): a
  dropped PUT reply reports `INACTIVE`, a dropped activation reply reports
  `ACTIVE (reconciled)`, both exit 1, on 7.40 and 7.50 with both RFC
  libraries. The ADT HTTP path was tested the same way through a local proxy.
- The `ask` prompt: `n` refuses (`REJECTED`, exit 1), `y` overwrites, with
  both RFC libraries.
- A deploy into a transportable package: the request comes from the lock,
  `--tr` with that request deploys, a different `--tr` stops before the PUT,
  with both RFC libraries.

### Not tested yet

- Windows and Linux: not part of the 0.11.1 record; the matrix in [Tested environment](#tested-environment) covers
  them. SAP GUI for Java ships per platform, so the Linux package and the RFC
  library inside it are checked separately; the macOS result does not carry over.
- The `ask` prompt and a transportable deploy over ADT HTTP on 7.50: the ADT
  HTTP endpoint of that system was unreachable during these runs. The matrix in
  [Tested environment](#tested-environment) covers both.
- `libsapnwrfccm.dylib`, a second RFC library that SAP GUI 8.10 revision 15
  ships next to `libsapnwrfc.dylib`; ABAPReach loads `libsapnwrfc.dylib`.

macOS on Intel is not supported: SAP GUI for Java 8.10 is the last release for
Intel Macs.
