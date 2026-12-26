//! End-to-end test over the `loan_workflow` fixture: a project containing a
//! decision and a workflow that calls it, validated and compiled to ASL.

use ruleflow_engine::{compile_to_asl, validate_project, RuleFlowProject};

fn load_project() -> RuleFlowProject {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/loan_workflow.json"
    );
    let raw = std::fs::read_to_string(path).expect("read fixture file");
    serde_json::from_str(&raw).expect("parse fixture project")
}

#[test]
fn fixture_validates_clean() {
    let report = validate_project(&load_project());
    assert!(report.is_ok(), "validation errors: {:?}", report.errors);
}

#[test]
fn workflow_compiles_to_step_functions() {
    let project = load_project();
    let wf = &project.workflows[0];
    let asl = compile_to_asl(wf).expect("compiles");

    assert_eq!(asl["StartAt"], "score");
    // Decision task calls the engine.
    assert_eq!(asl["States"]["score"]["Type"], "Task");
    assert_eq!(
        asl["States"]["score"]["Parameters"]["decision"],
        "loan_eligibility"
    );
    assert_eq!(asl["States"]["score"]["Next"], "gate");
    // Gateway becomes a Choice with a Default.
    assert_eq!(asl["States"]["gate"]["Type"], "Choice");
    assert_eq!(asl["States"]["gate"]["Default"], "manual_review");
    assert_eq!(
        asl["States"]["gate"]["Choices"][0]["Variable"],
        "$.approved"
    );
    assert_eq!(asl["States"]["gate"]["Choices"][0]["BooleanEquals"], true);
    // Human task uses the task-token integration.
    assert_eq!(asl["States"]["manual_review"]["Type"], "Task");
    assert!(asl["States"]["manual_review"]["Parameters"]["TaskToken.$"].is_string());
    // Terminal state.
    assert_eq!(asl["States"]["done"]["Type"], "Succeed");
}

#[test]
fn json_facade_compiles_workflow() {
    let project = load_project();
    let wf_json = serde_json::to_string(&project.workflows[0]).unwrap();
    let asl_json = ruleflow_engine::compile_workflow_json(&wf_json).expect("compiles via facade");
    assert!(asl_json.contains("\"StartAt\": \"score\""));
}

#[test]
fn validation_flags_unknown_decision_reference() {
    let mut project = load_project();
    if let ruleflow_engine::model::Step::DecisionTask(d) = &mut project.workflows[0].steps[0] {
        d.decision = "does_not_exist".into();
    }
    let report = validate_project(&project);
    assert!(report
        .errors
        .iter()
        .any(|e| e.code == "UNKNOWN_DECISION_REF"));
}
