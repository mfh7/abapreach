//! The `locks` operation on the typed function layer: the `ENQUEUE_READ` call, the rows, the
//! name filter and the line text, against a fake that records the call.

use abapreach::config::{Config, ConfigPaths, Connection};
use abapreach::mcp::{READ_TOOLS, ToolHandler, ToolResult};
use abapreach::mcp_read::ReadTools;
use abapreach::operation::deploy::CancelFlag;
use abapreach::operation::locks::{ENQUEUE_READ, LockEntry, list, list_all, list_own};
use abapreach::operation::unlock::{UnlockPlan, WARNING, plan};
use abapreach::transport::TransportError;
use abapreach::transport::rfc::{
    FunctionApi, FunctionCall, FunctionInfo, FunctionResult, TypedCall, TypedResult, TypedValue,
};
use abapreach::{Exit, Factories, Opened, RfcLibraryIdentity, RfcLibraryInfo, run};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::rc::Rc;

struct FakeApi {
    reply: Result<TypedResult, TransportError>,
    calls: Vec<TypedCall>,
}

impl FakeApi {
    fn new(reply: Result<TypedResult, TransportError>) -> Self {
        Self {
            reply,
            calls: Vec::new(),
        }
    }
}

impl FunctionApi for FakeApi {
    fn describe_function(&mut self, _: &str) -> Result<Option<FunctionInfo>, TransportError> {
        panic!("the locks operation only calls the typed function")
    }

    fn call_function(&mut self, _: &FunctionCall) -> Result<FunctionResult, TransportError> {
        panic!("the locks operation only calls the typed function")
    }

    fn call_function_typed(&mut self, call: &TypedCall) -> Result<TypedResult, TransportError> {
        self.calls.push(call.clone());
        self.reply.clone()
    }
}

fn text(name: &str, value: &str) -> (String, TypedValue) {
    (name.to_owned(), TypedValue::Text(value.to_owned()))
}

fn entry(
    gname: &str,
    garg: &str,
    gmode: &str,
    gtcode: &str,
    gtdate: &str,
    gttime: &str,
) -> Vec<(String, TypedValue)> {
    vec![
        text("GNAME", gname),
        text("GARG", garg),
        text("GMODE", gmode),
        text("GTCODE", gtcode),
        text("GTDATE", gtdate),
        text("GTTIME", gttime),
    ]
}

fn held(row: Vec<(String, TypedValue)>, user: &str, client: &str) -> Vec<(String, TypedValue)> {
    let mut row = row;
    row.push(text("GUNAME", user));
    row.push(text("GCLIENT", client));
    row
}

fn named(argument: &str, user: &str, client: &str) -> Vec<(String, TypedValue)> {
    held(
        entry("ZOBJ", argument, "E", "", "20260101", "000000"),
        user,
        client,
    )
}

fn reply(rows: Vec<Vec<(String, TypedValue)>>) -> Result<TypedResult, TransportError> {
    Ok(TypedResult {
        outputs: vec![("ENQ".to_owned(), TypedValue::Table(rows))],
    })
}

fn protocol_error(reply: Result<TypedResult, TransportError>) -> String {
    let mut api = FakeApi::new(reply);
    let error = list(&mut api, None).expect_err("the reply must be refused");

    assert_eq!(api.calls.len(), 1);

    let TransportError::Protocol(detail) = error else {
        panic!("{error:?}");
    };

    assert!(detail.starts_with("ENQUEUE_READ: "), "{detail}");
    detail
}

#[test]
fn locks_of_all_users_sends_guname_and_gclient_blank_and_returns_user_and_client() {
    let rows = vec![
        held(
            entry("ZPROG", "ZPROG", "E", "SE38", "20261225", "123456"),
            "ALICE",
            "100",
        ),
        held(
            entry("MARA", "MARA", "S", "", "20260102", "010203"),
            "BOB",
            "200",
        ),
    ];
    let mut api = FakeApi::new(reply(rows));
    let locks = list_all(&mut api, "").expect("the list");

    assert_eq!(api.calls.len(), 1);
    let call = &api.calls[0];
    assert_eq!(call.function, ENQUEUE_READ);
    assert_eq!(call.inputs, vec![text("GUNAME", ""), text("GCLIENT", ""),]);
    assert_eq!(call.outputs, vec!["ENQ".to_owned()]);
    let holders: Vec<(&str, &str, &str)> = locks
        .iter()
        .map(|lock| {
            (
                lock.entry.object.as_str(),
                lock.user.as_str(),
                lock.client.as_str(),
            )
        })
        .collect();
    assert_eq!(
        holders,
        vec![("ZPROG", "ALICE", "100"), ("MARA", "BOB", "200")]
    );
    assert_eq!(locks[0].entry.argument, "ZPROG");
    assert_eq!(locks[0].entry.mode, "E");
    assert_eq!(locks[0].entry.transaction, "SE38");
    assert_eq!(locks[0].entry.date, "20261225");
    assert_eq!(locks[0].entry.time, "123456");
    assert_eq!(locks[1].entry.mode, "S");
    assert_eq!(locks[1].entry.transaction, "");
}

#[test]
fn locks_of_all_users_filters_by_name_and_returns_an_empty_list_without_a_match() {
    let rows = vec![
        named("ZTEST_PROG", "A", "100"),
        named("ztest_prog_lower", "C", "200"),
        named("R3TR PROG ZTEST_PROG", "D", "300"),
        held(
            entry("ZTEST_IN_NAME_ONLY", "UNRELATED", "E", "", "0", "0"),
            "E",
            "100",
        ),
        named("ÄTEST", "F", "100"),
    ];
    let mut api = FakeApi::new(reply(rows));

    let matched = list_all(&mut api, "ztest_prog").expect("the filtered list");
    let users: Vec<&str> = matched.iter().map(|lock| lock.user.as_str()).collect();
    assert_eq!(users, vec!["A", "C", "D"]);

    let all = list_all(&mut api, "").expect("the unfiltered list");
    assert_eq!(all.len(), 5);
    assert!(list_all(&mut api, "zmissing").expect("no match").is_empty());
    assert!(list_all(&mut api, "ätest").expect("non-ASCII").is_empty());
}

#[test]
fn locks_of_all_users_reply_without_user_or_client_is_an_error() {
    fn failed(reply: Result<TypedResult, TransportError>) -> String {
        let mut api = FakeApi::new(reply);
        let error = list_all(&mut api, "").expect_err("the reply must be refused");

        assert_eq!(api.calls.len(), 1);

        let TransportError::Protocol(detail) = error else {
            panic!("{error:?}");
        };

        assert!(detail.starts_with("ENQUEUE_READ: "), "{detail}");
        detail
    }

    assert!(
        failed(Ok(TypedResult {
            outputs: Vec::new()
        }))
        .contains("ENQ")
    );
    assert!(
        failed(Ok(TypedResult {
            outputs: vec![("ENQ".to_owned(), TypedValue::Text("x".to_owned()))],
        }))
        .contains("ENQ")
    );

    for field in [
        "GUNAME", "GCLIENT", "GNAME", "GARG", "GMODE", "GTCODE", "GTDATE", "GTTIME",
    ] {
        let row: Vec<_> = named("B", "U", "100")
            .into_iter()
            .filter(|(name, _)| name != field)
            .collect();
        let detail = failed(reply(vec![row]));
        assert!(detail.contains(field), "{detail}");

        let mut row = named("B", "U", "100");
        let (_, value) = row
            .iter_mut()
            .find(|(name, _)| name == field)
            .expect("the field");
        *value = TypedValue::Bytes(vec![1]);
        let detail = failed(reply(vec![row]));
        assert!(detail.contains(field), "{detail}");
    }

    let original = TransportError::NoResponse("read-only call lost".to_owned());
    let mut api = FakeApi::new(Err(original.clone()));
    assert_eq!(list_all(&mut api, ""), Err(original));
    assert_eq!(api.calls.len(), 1);
}

#[test]
fn locks_sends_enqueue_read_without_a_user_and_prints_one_line_per_entry() {
    let rows = vec![
        entry("ZPROG", "ZPROG", "E", "SE38", "20261225", "123456"),
        entry("MARA", "MARA", "S", "", "20260102", "010203"),
        entry("SHORT", "SHORT", "E", "", "2026", "1234"),
        entry(
            "G\n1",
            "A\t1",
            "E\r",
            "S\u{1}1",
            "2026\u{7}101",
            "12\u{2}456",
        ),
    ];
    let mut api = FakeApi::new(reply(rows));
    let entries = list(&mut api, None).expect("the list");

    assert_eq!(api.calls.len(), 1);
    let call = &api.calls[0];
    assert_eq!(call.function, ENQUEUE_READ);
    assert!(call.inputs.is_empty());
    assert_eq!(call.outputs, vec!["ENQ".to_owned()]);

    let lines: Vec<String> = entries.iter().map(LockEntry::line).collect();

    assert_eq!(
        lines,
        vec![
            "ZPROG ZPROG mode E transaction SE38 since 2026-12-25 12:34:56",
            "MARA MARA mode S transaction - since 2026-01-02 01:02:03",
            "SHORT SHORT mode E transaction - since 2026 1234",
            "G?1 A?1 mode E? transaction S?1 since 2026?101 12?456",
        ]
    );
}

#[test]
fn locks_name_filter_keeps_the_entries_whose_argument_contains_the_name() {
    let rows = vec![
        entry("Z1", "ZTEST_PROG", "E", "", "20260101", "000000"),
        entry("Z2", "ZOTHER", "E", "", "20260101", "000000"),
        entry("Z3", "ztest_prog_lower", "E", "", "20260101", "000000"),
        entry("Z4", "R3TR PROG ZTEST_PROG", "E", "", "20260101", "000000"),
        entry(
            "ZTEST_IN_NAME_ONLY",
            "UNRELATED",
            "E",
            "",
            "20260101",
            "000000",
        ),
        entry("Z5", "ÄTEST", "E", "", "20260101", "000000"),
    ];
    let mut api = FakeApi::new(reply(rows));

    let matched = list(&mut api, Some("ztest_prog")).expect("the filtered list");
    let objects: Vec<&str> = matched.iter().map(|entry| entry.object.as_str()).collect();
    assert_eq!(objects, vec!["Z1", "Z3", "Z4"]);

    let all = list(&mut api, None).expect("the unfiltered list");
    assert_eq!(all.len(), 6);

    let non_ascii = list(&mut api, Some("ätest")).expect("the non-ASCII filter");
    assert!(non_ascii.is_empty());
}

#[test]
fn locks_reply_without_the_table_or_a_field_is_an_error_not_an_empty_list() {
    assert!(
        protocol_error(Ok(TypedResult {
            outputs: Vec::new()
        }))
        .contains("ENQ")
    );
    assert!(
        protocol_error(Ok(TypedResult {
            outputs: vec![("OTHER".to_owned(), TypedValue::Table(Vec::new()))],
        }))
        .contains("ENQ")
    );

    for value in [
        TypedValue::Text("x".to_owned()),
        TypedValue::Bytes(vec![1]),
        TypedValue::Structure(Vec::new()),
    ] {
        assert!(
            protocol_error(Ok(TypedResult {
                outputs: vec![("ENQ".to_owned(), value)],
            }))
            .contains("ENQ")
        );
    }

    const FIELDS: [&str; 6] = ["GNAME", "GARG", "GMODE", "GTCODE", "GTDATE", "GTTIME"];

    for missing in FIELDS {
        let row: Vec<_> = entry("A", "B", "E", "T", "20260101", "000000")
            .into_iter()
            .filter(|(name, _)| name != missing)
            .collect();
        let detail = protocol_error(reply(vec![row]));
        assert!(detail.contains(missing), "{detail}");
    }

    for wrong in FIELDS {
        let mut row = entry("A", "B", "E", "T", "20260101", "000000");
        let (_, value) = row
            .iter_mut()
            .find(|(name, _)| name == wrong)
            .expect("the field");
        *value = TypedValue::Bytes(vec![1]);
        let detail = protocol_error(reply(vec![row]));
        assert!(detail.contains(wrong), "{detail}");
    }

    let original = TransportError::NoResponse("read-only call lost".to_owned());
    let mut api = FakeApi::new(Err(original.clone()));
    assert_eq!(list(&mut api, None), Err(original));
    assert_eq!(api.calls.len(), 1);
}

struct SharedApi(Rc<RefCell<FakeApi>>);

impl FunctionApi for SharedApi {
    fn describe_function(&mut self, name: &str) -> Result<Option<FunctionInfo>, TransportError> {
        self.0.borrow_mut().describe_function(name)
    }

    fn call_function(&mut self, call: &FunctionCall) -> Result<FunctionResult, TransportError> {
        self.0.borrow_mut().call_function(call)
    }

    fn call_function_typed(&mut self, call: &TypedCall) -> Result<TypedResult, TransportError> {
        self.0.borrow_mut().call_function_typed(call)
    }
}

struct FakeFactories {
    library: Result<RfcLibraryInfo, String>,
    logon: Option<Result<Rc<RefCell<FakeApi>>, TransportError>>,
    library_calls: usize,
    function_calls: usize,
    adt_calls: usize,
    rfc_calls: usize,
}

impl Factories for FakeFactories {
    fn adt(&mut self, _: &Connection) -> Opened {
        self.adt_calls += 1;
        panic!("locks opens no ADT session")
    }

    fn rfc(&mut self, _: &Connection) -> Opened {
        self.rfc_calls += 1;
        panic!("locks opens no RFC SADT session")
    }

    fn rfc_library(&mut self, _: &Connection) -> Result<RfcLibraryInfo, String> {
        self.library_calls += 1;
        self.library.clone()
    }

    fn rfc_ping(&mut self, _: &Connection) -> Result<(), TransportError> {
        panic!("locks makes no RfcPing")
    }

    fn function_api(&mut self, _: &Connection) -> Result<Box<dyn FunctionApi>, TransportError> {
        self.function_calls += 1;
        match &self.logon {
            Some(Ok(api)) => Ok(Box::new(SharedApi(api.clone()))),
            Some(Err(error)) => Err(error.clone()),
            None => panic!("unexpected function_api call"),
        }
    }

    fn cancel(&self) -> CancelFlag {
        CancelFlag::new()
    }
}

fn library() -> Result<RfcLibraryInfo, String> {
    Ok(RfcLibraryInfo {
        identity: RfcLibraryIdentity {
            path: "/opt/sap/nwrfcsdk/lib/libsapnwrfc.so".to_owned(),
            version: "7.6.2".to_owned(),
            architecture: "x86-64".to_owned(),
            family: "NW RFC SDK".to_owned(),
            source: "discovered".to_owned(),
            chars: "UTF-16".to_owned(),
        },
        notes: Vec::new(),
    })
}

fn factories(
    logon: Option<Result<Rc<RefCell<FakeApi>>, TransportError>>,
    library: Result<RfcLibraryInfo, String>,
) -> FakeFactories {
    FakeFactories {
        library,
        logon,
        library_calls: 0,
        function_calls: 0,
        adt_calls: 0,
        rfc_calls: 0,
    }
}

fn env(directory: &Path) -> BTreeMap<String, String> {
    let config = concat!(
        r#"{"servers":[{"systemId":"DEV","host":"example.com","port":443,"clients":["100"],"#,
        r#""rfc":{"ashost":"example.com","sysnr":"00"},"policies":{"run":"off"}},"#,
        r#"{"systemId":"NORFC","host":"example.com","port":443,"clients":["100"]},"#,
        r#"{"systemId":"SIM","host":"example.com","port":443,"clients":["100"],"#,
        r#""rfc":{"ashost":"example.com","sysnr":"00"}}]}"#,
    );

    fs::write(directory.join("connections.json"), config).unwrap();

    BTreeMap::from([
        (
            "ABAP_CONNECTIONS".to_owned(),
            directory.join("connections.json").display().to_string(),
        ),
        ("DEV_100_USER".to_owned(), "user".to_owned()),
        ("DEV_100_PASS".to_owned(), "secret-pw".to_owned()),
        ("NORFC_100_USER".to_owned(), "user".to_owned()),
        ("NORFC_100_PASS".to_owned(), "secret-pw".to_owned()),
        ("SIM_100_USER".to_owned(), "user".to_owned()),
        ("SIM_100_PASS".to_owned(), "secret-pw".to_owned()),
    ])
}

fn command(args: &[&str], directory: &Path, factories: &mut FakeFactories) -> Exit {
    let mut all = vec!["abapreach"];
    all.extend_from_slice(args);

    run(
        all.into_iter().map(str::to_owned).collect(),
        env(directory),
        factories,
    )
}

#[test]
fn locks_command_prints_one_line_per_entry_over_rfc_and_opens_no_adt_session() {
    let directory = tempfile::tempdir().unwrap();
    let api = Rc::new(RefCell::new(FakeApi::new(reply(vec![
        entry("ZPROG", "ZPROG", "E", "SE38", "20261225", "123456"),
        entry("MARA", "MARA", "S", "", "20260102", "010203"),
    ]))));
    let mut fake = factories(Some(Ok(api.clone())), library());
    let exit = command(&["locks", "--conn", "DEV_100"], directory.path(), &mut fake);

    assert_eq!(exit.code, 0);
    assert_eq!(
        exit.stdout,
        "ZPROG ZPROG mode E transaction SE38 since 2026-12-25 12:34:56\n\
         MARA MARA mode S transaction - since 2026-01-02 01:02:03"
    );
    assert_eq!(exit.stderr, "");
    assert_eq!(
        (
            fake.adt_calls,
            fake.rfc_calls,
            fake.library_calls,
            fake.function_calls
        ),
        (0, 0, 1, 1)
    );
    assert_eq!(api.borrow().calls.len(), 1);
    assert_eq!(api.borrow().calls[0].function, ENQUEUE_READ);
    assert!(api.borrow().calls[0].inputs.is_empty());
}

#[test]
fn locks_command_name_filter_with_no_match_prints_no_locks() {
    let directory = tempfile::tempdir().unwrap();
    let api = Rc::new(RefCell::new(FakeApi::new(reply(vec![
        entry("ZPROG", "ZTEST_PROG", "E", "", "20260101", "000000"),
        entry("ZSHORT", "SHORT", "E", "", "20260101", "000000"),
    ]))));
    let mut fake = factories(Some(Ok(api.clone())), library());
    let exit = command(
        &["locks", "--name", "zmissing", "--conn", "DEV_100"],
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 0);
    assert_eq!(exit.stdout, "NO LOCKS");
    assert_eq!(exit.stderr, "");
    assert_eq!(
        (
            fake.adt_calls,
            fake.rfc_calls,
            fake.library_calls,
            fake.function_calls
        ),
        (0, 0, 1, 1)
    );
    assert_eq!(api.borrow().calls.len(), 1);
}

#[test]
fn locks_command_without_an_rfc_connection_or_library_stops_before_any_logon() {
    let directory = tempfile::tempdir().unwrap();
    let api = Rc::new(RefCell::new(FakeApi::new(reply(Vec::new()))));
    let mut fake = factories(Some(Ok(api.clone())), library());
    let exit = command(
        &["locks", "--conn", "NORFC_100"],
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 2);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        "STOP: locks needs an RFC connection; connection NORFC_100 has none"
    );
    assert_eq!(
        (
            fake.adt_calls,
            fake.rfc_calls,
            fake.library_calls,
            fake.function_calls
        ),
        (0, 0, 0, 0)
    );

    let mut fake = factories(
        Some(Ok(api.clone())),
        Err("libsapnwrfc.so not found".to_owned()),
    );
    let exit = command(&["locks", "--conn", "DEV_100"], directory.path(), &mut fake);

    assert_eq!(exit.code, 2);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        "STOP: locks needs the SAP RFC library: libsapnwrfc.so not found"
    );
    assert_eq!(
        (
            fake.adt_calls,
            fake.rfc_calls,
            fake.library_calls,
            fake.function_calls
        ),
        (0, 0, 1, 0)
    );
    assert!(api.borrow().calls.is_empty());
}

#[test]
fn locks_command_failed_logon_or_call_is_an_error_not_an_empty_list() {
    let directory = tempfile::tempdir().unwrap();
    let error = TransportError::Authorization("bad password".to_owned());
    let mut fake = factories(Some(Err(error.clone())), library());
    let exit = command(&["locks", "--conn", "DEV_100"], directory.path(), &mut fake);

    assert_eq!(exit.code, 1);
    assert_eq!(exit.stdout, "");
    assert_eq!(exit.stderr, format!("ERROR: {error}"));
    assert_eq!(
        (
            fake.adt_calls,
            fake.rfc_calls,
            fake.library_calls,
            fake.function_calls
        ),
        (0, 0, 1, 1)
    );

    let failed = TransportError::NoResponse("connection closed".to_owned());
    let api = Rc::new(RefCell::new(FakeApi::new(Err(failed.clone()))));
    let mut fake = factories(Some(Ok(api.clone())), library());
    let exit = command(&["locks", "--conn", "DEV_100"], directory.path(), &mut fake);

    assert_eq!(exit.code, 1);
    assert_eq!(exit.stdout, "");
    assert_eq!(exit.stderr, format!("ERROR: {failed}"));
    assert_eq!(
        (
            fake.adt_calls,
            fake.rfc_calls,
            fake.library_calls,
            fake.function_calls
        ),
        (0, 0, 1, 1)
    );
    assert_eq!(api.borrow().calls.len(), 1);
}

fn mcp_call(
    name: &str,
    arguments: Value,
    directory: &Path,
    factories: &mut FakeFactories,
) -> ToolResult {
    let env = env(directory);
    let config = Config::load(ConfigPaths::from_env(&env).unwrap(), &env).unwrap();
    let mut tools = ReadTools::new(config, env, factories);

    tools.call(name, arguments.as_object().unwrap())
}

fn no_secret(result: &ToolResult) {
    let output = format!("{}\n{}", result.text, result.structured);

    assert!(!output.contains("secret-pw"), "{output}");
}

#[test]
fn abap_locks_returns_the_entries_as_text_and_data_over_rfc_and_opens_no_adt_session() {
    let directory = tempfile::tempdir().unwrap();
    let api = Rc::new(RefCell::new(FakeApi::new(reply(vec![
        entry("ZPROG", "ZPROG", "E", "SE38", "20261225", "123456"),
        entry("MARA", "MARA", "S", "", "20260102", "010203"),
    ]))));
    let mut fake = factories(Some(Ok(api.clone())), library());
    let result = mcp_call(
        "abap_locks",
        json!({"conn": "DEV_100"}),
        directory.path(),
        &mut fake,
    );

    assert!(!result.is_error, "{}", result.text);
    assert_eq!(
        result.text,
        "ZPROG ZPROG mode E transaction SE38 since 2026-12-25 12:34:56\n\
         MARA MARA mode S transaction - since 2026-01-02 01:02:03"
    );
    assert_eq!(result.structured["count"], 2);
    let locks = result.structured["locks"].as_array().unwrap();

    assert_eq!(locks.len(), 2);
    assert_eq!(locks[0]["object"], "ZPROG");
    assert_eq!(locks[0]["argument"], "ZPROG");
    assert_eq!(locks[0]["mode"], "E");
    assert_eq!(locks[0]["transaction"], "SE38");
    assert_eq!(locks[0]["date"], "20261225");
    assert_eq!(locks[0]["time"], "123456");
    assert_eq!(locks[1]["transaction"], "");
    assert_eq!(
        (
            fake.adt_calls,
            fake.rfc_calls,
            fake.library_calls,
            fake.function_calls
        ),
        (0, 0, 1, 1)
    );
    assert_eq!(api.borrow().calls.len(), 1);
    assert_eq!(api.borrow().calls[0].function, ENQUEUE_READ);
    assert!(api.borrow().calls[0].inputs.is_empty());
    assert!(READ_TOOLS.contains(&"abap_locks"));
}

#[test]
fn abap_locks_with_no_match_prints_no_locks_and_count_0() {
    let directory = tempfile::tempdir().unwrap();
    let api = Rc::new(RefCell::new(FakeApi::new(reply(vec![
        entry("ZPROG", "ZTEST_PROG", "E", "", "20260101", "000000"),
        entry("ZSHORT", "SHORT", "E", "", "20260101", "000000"),
    ]))));
    let mut fake = factories(Some(Ok(api.clone())), library());
    let result = mcp_call(
        "abap_locks",
        json!({"conn": "DEV_100", "name": "zmissing"}),
        directory.path(),
        &mut fake,
    );

    assert!(!result.is_error, "{}", result.text);
    assert_eq!(result.text, "NO LOCKS");
    assert_eq!(result.structured["count"], 0);
    assert_eq!(result.structured["locks"], json!([]));
    assert_eq!(
        (
            fake.adt_calls,
            fake.rfc_calls,
            fake.library_calls,
            fake.function_calls
        ),
        (0, 0, 1, 1)
    );
    assert_eq!(api.borrow().calls.len(), 1);
}

#[test]
fn abap_locks_without_an_rfc_connection_or_library_stops_before_any_logon() {
    let directory = tempfile::tempdir().unwrap();
    let api = Rc::new(RefCell::new(FakeApi::new(reply(Vec::new()))));
    let mut fake = factories(Some(Ok(api.clone())), library());
    let result = mcp_call(
        "abap_locks",
        json!({"conn": "NORFC_100"}),
        directory.path(),
        &mut fake,
    );

    assert!(result.is_error);
    assert_eq!(
        result.text,
        "STOP: locks needs an RFC connection; connection NORFC_100 has none"
    );
    assert!(result.structured.get("locks").is_none());
    assert_eq!(
        (
            fake.adt_calls,
            fake.rfc_calls,
            fake.library_calls,
            fake.function_calls
        ),
        (0, 0, 0, 0)
    );

    let mut fake = factories(
        Some(Ok(api.clone())),
        Err("libsapnwrfc.so not found".to_owned()),
    );
    let result = mcp_call(
        "abap_locks",
        json!({"conn": "DEV_100"}),
        directory.path(),
        &mut fake,
    );

    assert!(result.is_error);
    assert_eq!(
        result.text,
        "STOP: locks needs the SAP RFC library: libsapnwrfc.so not found"
    );
    assert!(result.structured.get("locks").is_none());
    assert_eq!(
        (
            fake.adt_calls,
            fake.rfc_calls,
            fake.library_calls,
            fake.function_calls
        ),
        (0, 0, 1, 0)
    );
    assert!(api.borrow().calls.is_empty());
}

#[test]
fn abap_locks_failed_logon_or_call_is_an_error_without_a_locks_field_or_a_secret() {
    let directory = tempfile::tempdir().unwrap();
    let error = TransportError::Authorization("bad password secret-pw".to_owned());
    let mut fake = factories(Some(Err(error.clone())), library());
    let result = mcp_call(
        "abap_locks",
        json!({"conn": "DEV_100"}),
        directory.path(),
        &mut fake,
    );

    assert!(result.is_error);
    assert!(result.text.starts_with("ERROR: "), "{}", result.text);
    assert!(result.structured.get("locks").is_none());
    no_secret(&result);
    assert_eq!(
        (
            fake.adt_calls,
            fake.rfc_calls,
            fake.library_calls,
            fake.function_calls
        ),
        (0, 0, 1, 1)
    );

    let failed = TransportError::NoResponse("connection closed".to_owned());
    let api = Rc::new(RefCell::new(FakeApi::new(Err(failed.clone()))));
    let mut fake = factories(Some(Ok(api.clone())), library());
    let result = mcp_call(
        "abap_locks",
        json!({"conn": "DEV_100"}),
        directory.path(),
        &mut fake,
    );

    assert!(result.is_error);
    assert_eq!(result.text, format!("ERROR: {failed}"));
    assert!(result.structured.get("locks").is_none());
    no_secret(&result);
    assert_eq!(
        (
            fake.adt_calls,
            fake.rfc_calls,
            fake.library_calls,
            fake.function_calls
        ),
        (0, 0, 1, 1)
    );
    assert_eq!(api.borrow().calls.len(), 1);

    // A payload that holds a secret is refused, so it never reaches text or structure.
    let api = Rc::new(RefCell::new(FakeApi::new(reply(vec![entry(
        "ZPROG",
        "secret-pw",
        "E",
        "",
        "20260101",
        "000000",
    )]))));
    let mut fake = factories(Some(Ok(api.clone())), library());
    let result = mcp_call(
        "abap_locks",
        json!({"conn": "DEV_100"}),
        directory.path(),
        &mut fake,
    );

    assert!(result.is_error);
    assert_eq!(
        result.text,
        "REJECTED: payload contains a configured secret"
    );
    assert!(result.structured.get("locks").is_none());
    no_secret(&result);
}

#[test]
fn abap_locks_refuses_a_name_that_is_not_a_string_before_any_logon() {
    let directory = tempfile::tempdir().unwrap();
    let api = Rc::new(RefCell::new(FakeApi::new(reply(Vec::new()))));
    let mut fake = factories(Some(Ok(api.clone())), library());
    let result = mcp_call(
        "abap_locks",
        json!({"conn": "DEV_100", "name": 7}),
        directory.path(),
        &mut fake,
    );

    assert!(result.is_error);
    assert_eq!(result.text, "STOP: name must be a string");
    assert!(result.structured.get("locks").is_none());
    assert_eq!(
        (
            fake.adt_calls,
            fake.rfc_calls,
            fake.library_calls,
            fake.function_calls
        ),
        (0, 0, 0, 0)
    );
    assert!(api.borrow().calls.is_empty());
}

#[rustfmt::skip]
fn own_row(gname: &str, garg: &str, gttime: &str) -> Vec<(String, TypedValue)> {
    let mut r = held(entry(gname, garg, "X", "", "20261225", gttime), "OWN1", "1");
    r.extend([text("GUSR", "HOLD"), text("GUSRVB", "UPD"), text("GOBJ", "OBJ")]);
    r
}
#[test]
fn an_unlock_plan_holds_the_ten_fields_of_the_own_entries_that_match_the_name() {
    let mut api = FakeApi::new(reply(vec![
        own_row("TRDIR", "ZTEST'PROG", "000000"),
        own_row("MARA", "ZOTHER", "010203"),
    ]));
    let locks = list_own(&mut api).unwrap();
    assert_eq!(api.calls.len(), 1);
    assert_eq!(api.calls[0].function, ENQUEUE_READ);
    assert!(api.calls[0].inputs.is_empty());
    let result = plan("DEV_100", "ztest", locks).unwrap();
    assert_eq!(result.plan.rows.len(), 1);
    let fields = json!({"GNAME": "TRDIR", "GARG": "ZTEST'PROG", "GMODE": "X", "GUSR": "HOLD", "GUSRVB": "UPD", "GOBJ": "OBJ", "GCLIENT": "1", "GUNAME": "OWN1", "GTDATE": "20261225", "GTTIME": "000000"});
    assert_eq!(serde_json::to_value(&result.plan.rows[0]).unwrap(), fields);
    assert!(result.text == "TRDIR ZTEST'PROG mode X since 2026-12-25 00:00:00");
    assert!(!result.text.contains("HOLD") && !result.text.contains("OWN1"));
    assert!(result.errors.is_empty() && result.exit_code == 0);
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("unlock.json");
    result.plan.save(&path).unwrap();
    let loaded = UnlockPlan::load(&path, "DEV_100", "ztest").unwrap();
    assert_eq!(loaded, result.plan);
    assert!(result.warning.contains("may still be working") && result.warning.contains("editor"));
}
#[test]
fn an_unlock_row_that_is_no_safe_literal_is_left_out_and_named() {
    let rows = vec![
        own_row("ZCTRL", "ZCTRL\u{7}", "000000"),
        own_row("ZKEEP", &format!("Z{}", "a".repeat(237)), "000000"),
        own_row("ZLONG", &format!("Z{}", "a".repeat(238)), "000000"),
        own_row("ZQUOTE", &format!("Z{}'", "a".repeat(236)), "000000"),
    ];
    let locks = list_own(&mut FakeApi::new(reply(rows))).unwrap();
    let result = plan("DEV_100", "z", locks).unwrap();
    assert_eq!(result.plan.rows.len(), 1);
    assert_eq!(result.plan.rows[0].gname, "ZKEEP");
    assert_eq!(result.plan.rows[0].garg.chars().count(), 238);
    assert_eq!(result.errors.len(), 3);
    let errors = result.errors.join("\n");
    for name in ["ZCTRL", "ZLONG", "ZQUOTE"] {
        assert!(errors.contains(name), "{name}: {errors}");
    }
    assert!(!errors.contains("ZKEEP") && errors.contains("GARG"));
    assert_eq!(result.exit_code, 1);
}
#[test]
fn an_unlock_plan_file_is_refused_when_it_does_not_fit_the_arguments_or_is_unsafe() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("unlock.json");
    let row = own_row("TRDIR", "ZTEST_PROG", "000000");
    let locks = list_own(&mut FakeApi::new(reply(vec![row]))).unwrap();
    let result = plan("DEV_100", "ztest", locks).unwrap();
    result.plan.save(&path).unwrap();
    assert!(UnlockPlan::load(&path, "DEV_100", "ztest").is_ok());
    assert!(UnlockPlan::load(&path, "DEV_100", "zother").is_err());
    assert!(UnlockPlan::load(&path, "OTHER_100", "ztest").is_err());
    let missing = directory.path().join("missing.json");
    assert!(UnlockPlan::load(&missing, "DEV_100", "ztest").is_err());
    let saved = fs::read_to_string(&path).unwrap();
    let old = "\"GTTIME\": \"000000\"";
    let control = saved.replace(old, "\"GTTIME\": \"00\\u0007000\"");
    fs::write(&path, control).unwrap();
    let error = UnlockPlan::load(&path, "DEV_100", "ztest").unwrap_err();
    assert!(error.contains("GTTIME"), "{error}");
    fs::write(&path, saved.replace(old, "\"GTTIME\": \"120000\"")).unwrap();
    let loaded = UnlockPlan::load(&path, "DEV_100", "ztest").unwrap();
    assert_eq!(loaded.rows[0].gttime, "120000");
    let empty = plan("DEV_100", "ztest", Vec::new()).unwrap().plan;
    empty.save(&path).unwrap();
    assert!(fs::read_to_string(&path).unwrap().contains("\"rows\": []"));
}

#[test]
fn unlock_simulate_writes_the_plan_over_rfc_and_prints_the_warning() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("unlock.json");
    let plan_arg = path.to_str().unwrap();

    let api = Rc::new(RefCell::new(FakeApi::new(reply(vec![
        own_row("TRDIR", "ZTEST_PROG", "000000"),
        own_row("MARA", "ZOTHER", "010203"),
    ]))));
    let mut fake = factories(Some(Ok(api.clone())), library());
    let exit = command(
        &[
            "unlock",
            "--name",
            "ztest",
            "--simulate",
            "--plan",
            plan_arg,
            "--conn",
            "SIM_100",
        ],
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 0);
    assert_eq!(
        exit.stdout,
        format!(
            "TRDIR ZTEST_PROG mode X since 2026-12-25 00:00:00\nplan -> {}",
            path.display()
        )
    );
    assert_eq!(exit.stderr, WARNING);
    let loaded = UnlockPlan::load(&path, "SIM_100", "ztest").unwrap();
    assert_eq!(loaded.rows.len(), 1);
    assert_eq!(loaded.rows[0].gname, "TRDIR");
    assert_eq!(
        (
            fake.adt_calls,
            fake.rfc_calls,
            fake.library_calls,
            fake.function_calls
        ),
        (0, 0, 1, 1)
    );

    let path_b = directory.path().join("unlock-unsafe.json");
    let plan_arg_b = path_b.to_str().unwrap();
    let api = Rc::new(RefCell::new(FakeApi::new(reply(vec![
        own_row("ZCTRL", "ZTEST\u{7}", "000000"),
        own_row("TRDIR", "ZTEST_PROG", "000000"),
    ]))));
    let mut fake = factories(Some(Ok(api.clone())), library());
    let exit = command(
        &[
            "unlock",
            "--name",
            "ztest",
            "--simulate",
            "--plan",
            plan_arg_b,
            "--conn",
            "SIM_100",
        ],
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 1);
    assert_eq!(
        exit.stdout,
        format!(
            "TRDIR ZTEST_PROG mode X since 2026-12-25 00:00:00\nplan -> {}",
            path_b.display()
        )
    );
    assert_eq!(
        exit.stderr,
        format!("ERROR: row ZCTRL ZTEST?: GARG is not a safe literal\n{WARNING}")
    );
    let loaded = UnlockPlan::load(&path_b, "SIM_100", "ztest").unwrap();
    assert_eq!(loaded.rows.len(), 1);
    assert_eq!(loaded.rows[0].gname, "TRDIR");
    assert_eq!(
        (
            fake.adt_calls,
            fake.rfc_calls,
            fake.library_calls,
            fake.function_calls
        ),
        (0, 0, 1, 1)
    );

    let path_c = directory.path().join("unlock-failed.json");
    let plan_arg_c = path_c.to_str().unwrap();
    let error = TransportError::Authorization("bad password".to_owned());
    let mut fake = factories(Some(Err(error.clone())), library());
    let exit = command(
        &[
            "unlock",
            "--name",
            "ztest",
            "--simulate",
            "--plan",
            plan_arg_c,
            "--conn",
            "SIM_100",
        ],
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 1);
    assert_eq!(exit.stdout, "");
    assert_eq!(exit.stderr, format!("ERROR: {error}"));
    assert!(!path_c.exists());
    assert_eq!(
        (
            fake.adt_calls,
            fake.rfc_calls,
            fake.library_calls,
            fake.function_calls
        ),
        (0, 0, 1, 1)
    );
}

#[test]
fn unlock_is_refused_before_any_connection_without_rfc_or_with_run_off() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("unlock.json");
    let plan_arg = path.to_str().unwrap();
    let api = Rc::new(RefCell::new(FakeApi::new(reply(Vec::new()))));
    let cases: [(&[&str], &str); 4] = [
        (
            &["--name", "ztest", "--simulate", "--conn", "NORFC_100"],
            "STOP: unlock needs an RFC connection; connection NORFC_100 has none",
        ),
        (
            &["--name", "ztest", "--simulate", "--conn", "DEV_100"],
            "STOP: run is off for DEV_100 (policy run)",
        ),
        (
            &["--name", "ztest", "--conn", "SIM_100"],
            "STOP: unlock can only be simulated so far",
        ),
        (
            &["--name", " ", "--simulate", "--conn", "SIM_100"],
            "STOP: unlock needs a non-blank name; it would plan every own lock",
        ),
    ];

    for (args, expected) in cases {
        let mut fake = factories(Some(Ok(api.clone())), library());
        let mut full = vec!["unlock"];
        full.extend_from_slice(args);
        full.extend(["--plan", plan_arg]);
        let exit = command(&full, directory.path(), &mut fake);

        assert_eq!(exit.code, 2, "{args:?}");
        assert_eq!(exit.stdout, "", "{args:?}");
        assert_eq!(exit.stderr, expected, "{args:?}");
        assert_eq!(
            (
                fake.adt_calls,
                fake.rfc_calls,
                fake.library_calls,
                fake.function_calls
            ),
            (0, 0, 0, 0),
            "{args:?}"
        );
        assert!(!path.exists(), "{args:?}");
    }

    let mut fake = factories(
        Some(Ok(api.clone())),
        Err("libsapnwrfc.so not found".to_owned()),
    );
    let exit = command(
        &[
            "unlock",
            "--name",
            "ztest",
            "--simulate",
            "--plan",
            plan_arg,
            "--conn",
            "SIM_100",
        ],
        directory.path(),
        &mut fake,
    );

    assert_eq!(exit.code, 2);
    assert_eq!(exit.stdout, "");
    assert_eq!(
        exit.stderr,
        "STOP: unlock needs the SAP RFC library: libsapnwrfc.so not found"
    );
    assert_eq!(
        (
            fake.adt_calls,
            fake.rfc_calls,
            fake.library_calls,
            fake.function_calls
        ),
        (0, 0, 1, 0)
    );
    assert!(!path.exists());
}
