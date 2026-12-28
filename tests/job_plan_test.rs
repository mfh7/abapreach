//! The arguments and the plan file of a job submit.

use abapreach::operation::job::{JobPlan, job_step};
use abapreach::operation::run_plan::{plan_changed_text, plan_mismatch_text};

#[test]
fn a_job_step_takes_the_run_rules_for_name_variant_and_params() {
    let params = ["p_b=two".to_owned(), "P_A=one".to_owned()];
    let step = job_step("zreport", None, &params, None, false).unwrap();

    assert_eq!(step.program, "ZREPORT");
    assert_eq!(
        step.params,
        [
            ("P_A".to_owned(), "one".to_owned()),
            ("P_B".to_owned(), "two".to_owned())
        ]
    );
    let with_variant = job_step("zreport", Some("sap&test"), &[], None, false).unwrap();

    assert_eq!(with_variant.variant.as_deref(), Some("SAP&TEST"));
    let scope = job_step("rsparam", None, &[], None, false).unwrap_err();

    assert!(scope.contains("outside the Z/Y scope"), "{scope}");
    assert!(job_step("rsparam", None, &[], None, true).is_ok());
    let conflict = job_step("zreport", Some("v"), &["A=1".to_owned()], None, true).unwrap_err();

    assert_eq!(conflict, "--variant and --param cannot be combined");
}

#[test]
fn the_job_name_defaults_to_the_report_and_holds_at_most_32_characters() {
    let report = format!("Z{}", "A".repeat(32));
    let step = job_step(&report, None, &[], None, false).unwrap();

    assert_eq!(step.jobname, report[..32]);
    assert_eq!(step.jobname.len(), 32);

    let long = "J".repeat(33);
    let refused = job_step("zreport", None, &[], Some(&long), false).unwrap_err();

    assert_eq!(refused, "job name must be 1-32 printable ASCII characters");
    let kept = job_step("zreport", None, &[], Some("  MyJob  "), false).unwrap();

    assert_eq!(kept.jobname, "MyJob");
}

#[test]
fn a_saved_plan_loads_and_names_the_first_changed_field() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("plan.json");
    let plan = JobPlan {
        version: 1,
        conn: "DEV_100".to_owned(),
        client: "100".to_owned(),
        backend: "rfc".to_owned(),
        name: "ZREPORT".to_owned(),
        hash: "abc".to_owned(),
        jobname: "MYJOB".to_owned(),
        variant: None,
        params: vec![("P_A".to_owned(), "1".to_owned())],
    };

    plan.save(&path).unwrap();
    assert_eq!(JobPlan::load(&path).unwrap(), plan);
    assert_eq!(plan.argument_mismatch(&plan), None);

    let mut other_hash = plan.clone();

    other_hash.hash = "changed".to_owned();
    assert_eq!(plan.argument_mismatch(&other_hash), None);
    assert_eq!(plan.source_mismatch(&plan.hash), None);
    assert_eq!(
        plan.source_mismatch("changed"),
        Some(plan_changed_text("source hash"))
    );

    let changes = [
        (
            "conn",
            JobPlan {
                conn: "DEV_200".to_owned(),
                ..plan.clone()
            },
        ),
        (
            "client",
            JobPlan {
                client: "200".to_owned(),
                ..plan.clone()
            },
        ),
        (
            "backend",
            JobPlan {
                backend: "adt".to_owned(),
                ..plan.clone()
            },
        ),
        (
            "name",
            JobPlan {
                name: "ZOTHER".to_owned(),
                ..plan.clone()
            },
        ),
        (
            "jobname",
            JobPlan {
                jobname: "OTHER".to_owned(),
                ..plan.clone()
            },
        ),
        (
            "variant",
            JobPlan {
                variant: Some("V".to_owned()),
                ..plan.clone()
            },
        ),
        (
            "params",
            JobPlan {
                params: Vec::new(),
                ..plan.clone()
            },
        ),
    ];

    for (field, expected) in changes {
        let text = plan.argument_mismatch(&expected).unwrap();

        assert!(text.contains(&format!("({field})")), "{text}");
        assert!(text.contains("simulate again"), "{text}");
    }

    let both = JobPlan {
        conn: "DEV_200".to_owned(),
        client: "200".to_owned(),
        ..plan.clone()
    };

    assert_eq!(
        plan.argument_mismatch(&both),
        Some(plan_mismatch_text("conn"))
    );

    let text = std::fs::read_to_string(&path).unwrap();

    std::fs::write(&path, text.replace("\"version\": 1", "\"version\": 2")).unwrap();
    let refused = JobPlan::load(&path).unwrap_err();

    assert!(refused.contains("version 2"), "{refused}");
    assert!(refused.contains("simulate again"), "{refused}");
    std::fs::write(&path, "not json").unwrap();
    assert!(
        JobPlan::load(&path)
            .unwrap_err()
            .starts_with("plan file cannot be read")
    );
}
