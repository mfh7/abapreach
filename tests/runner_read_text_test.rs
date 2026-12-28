//! `read TEXT` and `deploy TEXT` over the temporary runner class, driven through the command line against a fake
//! SAP as `runner_read_ddic_test.rs` does. The fake answers the classrun POST with a run bound to
//! the nonce of the generated payload. Each row takes the shape of the live runner output, a
//! `<TEXTPOOL>` element inside `<TPOOL>`, with values that are made up. No SAP.

mod common;

use abapreach::config::Connection;
use abapreach::operation::deploy::CancelFlag;
use abapreach::transport::{Request, Response, SadtTransport, TransportError};
use abapreach::{Exit, Factories, RfcLibraryInfo, run};
use common::runner_fake::{PostReply, Shared, World, http_session, new_sap, rfc_session};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fs;
use std::rc::Rc;
use std::time::Duration;

type Opened = Result<Box<dyn SadtTransport>, TransportError>;
type Script = Rc<dyn Fn(&str) -> PostReply>;

const PAYLOAD_PREFIX: &str = "    lv_b64 = lv_b64 && '";
const PREFLIGHT: &str =
    "RUNNER: preflight T000 CCCATEGORY=C CCCORACTIV=1 CCNOCLIIND=- TRNSPACE /0CUST/ EDITFLAG=X";
/// Two previews for the preflight, one for the `OUT` type, one for the directory proof of the
/// runner. A DDIC read adds three for the evidence; a text pool read adds one for its package.
const PREVIEWS: usize = 4;

/// A title and a selection text whose entry starts with eight blanks and holds an escaped `&`.
const POOL_XML: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<abapGit version="v1.0.0" serializer="LCL_OBJECT_TEXT" serializer_version="v1.0.0">
 <asx:abap xmlns:asx="http://www.sap.com/abapxml" version="1.0">
  <asx:values>
   <TPOOL>
    <TEXTPOOL>
     <ID>R</ID>
     <ENTRY>Test program</ENTRY>
     <LENGTH>12</LENGTH>
    </TEXTPOOL>
    <TEXTPOOL>
     <ID>S</ID>
     <KEY>P_NAME</KEY>
     <ENTRY>        Name &amp; kind</ENTRY>
     <LENGTH>20</LENGTH>
    </TEXTPOOL>
   </TPOOL>
  </asx:values>
 </asx:abap>
</abapGit>
"#;
/// SHA-256 of the rows of each fixture joined by line feeds, computed outside the product.
const POOL_HASH: &str = "7d1dc81a0255649c33abbbe84750620d79a54231dce3f3a3b5cf38c8c1e2705b";

/// The envelope of a program with no text rows.
const EMPTY_XML: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<abapGit version="v1.0.0" serializer="LCL_OBJECT_TEXT" serializer_version="v1.0.0">
 <asx:abap xmlns:asx="http://www.sap.com/abapxml" version="1.0">
  <asx:values>
   <TPOOL/>
  </asx:values>
 </asx:abap>
</abapGit>
"#;
const EMPTY_HASH: &str = "dfdccf362e391db828adc66a5e99dd19c1296bb1484528c6a4555bd8e7420c10";

// ---- the runner output and the payload ---------------------------------------------------------

fn hex(text: &str) -> String {
    text.bytes().map(|byte| format!("{byte:02X}")).collect()
}

/// A whole run: BEGIN, the body, the status, and the closing count, as the classrun frames it.
fn run_output(nonce: &str, body: &[String], status: &str) -> String {
    run_output_as("READ", nonce, body, status)
}

fn run_output_as(mode: &str, nonce: &str, body: &[String], status: &str) -> String {
    let mut lines = vec![format!("BEGIN:{mode}")];

    lines.extend(body.iter().cloned());
    lines.push(format!("STATUS:{status}"));
    lines.push(format!("END:{}", lines.len()));

    lines
        .iter()
        .map(|rest| format!("ABAPREACH:{nonce}:{rest}\n\n"))
        .collect()
}

fn ok_run(nonce: &str, xml: &str, hash: &str) -> String {
    let mut body: Vec<String> = xml
        .trim_end_matches('\n')
        .split('\n')
        .map(|row| format!("LINE:{}", hex(row)))
        .collect();

    body.push(format!("FACT:HASH:{}", hex(hash)));

    run_output(nonce, &body, "OK")
}

fn base64_decode(text: &str) -> String {
    let value = |byte: u8| -> u32 {
        u32::from(match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => panic!("not base64: {byte}"),
        })
    };
    let mut out = Vec::new();

    for chunk in text.trim_end_matches('=').as_bytes().chunks(4) {
        let bits = chunk.iter().enumerate().fold(0u32, |bits, (index, byte)| {
            bits | value(*byte) << (18 - 6 * index)
        });

        out.extend((0..chunk.len() - 1).map(|index| (bits >> (16 - 8 * index)) as u8));
    }

    String::from_utf8(out).unwrap()
}

/// The decoded payload document of a generated class source.
fn payload_text(source: &str) -> String {
    let encoded: String = source
        .lines()
        .filter_map(|line| line.strip_prefix(PAYLOAD_PREFIX)?.strip_suffix("'."))
        .collect();

    base64_decode(&encoded)
}

fn nonce_of(payload: &str) -> String {
    payload
        .lines()
        .find_map(|line| line.strip_prefix("NONCE="))
        .unwrap_or_default()
        .to_owned()
}

/// The payload of a read of `name`: the five keys of a read, then `tail`.
fn expected(nonce: &str, name: &str, tail: &str) -> String {
    format!("FORMAT=1\nNONCE={nonce}\nMODE=READ\nTYPE=TEXT\nNAME={name}\n{tail}")
}

// ---- the fake system ---------------------------------------------------------------------------

/// A session that, on the classrun POST, decodes the payload of the class source the product
/// wrote, keeps it, and queues the scripted reply for its nonce.
struct Responder {
    inner: Box<dyn SadtTransport>,
    sap: Shared,
    script: Script,
    seen: Rc<RefCell<Vec<String>>>,
}

impl SadtTransport for Responder {
    fn request(&mut self, request: Request) -> Result<Response, TransportError> {
        if request.method == "POST"
            && let Some(name) = request.uri.strip_prefix("/sap/bc/adt/oo/classrun/")
        {
            let source = self
                .sap
                .borrow()
                .classes
                .get(&name.to_ascii_uppercase())
                .cloned();
            let payload = payload_text(&source.unwrap_or_default());
            let reply = (self.script)(&nonce_of(&payload));

            self.seen.borrow_mut().push(payload);
            self.sap.borrow_mut().post_replies.push_back(reply);
        }

        self.inner.request(request)
    }

    fn close(&mut self) -> Result<(), TransportError> {
        self.inner.close()
    }

    fn stateful_supported(&self) -> Option<bool> {
        self.inner.stateful_supported()
    }
}

/// The factory set; with `open` unset any connection fails the test: the command must stop first.
struct Fake {
    open: bool,
    sap: Shared,
    script: Script,
    seen: Rc<RefCell<Vec<String>>>,
    opens: (usize, usize),
    languages: Vec<Option<String>>,
}

impl Fake {
    fn session(&mut self, rfc: bool, connection: &Connection) -> Opened {
        assert!(self.open, "this command opens no connection");

        let inner = if rfc {
            self.opens.1 += 1;
            rfc_session(&self.sap)
        } else {
            self.opens.0 += 1;
            self.languages.push(connection.http_language.clone());
            http_session(&self.sap)
        };

        Ok(Box::new(Responder {
            inner: inner?,
            sap: self.sap.clone(),
            script: self.script.clone(),
            seen: self.seen.clone(),
        }))
    }
}

impl Factories for Fake {
    fn adt(&mut self, connection: &Connection) -> Opened {
        self.session(false, connection)
    }

    fn rfc(&mut self, connection: &Connection) -> Opened {
        self.session(true, connection)
    }

    fn rfc_library(&mut self, _: &Connection) -> Result<RfcLibraryInfo, String> {
        panic!("a read probes no library")
    }

    fn rfc_ping(&mut self, _: &Connection) -> Result<(), TransportError> {
        panic!("a read pings nothing")
    }

    fn cancel(&self) -> CancelFlag {
        CancelFlag::new()
    }
}

struct Done {
    exit: Exit,
    fake: Fake,
    out: std::path::PathBuf,
    _directory: tempfile::TempDir,
}

impl Done {
    fn file(&self) -> Option<String> {
        fs::read_to_string(&self.out).ok()
    }

    fn payloads(&self) -> Vec<String> {
        self.fake.seen.borrow().clone()
    }

    #[track_caller]
    fn assert_clean(&self) {
        assert!(
            self.fake.sap.borrow().classes.is_empty(),
            "a runner class was left"
        );
    }
}

/// `abapreach <args> --conn DEV_100` against a fake SAP that answers the POST with `script`;
/// `open` says whether the command may connect.
fn command(args: &[&str], open: bool, script: Script) -> Done {
    command_with(args, open, script, POOL_XML)
}

/// [`command`] with `file` written to the path that `FILE` in `args` stands for.
fn command_with(args: &[&str], open: bool, script: Script, file: &str) -> Done {
    command_with_lang(args, open, script, file, None)
}

fn command_with_lang(
    args: &[&str],
    open: bool,
    script: Script,
    file: &str,
    lang: Option<&str>,
) -> Done {
    let directory = tempfile::tempdir().unwrap();
    let file_path = directory.path().join("pool.xml");

    fs::write(&file_path, file).unwrap();
    let mut config = r#"{"servers":[{"systemId":"DEV","host":"example.com","port":443,"clients":["100"],"rfc":{"ashost":"example.com","sysnr":"00"}}]}"#.to_owned();

    if let Some(lang) = lang {
        config = config.replacen(
            r#""systemId":"DEV""#,
            &format!(r#""systemId":"DEV","lang":"{lang}""#),
            1,
        );
    }

    let path = directory.path().join("connections.json");

    fs::write(&path, config).unwrap();

    let env = BTreeMap::from([
        ("ABAP_CONNECTIONS".to_owned(), path.display().to_string()),
        ("DEV_100_USER".to_owned(), "user".to_owned()),
        ("DEV_100_PASS".to_owned(), "secret-pw".to_owned()),
    ]);
    let out = directory.path().join("out.xml");
    let mut all = vec!["abapreach".to_owned()];

    all.extend(args.iter().map(|arg| {
        arg.replace("OUT", &out.display().to_string())
            .replace("FILE", &file_path.display().to_string())
    }));
    all.extend(["--conn".to_owned(), "DEV_100".to_owned()]);

    let world = World {
        definition: true,
        directory: true,
        inactive: false,
        broken: false,
    };
    let mut fake = Fake {
        open,
        sap: new_sap(
            true,
            &Rc::new(Cell::new(Duration::ZERO)),
            Box::new(move |_| world),
        ),
        script,
        seen: Rc::default(),
        opens: (0, 0),
        languages: Vec::new(),
    };
    let exit = run(all, env, &mut fake);

    Done {
        exit,
        fake,
        out,
        _directory: directory,
    }
}

fn read_text(name: &str, extra: &[&str], script: Script) -> Done {
    let mut args = vec!["read", "TEXT", name, "OUT"];

    args.extend(extra);

    command(&args, true, script)
}

fn reply(make: impl Fn(&str) -> String + 'static) -> Script {
    Rc::new(move |nonce| PostReply::Output(make(nonce)))
}

fn pool() -> Script {
    reply(|nonce| ok_run(nonce, POOL_XML, POOL_HASH))
}

fn refused(args: &[&str]) -> Exit {
    command(args, false, pool()).exit
}

// ---- a successful read -------------------------------------------------------------------------

#[test]
fn a_text_read_writes_the_pool_on_adt_http_and_on_rfc() {
    let note = "NOTE: read TEXT over RFC is not available (more than one owner of that name); \
                using the temporary class";

    for (extra, post, opens, stderr, previews) in [
        (
            &["--backend", "adt"][..],
            "http",
            (true, false),
            "",
            PREVIEWS + 1,
        ),
        (
            &["--backend", "rfc"][..],
            "sadt",
            (false, true),
            note,
            PREVIEWS + 4,
        ),
    ] {
        let done = read_text("zprog", extra, pool());
        let stdout = &done.exit.stdout;
        let payloads = done.payloads();

        assert_eq!(done.exit.code, 0, "{post}: {}", done.exit.stderr);
        assert_eq!(done.exit.stderr, stderr, "{post}");
        assert_eq!(done.file().as_deref(), Some(POOL_XML), "{post}");
        assert_eq!(payloads.len(), 1, "{post}");
        assert_eq!(
            payloads[0],
            expected(&nonce_of(&payloads[0]), "ZPROG", ""),
            "{post}"
        );
        assert_eq!(nonce_of(&payloads[0]).len(), 32, "{post}");

        let (runner, rest) = stdout.split_once('\n').unwrap();

        assert!(runner.starts_with("RUNNER: YCL_ABAPREACH_RUN_"), "{runner}");
        assert!(
            runner.ends_with(&format!(
                "(temporary, $TMP, post via {post}, removed after the run)"
            )),
            "{runner}"
        );
        assert_eq!(
            rest,
            format!(
                "{PREFLIGHT}\n{} lines -> {}\npackage $TMP\nhash {POOL_HASH}",
                POOL_XML.lines().count(),
                done.out.display()
            ),
            "{post}"
        );
        // No evidence read follows a text pool; one preview reads the package of its owner.
        assert_eq!(done.fake.sap.borrow().previews, previews, "{post}");
        assert_eq!(done.fake.sap.borrow().posts, 1, "{post}");
        assert_eq!(
            (done.fake.opens.0 > 0, done.fake.opens.1 > 0),
            opens,
            "{post}"
        );
        done.assert_clean();
    }
}

#[test]
fn text_pool_runs_log_on_in_the_connection_language() {
    let read = command_with_lang(
        &["read", "TEXT", "zprog", "OUT", "--backend", "adt"],
        true,
        pool(),
        POOL_XML,
        Some("DE"),
    );

    assert_eq!(read.exit.code, 0, "{}", read.exit.stderr);
    assert!(read.fake.opens.0 > 0, "no ADT read session opened");
    assert!(
        read.fake
            .languages
            .iter()
            .all(|language| language.as_deref() == Some("DE")),
        "{:?}",
        read.fake.languages
    );

    let simulate = command_with_lang(
        &[
            "deploy",
            "TEXT",
            "zprog",
            "FILE",
            "--simulate",
            "--owner",
            "PROG",
        ],
        true,
        simulate_reply("SIMULATED_OK", INFO),
        CHANGED_XML,
        Some("DE"),
    );

    assert_eq!(simulate.exit.code, 0, "{}", simulate.exit.stderr);
    assert!(simulate.fake.opens.0 > 0, "no ADT simulate session opened");
    assert!(
        simulate
            .fake
            .languages
            .iter()
            .all(|language| language.as_deref() == Some("DE")),
        "{:?}",
        simulate.fake.languages
    );

    let create = command_with_lang(
        &["create", "TEXT", "zprog", "FILE", "--owner", "PROG"],
        true,
        created(WRITTEN_HASH, WRITTEN_HASH),
        CHANGED_XML,
        Some("DE"),
    );

    assert_eq!(create.exit.code, 0, "{}", create.exit.stderr);
    assert!(create.fake.opens.0 > 0, "no ADT create session opened");
    assert!(
        create
            .fake
            .languages
            .iter()
            .all(|language| language.as_deref() == Some("DE")),
        "{:?}",
        create.fake.languages
    );

    let deploy = command_with_lang(
        &["deploy", "TEXT", "zprog", "FILE", "--owner", "PROG"],
        true,
        deploy_replies(written(WRITTEN_HASH, WRITTEN_HASH)),
        CHANGED_XML,
        Some("DE"),
    );

    assert_eq!(deploy.exit.code, 0, "{}", deploy.exit.stderr);
    assert!(deploy.fake.opens.0 > 0, "no ADT deploy session opened");
    assert!(
        deploy
            .fake
            .languages
            .iter()
            .all(|language| language.as_deref() == Some("DE")),
        "{:?}",
        deploy.fake.languages
    );
}

#[test]
fn a_text_read_prints_the_package_of_the_pool_owner() {
    let done = read_text("zprog", &["--owner", "FUGR", "--backend", "adt"], pool());
    assert_eq!(done.exit.code, 0, "{}", done.exit.stderr);
    assert!(
        done.exit.stdout.ends_with(&format!(
            "lines -> {}\npackage $TMP\nhash {POOL_HASH}",
            done.out.display()
        )),
        "{}",
        done.exit.stdout
    );
    assert_eq!(done.fake.sap.borrow().previews, PREVIEWS + 1);
    let previewed = done.fake.sap.borrow().previewed.clone();
    assert!(
        previewed
            .iter()
            .any(|body| body.contains("OBJECT = 'FUGR' AND OBJ_NAME = 'ZPROG'")),
        "{previewed:?}"
    );
}

#[test]
fn the_owner_is_sent_in_the_payload() {
    let done = read_text("/UI2/ZFG", &["--owner", "FUGR", "--backend", "adt"], pool());
    let payloads = done.payloads();

    assert_eq!(done.exit.code, 0, "{}", done.exit.stderr);
    assert_eq!(
        payloads[0],
        expected(&nonce_of(&payloads[0]), "/UI2/ZFG", "OWNER=FUGR\n")
    );
}

#[test]
fn a_pool_without_rows_is_a_result_and_not_a_missing_object() {
    let done = read_text(
        "ZEMPTY",
        &["--backend", "adt"],
        reply(|nonce| ok_run(nonce, EMPTY_XML, EMPTY_HASH)),
    );

    assert_eq!(done.exit.code, 0, "{}", done.exit.stderr);
    assert_eq!(done.file().as_deref(), Some(EMPTY_XML));
}

// ---- what the run answers instead of the pool --------------------------------------------------

fn status_reply(status: &'static str, text: &'static str) -> Script {
    let body = format!("MSG:E:{}", hex(text));

    reply(move |nonce| run_output(nonce, std::slice::from_ref(&body), status))
}

#[test]
fn a_name_without_an_owner_is_not_found_with_no_file() {
    let text = "TEXT ZNOPE: no program, class or function group of that name";
    let done = read_text(
        "ZNOPE",
        &["--backend", "adt"],
        status_reply("NOT_FOUND", text),
    );

    assert_eq!(done.exit.code, 1);
    assert!(
        done.exit
            .stderr
            .contains(&format!("read TEXT ZNOPE: NOT_FOUND ({text})")),
        "{}",
        done.exit.stderr
    );
    assert!(done.file().is_none());
    done.assert_clean();
}

#[test]
fn an_ambiguous_name_and_a_wide_row_are_rejected_with_no_file() {
    for text in [
        "TEXT ZBOTH names more than one owner: PROG, CLAS; give --owner",
        "XML row longer than 255 characters (row 7)",
    ] {
        let done = read_text(
            "ZBOTH",
            &["--backend", "adt"],
            status_reply("REJECTED", text),
        );

        assert_eq!(done.exit.code, 1, "{text}");
        assert!(
            done.exit.stderr.contains(&format!("REJECTED: {text}")),
            "{}",
            done.exit.stderr
        );
        assert!(done.file().is_none(), "{text}");
        done.assert_clean();
    }
}

// ---- refused before any connection -------------------------------------------------------------

#[test]
fn owner_on_another_type_and_a_long_name_stop_before_a_connection() {
    for args in [
        &["read", "PROG", "ZP", "OUT", "--owner", "FUGR"],
        &["read", "DTEL", "ZD", "OUT", "--owner", "PROG"],
    ] {
        let exit = refused(args);

        assert_eq!(exit.code, 2, "{args:?}");
        assert_eq!(
            exit.stderr, "STOP: --owner applies only to TEXT",
            "{args:?}"
        );
    }

    let long = "Z".repeat(41);
    let exit = refused(&["read", "TEXT", &long, "OUT"]);

    assert_eq!(exit.code, 2);
    assert_eq!(
        exit.stderr,
        format!("STOP: object name > 40 characters: {long}")
    );
}

/// The pool of the file: the title row is gone and the selection text changed (full replace).
const CHANGED_XML: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<abapGit version="v1.0.0" serializer="LCL_OBJECT_TEXT" serializer_version="v1.0.0">
 <asx:abap xmlns:asx="http://www.sap.com/abapxml" version="1.0">
  <asx:values>
   <TPOOL>
    <TEXTPOOL>
     <ID>S</ID>
     <KEY>P_NAME</KEY>
     <ENTRY>        Name &amp; type</ENTRY>
     <LENGTH>20</LENGTH>
    </TEXTPOOL>
   </TPOOL>
  </asx:values>
 </asx:abap>
</abapGit>
"#;
const INFO: &str = "TEXT ZPROG: 1 row for program ZPROG in the logon language";

/// A simulate run over the live pool `POOL_XML` that ends in `status`, with `info` as its message.
fn simulate_reply(status: &'static str, info: &'static str) -> Script {
    simulate_reply_of((POOL_XML, POOL_HASH), status, info)
}

/// [`simulate_reply`] over the live rows `xml`, which the runner reports with `hash`.
fn simulate_reply_of(
    (xml, hash): (&'static str, &'static str),
    status: &'static str,
    info: &'static str,
) -> Script {
    reply(move |nonce| {
        let mut body: Vec<String> = xml
            .trim_end_matches('\n')
            .split('\n')
            .map(|row| format!("LINE:{}", hex(row)))
            .collect();

        body.push(format!("FACT:HASH:{}", hex(hash)));
        body.push(format!("MSG:I:{}", hex(info)));

        run_output_as("SIMULATE", nonce, &body, status)
    })
}

fn simulate_text(file: &str, extra: &[&str], script: Script) -> Done {
    let mut args = vec!["deploy", "TEXT", "zprog", "FILE", "--simulate"];

    args.extend(extra);

    command_with(&args, true, script, file)
}

#[test]
fn a_text_simulate_shows_the_full_replace_diff_and_the_live_hash_on_adt_http_and_on_rfc() {
    for extra in [
        &["--owner", "PROG"][..],
        &["--owner", "PROG", "--backend", "rfc"][..],
    ] {
        let done = simulate_text(CHANGED_XML, extra, simulate_reply("SIMULATED_OK", INFO));
        let payloads = done.payloads();
        let stdout = &done.exit.stdout;
        let tail = stdout.split_once(&format!("{PREFLIGHT}\n")).unwrap().1;

        assert_eq!(done.exit.code, 0, "{extra:?}: {}", done.exit.stderr);
        assert_eq!(done.exit.stderr, "", "{extra:?}");
        assert_eq!(payloads.len(), 1, "{extra:?}");

        let rows: String = CHANGED_XML
            .lines()
            .map(|row| format!("XML={row}\n"))
            .collect();

        assert_eq!(
            payloads[0],
            format!(
                "FORMAT=1\nNONCE={}\nMODE=SIMULATE\nTYPE=TEXT\nNAME=ZPROG\nOWNER=PROG\nXMLROWS={}\n{rows}",
                nonce_of(&payloads[0]),
                CHANGED_XML.lines().count()
            ),
            "{extra:?}"
        );
        // The row missing from the file is a `-` line: the deploy would delete it (E1).
        assert!(tail.starts_with("--- live\n+++ file\n"), "{tail}");
        assert!(tail.contains("\n-     <ID>R</ID>\n"), "{tail}");
        assert!(
            tail.contains("\n-     <ENTRY>        Name &amp; kind</ENTRY>\n"),
            "{tail}"
        );
        assert!(
            tail.contains("\n+     <ENTRY>        Name &amp; type</ENTRY>\n"),
            "{tail}"
        );
        assert!(
            tail.ends_with(&format!("\nlive hash {POOL_HASH}\n{INFO}\nSIMULATED_OK")),
            "{tail}"
        );
        // No evidence read follows: a text pool has no definition table.
        assert_eq!(done.fake.sap.borrow().previews, PREVIEWS, "{extra:?}");
        done.assert_clean();
    }
}

#[test]
fn a_text_simulate_ends_in_no_changes_a_moved_base_or_the_rejection_of_the_run() {
    let same = simulate_text(
        POOL_XML,
        &[],
        simulate_reply("NO_CHANGES", "No change: file equals active definition"),
    );

    assert_eq!(same.exit.code, 0, "{}", same.exit.stderr);
    // The live hash is shown on this outcome too, before the verdict.
    assert!(
        same.exit
            .stdout
            .ends_with(&format!("\nlive hash {POOL_HASH}\nno changes")),
        "{}",
        same.exit.stdout
    );

    let other = "f".repeat(64);
    let moved = simulate_text(
        CHANGED_XML,
        &["--base", &other],
        simulate_reply("SIMULATED_OK", INFO),
    );

    assert_eq!(moved.exit.code, 2);
    assert_eq!(
        moved.exit.stderr,
        format!(
            "STOP: live changed: live hash {POOL_HASH} != --base {other} (--base takes the hash \
             that read prints, not the sha256 of a file)"
        )
    );
    assert!(!moved.exit.stdout.contains("SIMULATED_OK"));

    let text = "TEXT ZPROG: no program, class or function group of that name";
    let body = format!("MSG:E:{}", hex(text));
    let missing = simulate_text(
        CHANGED_XML,
        &[],
        reply(move |nonce| {
            run_output_as("SIMULATE", nonce, std::slice::from_ref(&body), "REJECTED")
        }),
    );

    assert_eq!(missing.exit.code, 1);
    assert!(
        missing
            .exit
            .stdout
            .ends_with(&format!("\nREJECTED: {text}")),
        "{}",
        missing.exit.stdout
    );
    missing.assert_clean();
}

#[test]
fn a_text_simulate_of_a_program_without_a_pool_diffs_against_an_empty_pool() {
    // The runner reads no pool as an empty one: the envelope without rows, and its hash.
    let done = simulate_text(
        POOL_XML,
        &[],
        simulate_reply_of(
            (EMPTY_XML, EMPTY_HASH),
            "SIMULATED_OK",
            "TEXT ZPROG: 2 rows for program ZPROG in the logon language",
        ),
    );
    let stdout = &done.exit.stdout;

    assert_eq!(done.exit.code, 0, "{}", done.exit.stderr);
    assert!(stdout.contains("\n--- live\n+++ file\n"), "{stdout}");
    assert!(stdout.contains("\n-   <TPOOL/>\n"), "{stdout}");
    assert!(stdout.contains("\n+     <ID>R</ID>\n"), "{stdout}");
    assert!(
        stdout.contains(&format!("\nlive hash {EMPTY_HASH}\n")),
        "{stdout}"
    );
    assert!(stdout.ends_with("\nSIMULATED_OK"), "{stdout}");
    done.assert_clean();
}

#[test]
fn a_text_simulate_that_succeeds_without_a_live_hash_is_an_error_whatever_the_base() {
    let other = "f".repeat(64);
    let rows: Vec<String> = POOL_XML
        .trim_end_matches('\n')
        .split('\n')
        .map(|row| format!("LINE:{}", hex(row)))
        .collect();
    let info = format!("MSG:I:{}", hex(INFO));
    // The rows and no hash, and neither: the cause is the missing fact, not the row hash compare.
    let shapes = [vec![info.clone()], [rows, vec![info]].concat()];

    for status in ["SIMULATED_OK", "NO_CHANGES"] {
        for shape in &shapes {
            for extra in [&[][..], &["--base", other.as_str()][..]] {
                let body = shape.clone();
                let done = simulate_text(
                    CHANGED_XML,
                    extra,
                    reply(move |nonce| run_output_as("SIMULATE", nonce, &body, status)),
                );

                assert_eq!(done.exit.code, 1, "{status} {extra:?}");
                assert_eq!(
                    done.exit.stderr,
                    "ERROR: deploy TEXT ZPROG: the runner returned no live hash for the text pool; \
                     nothing was written",
                    "{status} {extra:?}"
                );
                assert!(!done.exit.stdout.contains(status), "{status} {extra:?}");
                assert!(
                    !done.exit.stdout.contains("live hash"),
                    "{status} {extra:?}"
                );
                done.assert_clean();
            }
        }
    }
}

#[test]
fn a_text_simulate_that_rejects_after_the_hash_still_shows_the_live_hash() {
    // A live row wider than the protocol allows ends the run after the HASH fact with no rows:
    // the pool was read, so the rejection of a text pool carries its hash.
    let text = "XML row longer than 255 characters (row 2)";
    let done = simulate_text(
        CHANGED_XML,
        &[],
        reply(move |nonce| {
            let body = [
                format!("FACT:HASH:{}", hex(POOL_HASH)),
                format!("MSG:E:{}", hex(text)),
            ];

            run_output_as("SIMULATE", nonce, &body, "REJECTED")
        }),
    );

    assert_eq!(done.exit.code, 1, "{}", done.exit.stderr);
    assert!(
        done.exit
            .stdout
            .ends_with(&format!("\nlive hash {POOL_HASH}\nREJECTED: {text}")),
        "{}",
        done.exit.stdout
    );
    done.assert_clean();
}

#[test]
fn a_text_deploy_stops_before_a_connection() {
    for (args, stop) in [
        (
            &[
                "deploy",
                "TEXT",
                "ZP",
                "FILE",
                "--simulate",
                "--tr",
                "DEVK900001",
            ][..],
            "STOP: --tr does not apply to this operation",
        ),
        (
            &["deploy", "TEXT", "/UI2/SDTX", "FILE", "--simulate"][..],
            "STOP: write and delete accept only Z and Y names: /UI2/SDTX",
        ),
        (
            &[
                "deploy",
                "PROG",
                "ZP",
                "FILE",
                "--simulate",
                "--owner",
                "PROG",
            ][..],
            "STOP: --owner applies only to TEXT",
        ),
    ] {
        let exit = command(args, false, pool()).exit;

        assert_eq!(exit.code, 2, "{args:?}");
        assert_eq!(exit.stderr, stop, "{args:?}");
    }
}

#[test]
fn a_file_without_text_rows_is_refused_before_any_connection() {
    for extra in [&[][..], &["--simulate"][..]] {
        let mut args = vec!["deploy", "TEXT", "ZP", "FILE"];

        args.extend(extra);

        let exit = command_with(&args, false, pool(), EMPTY_XML).exit;

        assert_eq!(exit.code, 2, "{extra:?}");
        assert_eq!(
            exit.stderr, "STOP: the file has no text rows; use delete TEXT to remove the pool",
            "{extra:?}"
        );
        assert_eq!(exit.stdout, "", "{extra:?}");
    }
}

/// A `TEXTPOOL` element beside `TPOOL`, and a whole pool under an extra outer element: no row of the
/// pool, because a row counts only at the whole path from the root.
#[test]
fn a_textpool_element_outside_the_pool_is_not_a_text_row() {
    let stray = EMPTY_XML.replace(
        "<TPOOL/>",
        "<TPOOL/><TEXTPOOL><ID>R</ID><ENTRY>Stray</ENTRY><LENGTH>5</LENGTH></TEXTPOOL>",
    );
    let wrapped = POOL_XML
        .replace("<asx:abap ", "<outer><asx:abap ")
        .replace("</asx:abap>", "</asx:abap></outer>");

    assert_ne!(stray, EMPTY_XML);
    assert_ne!(wrapped, POOL_XML);

    for (name, xml) in [("stray", &stray), ("wrapped", &wrapped)] {
        for extra in [&[][..], &["--simulate"][..]] {
            let mut args = vec!["deploy", "TEXT", "ZP", "FILE"];

            args.extend(extra);

            let exit = command_with(&args, false, pool(), xml).exit;

            assert_eq!(exit.code, 2, "{name} {extra:?}");
            assert_eq!(
                exit.stderr, "STOP: the file has no text rows; use delete TEXT to remove the pool",
                "{name} {extra:?}"
            );
        }
    }
}

/// The hash of the pool the runner read back after the write.
const WRITTEN_HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const BASE_CHANGED: &str = "Base changed since the diff was shown; run deploy again";

/// Run 1 is the simulate over the live pool; run 2 answers with `second`.
fn deploy_replies(second: impl Fn(&str) -> PostReply + 'static) -> Script {
    let calls = Cell::new(0);
    let first = simulate_reply("SIMULATED_OK", INFO);

    Rc::new(move |nonce| {
        calls.set(calls.get() + 1);

        if calls.get() == 1 {
            first(nonce)
        } else {
            second(nonce)
        }
    })
}

/// The `DEPLOY` run that reports `file` and `read` as the hash of the file and of the pool it read back.
fn written(file: &str, read: &str) -> impl Fn(&str) -> PostReply + use<> {
    let (file, read) = (file.to_owned(), read.to_owned());

    move |nonce| {
        let body = [
            format!("FACT:HASH:{}", hex(POOL_HASH)),
            format!("FACT:FILE_HASH:{}", hex(&file)),
            format!("FACT:RESULT_HASH:{}", hex(&read)),
        ];

        PostReply::Output(run_output_as("DEPLOY", nonce, &body, "ACTIVE"))
    }
}

fn deploy_text(file: &str, extra: &[&str], script: Script) -> Done {
    let mut args = vec!["deploy", "TEXT", "zprog", "FILE"];

    args.extend(extra);

    command_with(&args, true, script, file)
}

#[test]
fn a_text_deploy_writes_after_the_diff_and_prints_the_read_back_hash_on_adt_http_and_on_rfc() {
    for extra in [
        &["--owner", "PROG", "--tr", "DEVK900001"][..],
        &["--owner", "PROG", "--tr", "DEVK900001", "--backend", "rfc"][..],
    ] {
        let script = deploy_replies(written(WRITTEN_HASH, WRITTEN_HASH));
        let done = deploy_text(CHANGED_XML, extra, script);
        let payloads = done.payloads();
        let stdout = &done.exit.stdout;

        assert_eq!(done.exit.code, 0, "{extra:?}: {}", done.exit.stderr);
        assert_eq!(payloads.len(), 2, "{extra:?}");

        let lines: Vec<&str> = payloads[1].lines().collect();

        // Run 1 resolves no request; run 2 carries the base of the diff, the owner and the request.
        assert!(!payloads[0].lines().any(|line| line.starts_with("TR=")));
        for line in [
            "MODE=DEPLOY",
            "TYPE=TEXT",
            "NAME=ZPROG",
            "OWNER=PROG",
            "TR=DEVK900001",
            &format!("BASE={POOL_HASH}"),
        ] {
            assert!(lines.contains(&line), "{extra:?}: {line}");
        }

        // The diff and the live hash come before the write result.
        let diff = stdout.find("--- live\n+++ file\n").unwrap();
        let live = stdout
            .find(&format!("live hash {POOL_HASH}\n{INFO}"))
            .unwrap();

        assert!(diff < live, "{stdout}");
        assert!(
            stdout.ends_with(&format!("\nread-back hash {WRITTEN_HASH}\nACTIVE")),
            "{stdout}"
        );
        assert_eq!(done.fake.sap.borrow().posts, 2, "{extra:?}");
        done.assert_clean();
    }
}

#[test]
fn a_moved_base_stops_before_or_in_the_write_and_nothing_is_written() {
    // A base that is not the live hash ends the command after run 1: no run 2 is sent.
    let other = "f".repeat(64);
    let before = deploy_text(
        CHANGED_XML,
        &["--base", &other],
        deploy_replies(written(WRITTEN_HASH, WRITTEN_HASH)),
    );

    assert_eq!(before.exit.code, 2);
    assert!(
        before.exit.stderr.ends_with(&format!(
            "STOP: live changed: live hash {POOL_HASH} != --base {other} (--base takes the hash \
             that read prints, not the sha256 of a file)"
        )),
        "{}",
        before.exit.stderr
    );
    assert_eq!(before.payloads().len(), 1);

    // A pool that moved between the two runs: run 2 rejects under the request and nothing is written.
    let body = format!("MSG:E:{}", hex(BASE_CHANGED));
    let after = deploy_text(
        CHANGED_XML,
        &[],
        deploy_replies(move |nonce| {
            PostReply::Output(run_output_as(
                "DEPLOY",
                nonce,
                std::slice::from_ref(&body),
                "REJECTED",
            ))
        }),
    );

    assert_eq!(after.exit.code, 2, "{}", after.exit.stderr);
    assert!(
        after
            .exit
            .stderr
            .ends_with(&format!("STOP: {BASE_CHANGED}")),
        "{}",
        after.exit.stderr
    );
    assert!(
        !after.exit.stdout.contains("ACTIVE"),
        "{}",
        after.exit.stdout
    );
    assert_eq!(after.payloads().len(), 2);
    after.assert_clean();
}

#[test]
fn a_read_back_hash_that_differs_from_the_file_hash_is_an_error() {
    let other = "f".repeat(64);
    let done = deploy_text(
        CHANGED_XML,
        &[],
        deploy_replies(written(WRITTEN_HASH, &other)),
    );

    assert_eq!(done.exit.code, 1);
    assert!(
        done.exit.stderr.contains(&format!(
            "ERROR: deploy TEXT ZPROG: the read-back text pool does not match the file (file hash \
             {WRITTEN_HASH}, read-back hash {other})"
        )),
        "{}",
        done.exit.stderr
    );
    assert!(!done.exit.stdout.contains("ACTIVE"), "{}", done.exit.stdout);
    assert!(!done.exit.stdout.contains("read-back hash"));
}

#[test]
fn a_read_back_pair_that_is_empty_or_not_a_hash_is_an_error() {
    // Two equal values that are not a SHA-256 in hex.
    for same in ["", &"z".repeat(64)] {
        let done = deploy_text(CHANGED_XML, &[], deploy_replies(written(same, same)));

        assert_eq!(done.exit.code, 1, "{same:?}");
        assert!(
            done.exit.stderr.contains(&format!(
                "ERROR: deploy TEXT ZPROG: the read-back text pool does not match the file (file hash \
                 {same}, read-back hash {same})"
            )),
            "{same:?}: {}",
            done.exit.stderr
        );
        assert!(!done.exit.stdout.contains("ACTIVE"), "{}", done.exit.stdout);
    }
}

#[test]
fn a_read_back_fact_with_a_space_around_it_is_an_error() {
    // The parser scrubs the text of a fact, so each value arrives as the bare hash; the reply wrote
    // 65 bytes. The wire line of the fact tells the two apart, and a padded value is no hash.
    for padded in [format!(" {WRITTEN_HASH}"), format!("{WRITTEN_HASH} ")] {
        let done = deploy_text(
            CHANGED_XML,
            &[],
            deploy_replies(written(&padded, WRITTEN_HASH)),
        );

        assert_eq!(done.exit.code, 1, "{padded:?}: {}", done.exit.stderr);
        assert!(
            done.exit.stderr.contains(
                "ERROR: deploy TEXT ZPROG: the read-back text pool does not match the file"
            ),
            "{padded:?}: {}",
            done.exit.stderr
        );
        assert!(!done.exit.stdout.contains("ACTIVE"), "{padded:?}");
        assert!(!done.exit.stdout.contains("read-back hash"), "{padded:?}");
    }
}

#[test]
fn a_lost_reply_of_the_text_write_is_reported_and_never_resent() {
    let done = deploy_text(CHANGED_XML, &[], deploy_replies(|_| PostReply::Lost));

    assert_eq!(done.exit.code, 1, "{}", done.exit.stderr);
    assert!(
        done.exit.stdout.contains(
            "PARTIAL: reconciliation incomplete; the reply of the write was lost and a text pool \
             cannot be settled; check with read before retrying"
        ),
        "{}",
        done.exit.stdout
    );
    assert_eq!(done.payloads().len(), 2);
    // This stderr holds the run's own line and no line that announces a reconciliation that does
    // not happen. The class notice and RUNNER_LEFTOVER go to the process stderr, outside this
    // value.
    assert_eq!(
        done.exit.stderr,
        "W: runner POST failed: post-send outcome uncertain: reply lost\nI: check with \
         abapreach locks --conn DEV_100 and abapreach dumps --conn DEV_100"
    );
}

const CREATE_INFO: &str = "CREATE TEXT ZPROG program ZPROG package ZPKG TR DEVK900001";
const HAS_POOL: &str = "ZPROG already has a text pool in E; use deploy TEXT";

/// A `mode` run of the class that ends in `status` after the plan message and the package fact, then
/// `facts`.
fn create_run(mode: &'static str, status: &'static str, facts: &[(&str, &str)]) -> Script {
    let mut body = vec![
        format!("MSG:I:{}", hex(CREATE_INFO)),
        format!("FACT:PACKAGE:{}", hex("ZPKG")),
    ];

    body.extend(
        facts
            .iter()
            .map(|(key, value)| format!("FACT:{key}:{}", hex(value))),
    );

    reply(move |nonce| run_output_as(mode, nonce, &body, status))
}

/// The `CREATE` run that reports `file` and `read` as the hash of the file and of the pool it read back.
fn created(file: &str, read: &str) -> Script {
    create_run(
        "CREATE",
        "ACTIVE",
        &[("FILE_HASH", file), ("RESULT_HASH", read)],
    )
}

fn create_text(extra: &[&str], script: Script) -> Done {
    let mut args = vec!["create", "TEXT", "zprog", "FILE"];

    args.extend(extra);

    command_with(&args, true, script, CHANGED_XML)
}

#[test]
fn a_text_create_sends_the_owner_and_the_request_and_prints_the_read_back_proof_on_adt_http_and_on_rfc()
 {
    for extra in [
        &["--owner", "PROG", "--tr", "DEVK900001"][..],
        &["--owner", "PROG", "--tr", "DEVK900001", "--backend", "rfc"][..],
    ] {
        let done = create_text(extra, created(WRITTEN_HASH, WRITTEN_HASH));
        let payloads = done.payloads();
        let lines: Vec<&str> = payloads[0].lines().collect();

        assert_eq!(done.exit.code, 0, "{extra:?}: {}", done.exit.stderr);
        assert_eq!(payloads.len(), 1, "{extra:?}");

        for line in [
            "MODE=CREATE",
            "TYPE=TEXT",
            "NAME=ZPROG",
            "OWNER=PROG",
            "TR=DEVK900001",
        ] {
            assert!(lines.contains(&line), "{extra:?}: {line}");
        }

        // A text pool has the package of its owner and no base: a create has no live pool to compare.
        for key in ["PACKAGE=", "BASE=", "TEXT="] {
            assert!(!lines.iter().any(|line| line.starts_with(key)), "{key}");
        }

        assert!(
            done.exit.stdout.ends_with(&format!(
                "{CREATE_INFO}\nread-back hash {WRITTEN_HASH}\nCREATE: ACTIVE\nTEXT ZPROG created \
                 (request DEVK900001)"
            )),
            "{}",
            done.exit.stdout
        );
        assert_eq!(done.fake.sap.borrow().posts, 1, "{extra:?}");
        done.assert_clean();
    }
}

#[test]
fn a_text_create_simulate_shows_the_rows_and_the_planned_request_and_writes_nothing() {
    let script = create_run("CREATE_SIM", "SIMULATED_OK", &[]);
    let done = create_text(&["--simulate", "--tr", "DEVK900001"], script);
    let stdout = &done.exit.stdout;

    assert_eq!(done.exit.code, 0, "{}", done.exit.stderr);
    assert!(
        done.payloads()[0]
            .lines()
            .any(|line| line == "MODE=CREATE_SIM")
            && done.payloads()[0]
                .lines()
                .any(|line| line == "TR=DEVK900001")
    );
    let diff = stdout.find("--- live\n+++ file\n@@ -0,0 +1,").unwrap();

    assert!(stdout.find(CREATE_INFO).unwrap() < diff, "{stdout}");
    assert!(stdout.contains("+     <KEY>P_NAME</KEY>\n"), "{stdout}");
    assert!(
        stdout.ends_with(
            "\nWILL CREATE TEXT ZPROG in package ZPKG (request DEVK900001)\n\
             CREATE_SIM: SIMULATED_OK\nvalidated; nothing was written"
        ),
        "{stdout}"
    );
    assert_eq!(done.fake.sap.borrow().posts, 1);
    done.assert_clean();
}

#[test]
fn a_text_create_simulate_shows_the_last_row_with_its_trailing_tab() {
    let file = format!("{}\t\n", CHANGED_XML.trim_end_matches('\n'));
    let script = create_run("CREATE_SIM", "SIMULATED_OK", &[]);
    let args = ["create", "TEXT", "zprog", "FILE", "--simulate"];
    let done = command_with(&args, true, script, &file);
    let stdout = &done.exit.stdout;

    assert_eq!(done.exit.code, 0, "{}", done.exit.stderr);
    assert!(
        done.payloads()[0]
            .lines()
            .any(|line| line == "XML=</abapGit>\t"),
        "the tab is in the payload"
    );
    assert!(
        stdout.contains("+</abapGit>\t\n"),
        "the diff shows the row the payload sent: {stdout:?}"
    );
}

#[test]
fn a_create_of_an_owner_that_has_a_pool_is_rejected_and_nothing_is_written() {
    for (mode, extra) in [("CREATE_SIM", &["--simulate"][..]), ("CREATE", &[][..])] {
        let body = format!("MSG:E:{}", hex(HAS_POOL));
        let script =
            reply(move |nonce| run_output_as(mode, nonce, std::slice::from_ref(&body), "REJECTED"));
        let done = create_text(extra, script);

        assert_eq!(done.exit.code, 1, "{mode}: {}", done.exit.stderr);
        assert!(
            done.exit
                .stdout
                .ends_with(&format!("CREATE: REJECTED\n{HAS_POOL}")),
            "{mode}: {}",
            done.exit.stdout
        );
        assert!(!done.exit.stdout.contains("read-back hash"), "{mode}");
        assert_eq!(done.fake.sap.borrow().posts, 1, "{mode}");
        done.assert_clean();
    }
}

#[test]
fn a_text_create_with_a_wrong_option_or_file_stops_before_any_connection() {
    let package_text = "STOP: --text and --package do not apply to TEXT: the owner decides";

    for (args, stop) in [
        (
            &["create", "TEXT", "ZP", "FILE", "--package", "ZPKG"][..],
            package_text,
        ),
        (
            &["create", "TEXT", "ZP", "FILE", "--text", "t"][..],
            package_text,
        ),
        (
            &["create", "TEXT", "ZP"][..],
            "STOP: create TEXT needs FILE (XML)",
        ),
        (
            &["create", "TEXT", "ZP", "FILE", "--tr", "bad-1"][..],
            "STOP: invalid --tr: bad-1",
        ),
        (
            &["create", "DTEL", "ZD", "FILE", "--owner", "PROG"][..],
            "STOP: --owner applies only to TEXT",
        ),
    ] {
        let exit = command(args, false, pool()).exit;

        assert_eq!(exit.code, 2, "{args:?}");
        assert_eq!(exit.stderr, stop, "{args:?}");
    }

    // A file with no text row is refused as for a deploy, with and without --simulate.
    for extra in [&[][..], &["--simulate"][..]] {
        let mut args = vec!["create", "TEXT", "ZP", "FILE"];

        args.extend(extra);

        let exit = command_with(&args, false, pool(), EMPTY_XML).exit;

        assert_eq!(exit.code, 2, "{extra:?}");
        assert_eq!(
            exit.stderr, "STOP: the file has no text rows; use delete TEXT to remove the pool",
            "{extra:?}"
        );
    }
}

#[test]
fn a_text_create_whose_read_back_is_not_the_file_is_partial() {
    let other = "f".repeat(64);
    let done = create_text(&[], created(WRITTEN_HASH, &other));
    let stdout = &done.exit.stdout;

    assert_eq!(done.exit.code, 1, "{}", done.exit.stderr);
    assert!(
        stdout.ends_with(&format!(
            "CREATE: PARTIAL\nthe run reported ACTIVE but the read-back text pool does not match \
             the file (file hash {WRITTEN_HASH}, read-back hash {other}); check with read before \
             retrying"
        )),
        "{stdout}"
    );
    assert!(
        !stdout
            .lines()
            .any(|line| line.starts_with("read-back hash ")),
        "{stdout}"
    );
    assert!(!stdout.contains("CREATE: ACTIVE"), "{stdout}");
}

#[test]
fn a_text_create_whose_reply_does_not_come_back_is_reported_and_never_resent() {
    const UNSETTLED: &str = "PARTIAL: reconciliation incomplete; the reply of the create was lost \
                             and a text pool cannot be settled; check with read before retrying";
    type Cause = (&'static str, fn() -> PostReply, &'static str);
    let causes: [Cause; 5] = [
        (
            "lost",
            || PostReply::Lost,
            "W: runner POST failed: post-send outcome uncertain: reply lost\nI: check with \
             abapreach locks --conn DEV_100 and abapreach dumps --conn DEV_100",
        ),
        (
            "timeout after the send",
            || {
                PostReply::Error(TransportError::PostSendUncertain(
                    "HTTP timeout after request send".to_owned(),
                ))
            },
            "W: runner POST failed: post-send outcome uncertain: HTTP timeout after request send\nI: check with abapreach locks --conn DEV_100 and abapreach dumps --conn DEV_100",
        ),
        (
            "broken body",
            || PostReply::Output("this is not a runner reply".to_owned()),
            "I: check with abapreach locks --conn DEV_100 and abapreach dumps --conn DEV_100",
        ),
        (
            "empty body",
            || PostReply::Output(String::new()),
            "I: check with abapreach locks --conn DEV_100 and abapreach dumps --conn DEV_100",
        ),
        (
            "HTTP 500",
            || PostReply::Status(500, "boom".to_owned()),
            "I: check with abapreach locks --conn DEV_100 and abapreach dumps --conn DEV_100",
        ),
    ];

    for (cause, reply, stderr) in causes {
        let done = create_text(&[], Rc::new(move |_| reply()));

        assert_eq!(done.exit.code, 1, "{cause}: {}", done.exit.stderr);
        assert!(
            done.exit.stdout.ends_with(UNSETTLED),
            "{cause}: {}",
            done.exit.stdout
        );
        assert_eq!(done.payloads().len(), 1, "{cause}");
        // The run's own line only, per cause: no line announces a reconciliation that does not happen.
        assert_eq!(done.exit.stderr, stderr, "{cause}");
    }
}

#[test]
fn a_text_create_simulate_prints_the_package_as_a_ddic_create_does() {
    // No PACKAGE fact: the default package. A blank one prints blank. Both are what `create DTEL` prints.
    for (fact, line) in [
        (None, "WILL CREATE TEXT ZPROG in package $TMP"),
        (Some(""), "WILL CREATE TEXT ZPROG in package "),
    ] {
        let mut body = vec![format!("MSG:I:{}", hex(CREATE_INFO))];

        body.extend(fact.map(|package| format!("FACT:PACKAGE:{}", hex(package))));

        let script: Script =
            reply(move |nonce| run_output_as("CREATE_SIM", nonce, &body, "SIMULATED_OK"));
        let done = create_text(&["--simulate"], script);
        let lines: Vec<&str> = done.exit.stdout.lines().collect();

        assert_eq!(done.exit.code, 0, "{fact:?}: {}", done.exit.stderr);
        assert_eq!(done.exit.stderr, "", "{fact:?}");
        assert!(lines.contains(&line), "{fact:?}: {line:?} in {lines:?}");
        assert_eq!(
            lines.last(),
            Some(&"validated; nothing was written"),
            "{fact:?}"
        );
    }
}
