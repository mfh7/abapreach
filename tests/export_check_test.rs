//! An exported function module passes `check` unchanged: `export_package` writes the package, then
//! the CLI checks the exported folder against scripted ADT replies.

mod common;

use abapreach::app::{Factories, Opened, RfcLibraryInfo, run};
use abapreach::backend::BackendKind;
use abapreach::config::Connection;
use abapreach::operation::delete_adt::Opener;
use abapreach::operation::export::{LanguageOpener, MasterLogon, export_package};
use abapreach::operation::session_renewal::RenewingSession;
use abapreach::policy::Policies;
use abapreach::transport::{Response, TransportError};
use common::{ScriptedTransport, preview};
use std::collections::{BTreeMap, VecDeque};
use std::fs;

type Reply = Result<Response, TransportError>;

const SEARCH_XML: &str = r#"<adtcore:objectReferences xmlns:adtcore="http://www.sap.com/adt/core"><adtcore:objectReference adtcore:type="FUGR/FF" adtcore:name="Z_FUNC_X" adtcore:uri="/sap/bc/adt/functions/groups/zfg/fmodules/z_func_x"/></adtcore:objectReferences>"#;

fn ok(body: impl AsRef<str>) -> Reply {
    Ok(Response::text(200, body.as_ref()))
}

fn dd02l(table: &str) -> Reply {
    ok(preview(&[
        ("TABNAME", &[Some(table)]),
        ("TABCLASS", &[Some("TRANSP")]),
        ("VIEWCLASS", &[None]),
    ]))
}

fn tdevc(rows: &[(&str, &str)]) -> Reply {
    let devclass: Vec<Option<&str>> = rows.iter().map(|row| Some(row.0)).collect();
    let parent: Vec<Option<&str>> = rows.iter().map(|row| Some(row.1)).collect();
    ok(preview(&[("DEVCLASS", &devclass), ("PARENTCL", &parent)]))
}

fn tadir(rows: &[(&str, &str)]) -> Reply {
    let objects: Vec<Option<&str>> = rows.iter().map(|row| Some(row.0)).collect();
    let names: Vec<Option<&str>> = rows.iter().map(|row| Some(row.1)).collect();
    ok(preview(&[("OBJECT", &objects), ("OBJ_NAME", &names)]))
}

fn tfdir(rows: &[(&str, &str)]) -> Reply {
    let functions: Vec<Option<&str>> = rows.iter().map(|row| Some(row.0)).collect();
    let programs: Vec<Option<&str>> = rows.iter().map(|row| Some(row.1)).collect();
    ok(preview(&[("FUNCNAME", &functions), ("PNAME", &programs)]))
}

fn search() -> Reply {
    ok(SEARCH_XML)
}

fn report() -> Reply {
    ok(concat!(
        r#"<chkrun:checkRunReports xmlns:chkrun="http://www.sap.com/adt/checkrun">"#,
        r#"<chkrun:checkReport chkrun:status="processed" chkrun:statusText="">"#,
        r#"<chkrun:checkMessageList></chkrun:checkMessageList>"#,
        r#"</chkrun:checkReport></chkrun:checkRunReports>"#,
    ))
}

#[derive(Default)]
struct Sessions {
    adt: VecDeque<ScriptedTransport>,
}

impl Factories for Sessions {
    fn adt(&mut self, _: &Connection) -> Opened {
        Ok(Box::new(
            self.adt.pop_front().expect("no ADT session scripted"),
        ))
    }

    fn rfc(&mut self, _: &Connection) -> Opened {
        panic!("check does not open an RFC session")
    }

    fn rfc_library(&mut self, _: &Connection) -> Result<RfcLibraryInfo, String> {
        panic!("check probes no library")
    }

    fn rfc_ping(&mut self, _: &Connection) -> Result<(), TransportError> {
        panic!("check pings nothing")
    }
}

#[test]
fn check_accepts_an_exported_function_module() {
    let dir = tempfile::tempdir().unwrap();
    let mut transport = ScriptedTransport::replies(vec![
        dd02l("TDEVC"),
        tdevc(&[("ZPKG", "")]),
        dd02l("TADIR"),
        tadir(&[("FUGR", "ZFG")]),
        dd02l("TFDIR"),
        tfdir(&[("Z_FUNC_X", "SAPLZFG")]),
        ok(SEARCH_XML),
        ok("FUNCTION z_func_x.\nENDFUNCTION.\n"),
    ]);
    let mut open: Box<Opener<'_>> =
        Box::new(|| Err(TransportError::Protocol("not used".to_owned())));
    let mut session = RenewingSession::new(&mut transport, &mut *open);
    let mut language: Box<LanguageOpener<'_>> =
        Box::new(|_| Err(TransportError::Protocol("not used".to_owned())));
    let mut logon = MasterLogon {
        backend: BackendKind::AdtHttp,
        language: "EN",
        open: &mut *language,
    };

    let exported = export_package(
        &mut session,
        "ZPKG",
        dir.path(),
        false,
        "DEV_100",
        "2026-01-01T00:00:00Z",
        &mut logon,
        &Policies::default(),
    )
    .unwrap();
    drop(session);
    let folder = exported.folder;
    assert_eq!(
        fs::read_to_string(folder.join("zfg.fugr.z_func_x.abap")).unwrap(),
        "FUNCTION z_func_x.\nENDFUNCTION.\n"
    );

    let config = dir.path().join("connections.json");
    fs::write(
        &config,
        r#"{"servers":[{"systemId":"DEV","host":"example.com","port":443,"clients":["100"],"rfc":{"ashost":"example.com","sysnr":"00"}}]}"#,
    )
    .unwrap();
    let env = BTreeMap::from([
        ("ABAP_CONNECTIONS".to_owned(), config.display().to_string()),
        ("DEV_100_USER".to_owned(), "user".to_owned()),
        ("DEV_100_PASS".to_owned(), "secret-pw".to_owned()),
    ]);
    let args = vec![
        "abapreach".to_owned(),
        "check".to_owned(),
        "--conn".to_owned(),
        "DEV_100".to_owned(),
        folder.display().to_string(),
    ];
    let mut sessions = Sessions::default();
    sessions
        .adt
        .push_back(ScriptedTransport::replies(vec![search(), report()]));

    let exit = run(args, env, &mut sessions);

    assert_eq!(exit.code, 0);
    assert_eq!(
        exit.stdout,
        "OK zfg.fugr.z_func_x.abap\nSUMMARY: 1 files, 0 with errors, 0 unchecked"
    );
    assert_eq!(exit.stderr, "");
}
