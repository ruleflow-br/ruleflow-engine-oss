//! RuleFlow Model v0 — the canonical product model.
//!
//! These `serde` types are the single source of truth for the on-disk / on-wire
//! JSON of a RuleFlow project. They deliberately do **not** mirror Step
//! Functions ASL, BPMN, DMN, GoRules JDM or Kogito internals: those are
//! compilation targets, not the public contract.
//!
//! v0 scope: `schemas`, `decisions` and `test_suites` are modelled concretely.
//! `workflows`, `environments` and `releases` are accepted but kept opaque
//! (`serde_json::Value`) until their phases land.

use std::collections::BTreeMap;

use ruleflow_value::Value;
use serde::{Deserialize, Serialize};

/// Current model schema version (semver). Stored bundles pin to a version.
pub const MODEL_VERSION: &str = "0.1.0";

/// Whether this engine build can interpret the given model version.
/// v0 reads the `0.1.x` line.
pub fn is_supported_version(version: &str) -> bool {
    version.starts_with("0.1")
}

/// Top-level RuleFlow project document.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuleFlowProject {
    pub model_version: String,
    #[serde(default)]
    pub schemas: Vec<Schema>,
    #[serde(default)]
    pub decisions: Vec<Decision>,
    #[serde(default)]
    pub workflows: Vec<Workflow>,
    #[serde(default)]
    pub test_suites: Vec<TestSuite>,
    /// Opaque in v0 (Governance MVP, Phase 5).
    #[serde(default)]
    pub environments: Vec<serde_json::Value>,
    /// Opaque in v0 (Governance MVP, Phase 5).
    #[serde(default)]
    pub releases: Vec<serde_json::Value>,
}

// --- schemas ---------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Schema {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub fields: Vec<Field>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Field {
    pub name: String,
    #[serde(rename = "type")]
    pub data_type: DataType,
    #[serde(default)]
    pub required: bool,
}

/// Field data type. Tagged by `kind` in JSON, e.g.
/// `{"kind":"number"}`, `{"kind":"array","items":{"kind":"string"}}`,
/// `{"kind":"object","schema":"applicant"}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DataType {
    Boolean,
    Number,
    Integer,
    String,
    Date,
    Object { schema: String },
    Array { items: Box<DataType> },
}

// --- decisions -------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Decision {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub inputs: Vec<Field>,
    #[serde(default)]
    pub outputs: Vec<Field>,
    #[serde(default)]
    pub nodes: Vec<Node>,
    #[serde(default)]
    pub tests: Vec<TestCase>,
}

/// A decision node. Internally tagged by `type`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Node {
    Input(InputNode),
    DecisionTable(DecisionTableNode),
    Expression(ExpressionNode),
    Switch(SwitchNode),
    Output(OutputNode),
}

impl Node {
    pub fn id(&self) -> &str {
        match self {
            Node::Input(n) => &n.id,
            Node::DecisionTable(n) => &n.id,
            Node::Expression(n) => &n.id,
            Node::Switch(n) => &n.id,
            Node::Output(n) => &n.id,
        }
    }

    pub fn type_tag(&self) -> &'static str {
        match self {
            Node::Input(_) => "input",
            Node::DecisionTable(_) => "decision_table",
            Node::Expression(_) => "expression",
            Node::Switch(_) => "switch",
            Node::Output(_) => "output",
        }
    }
}

/// Declarative marker for the decision's input boundary. No runtime effect in
/// v0 (inputs are already seeded into the evaluation context).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InputNode {
    pub id: String,
}

/// Evaluates `expr` and binds the result to the context variable `output`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExpressionNode {
    pub id: String,
    pub output: String,
    pub expr: String,
}

/// A decision table.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecisionTableNode {
    pub id: String,
    #[serde(default)]
    pub hit_policy: HitPolicy,
    /// Input columns: each `expr` produces the value tested by that column.
    pub inputs: Vec<TableInput>,
    /// Output columns: each binds its result into the context under `name`.
    pub outputs: Vec<TableOutput>,
    #[serde(default)]
    pub rules: Vec<Rule>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HitPolicy {
    /// First matching rule wins, top to bottom.
    #[default]
    First,
    /// Exactly one rule may match; multiple matches is an error.
    Unique,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableInput {
    pub expr: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableOutput {
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Rule {
    /// Optional stable id; defaults to `r{index}` when omitted.
    #[serde(default)]
    pub id: Option<String>,
    /// One condition cell per input column. `"-"` is wildcard.
    pub when: Vec<String>,
    /// One result term per output column.
    pub then: Vec<Term>,
}

/// First true `when` case wins; otherwise `default`. Binds to `output`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwitchNode {
    pub id: String,
    pub output: String,
    pub cases: Vec<SwitchCase>,
    #[serde(default)]
    pub default: Option<Term>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwitchCase {
    /// Boolean expression.
    pub when: String,
    pub then: Term,
}

/// Maps final context variables onto the decision's declared outputs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutputNode {
    pub id: String,
    #[serde(default)]
    pub bindings: Vec<OutputBinding>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutputBinding {
    /// Name of a declared decision output field.
    pub output: String,
    pub value: Term,
}

/// A result value: either a JSON literal (`{"value": ...}`) or an expression
/// (`{"expr": "..."}`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Term {
    Expr { expr: String },
    Literal { value: Value },
}

// --- tests -----------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestSuite {
    pub id: String,
    /// Id of the decision under test.
    pub decision: String,
    #[serde(default)]
    pub cases: Vec<TestCase>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestCase {
    pub name: String,
    #[serde(default)]
    pub given: BTreeMap<String, Value>,
    #[serde(default)]
    pub expect: BTreeMap<String, Value>,
}

// --- workflows -------------------------------------------------------------

/// A workflow: a named state machine of steps starting at `start`.
/// Compilation target: AWS Step Functions (ASL) — but ASL is never the public
/// contract, this model is.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Workflow {
    pub id: String,
    #[serde(default)]
    pub name: String,
    /// Id of the first step.
    pub start: String,
    #[serde(default)]
    pub steps: Vec<Step>,
}

/// A workflow step. Internally tagged by `type`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Step {
    /// Invoke an external action/connector (compiles to an ASL Task).
    ServiceTask(ServiceTask),
    /// Wait for a human to complete a task (ASL Task with a task-token pattern).
    HumanTask(HumanTask),
    /// Evaluate a RuleFlow decision (ASL Task calling the engine).
    DecisionTask(DecisionTask),
    /// Pause for a duration (ASL Wait).
    Wait(WaitStep),
    /// Branch on input data (ASL Choice).
    Gateway(Gateway),
    /// Run branches concurrently (ASL Parallel).
    Parallel(ParallelStep),
    /// Terminal success state (ASL Succeed).
    End(EndStep),
}

impl Step {
    pub fn id(&self) -> &str {
        match self {
            Step::ServiceTask(s) => &s.id,
            Step::HumanTask(s) => &s.id,
            Step::DecisionTask(s) => &s.id,
            Step::Wait(s) => &s.id,
            Step::Gateway(s) => &s.id,
            Step::Parallel(s) => &s.id,
            Step::End(s) => &s.id,
        }
    }

    pub fn type_tag(&self) -> &'static str {
        match self {
            Step::ServiceTask(_) => "service_task",
            Step::HumanTask(_) => "human_task",
            Step::DecisionTask(_) => "decision_task",
            Step::Wait(_) => "wait",
            Step::Gateway(_) => "gateway",
            Step::Parallel(_) => "parallel",
            Step::End(_) => "end",
        }
    }
}

/// Run `branches` concurrently; continue to `next` when all complete.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParallelStep {
    pub id: String,
    pub branches: Vec<ParallelBranch>,
    #[serde(default)]
    pub next: Option<String>,
}

/// One concurrent branch: a self-contained sub-workflow.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParallelBranch {
    pub start: String,
    #[serde(default)]
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceTask {
    pub id: String,
    /// Logical action/connector name (becomes the ASL Task Resource).
    pub action: String,
    /// Optional decision the connector evaluates (e.g. `drift.evaluate`, RFC 0012).
    /// Inlined from the immutable release at deploy time, like a `decision_task`,
    /// so a forked and promoted decision reaches the connector with no config change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<String>,
    /// Next step id; `None` ends the workflow.
    #[serde(default)]
    pub next: Option<String>,
    #[serde(default)]
    pub retry: Vec<Retry>,
    #[serde(default)]
    pub catch: Vec<Catch>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HumanTask {
    pub id: String,
    #[serde(default)]
    pub assignee: Option<String>,
    #[serde(default)]
    pub form: Option<String>,
    #[serde(default)]
    pub next: Option<String>,
    #[serde(default)]
    pub retry: Vec<Retry>,
    #[serde(default)]
    pub catch: Vec<Catch>,
    /// Seconds before the task is considered overdue (compiles to an ASL
    /// `TimeoutSeconds`). Requires `on_deadline` to be set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_seconds: Option<u64>,
    /// Step to route to (via a `States.Timeout` Catch entry) when the
    /// deadline elapses. Requires `deadline_seconds` to be set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_deadline: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecisionTask {
    pub id: String,
    /// Id of the decision to evaluate.
    pub decision: String,
    #[serde(default)]
    pub next: Option<String>,
    #[serde(default)]
    pub retry: Vec<Retry>,
    #[serde(default)]
    pub catch: Vec<Catch>,
}

/// A retry policy for a task (compiles to an ASL `Retry` entry).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Retry {
    /// Error names to match (ASL `ErrorEquals`); e.g. `["States.Timeout"]`.
    pub errors: Vec<String>,
    #[serde(default)]
    pub max_attempts: Option<u32>,
    #[serde(default)]
    pub interval_seconds: Option<u32>,
    #[serde(default)]
    pub backoff_rate: Option<f64>,
}

/// An error handler for a task (compiles to an ASL `Catch` entry).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Catch {
    /// Error names to match (ASL `ErrorEquals`).
    pub errors: Vec<String>,
    /// Step to route to when caught.
    pub next: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WaitStep {
    pub id: String,
    /// Fixed delay in seconds.
    pub seconds: u32,
    #[serde(default)]
    pub next: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Gateway {
    pub id: String,
    pub branches: Vec<GatewayBranch>,
    /// Step taken when no branch matches.
    pub default: String,
}

/// A structured branch condition (`variable <op> value`) that maps cleanly to an
/// ASL Choice rule. Free-expression gateways are future work (see RFC 0003).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GatewayBranch {
    /// Field name in the workflow data (becomes `$.<variable>` in ASL).
    pub variable: String,
    pub op: Comparison,
    pub value: Value,
    pub next: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Comparison {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EndStep {
    pub id: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_minimal_decision() {
        let json = serde_json::json!({
            "id": "d1",
            "name": "Demo",
            "inputs": [{"name": "age", "type": {"kind": "integer"}}],
            "outputs": [{"name": "ok", "type": {"kind": "boolean"}}],
            "nodes": [
                {"type": "decision_table", "id": "t1",
                 "hit_policy": "first",
                 "inputs": [{"expr": "age"}],
                 "outputs": [{"name": "ok"}],
                 "rules": [
                    {"id": "r1", "when": [">= 18"], "then": [{"value": true}]},
                    {"when": ["-"], "then": [{"value": false}]}
                 ]},
                {"type": "output", "id": "out",
                 "bindings": [{"output": "ok", "value": {"expr": "ok"}}]}
            ]
        });
        let d: Decision = serde_json::from_value(json).unwrap();
        assert_eq!(d.id, "d1");
        assert_eq!(d.nodes.len(), 2);
        assert_eq!(d.nodes[0].type_tag(), "decision_table");
        match &d.nodes[0] {
            Node::DecisionTable(t) => {
                assert_eq!(t.hit_policy, HitPolicy::First);
                assert_eq!(t.rules.len(), 2);
                assert!(matches!(t.rules[0].then[0], Term::Literal { .. }));
            }
            _ => panic!("expected decision table"),
        }
    }

    #[test]
    fn term_untagged_discriminates_expr_vs_literal() {
        let expr: Term = serde_json::from_value(serde_json::json!({"expr": "a + b"})).unwrap();
        let lit: Term = serde_json::from_value(serde_json::json!({"value": 42})).unwrap();
        assert!(matches!(expr, Term::Expr { .. }));
        assert!(matches!(lit, Term::Literal { .. }));
    }

    #[test]
    fn version_support() {
        assert!(is_supported_version("0.1.0"));
        assert!(is_supported_version("0.1.7"));
        assert!(!is_supported_version("0.2.0"));
        assert!(!is_supported_version("1.0.0"));
    }

    #[test]
    fn human_task_deadline_fields_round_trip_when_present() {
        let json = serde_json::json!({
            "type": "human_task",
            "id": "review",
            "assignee": "credit-team",
            "next": "done",
            "deadline_seconds": 300,
            "on_deadline": "escalate"
        });
        let step: Step = serde_json::from_value(json).unwrap();
        let Step::HumanTask(h) = &step else {
            panic!("expected human_task");
        };
        assert_eq!(h.deadline_seconds, Some(300));
        assert_eq!(h.on_deadline.as_deref(), Some("escalate"));

        let out = serde_json::to_value(&step).unwrap();
        assert_eq!(out["deadline_seconds"], 300);
        assert_eq!(out["on_deadline"], "escalate");
    }

    #[test]
    fn human_task_deadline_fields_absent_stay_absent() {
        let json = serde_json::json!({
            "type": "human_task",
            "id": "review",
            "assignee": "credit-team",
            "next": "done"
        });
        let step: Step = serde_json::from_value(json).unwrap();
        let Step::HumanTask(h) = &step else {
            panic!("expected human_task");
        };
        assert_eq!(h.deadline_seconds, None);
        assert_eq!(h.on_deadline, None);

        let out = serde_json::to_value(&step).unwrap();
        assert!(
            out.get("deadline_seconds").is_none(),
            "deadline_seconds should be omitted when absent, got: {out}"
        );
        assert!(
            out.get("on_deadline").is_none(),
            "on_deadline should be omitted when absent, got: {out}"
        );
    }
}
