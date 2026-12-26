//! Regression coverage for the live workflow observer.
use ruleflow_engine::{simulate_workflow_json, simulate_workflow_json_observed, WorkflowEvent};
use serde_json::{json, Value};

const WORKFLOW: &str = r#"{
  "id":"demo","start":"parallel","steps":[
    {"type":"parallel","id":"parallel","next":"done","branches":[
      {"start":"task","steps":[{"type":"service_task","id":"task","action":"mock","next":"end"},{"type":"end","id":"end"}]},
      {"start":"task","steps":[{"type":"service_task","id":"task","action":"mock","next":"end"},{"type":"end","id":"end"}]}
    ]},
    {"type":"end","id":"done"}
  ]
}"#;

#[test]
fn observed_trace_matches_legacy_and_distinguishes_branches() {
    let mut events = Vec::new();
    let result = simulate_workflow_json_observed(WORKFLOW, "[]", "{}", "{}", &mut |event| {
        events.push(event.clone());
    })
    .expect("observed simulation");
    let legacy = simulate_workflow_json(WORKFLOW, "[]", "{}", "{}").expect("legacy simulation");
    assert_eq!(result, legacy);
    let result: Value = serde_json::from_str(&result).unwrap();
    let recorded: Vec<Value> = events
        .iter()
        .filter_map(|event| match event {
            WorkflowEvent::StepTrace { trace, .. } => Some(json!(trace)),
            _ => None,
        })
        .collect();
    assert_eq!(json!(recorded), result["steps"]);
    let starts: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            WorkflowEvent::StepStarted { scope, step_id, .. } if step_id == "task" => {
                Some(scope[0].clone())
            }
            _ => None,
        })
        .collect();
    assert_eq!(starts.len(), 2);
    assert_eq!(starts[0].parallel_step, "parallel");
    assert_eq!(starts[0].branch_index, 0);
    assert_eq!(starts[1].branch_index, 1);
}

#[test]
fn observer_retains_records_before_uncaught_error() {
    let mut events = Vec::new();
    let result = simulate_workflow_json_observed(
        WORKFLOW,
        "[]",
        "{}",
        r#"{"task":{"fail":"MockError"}}"#,
        &mut |event| events.push(event.clone()),
    );
    assert!(result.is_err());
    assert!(events.iter().any(|event| matches!(
        event,
        WorkflowEvent::StepTrace { trace, scope }
            if trace.reason == "PARALLEL[0]:FAILED:MockError" && scope[0].branch_index == 0
    )));
}
