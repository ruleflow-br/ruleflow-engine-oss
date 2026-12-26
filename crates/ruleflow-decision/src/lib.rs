//! Decision evaluation and tracing.
//!
//! Executes a [`Decision`]'s nodes in order over a shared, growing context,
//! producing the final outputs plus a node-level [`NodeTrace`] with reason
//! codes — the substrate for explainability, audit and replay. Evaluation is
//! deterministic: identical inputs always produce identical outputs and traces.

use std::collections::BTreeMap;

use ruleflow_expr::{eval, matches, parse, parse_condition, Env};
use ruleflow_model::{Decision, DecisionTableNode, HitPolicy, Node, SwitchNode, Term};
use ruleflow_value::Value;
use serde::{Deserialize, Serialize};

/// Result of simulating a decision: final outputs and the full node trace.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TraceResult {
    pub outputs: BTreeMap<String, Value>,
    pub trace: Vec<NodeTrace>,
}

/// What a single node did during evaluation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeTrace {
    pub node_id: String,
    pub node_type: String,
    /// Reason code, e.g. `RULE_MATCH:r3`, `NO_MATCH`, `EVAL_OK`, `SWITCH:default`.
    pub reason: String,
    /// Values this node bound into the context.
    pub bindings: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SimError {
    #[error("node `{node}`: {source}")]
    Parse {
        node: String,
        #[source]
        source: ruleflow_expr::ParseError,
    },
    #[error("node `{node}`: {source}")]
    Eval {
        node: String,
        #[source]
        source: ruleflow_expr::EvalError,
    },
    #[error("decision table `{node}` rule `{rule}`: expected {expected} cell(s), found {found}")]
    ArityMismatch {
        node: String,
        rule: String,
        expected: usize,
        found: usize,
    },
    #[error("decision table `{node}` (hit policy `unique`) matched multiple rules: {rules:?}")]
    MultipleMatch { node: String, rules: Vec<String> },
}

/// Evaluate `decision` against `inputs`, returning outputs and a trace.
pub fn simulate(
    decision: &Decision,
    inputs: &BTreeMap<String, Value>,
) -> Result<TraceResult, SimError> {
    let mut ctx: BTreeMap<String, Value> = inputs.clone();
    let mut trace: Vec<NodeTrace> = Vec::new();
    let mut explicit_outputs: Option<BTreeMap<String, Value>> = None;

    for node in &decision.nodes {
        match node {
            Node::Input(n) => trace.push(NodeTrace {
                node_id: n.id.clone(),
                node_type: "input".into(),
                reason: "INPUT".into(),
                bindings: BTreeMap::new(),
            }),
            Node::Expression(n) => {
                let val = eval_str(&n.id, &n.expr, &ctx)?;
                ctx.insert(n.output.clone(), val.clone());
                trace.push(NodeTrace {
                    node_id: n.id.clone(),
                    node_type: "expression".into(),
                    reason: "EVAL_OK".into(),
                    bindings: one(&n.output, val),
                });
            }
            Node::DecisionTable(n) => {
                let (reason, bindings) = eval_table(n, &mut ctx)?;
                trace.push(NodeTrace {
                    node_id: n.id.clone(),
                    node_type: "decision_table".into(),
                    reason,
                    bindings,
                });
            }
            Node::Switch(n) => {
                let (reason, bindings) = eval_switch(n, &mut ctx)?;
                trace.push(NodeTrace {
                    node_id: n.id.clone(),
                    node_type: "switch".into(),
                    reason,
                    bindings,
                });
            }
            Node::Output(n) => {
                let mut out = BTreeMap::new();
                for b in &n.bindings {
                    let val = eval_term(&n.id, &b.value, &ctx)?;
                    out.insert(b.output.clone(), val);
                }
                trace.push(NodeTrace {
                    node_id: n.id.clone(),
                    node_type: "output".into(),
                    reason: "OUTPUT".into(),
                    bindings: out.clone(),
                });
                explicit_outputs = Some(out);
            }
        }
    }

    // Final outputs: an explicit Output node wins; otherwise pull declared
    // output fields from the context by name (skipping any left unbound).
    let outputs = explicit_outputs.unwrap_or_else(|| {
        decision
            .outputs
            .iter()
            .filter_map(|f| ctx.get(&f.name).map(|v| (f.name.clone(), v.clone())))
            .collect()
    });

    Ok(TraceResult { outputs, trace })
}

fn eval_table(
    n: &DecisionTableNode,
    ctx: &mut BTreeMap<String, Value>,
) -> Result<(String, BTreeMap<String, Value>), SimError> {
    // Evaluate each input column value once.
    let mut columns = Vec::with_capacity(n.inputs.len());
    for col in &n.inputs {
        columns.push(eval_str(&n.id, &col.expr, ctx)?);
    }

    // Find matching rule(s).
    let mut matched: Vec<usize> = Vec::new();
    for (idx, rule) in n.rules.iter().enumerate() {
        if rule.when.len() != n.inputs.len() {
            return Err(SimError::ArityMismatch {
                node: n.id.clone(),
                rule: rule_id(rule, idx),
                expected: n.inputs.len(),
                found: rule.when.len(),
            });
        }
        let env = Env::new(ctx);
        let mut all = true;
        for (cell, value) in rule.when.iter().zip(&columns) {
            let cond = parse_condition(cell).map_err(|e| SimError::Parse {
                node: n.id.clone(),
                source: e,
            })?;
            if !matches(&cond, value, &env).map_err(|e| SimError::Eval {
                node: n.id.clone(),
                source: e,
            })? {
                all = false;
                break;
            }
        }
        if all {
            matched.push(idx);
            if n.hit_policy == HitPolicy::First {
                break;
            }
        }
    }

    match (&n.hit_policy, matched.as_slice()) {
        (_, []) => Ok(("NO_MATCH".into(), BTreeMap::new())),
        (HitPolicy::Unique, [_, _, ..]) => Err(SimError::MultipleMatch {
            node: n.id.clone(),
            rules: matched.iter().map(|&i| rule_id(&n.rules[i], i)).collect(),
        }),
        (_, &[first, ..]) => {
            let rule = &n.rules[first];
            if rule.then.len() != n.outputs.len() {
                return Err(SimError::ArityMismatch {
                    node: n.id.clone(),
                    rule: rule_id(rule, first),
                    expected: n.outputs.len(),
                    found: rule.then.len(),
                });
            }
            let mut bindings = BTreeMap::new();
            for (out, term) in n.outputs.iter().zip(&rule.then) {
                let val = eval_term(&n.id, term, ctx)?;
                bindings.insert(out.name.clone(), val);
            }
            for (k, v) in &bindings {
                ctx.insert(k.clone(), v.clone());
            }
            Ok((format!("RULE_MATCH:{}", rule_id(rule, first)), bindings))
        }
    }
}

fn eval_switch(
    n: &SwitchNode,
    ctx: &mut BTreeMap<String, Value>,
) -> Result<(String, BTreeMap<String, Value>), SimError> {
    for (idx, case) in n.cases.iter().enumerate() {
        let cond = eval_str(&n.id, &case.when, ctx)?;
        let is_true = cond.as_bool().ok_or_else(|| SimError::Eval {
            node: n.id.clone(),
            source: ruleflow_expr::EvalError::ExpectedBool(cond.type_name()),
        })?;
        if is_true {
            let val = eval_term(&n.id, &case.then, ctx)?;
            ctx.insert(n.output.clone(), val.clone());
            return Ok((format!("SWITCH:case[{idx}]"), one(&n.output, val)));
        }
    }
    if let Some(default) = &n.default {
        let val = eval_term(&n.id, default, ctx)?;
        ctx.insert(n.output.clone(), val.clone());
        return Ok(("SWITCH:default".into(), one(&n.output, val)));
    }
    Ok(("NO_MATCH".into(), BTreeMap::new()))
}

fn eval_term(node: &str, term: &Term, ctx: &BTreeMap<String, Value>) -> Result<Value, SimError> {
    match term {
        Term::Literal { value } => Ok(value.clone()),
        Term::Expr { expr } => eval_str(node, expr, ctx),
    }
}

fn eval_str(node: &str, src: &str, ctx: &BTreeMap<String, Value>) -> Result<Value, SimError> {
    let ast = parse(src).map_err(|e| SimError::Parse {
        node: node.to_string(),
        source: e,
    })?;
    let env = Env::new(ctx);
    eval(&ast, &env).map_err(|e| SimError::Eval {
        node: node.to_string(),
        source: e,
    })
}

fn rule_id(rule: &ruleflow_model::Rule, idx: usize) -> String {
    rule.id.clone().unwrap_or_else(|| format!("r{}", idx + 1))
}

fn one(key: &str, value: Value) -> BTreeMap<String, Value> {
    let mut m = BTreeMap::new();
    m.insert(key.to_string(), value);
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inputs(pairs: &[(&str, Value)]) -> BTreeMap<String, Value> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect()
    }

    fn decision_from(json: serde_json::Value) -> Decision {
        serde_json::from_value(json).expect("decision parses")
    }

    fn sample() -> Decision {
        decision_from(serde_json::json!({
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
    }

    #[test]
    fn low_risk_is_approved_with_limit() {
        let d = sample();
        let r = simulate(
            &d,
            &inputs(&[
                ("credit_score", Value::from(780i64)),
                ("income", Value::from(80000i64)),
                ("age", Value::from(40i64)),
            ]),
        )
        .unwrap();
        assert_eq!(r.outputs.get("risk_tier"), Some(&Value::from("LOW")));
        assert_eq!(r.outputs.get("approved"), Some(&Value::Bool(true)));
        assert_eq!(r.outputs.get("credit_limit"), Some(&Value::from(24000i64)));
        // Trace records the matched rule.
        assert_eq!(r.trace[0].reason, "RULE_MATCH:r1");
    }

    #[test]
    fn medium_risk_under_21_is_rejected() {
        let d = sample();
        let r = simulate(
            &d,
            &inputs(&[
                ("credit_score", Value::from(700i64)),
                ("income", Value::from(40000i64)),
                ("age", Value::from(19i64)),
            ]),
        )
        .unwrap();
        assert_eq!(r.outputs.get("risk_tier"), Some(&Value::from("MEDIUM")));
        assert_eq!(r.outputs.get("approved"), Some(&Value::Bool(false)));
        assert_eq!(r.outputs.get("credit_limit"), Some(&Value::from(0i64)));
    }

    #[test]
    fn falls_through_to_high_risk() {
        let d = sample();
        let r = simulate(
            &d,
            &inputs(&[
                ("credit_score", Value::from(500i64)),
                ("income", Value::from(10000i64)),
                ("age", Value::from(35i64)),
            ]),
        )
        .unwrap();
        assert_eq!(r.outputs.get("risk_tier"), Some(&Value::from("HIGH")));
        assert_eq!(r.outputs.get("approved"), Some(&Value::Bool(false)));
        assert_eq!(r.trace[0].reason, "RULE_MATCH:r3");
    }

    #[test]
    fn unique_hit_policy_rejects_multiple_matches() {
        let d = decision_from(serde_json::json!({
            "id": "amb", "name": "Ambiguous",
            "inputs": [{"name": "x", "type": {"kind": "integer"}}],
            "outputs": [{"name": "y", "type": {"kind": "string"}}],
            "nodes": [
                {"type": "decision_table", "id": "t", "hit_policy": "unique",
                 "inputs": [{"expr": "x"}],
                 "outputs": [{"name": "y"}],
                 "rules": [
                    {"id": "a", "when": [">= 1"], "then": [{"value": "a"}]},
                    {"id": "b", "when": [">= 1"], "then": [{"value": "b"}]}
                 ]}
            ]
        }));
        let err = simulate(&d, &inputs(&[("x", Value::from(5i64))])).unwrap_err();
        assert!(matches!(err, SimError::MultipleMatch { .. }));
    }

    #[test]
    fn is_deterministic() {
        let d = sample();
        let i = inputs(&[
            ("credit_score", Value::from(780i64)),
            ("income", Value::from(80000i64)),
            ("age", Value::from(40i64)),
        ]);
        assert_eq!(simulate(&d, &i).unwrap(), simulate(&d, &i).unwrap());
    }
}
