//! The `locks` operation on the typed function layer: the `ENQUEUE_READ` call, the rows, the
//! name filter and the line text, against a fake that records the call.

use abapreach::operation::locks::{ENQUEUE_READ, LockEntry, list};
use abapreach::transport::TransportError;
use abapreach::transport::rfc::{
    FunctionApi, FunctionCall, FunctionInfo, FunctionResult, TypedCall, TypedResult, TypedValue,
};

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
