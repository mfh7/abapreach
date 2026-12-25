//! Live-only check of the typed call layer: describe `DD_DOMA_GET` and call it once on S4D client
//! 100, printing the described parameters and the outputs so two runs can be compared. It is
//! ignored, so `cargo test` never contacts SAP.
//!
//! Run by hand with the connection and config file set, for example:
//! `ABAPREACH_LIVE_CONN=S4D_100 ABAP_CONNECTIONS=/path/connections.json
//!  cargo test --test rfc_ext_live_test -- --ignored --nocapture`

use abapreach::config::{Config, ConfigPaths};
use abapreach::operation::deploy::CancelFlag;
use abapreach::transport::rfc::{TypedCall, TypedResult, TypedValue};
use abapreach::{Factories, RealFactories};
use std::collections::BTreeMap;

#[test]
#[ignore = "live only: contacts a real SAP system"]
fn describe_and_call_dd_doma_get_on_s4d_client_100() {
    let env: BTreeMap<String, String> = std::env::vars().collect();
    let connection_id = env
        .get("ABAPREACH_LIVE_CONN")
        .cloned()
        .unwrap_or_else(|| panic!("ABAPREACH_LIVE_CONN is not set"));
    let config = Config::load(ConfigPaths::from_env(&env).expect("paths"), &env).expect("config");
    let connection = config.resolve(&connection_id, &env).expect("connection");

    assert_eq!(connection.system_id, "S4D", "system");
    assert_eq!(connection.client, "100", "client");

    let mut factories = RealFactories::new(CancelFlag::new());
    let mut api = factories.function_api(&connection).expect("function api");
    let description = api
        .describe_function_types("DD_DOMA_GET")
        .expect("describe DD_DOMA_GET")
        .expect("DD_DOMA_GET exists");

    for parameter in &description.parameters {
        println!("{parameter:?}");
    }

    let call = TypedCall {
        function: "DD_DOMA_GET".to_owned(),
        inputs: vec![
            (
                "DOMAIN_NAME".to_owned(),
                TypedValue::Text("XFELD".to_owned()),
            ),
            (
                "GET_STATE".to_owned(),
                TypedValue::Structure(vec![
                    ("DOMA".to_owned(), TypedValue::Text("A".to_owned())),
                    ("LANGU".to_owned(), TypedValue::Text("E".to_owned())),
                    ("WITHTEXT".to_owned(), TypedValue::Text("X".to_owned())),
                ]),
            ),
        ],
        outputs: vec![
            "DD01V_WA_A".to_owned(),
            "DD07V_TAB_A".to_owned(),
            "GOT_STATE".to_owned(),
        ],
    };
    let result = api.call_function_typed(&call).expect("DD_DOMA_GET call");

    for (name, value) in &result.outputs {
        println!("{name} = {value:?}");
    }

    let dd01v = output(&result, "DD01V_WA_A");
    let TypedValue::Structure(fields) = dd01v else {
        panic!("DD01V_WA_A is not a structure: {dd01v:?}");
    };
    let domname = fields
        .iter()
        .find(|(name, _)| name == "DOMNAME")
        .unwrap_or_else(|| panic!("DD01V_WA_A has no DOMNAME"));

    assert_eq!(domname.1, TypedValue::Text("XFELD".to_owned()));

    let dd07v = output(&result, "DD07V_TAB_A");
    let TypedValue::Table(rows) = dd07v else {
        panic!("DD07V_TAB_A is not a table: {dd07v:?}");
    };

    assert!(!rows.is_empty(), "DD07V_TAB_A returned no rows");
}

fn output<'a>(result: &'a TypedResult, name: &str) -> &'a TypedValue {
    result
        .outputs
        .iter()
        .find(|(output, _)| output == name)
        .map(|(_, value)| value)
        .unwrap_or_else(|| panic!("the reply has no output {name}"))
}
