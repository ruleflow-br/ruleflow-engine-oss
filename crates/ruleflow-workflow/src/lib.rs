//! Compile a RuleFlow [`Workflow`] to an AWS Step Functions state machine
//! (Amazon States Language / ASL), and simulate workflows locally.
//!
//! ASL is a **compilation target**, not the product contract — the RuleFlow
//! workflow model is. Resource ARNs are emitted as `${...}` placeholders to be
//! substituted at deploy time by the infrastructure layer.

pub mod interpret;
pub use interpret::{
    simulate_workflow, simulate_workflow_debug, simulate_workflow_observed,
    simulate_workflow_with_mocks, TaskMock, WfSimError, WfStepTrace, WorkflowDebugError,
    WorkflowDebugEvent, WorkflowEvent, WorkflowScope, WorkflowTrace,
};

use std::collections::BTreeSet;

use ruleflow_model::{Catch, Comparison, GatewayBranch, Retry, Step, Workflow};
use ruleflow_value::Value;
use serde_json::{json, Map, Value as Json};

/// Placeholder ARNs substituted at deploy time.
const ENGINE_ARN: &str = "${RuleFlowEngineArn}";
const HUMAN_TASK_ARN: &str = "arn:aws:states:::lambda:invoke.waitForTaskToken";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CompileError {
    #[error("workflow has no steps")]
    Empty,
    #[error("duplicate step id `{0}`")]
    DuplicateStepId(String),
    #[error("start step `{0}` does not exist")]
    StartNotFound(String),
    #[error("step `{from}` points to unknown step `{to}`")]
    UnknownTarget { from: String, to: String },
    #[error(
        "gateway `{gateway}`: cannot compile `{op:?}` on a {value_type} value to an ASL Choice"
    )]
    UnsupportedComparison {
        gateway: String,
        op: Comparison,
        value_type: &'static str,
    },
}

/// Compile a workflow to an ASL state machine definition (as JSON).
pub fn compile_to_asl(wf: &Workflow) -> Result<Json, CompileError> {
    if wf.steps.is_empty() {
        return Err(CompileError::Empty);
    }
    let states = compile_branch(&wf.steps, &wf.start)?;
    Ok(json!({
        "Comment": if wf.name.is_empty() { wf.id.clone() } else { wf.name.clone() },
        "StartAt": wf.start,
        "States": states,
    }))
}

/// Compile a self-contained list of steps (top level or a parallel branch) into
/// an ASL `States` object. `start` must name one of the steps.
fn compile_branch(steps: &[Step], start: &str) -> Result<Json, CompileError> {
    let ids = unique_ids(steps)?;
    if !ids.contains(start) {
        return Err(CompileError::StartNotFound(start.to_string()));
    }
    let mut states = Map::new();
    for step in steps {
        states.insert(step.id().to_string(), build_state(step, &ids)?);
    }
    Ok(Json::Object(states))
}

fn unique_ids(steps: &[Step]) -> Result<BTreeSet<&str>, CompileError> {
    let mut ids = BTreeSet::new();
    for step in steps {
        if !ids.insert(step.id()) {
            return Err(CompileError::DuplicateStepId(step.id().to_string()));
        }
    }
    Ok(ids)
}

fn target(ids: &BTreeSet<&str>, from: &str, to: &str) -> Result<(), CompileError> {
    if ids.contains(to) {
        Ok(())
    } else {
        Err(CompileError::UnknownTarget {
            from: from.to_string(),
            to: to.to_string(),
        })
    }
}

/// Build the ASL state for one step, validating its targets against `ids`
/// (the scope it lives in).
fn build_state(step: &Step, ids: &BTreeSet<&str>) -> Result<Json, CompileError> {
    let state = match step {
        Step::ServiceTask(s) => {
            check_next(ids, &s.id, &s.next)?;
            // A service task that names a decision carries it as a parameter;
            // the control plane inlines the released model at deploy time.
            let params = s.decision.as_ref().map(|d| {
                let mut p = Map::new();
                p.insert("decision".into(), json!(d));
                p
            });
            let mut m = task_base(json!(s.action), params);
            // Service results augment state under `$.tasks.<id>` (see RFC 0005).
            set_result_path(&mut m, "tasks", &s.id);
            set_continuation(&mut m, &s.next);
            error_handling(&mut m, &s.id, &s.retry, &s.catch, ids)?;
            m
        }
        Step::HumanTask(s) => {
            check_next(ids, &s.id, &s.next)?;
            let mut params = Map::new();
            params.insert("TaskToken.$".into(), json!("$$.Task.Token"));
            if let Some(a) = &s.assignee {
                params.insert("assignee".into(), json!(a));
            }
            if let Some(f) = &s.form {
                params.insert("form".into(), json!(f));
            }
            let mut m = task_base(json!(HUMAN_TASK_ARN), Some(params));
            // The human task's form output lands under `$.tasks.<id>` (RFC 0005).
            set_result_path(&mut m, "tasks", &s.id);
            set_continuation(&mut m, &s.next);
            if let Some(secs) = s.deadline_seconds {
                m.insert("TimeoutSeconds".into(), json!(secs));
            }
            error_handling(&mut m, &s.id, &s.retry, &s.catch, ids)?;
            if let Some(on_deadline) = &s.on_deadline {
                target(ids, &s.id, on_deadline)?;
                // Deadline escalation is prepended so it is tried before any
                // user-defined catch (e.g. a broad `States.ALL`), which would
                // otherwise shadow the `States.Timeout` error.
                let deadline_catch = json!({
                    "ErrorEquals": ["States.Timeout"],
                    "Next": on_deadline,
                    "ResultPath": format!("$.tasks.{}", s.id),
                });
                prepend_catch(&mut m, deadline_catch);
            }
            m
        }
        Step::DecisionTask(s) => {
            check_next(ids, &s.id, &s.next)?;
            let mut params = Map::new();
            params.insert("decision".into(), json!(s.decision));
            params.insert("input.$".into(), json!("$"));
            let mut m = task_base(json!(ENGINE_ARN), Some(params));
            // Decision outputs accumulate under `$.decisions.<id>` rather than
            // replacing state, so decisions can be chained (RFC 0005 result-merge).
            set_result_path(&mut m, "decisions", &s.id);
            set_continuation(&mut m, &s.next);
            error_handling(&mut m, &s.id, &s.retry, &s.catch, ids)?;
            m
        }
        Step::Wait(s) => {
            check_next(ids, &s.id, &s.next)?;
            let mut m = Map::new();
            m.insert("Type".into(), json!("Wait"));
            m.insert("Seconds".into(), json!(s.seconds));
            set_continuation(&mut m, &s.next);
            m
        }
        Step::Gateway(g) => {
            target(ids, &g.id, &g.default)?;
            let mut choices = Vec::with_capacity(g.branches.len());
            for b in &g.branches {
                target(ids, &g.id, &b.next)?;
                choices.push(choice_rule(&g.id, b)?);
            }
            let mut m = Map::new();
            m.insert("Type".into(), json!("Choice"));
            m.insert("Choices".into(), Json::Array(choices));
            m.insert("Default".into(), json!(g.default));
            m
        }
        Step::Parallel(p) => {
            check_next(ids, &p.id, &p.next)?;
            let mut branches = Vec::with_capacity(p.branches.len());
            for b in &p.branches {
                let states = compile_branch(&b.steps, &b.start)?;
                branches.push(json!({ "StartAt": b.start, "States": states }));
            }
            let mut m = Map::new();
            m.insert("Type".into(), json!("Parallel"));
            m.insert("Branches".into(), Json::Array(branches));
            // Branch outputs (an array) augment state under `$.tasks.<id>`,
            // same namespace as other worker steps — step ids are unique per
            // workflow, so no collision (RFC 0005 result-merge, H-xx fix).
            set_result_path(&mut m, "tasks", &p.id);
            set_continuation(&mut m, &p.next);
            m
        }
        Step::End(_) => {
            let mut m = Map::new();
            m.insert("Type".into(), json!("Succeed"));
            m
        }
    };
    Ok(Json::Object(state))
}

fn task_base(resource: Json, params: Option<Map<String, Json>>) -> Map<String, Json> {
    let mut m = Map::new();
    m.insert("Type".into(), json!("Task"));
    m.insert("Resource".into(), resource);
    if let Some(p) = params {
        m.insert("Parameters".into(), Json::Object(p));
    }
    m
}

fn check_next(ids: &BTreeSet<&str>, from: &str, next: &Option<String>) -> Result<(), CompileError> {
    if let Some(n) = next {
        target(ids, from, n)?;
    }
    Ok(())
}

/// Append `Retry` and `Catch` arrays to a Task state.
fn error_handling(
    m: &mut Map<String, Json>,
    from: &str,
    retry: &[Retry],
    catch: &[Catch],
    ids: &BTreeSet<&str>,
) -> Result<(), CompileError> {
    if !retry.is_empty() {
        let entries: Vec<Json> = retry
            .iter()
            .map(|r| {
                let mut e = Map::new();
                e.insert("ErrorEquals".into(), json!(r.errors));
                if let Some(n) = r.max_attempts {
                    e.insert("MaxAttempts".into(), json!(n));
                }
                if let Some(s) = r.interval_seconds {
                    e.insert("IntervalSeconds".into(), json!(s));
                }
                if let Some(b) = r.backoff_rate {
                    e.insert("BackoffRate".into(), json!(b));
                }
                Json::Object(e)
            })
            .collect();
        m.insert("Retry".into(), Json::Array(entries));
    }
    if !catch.is_empty() {
        let mut entries = Vec::with_capacity(catch.len());
        for c in catch {
            target(ids, from, &c.next)?;
            entries.push(json!({ "ErrorEquals": c.errors, "Next": c.next }));
        }
        m.insert("Catch".into(), Json::Array(entries));
    }
    Ok(())
}

/// Namespace a task's result under `$.<namespace>.<id>` (ASL `ResultPath`) so it
/// augments workflow state instead of replacing it (RFC 0005 result-merge).
fn set_result_path(state: &mut Map<String, Json>, namespace: &str, id: &str) {
    state.insert("ResultPath".into(), json!(format!("$.{namespace}.{id}")));
}

/// Insert `entry` at the front of a Task state's `Catch` array, creating the
/// array if absent. Used for `human_task` deadline escalation, so a
/// `States.Timeout` handler always takes precedence over user-defined catches
/// that might otherwise shadow it (e.g. a broad `States.ALL`).
fn prepend_catch(state: &mut Map<String, Json>, entry: Json) {
    let mut entries = match state.remove("Catch") {
        Some(Json::Array(existing)) => existing,
        _ => Vec::new(),
    };
    entries.insert(0, entry);
    state.insert("Catch".into(), Json::Array(entries));
}

/// Set `Next` to the target, or `End: true` when the step is terminal.
fn set_continuation(state: &mut Map<String, Json>, next: &Option<String>) {
    match next {
        Some(n) => {
            state.insert("Next".into(), json!(n));
        }
        None => {
            state.insert("End".into(), json!(true));
        }
    }
}

/// Build one ASL Choice rule from a structured gateway branch.
fn choice_rule(gateway: &str, b: &GatewayBranch) -> Result<Json, CompileError> {
    let variable = format!("$.{}", b.variable);
    let json_value = b.value.to_json();

    let unsupported = || CompileError::UnsupportedComparison {
        gateway: gateway.to_string(),
        op: b.op,
        value_type: b.value.type_name(),
    };

    // Equality key by value type (also used by `Ne` via a `Not` wrapper).
    let eq_key = match &b.value {
        Value::Number(_) => "NumericEquals",
        Value::String(_) => "StringEquals",
        Value::Bool(_) => "BooleanEquals",
        _ => return Err(unsupported()),
    };

    // Ordering only applies to numbers and strings.
    let order_key = || -> Result<&'static str, CompileError> {
        match (&b.value, b.op) {
            (Value::Number(_), Comparison::Lt) => Ok("NumericLessThan"),
            (Value::Number(_), Comparison::Le) => Ok("NumericLessThanEquals"),
            (Value::Number(_), Comparison::Gt) => Ok("NumericGreaterThan"),
            (Value::Number(_), Comparison::Ge) => Ok("NumericGreaterThanEquals"),
            (Value::String(_), Comparison::Lt) => Ok("StringLessThan"),
            (Value::String(_), Comparison::Le) => Ok("StringLessThanEquals"),
            (Value::String(_), Comparison::Gt) => Ok("StringGreaterThan"),
            (Value::String(_), Comparison::Ge) => Ok("StringGreaterThanEquals"),
            _ => Err(unsupported()),
        }
    };

    let mut rule = Map::new();
    match b.op {
        Comparison::Eq => {
            rule.insert("Variable".into(), json!(variable));
            rule.insert(eq_key.into(), json_value);
        }
        Comparison::Ne => {
            let mut inner = Map::new();
            inner.insert("Variable".into(), json!(variable));
            inner.insert(eq_key.into(), json_value);
            rule.insert("Not".into(), Json::Object(inner));
        }
        Comparison::Lt | Comparison::Le | Comparison::Gt | Comparison::Ge => {
            rule.insert("Variable".into(), json!(variable));
            rule.insert(order_key()?.into(), json_value);
        }
    }
    rule.insert("Next".into(), json!(b.next));
    Ok(Json::Object(rule))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wf(json: serde_json::Value) -> Workflow {
        serde_json::from_value(json).expect("workflow parses")
    }

    fn sample() -> Workflow {
        wf(serde_json::json!({
            "id": "loan_flow",
            "name": "Loan onboarding",
            "start": "score",
            "steps": [
                {"type": "decision_task", "id": "score", "decision": "loan_eligibility", "next": "gate"},
                {"type": "gateway", "id": "gate",
                 "branches": [{"variable": "approved", "op": "eq", "value": true, "next": "notify"}],
                 "default": "review"},
                {"type": "service_task", "id": "notify", "action": "send-approval-email", "next": "done"},
                {"type": "human_task", "id": "review", "assignee": "credit-team", "next": "done"},
                {"type": "end", "id": "done"}
            ]
        }))
    }

    #[test]
    fn compiles_full_workflow() {
        let asl = compile_to_asl(&sample()).unwrap();
        assert_eq!(asl["StartAt"], "score");
        assert_eq!(asl["States"]["score"]["Resource"], ENGINE_ARN);
        assert_eq!(asl["States"]["gate"]["Type"], "Choice");
        assert_eq!(asl["States"]["gate"]["Choices"][0]["BooleanEquals"], true);
        assert_eq!(asl["States"]["review"]["Resource"], HUMAN_TASK_ARN);
        assert_eq!(asl["States"]["done"]["Type"], "Succeed");
        assert_eq!(asl["States"]["notify"]["Next"], "done");
    }

    #[test]
    fn tasks_namespace_their_results_via_result_path() {
        // RFC 0005: every task writes under a per-step namespace so results
        // accumulate in state rather than replacing it.
        let asl = compile_to_asl(&sample()).unwrap();
        assert_eq!(asl["States"]["score"]["ResultPath"], "$.decisions.score");
        assert_eq!(asl["States"]["notify"]["ResultPath"], "$.tasks.notify");
        assert_eq!(asl["States"]["review"]["ResultPath"], "$.tasks.review");
        // Terminal/flow states carry no ResultPath.
        assert!(asl["States"]["done"].get("ResultPath").is_none());
        assert!(asl["States"]["gate"].get("ResultPath").is_none());
    }

    #[test]
    fn chained_decisions_each_get_a_distinct_namespace() {
        // The loan-approval shape: score -> policy -> end, each decision's
        // outputs land under its own `$.decisions.<id>` and stay readable
        // downstream (the decisions still receive the whole state via input.$=$).
        let w = wf(serde_json::json!({
            "id": "w", "start": "score",
            "steps": [
                {"type": "decision_task", "id": "score", "decision": "credit_score", "next": "policy"},
                {"type": "decision_task", "id": "policy", "decision": "credit_policy", "next": "done"},
                {"type": "end", "id": "done"}
            ]
        }));
        let asl = compile_to_asl(&w).unwrap();
        assert_eq!(asl["States"]["score"]["ResultPath"], "$.decisions.score");
        assert_eq!(asl["States"]["policy"]["ResultPath"], "$.decisions.policy");
        assert_eq!(asl["States"]["score"]["Parameters"]["input.$"], "$");
        assert_eq!(asl["States"]["policy"]["Parameters"]["input.$"], "$");
    }

    #[test]
    fn numeric_and_string_choices() {
        let w = wf(serde_json::json!({
            "id": "w", "start": "g",
            "steps": [
                {"type": "gateway", "id": "g",
                 "branches": [
                    {"variable": "score", "op": "ge", "value": 700, "next": "a"},
                    {"variable": "tier", "op": "eq", "value": "GOLD", "next": "a"},
                    {"variable": "score", "op": "ne", "value": 0, "next": "a"}
                 ],
                 "default": "a"},
                {"type": "end", "id": "a"}
            ]
        }));
        let asl = compile_to_asl(&w).unwrap();
        let choices = &asl["States"]["g"]["Choices"];
        assert_eq!(choices[0]["NumericGreaterThanEquals"], 700);
        assert_eq!(choices[1]["StringEquals"], "GOLD");
        assert_eq!(choices[2]["Not"]["NumericEquals"], 0);
    }

    #[test]
    fn retry_and_catch_compile() {
        let w = wf(serde_json::json!({
            "id": "w", "start": "call",
            "steps": [
                {"type": "service_task", "id": "call", "action": "charge", "next": "done",
                 "retry": [{"errors": ["States.Timeout"], "max_attempts": 3, "interval_seconds": 2, "backoff_rate": 2.0}],
                 "catch": [{"errors": ["States.ALL"], "next": "fallback"}]},
                {"type": "service_task", "id": "fallback", "action": "manual", "next": "done"},
                {"type": "end", "id": "done"}
            ]
        }));
        let asl = compile_to_asl(&w).unwrap();
        assert_eq!(
            asl["States"]["call"]["Retry"][0]["ErrorEquals"][0],
            "States.Timeout"
        );
        assert_eq!(asl["States"]["call"]["Retry"][0]["MaxAttempts"], 3);
        assert_eq!(asl["States"]["call"]["Catch"][0]["Next"], "fallback");
    }

    #[test]
    fn parallel_compiles_recursively() {
        let w = wf(serde_json::json!({
            "id": "w", "start": "fan",
            "steps": [
                {"type": "parallel", "id": "fan", "next": "done",
                 "branches": [
                    {"start": "a1", "steps": [{"type": "service_task", "id": "a1", "action": "x"}]},
                    {"start": "b1", "steps": [{"type": "service_task", "id": "b1", "action": "y"}]}
                 ]},
                {"type": "end", "id": "done"}
            ]
        }));
        let asl = compile_to_asl(&w).unwrap();
        assert_eq!(asl["States"]["fan"]["Type"], "Parallel");
        assert_eq!(asl["States"]["fan"]["Next"], "done");
        assert_eq!(asl["States"]["fan"]["Branches"][0]["StartAt"], "a1");
        assert_eq!(
            asl["States"]["fan"]["Branches"][0]["States"]["a1"]["End"],
            true
        );
        assert_eq!(
            asl["States"]["fan"]["Branches"][1]["States"]["b1"]["Resource"],
            "y"
        );
    }

    #[test]
    fn parallel_namespaces_its_result_via_result_path() {
        // Regression: the Parallel state's output is an ARRAY of branch
        // results. Without a ResultPath, ASL replaces the whole state with
        // that array, breaking any downstream state that reads `$.tasks`/
        // `$.decisions` (proven live in the kyc example: provision -> welcome
        // failed with "Unable to apply step \"tasks\" to input [array]").
        // The fix: Parallel gets `ResultPath: $.tasks.<id>`, same namespace
        // as other worker steps, so the branch array augments state instead
        // of replacing it, and the downstream task keeps its own ResultPath.
        let w = wf(serde_json::json!({
            "id": "w", "start": "fan",
            "steps": [
                {"type": "parallel", "id": "fan", "next": "notify",
                 "branches": [
                    {"start": "a1", "steps": [{"type": "service_task", "id": "a1", "action": "x"}]},
                    {"start": "b1", "steps": [{"type": "service_task", "id": "b1", "action": "y"}]}
                 ]},
                {"type": "service_task", "id": "notify", "action": "send-welcome", "next": "done"},
                {"type": "end", "id": "done"}
            ]
        }));
        let asl = compile_to_asl(&w).unwrap();
        assert_eq!(asl["States"]["fan"]["ResultPath"], "$.tasks.fan");
        // Downstream task retains its own distinct namespace.
        assert_eq!(asl["States"]["notify"]["ResultPath"], "$.tasks.notify");
    }

    #[test]
    fn rejects_unknown_targets_and_start() {
        let bad_next = wf(serde_json::json!({
            "id": "w", "start": "s",
            "steps": [{"type": "service_task", "id": "s", "action": "x", "next": "missing"}]
        }));
        assert!(matches!(
            compile_to_asl(&bad_next),
            Err(CompileError::UnknownTarget { .. })
        ));

        let bad_catch = wf(serde_json::json!({
            "id": "w", "start": "s",
            "steps": [{"type": "service_task", "id": "s", "action": "x",
                       "catch": [{"errors": ["States.ALL"], "next": "nope"}]}]
        }));
        assert!(matches!(
            compile_to_asl(&bad_catch),
            Err(CompileError::UnknownTarget { .. })
        ));
    }

    #[test]
    fn service_task_without_next_is_terminal() {
        let w = wf(serde_json::json!({
            "id": "w", "start": "s",
            "steps": [{"type": "service_task", "id": "s", "action": "x"}]
        }));
        let asl = compile_to_asl(&w).unwrap();
        assert_eq!(asl["States"]["s"]["End"], true);
    }

    #[test]
    fn human_task_deadline_emits_timeout_and_prepends_catch() {
        let w = wf(serde_json::json!({
            "id": "w", "start": "review",
            "steps": [
                {"type": "human_task", "id": "review", "assignee": "credit-team", "next": "done",
                 "deadline_seconds": 300, "on_deadline": "escalated",
                 "catch": [{"errors": ["States.ALL"], "next": "fallback"}]},
                {"type": "end", "id": "done"},
                {"type": "end", "id": "escalated"},
                {"type": "end", "id": "fallback"}
            ]
        }));
        let asl = compile_to_asl(&w).unwrap();
        let review = &asl["States"]["review"];
        assert_eq!(review["TimeoutSeconds"], 300);

        let catch = review["Catch"].as_array().expect("catch array");
        assert_eq!(catch.len(), 2);
        assert_eq!(catch[0]["ErrorEquals"][0], "States.Timeout");
        assert_eq!(catch[0]["Next"], "escalated");
        assert_eq!(catch[0]["ResultPath"], "$.tasks.review");
        // User-defined catch survives, ordered after the deadline handler.
        assert_eq!(catch[1]["ErrorEquals"][0], "States.ALL");
        assert_eq!(catch[1]["Next"], "fallback");
    }

    #[test]
    fn human_task_without_deadline_has_no_timeout_seconds() {
        let asl = compile_to_asl(&sample()).unwrap();
        assert!(asl["States"]["review"].get("TimeoutSeconds").is_none());
        assert!(asl["States"]["review"].get("Catch").is_none());
    }

    #[test]
    fn human_task_on_deadline_rejects_unknown_target() {
        let w = wf(serde_json::json!({
            "id": "w", "start": "review",
            "steps": [
                {"type": "human_task", "id": "review", "next": "done",
                 "deadline_seconds": 60, "on_deadline": "nope"},
                {"type": "end", "id": "done"}
            ]
        }));
        assert!(matches!(
            compile_to_asl(&w),
            Err(CompileError::UnknownTarget { .. })
        ));
    }
}
