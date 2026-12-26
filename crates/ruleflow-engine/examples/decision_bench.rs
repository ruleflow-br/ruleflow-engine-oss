//! Real latency measurement of the loan_eligibility sample decision (the same
//! model the studio ships). Times the pure evaluation (`simulate` on an
//! already-parsed decision — the production hot path, model loaded once and
//! evaluated per request). Run: `cargo run -p ruleflow-engine --example
//! decision_bench --release`.
use ruleflow_engine::model::Decision;
use ruleflow_engine::{simulate, Value};
use std::collections::BTreeMap;
use std::hint::black_box;
use std::time::Instant;

const DECISION: &str = r#"{
  "id": "loan_eligibility", "name": "Loan eligibility",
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
    {"type": "expression", "id": "base", "output": "base_limit", "expr": "income * 0.3"},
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
}"#;
const INPUTS: &str = r#"{"credit_score": 780, "income": 80000, "age": 40}"#;

fn main() {
    let decision: Decision = serde_json::from_str(DECISION).expect("decision parses");
    let inputs: BTreeMap<String, Value> = serde_json::from_str(INPUTS).expect("inputs parse");

    // Warm up.
    for _ in 0..20_000 {
        black_box(simulate(&decision, &inputs).unwrap());
    }

    let n = 500_000usize;
    let mut samples: Vec<u64> = Vec::with_capacity(n);
    for _ in 0..n {
        let t = Instant::now();
        let r = simulate(&decision, &inputs).unwrap();
        samples.push(t.elapsed().as_nanos() as u64);
        black_box(&r);
    }
    samples.sort_unstable();
    let pct = |p: f64| samples[(((n as f64) * p) as usize).min(n - 1)];
    let mean = samples.iter().sum::<u64>() as f64 / n as f64;

    println!("samples: {n}  (pure evaluation, model pre-parsed)");
    println!("mean  = {:.0} ns  ({:.2} µs)", mean, mean / 1000.0);
    println!(
        "p50   = {} ns  ({:.2} µs)",
        pct(0.50),
        pct(0.50) as f64 / 1000.0
    );
    println!(
        "p95   = {} ns  ({:.2} µs)",
        pct(0.95),
        pct(0.95) as f64 / 1000.0
    );
    println!(
        "p99   = {} ns  ({:.2} µs)",
        pct(0.99),
        pct(0.99) as f64 / 1000.0
    );
    println!(
        "p999  = {} ns  ({:.2} µs)",
        pct(0.999),
        pct(0.999) as f64 / 1000.0
    );
    println!(
        "throughput (1 core) = {:.0} decisions/sec  ({:.2} M/s)",
        1e9 / mean,
        1e9 / mean / 1e6
    );
}
