//! The command-line half of the `write: off` guard: every writing command stops before any
//! connection, while command-line commands that write nothing still reach SAP. No SAP.

use abapreach::config::Connection;
use abapreach::operation::deploy::CancelFlag;
use abapreach::transport::rfc::FunctionApi;
use abapreach::transport::{Request, Response, SadtTransport, TransportError};
use abapreach::{Exit, Factories, Opened, RfcLibraryInfo, run};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

const MSAG_XML: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<abapGit version="v1.0.0" serializer="LCL_OBJECT_MSAG" serializer_version="v1.0.0">
 <asx:abap xmlns:asx="http://www.sap.com/abapxml" version="1.0">
  <asx:values>
   <T100A>
    <ARBGB>ZMSG</ARBGB>
    <MASTERLANG>E</MASTERLANG>
    <STEXT>Class text</STEXT>
   </T100A>
  </asx:values>
 </asx:abap>
</abapGit>
"#;

/// A transport that proves the command reached SAP and then fails before sending anything.
struct Reached;

impl SadtTransport for Reached {
    fn request(&mut self, _: Request) -> Result<Response, TransportError> {
        Err(TransportError::PreSendConnectivity(
            "no SAP in this test".to_owned(),
        ))
    }

    fn close(&mut self) -> Result<(), TransportError> {
        Ok(())
    }
}

#[derive(Default)]
struct Fake {
    calls: Cell<usize>,
    adt: Cell<usize>,
    rfc: Cell<usize>,
}

impl Fake {
    fn count(&self) {
        self.calls.set(self.calls.get() + 1);
    }

    fn total(&self) -> usize {
        self.calls.get()
    }

    fn opens(&self) -> usize {
        self.adt.get() + self.rfc.get()
    }
}

impl Factories for Fake {
    fn adt(&mut self, _: &Connection) -> Opened {
        self.count();
        self.adt.set(self.adt.get() + 1);

        Ok(Box::new(Reached))
    }

    fn rfc(&mut self, _: &Connection) -> Opened {
        self.count();
        self.rfc.set(self.rfc.get() + 1);

        Ok(Box::new(Reached))
    }

    fn rfc_library(&mut self, _: &Connection) -> Result<RfcLibraryInfo, String> {
        self.count();

        Err("no library in this test".to_owned())
    }

    fn rfc_ping(&mut self, _: &Connection) -> Result<(), TransportError> {
        self.count();

        Err(TransportError::PreSendConnectivity(
            "no RFC in this test".to_owned(),
        ))
    }

    fn function_api(&mut self, _: &Connection) -> Result<Box<dyn FunctionApi>, TransportError> {
        self.count();

        Err(TransportError::PreSendConnectivity(
            "no function API in this test".to_owned(),
        ))
    }

    fn function_api_fresh(
        &mut self,
        connection: &Connection,
    ) -> Result<Box<dyn FunctionApi>, TransportError> {
        self.function_api(connection)
    }

    fn cancel(&self) -> CancelFlag {
        self.count();

        CancelFlag::new()
    }
}

fn env(directory: &Path) -> BTreeMap<String, String> {
    let path = directory.join("connections.json");
    let config = concat!(
        r#"{"servers":[{"systemId":"DEV","host":"example.com","port":443,"#,
        r#""clients":["100"],"rfc":{"ashost":"example.com","sysnr":"00"},"#,
        r#""policies":{"write":"off"}}]}"#,
    );

    fs::write(&path, config).unwrap();
    BTreeMap::from([
        ("ABAP_CONNECTIONS".to_owned(), path.display().to_string()),
        ("DEV_100_USER".to_owned(), "user".to_owned()),
        ("DEV_100_PASS".to_owned(), "secret-pw".to_owned()),
    ])
}

fn cli(args: &[&str], directory: &Path, fake: &mut Fake) -> Exit {
    let mut full = vec!["abapreach".to_owned()];

    full.extend(args.iter().map(|arg| (*arg).to_owned()));

    run(full, env(directory), fake)
}

#[test]
fn a_write_off_connection_refuses_every_writing_command_before_any_connection() {
    let rows: [(&[&str], &str); 13] = [
        (
            &["deploy", "PROG", "ZP", "missing.abap", "--simulate"],
            "deploy",
        ),
        (&["deploy", "MSAG", "ZMSG", "missing.msag.xml"], "deploy"),
        (&["create", "TR", "--text", "t"], "create"),
        (
            &["create", "MSAG", "ZMSG", "--package", "$TMP", "--text", "t"],
            "create",
        ),
        (
            &["delete", "TR:DEVK900001", "--plan", "plan.json"],
            "delete",
        ),
        (&["activate", "PROG/P:ZP"], "activate"),
        (
            &["delete", "TABL:ZT", "--simulate", "--plan", "plan.json"],
            "delete",
        ),
        (
            &["delete", "PROG:ZP", "--remains", "--plan", "plan.json"],
            "delete",
        ),
        (&["transport-log", "DEVK900001"], "transport-log"),
        (
            &["run", "PROG", "ZP", "--simulate", "--plan", "plan.json"],
            "run PROG",
        ),
        (&["run", "SNIPPET", "snippet.abap"], "run SNIPPET"),
        (
            &[
                "unlock",
                "--name",
                "ztest",
                "--simulate",
                "--plan",
                "plan.json",
            ],
            "unlock",
        ),
        (
            &["unlock", "--name", "ztest", "--plan", "plan.json"],
            "unlock",
        ),
    ];

    for (args, command) in rows {
        let directory = tempfile::tempdir().unwrap();
        let mut fake = Fake::default();
        let mut full = args.to_vec();

        full.extend(["--conn", "DEV_100"]);

        let exit = cli(&full, directory.path(), &mut fake);

        assert_eq!(exit.code, 2, "{args:?}: {exit:?}");
        assert_eq!(exit.stdout, "", "{args:?}");
        assert_eq!(
            exit.stderr,
            format!("STOP: {command} is refused for DEV_100 (policy write: off)"),
            "{args:?}"
        );
        assert_eq!(fake.total(), 0, "{args:?}: a Factories call was made");
    }
}

#[test]
fn a_write_off_connection_still_reaches_sap_for_what_writes_nothing() {
    let directory = tempfile::tempdir().unwrap();
    let plan = directory.path().join("plan.json");
    let plan_arg = plan.to_str().unwrap();
    let msag = directory.path().join("zmsg.msag.xml");

    fs::write(&msag, MSAG_XML).unwrap();

    let msag_arg = msag.to_str().unwrap();
    let rows: [Vec<&str>; 4] = [
        vec!["delete", "PROG:ZP", "--simulate", "--plan", plan_arg],
        vec!["run", "CLAS", "ZCL_A", "--simulate", "--plan", plan_arg],
        vec!["deploy", "MSAG", "ZMSG", msag_arg, "--simulate"],
        vec![
            "create",
            "MSAG",
            "ZMSG",
            "--package",
            "$TMP",
            "--text",
            "t",
            "--simulate",
        ],
    ];

    for args in rows {
        let mut fake = Fake::default();
        let mut full = args.clone();

        full.extend(["--conn", "DEV_100"]);

        let exit = cli(&full, directory.path(), &mut fake);

        assert!(fake.opens() > 0, "{args:?}: never opened a transport");
        assert!(
            !exit.stderr.contains("policy write") && !exit.stdout.contains("policy write"),
            "{args:?}: {exit:?}"
        );
    }
}
