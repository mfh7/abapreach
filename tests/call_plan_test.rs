//! `operation::call::CallPlan` and the CLI gate of `call`: the plan file round trip, its error
//! texts, the argument and source-hash comparisons, and the gate texts. No transport, no disk
//! beyond a temporary plan file.
use abapreach::operation::call::CallPlan;
use abapreach::operation::run_plan::{
    cli_gate, cli_gate_for, plan_changed_text, plan_mismatch_text,
};
use abapreach::policy::{Policies, RunPolicy};
use std::fs;
use std::path::{Path, PathBuf};

fn temp_dir(name: &str) -> PathBuf {
    let directory =
        std::env::temp_dir().join(format!("abapreach-call-plan-{}-{name}", std::process::id()));

    let _ = fs::remove_dir_all(&directory);
    fs::create_dir_all(&directory).unwrap();

    directory
}

fn plan() -> CallPlan {
    CallPlan {
        version: 1,
        conn: "DEV_100".to_owned(),
        client: "100".to_owned(),
        backend: "rfc".to_owned(),
        kind: "FUNC".to_owned(),
        name: "Z_FUNC".to_owned(),
        hash: "hash-a".to_owned(),
        args_sha256: None,
    }
}

fn mismatch(plan: &CallPlan, change: impl Fn(&mut CallPlan)) -> Option<String> {
    let mut other = plan.clone();

    change(&mut other);

    plan.argument_mismatch(&other)
}

#[test]
fn a_call_plan_file_that_is_unreadable_or_of_another_version_is_an_error() {
    let directory = temp_dir("unreadable");
    let path = directory.join("plan.json");

    plan().save(&path).unwrap();

    let text = fs::read_to_string(&path).unwrap();

    fs::write(&path, text.replace("\"version\": 1", "\"version\": 2")).unwrap();
    assert!(CallPlan::load(&path).unwrap_err().contains("version 2"));

    fs::write(&path, "not json").unwrap();
    assert!(
        CallPlan::load(&path)
            .unwrap_err()
            .starts_with("plan file cannot be read")
    );
    assert!(
        CallPlan::load(&directory.join("missing.json"))
            .unwrap_err()
            .starts_with("plan file cannot be read")
    );

    fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn a_saved_call_plan_that_differs_names_the_field() {
    let directory = temp_dir("differs");
    let path = directory.join("plan.json");
    let plan = plan();

    plan.save(&path).unwrap();
    assert_eq!(CallPlan::load(&path).unwrap(), plan);
    assert!(!fs::read_to_string(&path).unwrap().contains("args_sha256"));

    let mut replaced = plan.clone();
    replaced.args_sha256 = Some("args-hash".to_owned());
    replaced.hash = "hash-b".to_owned();
    replaced.save(&path).unwrap();
    assert_eq!(CallPlan::load(&path).unwrap(), replaced);
    assert!(fs::read_to_string(&path).unwrap().contains("args_sha256"));

    for (field, change) in [
        (
            "conn",
            &(|plan: &mut CallPlan| plan.conn = "DEV_200".to_owned()) as &dyn Fn(&mut CallPlan),
        ),
        ("client", &|plan: &mut CallPlan| {
            plan.client = "200".to_owned()
        }),
        ("backend", &|plan: &mut CallPlan| {
            plan.backend = "adt".to_owned()
        }),
        ("kind", &|plan: &mut CallPlan| plan.kind = "PROG".to_owned()),
        ("name", &|plan: &mut CallPlan| {
            plan.name = "Z_OTHER".to_owned()
        }),
        ("args_sha256", &|plan: &mut CallPlan| {
            plan.args_sha256 = Some("other".to_owned())
        }),
    ] {
        assert_eq!(mismatch(&plan, change), Some(plan_mismatch_text(field)));
    }

    // The source hash is not an argument field; it is compared on its own.
    assert_eq!(
        mismatch(&plan, |plan| plan.hash = "hash-b".to_owned()),
        None
    );
    assert_eq!(
        plan.source_mismatch("hash-b"),
        Some(plan_changed_text("source hash"))
    );
    assert_eq!(plan.source_mismatch("hash-a"), None);

    fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn an_unwritable_call_plan_file_is_an_error() {
    let directory = temp_dir("unwritable");
    let path = directory.join("missing").join("plan.json");

    let error = plan().save(&path).unwrap_err();

    assert!(error.starts_with("plan file cannot be written"), "{error}");

    fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn the_gate_of_call_names_call_and_the_texts_of_run_stay() {
    let file = Path::new("plan.json");
    let policies = |run| Policies {
        run,
        ..Policies::default()
    };

    // call with run: plan.
    assert!(
        cli_gate_for(
            "call",
            &policies(RunPolicy::Plan),
            "DEV_100",
            true,
            Some(file)
        )
        .is_ok()
    );
    assert!(
        cli_gate_for(
            "call",
            &policies(RunPolicy::Plan),
            "DEV_100",
            false,
            Some(file)
        )
        .is_ok()
    );
    assert_eq!(
        cli_gate_for("call", &policies(RunPolicy::Plan), "DEV_100", false, None).unwrap_err(),
        "call needs --plan <FILE> from call --simulate for DEV_100 (policy run is plan)"
    );
    assert_eq!(
        cli_gate_for("call", &policies(RunPolicy::Plan), "DEV_100", true, None).unwrap_err(),
        "--simulate needs --plan <FILE> to write the plan for DEV_100 (policy run is plan)"
    );

    // call with run: direct and run: off.
    assert!(cli_gate_for("call", &policies(RunPolicy::Direct), "DEV_100", true, None).is_ok());
    assert!(cli_gate_for("call", &policies(RunPolicy::Direct), "DEV_100", false, None).is_ok());
    assert_eq!(
        cli_gate_for(
            "call",
            &policies(RunPolicy::Off),
            "DEV_100",
            false,
            Some(file)
        )
        .unwrap_err(),
        "run is off for DEV_100 (policy run)"
    );

    // The texts of run stay byte for byte.
    assert_eq!(
        cli_gate(&policies(RunPolicy::Plan), "DEV_100", false, None).unwrap_err(),
        "run needs --plan <FILE> from run --simulate for DEV_100 (policy run is plan)"
    );
    assert_eq!(
        cli_gate(&policies(RunPolicy::Plan), "DEV_100", true, None).unwrap_err(),
        "--simulate needs --plan <FILE> to write the plan for DEV_100 (policy run is plan)"
    );
    assert_eq!(
        cli_gate(&policies(RunPolicy::Off), "DEV_100", false, None).unwrap_err(),
        "run is off for DEV_100 (policy run)"
    );
    assert!(cli_gate(&policies(RunPolicy::Direct), "DEV_100", false, None).is_ok());
}
