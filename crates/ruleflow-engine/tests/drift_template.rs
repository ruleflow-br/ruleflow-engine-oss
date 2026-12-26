//! The `drift-check` template (RFC 0012): the `drift-classification` decision
//! and the workflow that feeds it. Tenants install both from the template and
//! may fork the decision in the Studio, so the shipped version must validate,
//! pass its own tests and compile.

use ruleflow_engine::{
    compile_to_asl, run_decision_tests, simulate_decision_batch_json, validate_project, BatchItem,
    RuleFlowProject,
};

const TEMPLATE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../templates/drift-check/project.json"
);

fn load() -> RuleFlowProject {
    let raw = std::fs::read_to_string(TEMPLATE).expect("read template");
    serde_json::from_str(&raw).expect("parse template")
}

#[test]
fn template_validates_clean() {
    let report = validate_project(&load());
    assert!(report.is_ok(), "validation errors: {:?}", report.errors);
}

#[test]
fn classification_passes_its_tests() {
    let project = load();
    let decision = project
        .decisions
        .iter()
        .find(|d| d.id == "drift-classification")
        .expect("decision present");
    let report = run_decision_tests(decision);
    let failed: Vec<_> = report.cases.iter().filter(|c| !c.passed).collect();
    assert!(failed.is_empty(), "failing cases: {failed:?}");
    assert!(report.cases.len() >= 9);
}

#[test]
fn classification_runs_in_batch() {
    let project = load();
    let decision = project
        .decisions
        .iter()
        .find(|d| d.id == "drift-classification")
        .unwrap();
    let decision_json = serde_json::to_string(decision).unwrap();
    let rows = serde_json::json!([
        {"kind": "gcp.run.service", "in_model": false, "in_cloud": true, "model_technology": null,
         "observed_technology": "Cloud Run", "has_active_deploy": null, "object_status": null},
        {"kind": "github.repo", "in_model": false, "in_cloud": true, "model_technology": null,
         "observed_technology": "Go", "has_active_deploy": false, "object_status": null}
    ]);
    let out = simulate_decision_batch_json(&decision_json, &rows.to_string()).unwrap();
    let rules: Vec<String> = out
        .iter()
        .map(|item| match item {
            BatchItem::Ok(r) => r.outputs["rule"].to_json().as_str().unwrap().to_string(),
            BatchItem::Err { error } => panic!("row failed: {error}"),
        })
        .collect();
    assert_eq!(rules, ["not_modeled", "ok"]);
}

#[test]
fn workflow_compiles_and_always_alerts() {
    let project = load();
    let wf = project
        .workflows
        .iter()
        .find(|w| w.id == "drift-check")
        .expect("workflow present");
    let asl = compile_to_asl(wf).expect("compiles");
    assert_eq!(asl["StartAt"], "intent_fetch");
    assert_eq!(asl["States"]["observe"]["Type"], "Parallel");
    assert_eq!(asl["States"]["observe"]["Next"], "evaluate");
    // The alert step always runs: with zero findings it closes the issues of
    // drift that was fixed.
    assert_eq!(asl["States"]["evaluate"]["Next"], "alert");
    assert_eq!(asl["States"]["alert"]["Next"], "done");
    // The released decision reaches the connector: the control plane inlines it.
    assert_eq!(
        asl["States"]["evaluate"]["Parameters"]["decision"],
        "drift-classification"
    );
    assert!(asl["States"]["intent_fetch"].get("Parameters").is_none());
}

#[test]
fn service_task_decision_must_exist() {
    let mut project = load();
    project.decisions.clear();
    let report = validate_project(&project);
    assert!(
        report
            .errors
            .iter()
            .any(|e| e.code == "UNKNOWN_DECISION_REF" && e.message.contains("service task")),
        "errors: {:?}",
        report.errors
    );
}
