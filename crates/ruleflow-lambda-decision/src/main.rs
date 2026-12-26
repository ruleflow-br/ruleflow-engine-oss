//! Runtime entry point for workflow `decision_task`s.
//!
//! Step Functions invokes this Lambda for every `decision_task` (RFC 0005 /
//! ADR 0009). It **links the engine crate** and evaluates the decision
//! **in-process** — no network hop, deterministic, the same code path as the
//! studio's `/v1/simulate`. The decision *model* is inlined into the state
//! machine at deploy time from the immutable release, so the event is fully
//! self-contained and there is no runtime fetch / drift.
//!
//! Event in:  `{ "model": <decision artifact>, "input": { <workflow state> } }`
//! Result out: the decision's **outputs object only**. ASL places it under the
//! task's `ResultPath` (`$.decisions.<step>`), so outputs accumulate in state
//! instead of replacing it.

use std::collections::BTreeMap;

use lambda_runtime::{run, service_fn, Error, LambdaEvent};
use ruleflow_engine::{model::Decision, simulate};
use ruleflow_value::Value;
use serde::Deserialize;

/// The Step Functions task payload (see module docs).
#[derive(Debug, Deserialize)]
struct Event {
    /// The decision artifact, inlined from the release at deploy time.
    model: Decision,
    /// The current workflow state; the decision reads the inputs it declares
    /// by name and ignores the rest (e.g. upstream `$.decisions.*`).
    #[serde(default)]
    input: BTreeMap<String, Value>,
}

/// Evaluate a decision against workflow state, returning its outputs.
///
/// Pure and total over a valid decision: identical input yields identical
/// output (the engine's determinism guarantee). Factored out of the handler so
/// it can be unit-tested without the Lambda runtime.
fn decide(
    model: &Decision,
    input: &BTreeMap<String, Value>,
) -> Result<BTreeMap<String, Value>, Error> {
    let result = simulate(model, input).map_err(|e| Error::from(e.to_string()))?;
    Ok(result.outputs)
}

async fn handler(event: LambdaEvent<Event>) -> Result<BTreeMap<String, Value>, Error> {
    let Event { model, input } = event.payload;
    decide(&model, &input)
}

#[tokio::main]
async fn main() -> Result<(), Error> {
    run(service_fn(handler)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn loan_decision() -> Decision {
        serde_json::from_value(json!({
            "id": "loan",
            "name": "Loan eligibility",
            "inputs": [
                {"name": "credit_score", "type": {"kind": "integer"}},
                {"name": "income", "type": {"kind": "number"}},
                {"name": "age", "type": {"kind": "integer"}}
            ],
            "outputs": [
                {"name": "risk_tier", "type": {"kind": "string"}},
                {"name": "approved", "type": {"kind": "boolean"}},
                {"name": "credit_limit", "type": {"kind": "number"}}
            ],
            "nodes": [
                {"type": "decision_table", "id": "risk", "hit_policy": "first",
                 "inputs": [{"expr": "credit_score"}, {"expr": "income"}],
                 "outputs": [{"name": "risk_tier"}],
                 "rules": [
                    {"id": "r1", "when": ["[750..850]", ">= 50000"], "then": [{"value": "LOW"}]},
                    {"id": "r2", "when": [">= 650", ">= 30000"], "then": [{"value": "MEDIUM"}]},
                    {"id": "r3", "when": ["-", "-"], "then": [{"value": "HIGH"}]}
                 ]},
                {"type": "expression", "id": "base", "output": "base_limit",
                 "expr": "income * 0.3"},
                {"type": "switch", "id": "decide", "output": "approved",
                 "cases": [
                    {"when": "risk_tier = \"LOW\"", "then": {"value": true}},
                    {"when": "risk_tier = \"MEDIUM\" and age >= 21", "then": {"value": true}}
                 ],
                 "default": {"value": false}},
                {"type": "output", "id": "out", "bindings": [
                    {"output": "risk_tier", "value": {"expr": "risk_tier"}},
                    {"output": "approved", "value": {"expr": "approved"}},
                    {"output": "credit_limit", "value": {"expr": "if(approved, base_limit, 0)"}}
                ]}
            ]
        }))
        .expect("decision parses")
    }

    /// The handler payload deserializes from the exact Step Functions task shape
    /// (`{ model, input }`) and evaluates to the decision's outputs.
    #[test]
    fn evaluates_inlined_decision_over_workflow_state() {
        let event: Event = serde_json::from_value(json!({
            "model": loan_decision(),
            // `input.$ = "$"` passes the whole state, including an upstream
            // decision namespace the engine simply ignores.
            "input": {
                "credit_score": 780,
                "income": 80000,
                "age": 40,
                "decisions": { "prior_step": { "flagged": false } }
            }
        }))
        .expect("event parses");

        let out = decide(&event.model, &event.input).expect("decision evaluates");
        assert_eq!(out.get("risk_tier"), Some(&Value::from("LOW")));
        assert_eq!(out.get("approved"), Some(&Value::Bool(true)));
        assert_eq!(out.get("credit_limit"), Some(&Value::from(24000i64)));
    }

    /// A different input slice yields a different, deterministic decision —
    /// this is the output that ASL writes to `$.decisions.<step>`.
    #[test]
    fn high_risk_is_rejected() {
        let model = loan_decision();
        let input: BTreeMap<String, Value> = BTreeMap::from([
            ("credit_score".into(), Value::from(500i64)),
            ("income".into(), Value::from(20000i64)),
            ("age".into(), Value::from(30i64)),
        ]);
        let out = decide(&model, &input).expect("decision evaluates");
        assert_eq!(out.get("risk_tier"), Some(&Value::from("HIGH")));
        assert_eq!(out.get("approved"), Some(&Value::Bool(false)));
        assert_eq!(out.get("credit_limit"), Some(&Value::from(0i64)));
    }
}
