//! RuleFlow engine — the stable public façade over the model, expression,
//! decision and validation crates.
//!
//! This is the single API consumed by the WASM bindings (browser) and by the
//! backend runtime. Keeping the surface here small and stable is what lets the
//! same logic run in both places with identical results, avoiding any
//! re-implementation of rule semantics outside Rust.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

// Re-exports forming the public API surface.
pub use ruleflow_decision::{simulate, NodeTrace, SimError, TraceResult};
pub use ruleflow_diff::{diff_projects, ChangeKind, ProjectDiff};
pub use ruleflow_model::{self as model, Decision, RuleFlowProject, Workflow, MODEL_VERSION};
pub use ruleflow_validate::{validate_project, ValidationError, ValidationReport};
pub use ruleflow_value::{RuleFlowDate, Value, ValueError};
pub use ruleflow_workflow::{
    compile_to_asl, simulate_workflow, simulate_workflow_debug, simulate_workflow_observed,
    simulate_workflow_with_mocks, CompileError, TaskMock, WfSimError, WfStepTrace,
    WorkflowDebugError, WorkflowDebugEvent, WorkflowEvent, WorkflowScope, WorkflowTrace,
};

/// Result of running a decision's embedded test cases.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TestReport {
    pub cases: Vec<TestOutcome>,
}

impl TestReport {
    pub fn passed(&self) -> bool {
        self.cases.iter().all(|c| c.passed)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TestOutcome {
    pub name: String,
    pub passed: bool,
    pub expected: BTreeMap<String, Value>,
    #[serde(default)]
    pub actual: BTreeMap<String, Value>,
    /// Set when the decision failed to evaluate at all.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Quick syntax check for an expression — for live editor feedback.
/// Returns the error message on failure.
pub fn check_expression(src: &str) -> Result<(), String> {
    ruleflow_expr::parse(src)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Run every embedded test case of a decision and report pass/fail.
///
/// A case passes when, for each expected output, the simulated output is
/// present and equal (numeric equality is type-aware, e.g. `1 == 1.0`).
pub fn run_decision_tests(decision: &Decision) -> TestReport {
    let cases = decision
        .tests
        .iter()
        .map(|tc| match simulate(decision, &tc.given) {
            Ok(result) => {
                let passed = tc.expect.iter().all(|(k, exp)| {
                    result
                        .outputs
                        .get(k)
                        .map(|act| exp.equals(act))
                        .unwrap_or(false)
                });
                TestOutcome {
                    name: tc.name.clone(),
                    passed,
                    expected: tc.expect.clone(),
                    actual: result.outputs,
                    error: None,
                }
            }
            Err(e) => TestOutcome {
                name: tc.name.clone(),
                passed: false,
                expected: tc.expect.clone(),
                actual: BTreeMap::new(),
                error: Some(e.to_string()),
            },
        })
        .collect();
    TestReport { cases }
}

// --- JSON convenience wrappers (consumed by the WASM bindings) -------------

/// Validate a project from its JSON form.
pub fn validate_project_json(project_json: &str) -> Result<ValidationReport, String> {
    let project: RuleFlowProject =
        serde_json::from_str(project_json).map_err(|e| format!("invalid project JSON: {e}"))?;
    Ok(validate_project(&project))
}

/// Simulate a decision (JSON) against inputs (JSON object).
pub fn simulate_decision_json(
    decision_json: &str,
    inputs_json: &str,
) -> Result<TraceResult, String> {
    let decision: Decision =
        serde_json::from_str(decision_json).map_err(|e| format!("invalid decision JSON: {e}"))?;
    let inputs: BTreeMap<String, Value> =
        serde_json::from_str(inputs_json).map_err(|e| format!("invalid inputs JSON: {e}"))?;
    simulate(&decision, &inputs).map_err(|e| e.to_string())
}

/// One input's result in a batch simulation: the trace result, or the error
/// for that input alone (a bad row never fails the batch).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum BatchItem {
    Ok(TraceResult),
    Err { error: String },
}

/// Simulate one decision (JSON) over many independent inputs (a JSON array of
/// input objects). The decision is parsed once; results keep the input order.
/// Used by connectors that classify many facts at once, e.g. architecture
/// drift (RFC 0012).
pub fn simulate_decision_batch_json(
    decision_json: &str,
    inputs_json: &str,
) -> Result<Vec<BatchItem>, String> {
    let decision: Decision =
        serde_json::from_str(decision_json).map_err(|e| format!("invalid decision JSON: {e}"))?;
    let rows: Vec<serde_json::Value> = serde_json::from_str(inputs_json)
        .map_err(|e| format!("invalid inputs JSON: expected an array of objects: {e}"))?;
    Ok(rows
        .into_iter()
        .enumerate()
        .map(
            |(i, row)| match serde_json::from_value::<BTreeMap<String, Value>>(row) {
                Ok(inputs) => match simulate(&decision, &inputs) {
                    Ok(r) => BatchItem::Ok(r),
                    Err(e) => BatchItem::Err {
                        error: e.to_string(),
                    },
                },
                Err(e) => BatchItem::Err {
                    error: format!("input {i}: invalid inputs: {e}"),
                },
            },
        )
        .collect())
}

/// Run a decision's (JSON) embedded tests.
pub fn run_decision_tests_json(decision_json: &str) -> Result<TestReport, String> {
    let decision: Decision =
        serde_json::from_str(decision_json).map_err(|e| format!("invalid decision JSON: {e}"))?;
    Ok(run_decision_tests(&decision))
}

/// Compile a workflow (JSON) to an AWS Step Functions (ASL) definition,
/// returned as pretty JSON.
pub fn compile_workflow_json(workflow_json: &str) -> Result<String, String> {
    let workflow: Workflow =
        serde_json::from_str(workflow_json).map_err(|e| format!("invalid workflow JSON: {e}"))?;
    let asl = compile_to_asl(&workflow).map_err(|e| e.to_string())?;
    serde_json::to_string_pretty(&asl).map_err(|e| e.to_string())
}

/// Semantic diff between two projects (JSON), e.g. two release snapshots.
pub fn diff_projects_json(from_json: &str, to_json: &str) -> Result<ProjectDiff, String> {
    ruleflow_diff::diff_projects_json(from_json, to_json)
}

/// Simulate a workflow (JSON) against a set of decisions (JSON array of
/// `Decision`) and an initial input state (JSON object).
///
/// Returns the full [`WorkflowTrace`] serialised as JSON, or an error string.
///
/// ```text
/// // decisions_json is a JSON *array* of Decision objects, e.g.:
/// // [{"id":"elig","inputs":[…],"outputs":[…],"nodes":[…]}]
/// ```
pub fn simulate_workflow_json(
    workflow_json: &str,
    decisions_json: &str,
    input_json: &str,
    mocks_json: &str,
) -> Result<String, String> {
    simulate_workflow_json_inner(workflow_json, decisions_json, input_json, mocks_json, None)
}

/// Simulate a workflow and deliver real start/trace events from the interpreter,
/// including nested scopes and trace entries emitted before an execution error.
pub fn simulate_workflow_json_observed(
    workflow_json: &str,
    decisions_json: &str,
    input_json: &str,
    mocks_json: &str,
    observer: &mut dyn FnMut(&WorkflowEvent),
) -> Result<String, String> {
    simulate_workflow_json_inner(
        workflow_json,
        decisions_json,
        input_json,
        mocks_json,
        Some(observer),
    )
}

fn simulate_workflow_json_inner(
    workflow_json: &str,
    decisions_json: &str,
    input_json: &str,
    mocks_json: &str,
    observer: Option<&mut dyn FnMut(&WorkflowEvent)>,
) -> Result<String, String> {
    let (workflow, decisions, input, mocks) =
        parse_workflow_inputs(workflow_json, decisions_json, input_json, mocks_json)?;
    let trace = match observer {
        Some(observer) => {
            simulate_workflow_observed(&workflow, &decisions, &input, &mocks, observer)
        }
        None => simulate_workflow_with_mocks(&workflow, &decisions, &input, &mocks),
    }
    .map_err(|e| e.to_string())?;
    serde_json::to_string(&trace).map_err(|e| e.to_string())
}

/// Asynchronous debugger façade. Each checkpoint can suspend execution and
/// includes a snapshot of the current (possibly nested) workflow state.
pub async fn simulate_workflow_json_debug<F, Fut>(
    workflow_json: &str,
    decisions_json: &str,
    input_json: &str,
    mocks_json: &str,
    observer: F,
) -> Result<String, String>
where
    F: FnMut(WorkflowDebugEvent) -> Fut,
    Fut: std::future::Future<Output = Result<(), WorkflowDebugError>>,
{
    let (workflow, decisions, input, mocks) =
        parse_workflow_inputs(workflow_json, decisions_json, input_json, mocks_json)?;
    let trace = simulate_workflow_debug(&workflow, &decisions, &input, &mocks, observer)
        .await
        .map_err(|e| e.to_string())?;
    serde_json::to_string(&trace).map_err(|e| e.to_string())
}

type WorkflowInputs = (
    Workflow,
    BTreeMap<String, Decision>,
    BTreeMap<String, Value>,
    BTreeMap<String, TaskMock>,
);

fn parse_workflow_inputs(
    workflow_json: &str,
    decisions_json: &str,
    input_json: &str,
    mocks_json: &str,
) -> Result<WorkflowInputs, String> {
    let workflow: Workflow =
        serde_json::from_str(workflow_json).map_err(|e| format!("invalid workflow JSON: {e}"))?;
    let decisions_vec: Vec<Decision> =
        serde_json::from_str(decisions_json).map_err(|e| format!("invalid decisions JSON: {e}"))?;
    let decisions: BTreeMap<String, Decision> = decisions_vec
        .into_iter()
        .map(|d| (d.id.clone(), d))
        .collect();
    let input: BTreeMap<String, Value> =
        serde_json::from_str(input_json).map_err(|e| format!("invalid input JSON: {e}"))?;
    let mocks: BTreeMap<String, TaskMock> =
        if mocks_json.trim().is_empty() || mocks_json.trim() == "{}" {
            BTreeMap::new()
        } else {
            serde_json::from_str(mocks_json).map_err(|e| format!("invalid mocks JSON: {e}"))?
        };
    Ok((workflow, decisions, input, mocks))
}
