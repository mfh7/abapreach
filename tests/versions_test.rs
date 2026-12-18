//! `versions`: the lines it prints for a function module, a class and its include, a program and
//! feeds with missing, empty or messy entries, and each refusal and error with its exit code; and
//! `read --version`: the source of one entry, the inactive marker, its errors and refusals.

mod common;

use abapreach::config::Connection;
use abapreach::operation::deploy::CancelFlag;
use abapreach::transport::{Request, Response, SadtTransport, TransportError};
use abapreach::{Exit, Factories, RfcLibraryInfo, run};
use common::{ScriptedTransport, fixture_path_in};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::rc::Rc;

type Opened = Result<Box<dyn SadtTransport>, TransportError>;
type Replies = Vec<Result<Response, TransportError>>;
type Script = Rc<RefCell<ScriptedTransport>>;

/// A scripted transport whose calls stay readable after the run.
struct Shared(Script);

impl SadtTransport for Shared {
    fn request(&mut self, request: Request) -> Result<Response, TransportError> {
        self.0.borrow_mut().request(request)
    }

    fn close(&mut self) -> Result<(), TransportError> {
        self.0.borrow_mut().close()
    }
}

/// Both sessions answer from their script; a script without replies fails any request.
struct Fake {
    adt: Script,
    rfc: Script,
    opened: (usize, usize),
}

impl Factories for Fake {
    fn adt(&mut self, _: &Connection) -> Opened {
        self.opened.0 += 1;
        Ok(Box::new(Shared(self.adt.clone())))
    }

    fn rfc(&mut self, _: &Connection) -> Opened {
        self.opened.1 += 1;
        Ok(Box::new(Shared(self.rfc.clone())))
    }

    fn rfc_library(&mut self, _: &Connection) -> Result<RfcLibraryInfo, String> {
        panic!("unexpected RFC library probe")
    }

    fn rfc_ping(&mut self, _: &Connection) -> Result<(), TransportError> {
        panic!("unexpected RFC ping")
    }

    fn cancel(&self) -> CancelFlag {
        CancelFlag::default()
    }
}

/// What one `versions` run did: its exit, the connections it opened and the ADT calls it sent.
struct Run {
    exit: Exit,
    opened: (usize, usize),
    calls: Vec<Request>,
}

/// Runs `abapreach versions <rest> --conn dev_100` against the scripted ADT and RFC replies.
fn versions(rest: &[&str], adt: Replies, rfc: Replies) -> Run {
    command("versions", rest, adt, rfc)
}

/// Runs `abapreach <subcommand> <rest> --conn dev_100` against the scripted replies.
fn command(subcommand: &str, rest: &[&str], adt: Replies, rfc: Replies) -> Run {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("connections.json");
    let config = concat!(
        r#"{"servers":[{"systemId":"DEV","host":"example.com","port":443,"clients":["100"],"#,
        r#""rfc":{"ashost":"example.com","sysnr":"00"}}]}"#,
    );

    fs::write(&path, config).unwrap();

    let env = BTreeMap::from([
        ("ABAP_CONNECTIONS".to_owned(), path.display().to_string()),
        ("DEV_100_USER".to_owned(), "user".to_owned()),
        ("DEV_100_PASS".to_owned(), "secret-pw".to_owned()),
    ]);
    let script = |replies| Rc::new(RefCell::new(ScriptedTransport::replies(replies)));
    let mut fake = Fake {
        adt: script(adt),
        rfc: script(rfc),
        opened: (0, 0),
    };
    let head = ["abapreach", subcommand];
    let args = head
        .iter()
        .chain(rest)
        .chain(&["--conn", "dev_100"])
        .map(|arg| (*arg).to_owned());
    let exit = run(args.collect(), env, &mut fake);
    let calls = fake.adt.borrow().calls.clone();

    Run {
        exit,
        opened: fake.opened,
        calls,
    }
}

fn feed(name: &str) -> Response {
    let text = fs::read_to_string(fixture_path_in("versions", name)).unwrap();

    Response::text(200, text)
}

/// The group search answer for the function module `module` of `group`.
fn namespaced_group(group: &str, module: &str) -> String {
    format!(
        "<adtcore:objectReferences xmlns:adtcore=\"http://www.sap.com/adt/core\">\
         <adtcore:objectReference adtcore:uri=\"/sap/bc/adt/functions/groups/{group}/fmodules/\
         {}\" adtcore:type=\"FUGR/FF\" adtcore:name=\"{module}\"/></adtcore:objectReferences>",
        module.to_lowercase()
    )
}

const FEED_NS: &str = "<atom:feed xmlns:atom=\"http://www.w3.org/2005/Atom\">";
const STANDARD_LINES: &str = "VERSION 00000 2024-05-06T07:08:09Z SAP -\nVERSIONS: 1\n";
const SEARCH_URI: &str = "/sap/bc/adt/repository/informationsystem/search?operation=quickSearch&\
    query=ZHRFM_GET_APPROVER_TRAVEL&maxResults=10&objectType=FUGR%2FFF";
const LOST: &str = "connection closed before message completed";

#[test]
fn a_function_module_prints_the_version_lines_of_its_feed() {
    let module = "ZHRFM_GET_APPROVER_TRAVEL";
    let run = versions(
        &["FUNC", module, "--fugr", "ZFG_HRFIORI"],
        vec![
            Ok(Response::text(200, namespaced_group("zfg_hrfiori", module))),
            Ok(feed("func-hd1.xml")),
        ],
        vec![],
    );

    assert_eq!(run.exit.code, 0, "{}", run.exit.stderr);
    assert_eq!(
        run.exit.stdout,
        concat!(
            "VERSION 00000 2026-12-01T12:12:02Z HR_ABAP HD1K917902 ",
            "AB1-HCM: [8000040563] HR-CR MLA BIB SITE (TRAVEL) Nov 26\n",
            "VERSION 00013 2025-10-16T10:41:31Z HR_ABAP HD1K915607 ",
            "AB5-HCM : [8000036408] FM Get Approver Travel for Remote\n",
            "VERSIONS: 2\n",
        )
    );
    assert_eq!(run.exit.stderr, "");
    assert_eq!(run.opened, (1, 0));
    assert_eq!(run.calls.len(), 2, "the group search, then the feed");
    assert_eq!(run.calls[0].uri, SEARCH_URI);

    let get = &run.calls[1];

    assert_eq!(get.method, "GET");
    assert_eq!(
        get.uri,
        "/sap/bc/adt/functions/groups/zfg_hrfiori/fmodules/zhrfm_get_approver_travel/\
         source/main/versions"
    );
    assert_eq!(
        get.headers.get("Accept").map(String::as_str),
        Some("application/atom+xml;type=feed")
    );
}

#[test]
fn a_class_reads_the_feed_of_its_main_and_of_a_named_include() {
    for (include, segment) in [(None, "main"), (Some("CCIMP"), "implementations")] {
        let mut rest = vec!["CLAS", "YCL_UTILS_SOURCE_DEPLOY"];

        if let Some(include) = include {
            rest.extend(["--include", include]);
        }

        let run = versions(&rest, vec![Ok(feed("clas-hd1.xml"))], vec![]);

        assert_eq!(run.exit.code, 0, "{}", run.exit.stderr);
        assert_eq!(
            run.exit.stdout,
            "VERSION 00071 2026-10-31T12:37:16Z HR_ABAP -\n\
             VERSION 00070 2026-10-30T09:00:00Z HR_ABAP -\nVERSIONS: 2\n"
        );
        assert!(run.exit.stdout.lines().all(|line| !line.ends_with(' ')));
        assert_eq!(run.calls.len(), 1);
        assert!(
            run.calls[0]
                .uri
                .ends_with(&format!("/includes/{segment}/versions")),
            "{}",
            run.calls[0].uri
        );
    }
}

#[test]
fn feeds_with_missing_empty_and_messy_entries_print_one_clean_line_each() {
    let skipped = "W: 1 version entries without an id skipped";
    let blank_id = format!(
        "{FEED_NS}<atom:entry><atom:id>  </atom:id></atom:entry>\
         <atom:entry><atom:id>00001</atom:id></atom:entry></atom:feed>"
    );
    let messy = format!(
        "{FEED_NS}<atom:entry/><atom:entry><atom:id>00002</atom:id>\
         <atom:author><atom:name>HR\n  ABAP</atom:name></atom:author>\
         <atom:updated>2025-01-02T03:04\n05Z</atom:updated></atom:entry></atom:feed>"
    );
    let cases = [
        (feed("prog-standard.xml"), STANDARD_LINES, ""),
        (feed("empty.xml"), "VERSIONS: 0\n", ""),
        (
            Response::text(200, blank_id),
            "VERSION 00001 - - -\nVERSIONS: 1\n",
            skipped,
        ),
        (
            Response::text(200, messy),
            "VERSION 00002 2025-01-02T03:04 05Z HR ABAP -\nVERSIONS: 1\n",
            skipped,
        ),
    ];

    for (response, stdout, stderr) in cases {
        let run = versions(&["PROG", "RSPARAM"], vec![Ok(response)], vec![]);

        assert_eq!(run.exit.code, 0, "{}", run.exit.stderr);
        assert_eq!(run.exit.stdout, stdout);
        assert_eq!(run.exit.stderr, stderr);
    }
}

#[test]
fn a_feed_that_cannot_be_read_is_an_error_with_exit_1() {
    let html = "<html><body>login</body></html>";
    let unclosed = format!("{FEED_NS}<atom:entry>");
    let cannot = "ERROR: cannot read the version list: not an Atom feed: ";
    let cases = [
        (404, "", "ERROR: PROG ZNOPE not found".to_owned()),
        (
            500,
            "",
            "ERROR: the version list answered HTTP 500".to_owned(),
        ),
        (200, html, format!("{cannot}root html")),
        (200, "not xml", format!("{cannot}text outside the feed")),
        (200, &unclosed, format!("{cannot}the feed is not closed")),
    ];

    for (status, body, stderr) in cases {
        let reply = vec![Ok(Response::text(status, body))];
        let run = versions(&["PROG", "ZNOPE"], reply, vec![]);

        assert_eq!(run.exit.code, 1, "{stderr}");
        assert_eq!(run.exit.stdout, "", "{stderr}");
        assert_eq!(run.exit.stderr, stderr);
        assert_eq!(run.opened, (1, 0), "{stderr}");
    }
}

#[test]
fn a_function_group_that_cannot_be_used_ends_after_the_group_search() {
    let module = "ZHRFM_GET_APPROVER_TRAVEL";
    let hrfiori = namespaced_group("zfg_hrfiori", module);
    let namespaced = "ERROR: a namespaced FUNC name has no verified source path yet: /NS/ZFG";
    let cases = [
        (vec!["FUNC", module, "--fugr", "ZOTHER"], hrfiori, 2),
        (
            vec!["FUNC", "ZFM_NS"],
            namespaced_group("/NS/ZFG", "ZFM_NS"),
            1,
        ),
    ];

    for (rest, search, code) in cases {
        let run = versions(&rest, vec![Ok(Response::text(200, search))], vec![]);

        assert_eq!(run.exit.code, code, "{}", run.exit.stderr);
        assert_eq!(run.exit.stdout, "");
        assert_eq!(run.calls.len(), 1, "only the group search ran");

        if code == 1 {
            assert_eq!(run.exit.stderr, namespaced);
        } else {
            assert!(run.exit.stderr.starts_with("STOP: "), "{}", run.exit.stderr);
        }
    }
}

#[test]
fn a_lost_feed_reply_falls_back_to_rfc_unless_the_backend_is_pinned() {
    let lost = || vec![Err(TransportError::NoResponse(LOST.to_owned()))];
    let rfc = vec![Ok(feed("prog-standard.xml"))];
    let free = versions(&["PROG", "RSPARAM"], lost(), rfc);

    assert_eq!(free.exit.code, 0, "{}", free.exit.stderr);
    assert_eq!(free.exit.stdout, STANDARD_LINES);
    assert!(free.exit.stderr.contains("falling back to RFC SADT"));
    assert_eq!(free.opened, (1, 1));

    let pinned = versions(&["PROG", "RSPARAM", "--backend", "adt"], lost(), vec![]);

    assert_eq!(pinned.exit.code, 1);
    let stderr = &pinned.exit.stderr;

    assert!(stderr.starts_with("ERROR: "), "{stderr}");
    assert_eq!(pinned.opened, (1, 0));
}

#[test]
fn a_refused_command_opens_no_connection() {
    let include = "STOP: --include is only valid for CLAS";
    let cases = [
        (vec!["DTEL", "ZDTEL"], "invalid value 'DTEL'"),
        (vec!["FUNC", "ZFM", "--include", "CCIMP"], include),
    ];

    for (rest, stderr) in cases {
        let run = versions(&rest, vec![], vec![]);

        assert_eq!(run.exit.code, 2);
        assert!(run.exit.stderr.contains(stderr), "{}", run.exit.stderr);
        assert_eq!(run.opened, (0, 0));
    }
}

const INACTIVE_FEED: &str = "<atom:feed xmlns:atom=\"http://www.w3.org/2005/Atom\"><atom:entry>\
    <atom:content type=\"text/plain\" src=\"/sap/bc/adt/programs/programs/rsparam/source/main/\
    versions/19700101031123/99999/content\"/><atom:id>99999</atom:id></atom:entry></atom:feed>";

#[test]
fn read_version_writes_the_source_of_that_version_from_its_feed_entry() {
    let cases = [
        (
            vec!["PROG", "RSPARAM"],
            "00000",
            feed("prog-standard.xml"),
            "/sap/bc/adt/programs/programs/rsparam/source/main/versions/20240506070809/00000/content",
        ),
        (
            vec!["CLAS", "YCL_UTILS_SOURCE_DEPLOY"],
            "00070",
            feed("clas-hd1.xml"),
            "/sap/bc/adt/oo/classes/ycl_utils_source_deploy/includes/main/versions/20261030090000/\
             00070/content",
        ),
    ];

    for (object, version, feed, content) in cases {
        let directory = tempfile::tempdir().unwrap();
        let out = directory.path().join("old.abap");
        let out_arg = out.display().to_string();
        let mut rest = object.clone();

        rest.extend([out_arg.as_str(), "--version", version]);

        let source = Response::text(200, "REPORT rsparam.\r\nWRITE 'v0'.  \r\n");
        let run = command("read", &rest, vec![Ok(feed), Ok(source)], vec![]);

        assert_eq!(run.exit.code, 0, "{}", run.exit.stderr);
        assert_eq!(run.exit.stderr, "");
        assert!(
            run.exit
                .stdout
                .starts_with(&format!("2 lines -> {}\nhash ", out.display())),
            "{}",
            run.exit.stdout
        );
        assert_eq!(
            fs::read_to_string(&out).unwrap(),
            "REPORT rsparam.\nWRITE 'v0'.\n"
        );
        assert_eq!(
            run.calls.len(),
            2,
            "the feed, then the content of {version}"
        );
        assert_eq!(run.calls[1].method, "GET");
        assert_eq!(run.calls[1].uri, content);
        assert_eq!(
            run.calls[1].headers.get("Accept").map(String::as_str),
            Some("text/plain")
        );
    }
}

#[test]
fn the_inactive_version_is_marked_in_the_list_and_on_stderr_never_in_the_file() {
    let listed = versions(
        &["PROG", "RSPARAM"],
        vec![Ok(Response::text(200, INACTIVE_FEED))],
        vec![],
    );

    assert_eq!(listed.exit.code, 0, "{}", listed.exit.stderr);
    assert_eq!(
        listed.exit.stdout,
        "VERSION 99999 - - - inactive\nVERSIONS: 1\n"
    );

    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("inactive.abap");
    let out_arg = out.display().to_string();
    let replies = vec![
        Ok(Response::text(200, INACTIVE_FEED)),
        Ok(Response::text(200, "REPORT rsparam.\n")),
    ];
    let run = command(
        "read",
        &["PROG", "RSPARAM", &out_arg, "--version", "99999"],
        replies,
        vec![],
    );

    assert_eq!(run.exit.code, 0, "{}", run.exit.stderr);
    assert_eq!(
        run.exit.stderr,
        "W: version 99999 is the inactive version (not activated yet)"
    );
    assert_eq!(fs::read_to_string(&out).unwrap(), "REPORT rsparam.\n");
}

#[test]
fn a_version_that_cannot_be_read_is_an_error_with_exit_1() {
    let cases = [
        (
            vec!["PROG", "RSPARAM"],
            "00013",
            vec![Ok(feed("prog-standard.xml"))],
            "ERROR: version 00013 is not in the version list of PROG RSPARAM",
        ),
        (
            vec!["CLAS", "YCL_UTILS_SOURCE_DEPLOY", "--include", "CCIMP"],
            "00071",
            vec![Ok(feed("clas-hd1.xml"))],
            "ERROR: the version list gives no readable source for version 00071 of CLAS \
             YCL_UTILS_SOURCE_DEPLOY CCIMP",
        ),
        (
            vec!["PROG", "RSPARAM"],
            "00000",
            vec![Ok(feed("prog-standard.xml")), Ok(Response::text(404, ""))],
            "ERROR: read PROG RSPARAM version 00000: HTTP 404",
        ),
    ];

    for (object, version, replies, stderr) in cases {
        let directory = tempfile::tempdir().unwrap();
        let out = directory.path().join("old.abap");
        let out_arg = out.display().to_string();
        let sent = replies.len();
        let mut rest = object.clone();

        rest.extend([out_arg.as_str(), "--version", version, "--backend", "adt"]);

        let run = command("read", &rest, replies, vec![]);

        assert_eq!(run.exit.code, 1, "{stderr}");
        assert_eq!(run.exit.stderr, stderr);
        assert_eq!(run.calls.len(), sent, "{stderr}");
        assert!(!out.exists(), "{stderr}");
    }
}

#[test]
fn a_refused_read_version_opens_no_connection() {
    let directory = tempfile::tempdir().unwrap();
    let existing = directory.path().join("existing.abap");

    fs::write(&existing, "keep\n").unwrap();

    let existing = existing.display().to_string();
    let cases = [
        (
            vec!["PROG", "Z", "o.abap", "--version", "13"],
            "a version is five digits",
        ),
        (
            vec!["PROG", "Z", "-", "--version", "00001", "--lines", "1-2"],
            "STOP: --version reads the whole source; it takes no --lines or --main",
        ),
        (
            vec!["DTEL", "ZDTEL", "o.xml", "--version", "00001"],
            "STOP: --version applies only to PROG, FUNC, CLAS and INTF",
        ),
        (
            vec!["PROG", "Z", existing.as_str(), "--version", "00001"],
            "already exists; use --force to overwrite",
        ),
    ];

    for (rest, stderr) in cases {
        let run = command("read", &rest, vec![], vec![]);

        assert_eq!(run.exit.code, 2, "{stderr}");
        assert!(run.exit.stderr.contains(stderr), "{}", run.exit.stderr);
        assert_eq!(run.opened, (0, 0), "{stderr}");
    }
}

#[test]
fn read_version_diff_prints_a_unified_diff_from_the_version_to_the_active_source() {
    let cases = [
        (
            vec!["PROG", "RSPARAM"],
            "00000",
            feed("prog-standard.xml"),
            "/sap/bc/adt/programs/programs/rsparam/source/main/versions/20240506070809/\
             00000/content",
            "a\nb\nc\nd\ne\nf\ng\nh\ni\n",
            "A\nb\nc\nd\ne\nf\ng\nh\ni\n",
            "--- version 00000\n+++ active\n@@ -1,4 +1,4 @@\n-a\n+A\n b\n c\n d",
            "/sap/bc/adt/programs/programs/rsparam/source/main/versions",
            "/sap/bc/adt/programs/programs/rsparam/source/main?version=active",
        ),
        (
            vec!["PROG", "RSPARAM"],
            "00000",
            feed("prog-standard.xml"),
            "/sap/bc/adt/programs/programs/rsparam/source/main/versions/20240506070809/\
             00000/content",
            "a\nb\nc\n\nd\n",
            "A\nb\nc\n\nd\n",
            "--- version 00000\n+++ active\n@@ -1,4 +1,4 @@\n-a\n+A\n b\n c\n ",
            "/sap/bc/adt/programs/programs/rsparam/source/main/versions",
            "/sap/bc/adt/programs/programs/rsparam/source/main?version=active",
        ),
        (
            vec!["CLAS", "YCL_UTILS_SOURCE_DEPLOY"],
            "00070",
            feed("clas-hd1.xml"),
            "/sap/bc/adt/oo/classes/ycl_utils_source_deploy/includes/main/versions/\
             20261030090000/00070/content",
            "x\ny\n",
            "x\nz\n",
            "--- version 00070\n+++ active\n@@ -1,2 +1,2 @@\n x\n-y\n+z",
            "/sap/bc/adt/oo/classes/ycl_utils_source_deploy/includes/main/versions",
            "/sap/bc/adt/oo/classes/ycl_utils_source_deploy/source/main?version=active",
        ),
    ];

    for (object, version, feed, content, source, active, expected, feed_uri, active_uri) in cases {
        let directory = tempfile::tempdir().unwrap();
        let out = directory.path().join("old.abap");
        let out_arg = out.display().to_string();
        let mut rest = object.clone();

        rest.extend([
            out_arg.as_str(),
            "--version",
            version,
            "--diff",
            "--backend",
            "adt",
        ]);

        let replies = vec![
            Ok(feed),
            Ok(Response::text(200, source)),
            Ok(Response::text(200, active)),
        ];
        let run = command("read", &rest, replies, vec![]);

        assert_eq!(run.exit.code, 0, "{}", run.exit.stderr);
        assert_eq!(run.exit.stderr, "");
        assert_eq!(fs::read_to_string(&out).unwrap(), source);
        let report = format!("{} lines -> {}", source.lines().count(), out.display());
        let mut parts = run.exit.stdout.splitn(3, '\n');

        assert_eq!(parts.next(), Some(report.as_str()), "{:?}", run.exit.stdout);
        let hash_line = parts.next().unwrap_or_default();

        assert!(hash_line.starts_with("hash "), "{:?}", run.exit.stdout);
        assert_eq!(parts.next(), Some(expected), "{:?}", run.exit.stdout);
        assert_eq!(run.calls.len(), 3);
        assert_eq!(run.calls[0].method, "GET");
        assert_eq!(run.calls[0].uri, feed_uri);
        assert_eq!(run.calls[1].method, "GET");
        assert_eq!(run.calls[1].uri, content);
        assert_eq!(run.calls[2].method, "GET");
        assert_eq!(run.calls[2].uri, active_uri);
        assert_eq!(
            run.calls[2].headers.get("Accept").map(String::as_str),
            Some("text/plain")
        );
    }
}

#[test]
fn read_version_diff_of_equal_sources_prints_diff_none() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("old.abap");
    let out_arg = out.display().to_string();
    let replies = vec![
        Ok(feed("prog-standard.xml")),
        Ok(Response::text(200, "REPORT rsparam.\r\nWRITE 'v0'.  \r\n")),
        Ok(Response::text(200, "REPORT rsparam.\nWRITE 'v0'.\n")),
    ];
    let run = command(
        "read",
        &[
            "PROG",
            "RSPARAM",
            &out_arg,
            "--version",
            "00000",
            "--diff",
            "--backend",
            "adt",
        ],
        replies,
        vec![],
    );

    assert_eq!(run.exit.code, 0, "{}", run.exit.stderr);
    assert_eq!(run.exit.stderr, "");
    let lines: Vec<&str> = run.exit.stdout.lines().collect();

    assert_eq!(lines.len(), 3, "{}", run.exit.stdout);
    assert_eq!(lines[0], format!("2 lines -> {}", out.display()));
    assert!(lines[1].starts_with("hash "), "{}", run.exit.stdout);
    assert_eq!(lines[2], "DIFF: none");
    assert!(!run.exit.stdout.contains("---"));
    assert_eq!(
        fs::read_to_string(&out).unwrap(),
        "REPORT rsparam.\nWRITE 'v0'.\n"
    );
}

#[test]
fn read_version_diff_of_the_inactive_version_keeps_the_warning() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("inactive.abap");
    let out_arg = out.display().to_string();
    let replies = vec![
        Ok(Response::text(200, INACTIVE_FEED)),
        Ok(Response::text(200, "REPORT rsparam.\n")),
        Ok(Response::text(200, "REPORT rsparam.\nWRITE 'v1'.\n")),
    ];
    let run = command(
        "read",
        &[
            "PROG",
            "RSPARAM",
            &out_arg,
            "--version",
            "99999",
            "--diff",
            "--backend",
            "adt",
        ],
        replies,
        vec![],
    );

    assert_eq!(run.exit.code, 0, "{}", run.exit.stderr);
    assert_eq!(
        run.exit.stderr,
        "W: version 99999 is the inactive version (not activated yet)"
    );
    assert!(
        run.exit.stdout.contains("--- version 99999\n+++ active"),
        "{}",
        run.exit.stdout
    );
    assert!(
        run.exit.stdout.contains("+WRITE 'v1'."),
        "{}",
        run.exit.stdout
    );
    assert_eq!(fs::read_to_string(&out).unwrap(), "REPORT rsparam.\n");
}

#[test]
fn read_version_diff_over_rfc_reads_both_sources_on_the_rfc_session() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("old.abap");
    let out_arg = out.display().to_string();
    let rfc = vec![
        Ok(feed("prog-standard.xml")),
        Ok(Response::text(200, "REPORT rsparam.\nWRITE 'v0'.\n")),
        Ok(Response::text(200, "REPORT rsparam.\nWRITE 'v1'.\n")),
    ];
    let run = command(
        "read",
        &[
            "PROG",
            "RSPARAM",
            &out_arg,
            "--version",
            "00000",
            "--diff",
            "--backend",
            "rfc",
        ],
        vec![],
        rfc,
    );

    assert_eq!(run.exit.code, 0, "{}", run.exit.stderr);
    assert!(
        run.exit.stdout.contains("--- version 00000"),
        "{}",
        run.exit.stdout
    );
    assert!(
        run.exit.stdout.contains("-WRITE 'v0'."),
        "{}",
        run.exit.stdout
    );
    assert!(
        run.exit.stdout.contains("+WRITE 'v1'."),
        "{}",
        run.exit.stdout
    );
    assert_eq!(run.opened, (0, 1));
    assert!(run.calls.is_empty());
    assert_eq!(
        fs::read_to_string(&out).unwrap(),
        "REPORT rsparam.\nWRITE 'v0'.\n"
    );
}

#[test]
fn read_version_diff_whose_active_read_fails_writes_nothing() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("old.abap");
    let out_arg = out.display().to_string();
    let replies = vec![
        Ok(feed("prog-standard.xml")),
        Ok(Response::text(200, "REPORT rsparam.\n")),
        Ok(Response::text(500, "")),
    ];
    let run = command(
        "read",
        &[
            "PROG",
            "RSPARAM",
            &out_arg,
            "--version",
            "00000",
            "--diff",
            "--backend",
            "adt",
        ],
        replies,
        vec![],
    );

    assert_eq!(run.exit.code, 1);
    assert_eq!(run.exit.stderr, "ERROR: read PROG RSPARAM: HTTP 500");
    assert_eq!(run.exit.stdout, "");
    assert!(!out.exists());
    assert_eq!(run.calls.len(), 3);
}

#[test]
fn read_diff_without_version_is_refused_before_any_connection() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("o.abap");
    let out_arg = out.display().to_string();
    let run = command("read", &["PROG", "Z", &out_arg, "--diff"], vec![], vec![]);

    assert_eq!(run.exit.code, 2);
    assert!(
        run.exit.stderr.contains("--version <VERSION>"),
        "{}",
        run.exit.stderr
    );
    assert_eq!(run.opened, (0, 0));
    assert!(!out.exists());
}

#[test]
fn read_version_without_diff_prints_only_the_two_report_lines_and_never_reads_the_active_source() {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("old.abap");
    let out_arg = out.display().to_string();
    let source = "REPORT rsparam.\r\nWRITE 'v0'.  \r\n";
    let feed_reply = feed("prog-standard.xml");
    let plain = command(
        "read",
        &["PROG", "RSPARAM", &out_arg, "--version", "00000"],
        vec![Ok(feed_reply), Ok(Response::text(200, source))],
        vec![],
    );

    assert_eq!(plain.exit.code, 0, "{}", plain.exit.stderr);
    let lines: Vec<&str> = plain.exit.stdout.lines().collect();

    assert_eq!(lines.len(), 2, "{}", plain.exit.stdout);
    assert_eq!(lines[0], format!("2 lines -> {}", out.display()));
    assert_eq!(
        lines[1],
        "hash 01fb41e40ac0f37d457421363513350411457baf770e93102e19845edaa2d441"
    );
    assert!(!plain.exit.stdout.contains("---"));
    assert!(!plain.exit.stdout.contains("DIFF"));
    assert_eq!(plain.calls.len(), 2);
    let plain_out = fs::read_to_string(&out).unwrap();

    fs::remove_file(&out).unwrap();

    let plain_stdout = plain.exit.stdout.clone();
    let with_diff = command(
        "read",
        &["PROG", "RSPARAM", &out_arg, "--version", "00000", "--diff"],
        vec![
            Ok(feed("prog-standard.xml")),
            Ok(Response::text(200, source)),
            Ok(Response::text(200, "REPORT rsparam.\nWRITE 'v0'.\n")),
        ],
        vec![],
    );

    assert_eq!(with_diff.exit.code, 0, "{}", with_diff.exit.stderr);
    assert!(
        with_diff
            .exit
            .stdout
            .starts_with(&format!("{plain_stdout}\n")),
        "{:?}",
        with_diff.exit.stdout
    );
    assert_eq!(with_diff.exit.stdout.lines().nth(1), lines.get(1).copied());
    assert_eq!(fs::read_to_string(&out).unwrap(), plain_out);
}
