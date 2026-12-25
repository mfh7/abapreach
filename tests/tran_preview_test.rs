//! `read TRAN` through the data preview on the command line; no SAP.

mod common;

use abapreach::operation::runner_reconcile::SystemClock;
use abapreach::operation::runner_tran::{TranRead, read_with};
use abapreach::{
    Exit, Factories, RfcLibraryInfo, backend::BackendKind, config::Connection, hash::source_hash,
    run, transport::TransportError,
};
use common::runner_fake::{Opened, PostReply, Shared, World, http_session, new_sap, rfc_session};
use std::{
    cell::Cell,
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};
const TCODE: &str = "ZTRAN";
const NONCE: &str = "0123456789ABCDEF0123456789ABCDEF";
const NOTE_403: &str =
    "NOTE: read TRAN by data preview failed (HTTP 403); using the temporary class";
const STOP_NO_WRITE: &str =
    "STOP: read TRAN needs a temporary class in $TMP, which --no-write refuses";
const PRESENT: World = World {
    definition: true,
    directory: true,
    inactive: false,
    broken: false,
};
fn fake_sap() -> Shared {
    let now = Rc::new(Cell::new(Duration::ZERO));
    new_sap(true, &now, Box::new(|_| PRESENT))
}
fn env_in_with_policies(
    directory: &Path,
    lang: Option<&str>,
    policies: &str,
) -> BTreeMap<String, String> {
    let lang = lang.map_or_else(String::new, |lang| format!(",\"lang\":\"{lang}\""));
    let policies = if policies.is_empty() {
        String::new()
    } else {
        format!(",\"policies\":{policies}")
    };
    let config = format!(
        r#"{{"servers":[{{"systemId":"DEV","host":"example.com","port":443,"clients":["100"]{lang}{policies},"rfc":{{"ashost":"example.com","sysnr":"00"}}}}]}}"#
    );
    let path = directory.join("connections.json");
    fs::write(&path, config).unwrap();
    BTreeMap::from([
        ("ABAP_CONNECTIONS".to_owned(), path.display().to_string()),
        ("DEV_100_USER".to_owned(), "user".to_owned()),
        ("DEV_100_PASS".to_owned(), "secret-pw".to_owned()),
    ])
}
struct Fake {
    sap: Shared,
}
impl Factories for Fake {
    fn adt(&mut self, _: &abapreach::config::Connection) -> Opened {
        http_session(&self.sap)
    }
    fn rfc(&mut self, _: &abapreach::config::Connection) -> Opened {
        rfc_session(&self.sap)
    }
    fn rfc_library(&mut self, _: &abapreach::config::Connection) -> Result<RfcLibraryInfo, String> {
        Err("no library in a test".to_owned())
    }
    fn rfc_ping(&mut self, _: &abapreach::config::Connection) -> Result<(), TransportError> {
        Ok(())
    }
}
struct Done {
    exit: Exit,
    out: PathBuf,
    _dir: tempfile::TempDir,
}
impl Done {
    fn file(&self) -> Option<String> {
        fs::read_to_string(&self.out).ok()
    }
}
fn cli(sap: &Shared, lang: Option<&str>, extra: &[&str]) -> Done {
    cli_with_policies(sap, lang, extra, "")
}
fn cli_with_policies(sap: &Shared, lang: Option<&str>, extra: &[&str], policies: &str) -> Done {
    let directory = tempfile::tempdir().unwrap();
    let out = directory.path().join("out.txt");
    let mut args: Vec<String> = ["abapreach", "read", "TRAN", TCODE]
        .map(String::from)
        .to_vec();
    args.push(out.display().to_string());
    args.extend(extra.iter().map(|argument| (*argument).to_owned()));
    args.extend(["--conn".to_owned(), "DEV_100".to_owned()]);
    let exit = run(
        args,
        env_in_with_policies(directory.path(), lang, policies),
        &mut Fake { sap: sap.clone() },
    );
    Done {
        exit,
        out,
        _dir: directory,
    }
}
/// The six lines the runner read prints for the same facts.
fn lines() -> [String; 6] {
    let text = format!(
        "TRAN {TCODE}\nprogram=ZREPORT\ndynpro=1000\ncinfo=80\ntext=Demo transaction\npackage=$TMP"
    );
    std::array::from_fn(|index| text.lines().nth(index).unwrap().to_owned())
}
fn runner_output(nonce: &str, lines: &[String]) -> String {
    let hex = |text: &str| text.bytes().map(|b| format!("{b:02X}")).collect::<String>();
    let mut out = vec![format!("ABAPREACH:{nonce}:BEGIN:READ")];
    out.extend(
        lines
            .iter()
            .map(|line| format!("ABAPREACH:{nonce}:LINE:{}", hex(line))),
    );
    out.push(format!("ABAPREACH:{nonce}:STATUS:OK"));
    let count = out.len();
    out.push(format!("ABAPREACH:{nonce}:END:{count}"));
    out.iter().map(|line| format!("{line}\n\n")).collect()
}
#[test]
fn a_tran_read_by_data_preview_writes_the_six_lines_and_no_class() {
    let expected = format!("{}\n", lines().join("\n"));
    let hash = source_hash(&lines());
    for backend in ["adt", "rfc"] {
        let sap = fake_sap();
        let extra: &[&str] = if backend == "rfc" {
            &["--backend", backend, "--no-write"]
        } else {
            &["--backend", backend]
        };
        let done = cli(&sap, None, extra);
        assert_eq!(done.exit.code, 0, "{backend}: {}", done.exit.stderr);
        assert_eq!(done.exit.stderr, "", "{backend}");
        assert_eq!(done.file().as_deref(), Some(expected.as_str()), "{backend}");
        assert!(
            done.exit
                .stdout
                .contains(&format!("package $TMP\nhash {hash}")),
            "{backend}"
        );
        assert_eq!(sap.borrow().posts, 0, "{backend}");
        assert!(sap.borrow().classes.is_empty(), "{backend}");
    }
    // The runner read of the same facts writes the same file and hash.
    let runner = fake_sap();
    let reply = PostReply::Output(runner_output(NONCE, &lines()));
    runner.borrow_mut().post_replies.push_back(reply);
    let dir = tempfile::tempdir().unwrap();
    let ran = dir.path().join("runner.txt");
    let read = TranRead {
        name: TCODE,
        out: &ran,
    };
    let exit = read_with(
        &Connection::test_insecure(),
        Some(BackendKind::AdtHttp),
        &read,
        &mut Fake { sap: runner },
        &mut || NONCE.to_owned(),
        &mut SystemClock::default(),
    );
    assert_eq!(exit.code, 0, "runner: {}", exit.stderr);
    assert_eq!(fs::read_to_string(&ran).unwrap(), expected);
    assert_eq!(
        exit.stdout.lines().find(|l| l.starts_with("hash ")),
        Some(format!("hash {hash}").as_str())
    );
    // The language key filters TSTCT; the session language does not matter.
    let sap = fake_sap();
    sap.borrow_mut().tstct_rows = vec![("D".to_owned(), "Demo text".to_owned())];
    let done = cli(&sap, Some("DE"), &["--backend", "adt"]);
    assert_eq!(done.exit.code, 0, "{}", done.exit.stderr);
    assert!(
        sap.borrow()
            .previewed
            .iter()
            .any(|body| body.contains("SPRSL = 'D'"))
    );
    assert!(done.file().unwrap().contains("text=Demo text\n"));
}
#[test]
fn a_missing_transaction_is_exit_1_and_writes_no_file() {
    let sap = fake_sap();
    sap.borrow_mut().tstc_present = false;
    let done = cli(&sap, None, &["--backend", "adt"]);
    assert_eq!(done.exit.code, 1);
    assert_eq!(
        done.exit.stderr,
        "ERROR: Transaction ZTRAN does not exist (TSTC)"
    );
    assert!(done.file().is_none());
    assert_eq!(sap.borrow().posts, 0);
}
#[test]
fn a_refused_data_preview_falls_back_to_the_class_with_a_note() {
    let sap = fake_sap();
    sap.borrow_mut().preview_refusal = Some(("FROM TSTC".to_owned(), 403));
    sap.borrow_mut()
        .post_replies
        .push_back(PostReply::Output(String::new()));
    let done = cli(&sap, None, &["--backend", "adt"]);
    assert_eq!(done.exit.code, 1, "{}", done.exit.stderr);
    assert!(done.exit.stderr.starts_with(NOTE_403));
    assert!(done.exit.stdout.contains("RUNNER: "));
    assert_eq!(sap.borrow().posts, 1);
    assert!(sap.borrow().classes.is_empty());
    // A 401 is never followed by the class.
    let refused = fake_sap();
    refused.borrow_mut().preview_refusal = Some(("FROM TSTC".to_owned(), 401));
    let done = cli(&refused, None, &["--backend", "adt"]);
    assert_eq!(done.exit.code, 1, "{}", done.exit.stderr);
    assert!(done.exit.stderr.starts_with("ERROR: "));
    assert!(!done.exit.stderr.contains("NOTE: read TRAN"));
    assert!(done.file().is_none());
    assert_eq!(refused.borrow().posts, 0);
    assert!(refused.borrow().classes.is_empty());
}
#[test]
fn a_refused_data_preview_with_no_write_is_a_stop() {
    let refused = fake_sap();
    refused.borrow_mut().preview_refusal = Some(("FROM TSTC".to_owned(), 403));
    let done = cli(&refused, None, &["--no-write"]);
    assert_eq!(done.exit.code, 2);
    assert_eq!(done.exit.stdout, "");
    assert_eq!(done.exit.stderr, format!("{NOTE_403}\n{STOP_NO_WRITE}"));
    assert!(done.file().is_none());
    assert_eq!(refused.borrow().posts, 0);
    assert!(refused.borrow().classes.is_empty());
}
#[test]
fn a_refused_data_preview_with_write_off_is_a_stop() {
    let stop = "STOP: read TRAN needs a temporary class in $TMP, which policy write: off \
                refuses for DEV_100";
    for extra in [&[][..], &["--no-write"][..]] {
        let refused = fake_sap();
        refused.borrow_mut().preview_refusal = Some(("FROM TSTC".to_owned(), 403));
        let done = cli_with_policies(&refused, None, extra, r#"{"write":"off"}"#);
        assert_eq!(done.exit.code, 2, "{extra:?}");
        assert_eq!(done.exit.stdout, "", "{extra:?}");
        assert_eq!(done.exit.stderr, format!("{NOTE_403}\n{stop}"), "{extra:?}");
        assert!(done.file().is_none(), "{extra:?}");
        assert_eq!(refused.borrow().posts, 0, "{extra:?}");
        assert!(refused.borrow().classes.is_empty(), "{extra:?}");
    }
}
