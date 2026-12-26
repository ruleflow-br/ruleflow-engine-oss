//! HTTP service exposing the RuleFlow engine over JSON.
//!
//! Thin wrappers over the `ruleflow-engine` façade (the same code the WASM/Studio
//! path uses). Lets the Go control plane validate/simulate/compile without
//! re-implementing any rule logic. Engine-as-a-service per RFC 0001; a wazero
//! WASM-embed is a future optimization.

use axum::{
    http::StatusCode,
    routing::{get, post},
    Json, Router,
};
use serde::Serialize;
use serde_json::{json, Value};

fn app() -> Router {
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/v1/validate", post(validate))
        .route("/v1/simulate", post(simulate))
        .route("/v1/simulate-batch", post(simulate_batch))
        .route("/v1/decision-tests", post(decision_tests))
        .route("/v1/compile-workflow", post(compile_workflow))
        .route("/v1/diff", post(diff))
}

/// Validate a RuleFlow project (request body = the project JSON).
async fn validate(Json(project): Json<Value>) -> (StatusCode, Json<Value>) {
    ok_or_400(ruleflow_engine::validate_project_json(&project.to_string()))
}

/// Simulate a decision. Body: `{ "decision": {...}, "inputs": {...} }`.
async fn simulate(Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    let decision = match body.get("decision") {
        Some(d) => d.to_string(),
        None => return bad("missing 'decision'"),
    };
    let inputs = body
        .get("inputs")
        .map(|i| i.to_string())
        .unwrap_or_else(|| "{}".to_string());
    ok_or_400(ruleflow_engine::simulate_decision_json(&decision, &inputs))
}

/// Most inputs one batch call accepts; larger sets are chunked by the caller.
const MAX_BATCH_INPUTS: usize = 5000;

/// Simulate one decision over many inputs.
/// Body: `{ "decision": {...}, "inputs": [ {...}, ... ], "trace": true }`.
/// Response: `{ "results": [ {outputs, trace} | {error} ] }`, in input order;
/// `"trace": false` drops the per-row traces to keep large batches small.
async fn simulate_batch(Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    let decision = match body.get("decision") {
        Some(d) => d.to_string(),
        None => return bad("missing 'decision'"),
    };
    let inputs = match body.get("inputs") {
        Some(Value::Array(rows)) => rows,
        _ => return bad("'inputs' must be an array of input objects"),
    };
    if inputs.len() > MAX_BATCH_INPUTS {
        return bad(&format!(
            "too many inputs: {} (max {MAX_BATCH_INPUTS} per call)",
            inputs.len()
        ));
    }
    let keep_trace = body.get("trace").and_then(Value::as_bool).unwrap_or(true);
    let inputs_json = Value::Array(inputs.clone()).to_string();
    match ruleflow_engine::simulate_decision_batch_json(&decision, &inputs_json) {
        Ok(items) => {
            let mut results = serde_json::to_value(items).unwrap_or(Value::Null);
            if !keep_trace {
                if let Value::Array(rows) = &mut results {
                    for row in rows {
                        if let Value::Object(m) = row {
                            m.remove("trace");
                        }
                    }
                }
            }
            (StatusCode::OK, Json(json!({ "results": results })))
        }
        Err(e) => bad(&e),
    }
}

/// Run a decision's embedded tests (body = the decision JSON).
async fn decision_tests(Json(decision): Json<Value>) -> (StatusCode, Json<Value>) {
    ok_or_400(ruleflow_engine::run_decision_tests_json(
        &decision.to_string(),
    ))
}

/// Compile a workflow to AWS Step Functions ASL (body = the workflow JSON).
async fn compile_workflow(Json(workflow): Json<Value>) -> (StatusCode, Json<Value>) {
    match ruleflow_engine::compile_workflow_json(&workflow.to_string()) {
        Ok(asl) => (
            StatusCode::OK,
            Json(serde_json::from_str(&asl).unwrap_or(Value::String(asl))),
        ),
        Err(e) => bad(&e),
    }
}

/// Semantic diff between two project snapshots.
/// Body: `{ "from": {...project...}, "to": {...project...} }`.
async fn diff(Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    let from = match body.get("from") {
        Some(p) => p.to_string(),
        None => return bad("missing 'from'"),
    };
    let to = match body.get("to") {
        Some(p) => p.to_string(),
        None => return bad("missing 'to'"),
    };
    ok_or_400(ruleflow_engine::diff_projects_json(&from, &to))
}

fn ok_or_400<T: Serialize>(r: Result<T, String>) -> (StatusCode, Json<Value>) {
    match r {
        Ok(v) => (
            StatusCode::OK,
            Json(serde_json::to_value(v).unwrap_or(Value::Null)),
        ),
        Err(e) => bad(&e),
    }
}

fn bad(msg: &str) -> (StatusCode, Json<Value>) {
    (StatusCode::BAD_REQUEST, Json(json!({ "error": msg })))
}

#[tokio::main]
async fn main() {
    let addr = std::env::var("RULEFLOW_ENGINE_ADDR").unwrap_or_else(|_| "0.0.0.0:8090".into());
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .expect("bind engine server");
    println!("ruleflow-server listening on {addr}");
    axum::serve(listener, app())
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .expect("serve");
}

#[cfg(test)]
mod tests {
    use super::*;

    const DECISION: &str = r#"{
      "id": "loan", "name": "Loan",
      "inputs": [{"name":"credit_score","type":{"kind":"integer"}}],
      "outputs": [{"name":"risk_tier","type":{"kind":"string"}}],
      "nodes": [
        {"type":"decision_table","id":"t","hit_policy":"first",
         "inputs":[{"expr":"credit_score"}],"outputs":[{"name":"risk_tier"}],
         "rules":[{"id":"r1","when":[">= 700"],"then":[{"value":"LOW"}]},
                  {"id":"r2","when":["-"],"then":[{"value":"HIGH"}]}]},
        {"type":"output","id":"o","bindings":[{"output":"risk_tier","value":{"expr":"risk_tier"}}]}
      ]
    }"#;

    #[tokio::test]
    async fn simulate_returns_outputs() {
        let decision: Value = serde_json::from_str(DECISION).unwrap();
        let body = json!({ "decision": decision, "inputs": { "credit_score": 780 } });
        let (status, Json(v)) = simulate(Json(body)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(v["outputs"]["risk_tier"], "LOW");
        assert_eq!(v["trace"][0]["reason"], "RULE_MATCH:r1");
    }

    #[tokio::test]
    async fn validate_reports_errors() {
        let (status, Json(v)) = validate(Json(json!({ "model_version": "9.9.9" }))).await;
        assert_eq!(status, StatusCode::OK);
        let codes: Vec<&str> = v["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["code"].as_str().unwrap())
            .collect();
        assert!(codes.contains(&"MODEL_VERSION_UNSUPPORTED"));
    }

    #[tokio::test]
    async fn compile_workflow_returns_asl() {
        let wf = json!({
            "id":"w","start":"a",
            "steps":[{"type":"service_task","id":"a","action":"x"}]
        });
        let (status, Json(v)) = compile_workflow(Json(wf)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(v["StartAt"], "a");
        assert_eq!(v["States"]["a"]["Type"], "Task");
    }

    #[tokio::test]
    async fn simulate_batch_keeps_order_and_isolates_bad_rows() {
        let decision: Value = serde_json::from_str(DECISION).unwrap();
        let body = json!({
            "decision": decision,
            "inputs": [ { "credit_score": 780 }, "not an object", { "credit_score": 500 } ]
        });
        let (status, Json(v)) = simulate_batch(Json(body)).await;
        assert_eq!(status, StatusCode::OK);
        let r = v["results"].as_array().unwrap();
        assert_eq!(r.len(), 3);
        assert_eq!(r[0]["outputs"]["risk_tier"], "LOW");
        assert!(r[1]["error"].as_str().unwrap().starts_with("input 1:"));
        assert_eq!(r[2]["outputs"]["risk_tier"], "HIGH");
        assert_eq!(r[2]["trace"][0]["reason"], "RULE_MATCH:r2");
    }

    #[tokio::test]
    async fn simulate_batch_without_trace() {
        let decision: Value = serde_json::from_str(DECISION).unwrap();
        let body =
            json!({ "decision": decision, "inputs": [ { "credit_score": 780 } ], "trace": false });
        let (status, Json(v)) = simulate_batch(Json(body)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(v["results"][0]["outputs"]["risk_tier"], "LOW");
        assert!(v["results"][0].get("trace").is_none());
    }

    #[tokio::test]
    async fn simulate_batch_rejects_bad_requests() {
        let decision: Value = serde_json::from_str(DECISION).unwrap();
        let (s1, _) = simulate_batch(Json(json!({ "inputs": [] }))).await;
        let (s2, _) =
            simulate_batch(Json(json!({ "decision": decision.clone(), "inputs": {} }))).await;
        let many: Vec<Value> = (0..=MAX_BATCH_INPUTS).map(|_| json!({})).collect();
        let (s3, Json(v3)) =
            simulate_batch(Json(json!({ "decision": decision, "inputs": many }))).await;
        assert_eq!(s1, StatusCode::BAD_REQUEST);
        assert_eq!(s2, StatusCode::BAD_REQUEST);
        assert_eq!(s3, StatusCode::BAD_REQUEST);
        assert!(v3["error"].as_str().unwrap().contains("too many inputs"));
    }

    #[tokio::test]
    async fn simulate_missing_decision_is_400() {
        let (status, _) = simulate(Json(json!({ "inputs": {} }))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn diff_reports_added_decision() {
        let decision: Value = serde_json::from_str(DECISION).unwrap();
        let from = json!({ "model_version": "0.1.0", "decisions": [] });
        let to = json!({ "model_version": "0.1.0", "decisions": [decision] });
        let (status, Json(v)) = diff(Json(json!({ "from": from, "to": to }))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(v["decisions"][0]["id"], "loan");
        assert_eq!(v["decisions"][0]["change"], "added");
    }

    #[tokio::test]
    async fn diff_missing_side_is_400() {
        let (status, _) = diff(Json(json!({ "from": {} }))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
}
