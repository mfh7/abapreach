//! The runner fake answers an `MSAG` run: a payload from `encode_msag` travels through the runner
//! cycle, the fake frames the message lines for the nonce of the posted class source, and the
//! protocol parser reads them back. No SAP.

mod common;

use abapreach::backend::BackendKind;
use abapreach::operation::deploy::CancelFlag;
use abapreach::operation::payload::{MsagMessage, MsagRequest, encode_msag};
use abapreach::operation::runner::{
    ClassScope, CycleExtras, CycleInput, PostRoute, RunnerEnd, run_cycle_in,
};
use abapreach::operation::runner_reconcile::settle;
use abapreach::operation::runner_template::{MSAG_TEMPLATE, OutType, generate};
use abapreach::runner_protocol::{Nonce, Parsed, RunMode, RunStatus, parse_post_reply};
use common::runner_fake::{World, http_session, msag_reply_with, new_sap};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

const NONCE: &str = "0123456789ABCDEF0123456789ABCDEF";
const PREFIX: &str = "YTEST_ABAPREACH_RUN_";

fn cycle_input<'a>(build: &'a dyn Fn(&str, OutType) -> Result<String, String>) -> CycleInput<'a> {
    CycleInput {
        operation: "deploy MSAG",
        sid: "DEV",
        client: "100",
        conn: "dev",
        prefix: PREFIX,
        user: "DEVUSER",
        language: "EN",
        backend: BackendKind::AdtHttp,
        rfc_available: true,
        build,
    }
}

#[test]
fn msag_runner_fake_runs_an_msag_payload_through_the_cycle() {
    let now = Rc::new(Cell::new(Duration::ZERO));
    let sap = new_sap(true, &now, Box::new(|_| World::default()));
    let messages = [
        MsagMessage {
            number: "001",
            text: "First",
        },
        MsagMessage {
            number: "002",
            text: "Second",
        },
    ];
    let request = MsagRequest {
        nonce: NONCE,
        user: "DEVUSER",
        expires: "20261120103045",
        name: "ZMSG",
        language: "E",
        package: "ZPKG",
        tr: Some("ZREQ"),
        messages: &messages,
    };
    let payload = encode_msag(&request).expect("encoded");
    let lines = ["001 done".to_owned(), "002 done".to_owned()];

    sap.borrow_mut().reply_with = Some(msag_reply_with(&lines, "ACTIVE"));

    let build = |name: &str, _: OutType| generate(&MSAG_TEMPLATE, name, &payload);
    let input = cycle_input(&build);
    let mut scope = ClassScope::default();
    let cancel = CancelFlag::new();
    let mut open = || http_session(&sap);
    let mut run = run_cycle_in(
        &mut scope,
        &input,
        &mut open,
        PostRoute::Cycle,
        &cancel,
        &CycleExtras::default(),
    );
    let nonce = Nonce::parse(NONCE).expect("nonce");

    assert_eq!(settle(&mut run, &nonce, RunMode::Msag), None);

    let RunnerEnd::Posted(response) = &run.end else {
        panic!("expected a posted run, got {:?}", run.end);
    };
    assert_eq!(response.status, 200);

    let body = String::from_utf8_lossy(&response.body);
    let Parsed::Complete(report) = parse_post_reply(&nonce, RunMode::Msag, response.status, &body)
    else {
        panic!("expected a complete report");
    };

    assert_eq!(
        (report.mode, report.status),
        (RunMode::Msag, RunStatus::Active)
    );
    let read: Vec<&str> = report.lines.iter().map(|line| line.as_str()).collect();
    assert_eq!(read, ["001 done", "002 done"]);

    let closed = scope.close(&input, &mut open, &cancel);
    assert!(closed.leftover.is_none(), "{:?}", closed.leftover);
    assert!(sap.borrow().classes.is_empty());
}
