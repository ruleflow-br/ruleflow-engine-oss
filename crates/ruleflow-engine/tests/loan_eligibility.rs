//! End-to-end test over the `loan_eligibility` fixture project.
//!
//! Exercises the full pipeline through the public façade: parse → validate →
//! simulate → run embedded tests. Because the engine is pure Rust with no IO,
//! clock or randomness, the results here are exactly what the WASM build
//! produces in the browser — this fixture is the cross-target parity corpus.

use std::collections::BTreeMap;

use ruleflow_engine::{
    run_decision_tests, simulate, validate_project, Decision, RuleFlowProject, Value,
};

fn load_project() -> RuleFlowProject {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/loan_eligibility.json"
    );
    let raw = std::fs::read_to_string(path).expect("read fixture file");
    serde_json::from_str(&raw).expect("parse fixture project")
}

fn loan_decision() -> Decision {
    load_project()
        .decisions
        .into_iter()
        .find(|d| d.id == "loan_eligibility")
        .expect("decision present")
}

fn inputs(pairs: &[(&str, Value)]) -> BTreeMap<String, Value> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
}

#[test]
fn fixture_validates_clean() {
    let project = load_project();
    let report = validate_project(&project);
    assert!(report.is_ok(), "validation errors: {:?}", report.errors);
}

#[test]
fn embedded_tests_all_pass() {
    let report = run_decision_tests(&loan_decision());
    assert!(
        report.passed(),
        "failing cases: {:?}",
        report
            .cases
            .iter()
            .filter(|c| !c.passed)
            .collect::<Vec<_>>()
    );
    assert_eq!(report.cases.len(), 4);
}

#[test]
fn simulation_produces_expected_trace_reasons() {
    let decision = loan_decision();
    let result = simulate(
        &decision,
        &inputs(&[
            ("credit_score", Value::from(780i64)),
            ("income", Value::from(80000i64)),
            ("age", Value::from(40i64)),
        ]),
    )
    .expect("simulation succeeds");

    assert_eq!(result.outputs.get("risk_tier"), Some(&Value::from("LOW")));
    assert_eq!(result.outputs.get("approved"), Some(&Value::Bool(true)));
    assert_eq!(
        result.outputs.get("credit_limit"),
        Some(&Value::from(24000i64))
    );

    // The trace explains each step with a reason code.
    let reasons: Vec<&str> = result.trace.iter().map(|t| t.reason.as_str()).collect();
    assert_eq!(reasons[0], "RULE_MATCH:r1");
    assert_eq!(reasons[2], "SWITCH:case[0]");
    assert_eq!(reasons[3], "OUTPUT");
}

#[test]
fn determinism_repeated_runs_match() {
    let decision = loan_decision();
    let i = inputs(&[
        ("credit_score", Value::from(700i64)),
        ("income", Value::from(40000i64)),
        ("age", Value::from(30i64)),
    ]);
    let a = simulate(&decision, &i).unwrap();
    let b = simulate(&decision, &i).unwrap();
    assert_eq!(a, b);
}
