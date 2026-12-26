//! Structural and expression validation for RuleFlow projects.
//!
//! Produces a flat list of coded errors, each carrying a JSON pointer into the
//! project document so editors can highlight the exact offending node. This is
//! the same report surfaced in the browser (via WASM) and on the server.

use std::collections::BTreeSet;

use ruleflow_expr::{parse, parse_condition};
use ruleflow_model::{Decision, Node, RuleFlowProject, Term};
use serde::{Deserialize, Serialize};

/// A single validation finding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationError {
    /// Stable machine code, e.g. `EXPR_PARSE_ERROR`, `TABLE_INPUT_ARITY`.
    pub code: String,
    /// JSON pointer to the offending location, e.g. `/decisions/0/nodes/2/expr`.
    pub pointer: String,
    pub message: String,
}

/// Outcome of validating a project.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ValidationReport {
    pub errors: Vec<ValidationError>,
}

impl ValidationReport {
    pub fn is_ok(&self) -> bool {
        self.errors.is_empty()
    }
}

struct Ctx {
    errors: Vec<ValidationError>,
}

impl Ctx {
    fn push(&mut self, code: &str, pointer: impl Into<String>, message: impl Into<String>) {
        self.errors.push(ValidationError {
            code: code.to_string(),
            pointer: pointer.into(),
            message: message.into(),
        });
    }

    /// Validate a free expression string; records `EXPR_PARSE_ERROR` on failure.
    fn check_expr(&mut self, src: &str, pointer: &str) {
        if let Err(e) = parse(src) {
            self.push("EXPR_PARSE_ERROR", pointer, format!("`{src}`: {e}"));
        }
    }

    fn check_term(&mut self, term: &Term, pointer: &str) {
        if let Term::Expr { expr } = term {
            self.check_expr(expr, pointer);
        }
    }
}

/// Validate a whole project.
pub fn validate_project(project: &RuleFlowProject) -> ValidationReport {
    let mut ctx = Ctx { errors: Vec::new() };

    if !ruleflow_model::is_supported_version(&project.model_version) {
        ctx.push(
            "MODEL_VERSION_UNSUPPORTED",
            "/model_version",
            format!(
                "model version `{}` is not supported by this engine (expected {})",
                project.model_version,
                ruleflow_model::MODEL_VERSION
            ),
        );
    }

    let schema_ids: BTreeSet<&str> = project.schemas.iter().map(|s| s.id.as_str()).collect();
    check_unique(
        &mut ctx,
        project.schemas.iter().map(|s| s.id.as_str()),
        "/schemas",
        "DUPLICATE_SCHEMA_ID",
        "schema id",
    );

    // Object field references must resolve to a known schema.
    for (si, schema) in project.schemas.iter().enumerate() {
        for (fi, field) in schema.fields.iter().enumerate() {
            if let ruleflow_model::DataType::Object { schema: ref_id } = &field.data_type {
                if !schema_ids.contains(ref_id.as_str()) {
                    ctx.push(
                        "UNKNOWN_SCHEMA_REF",
                        format!("/schemas/{si}/fields/{fi}/type/schema"),
                        format!(
                            "field `{}` references unknown schema `{ref_id}`",
                            field.name
                        ),
                    );
                }
            }
        }
    }

    check_unique(
        &mut ctx,
        project.decisions.iter().map(|d| d.id.as_str()),
        "/decisions",
        "DUPLICATE_DECISION_ID",
        "decision id",
    );

    // Check for reserved namespace conflicts in decision inputs and outputs.
    let reserved = ["decisions", "tasks"];
    for (di, decision) in project.decisions.iter().enumerate() {
        // Check inputs for reserved names.
        for (fi, field) in decision.inputs.iter().enumerate() {
            if reserved.contains(&field.name.as_str()) {
                ctx.push(
                    "RESERVED_NAMESPACE",
                    format!("/decisions/{di}/inputs/{fi}/name"),
                    format!(
                        "field `{}` uses the reserved workflow namespace key (`decisions`/`tasks` are reserved for result-merge)",
                        field.name
                    ),
                );
            }
        }
        // Check outputs for reserved names.
        for (fi, field) in decision.outputs.iter().enumerate() {
            if reserved.contains(&field.name.as_str()) {
                ctx.push(
                    "RESERVED_NAMESPACE",
                    format!("/decisions/{di}/outputs/{fi}/name"),
                    format!(
                        "field `{}` uses the reserved workflow namespace key (`decisions`/`tasks` are reserved for result-merge)",
                        field.name
                    ),
                );
            }
        }
    }

    let decision_ids: BTreeSet<&str> = project.decisions.iter().map(|d| d.id.as_str()).collect();
    for (di, decision) in project.decisions.iter().enumerate() {
        validate_decision(&mut ctx, decision, &format!("/decisions/{di}"));
    }

    // Test suites must reference an existing decision.
    for (ti, suite) in project.test_suites.iter().enumerate() {
        if !decision_ids.contains(suite.decision.as_str()) {
            ctx.push(
                "UNKNOWN_TEST_DECISION",
                format!("/test_suites/{ti}/decision"),
                format!(
                    "test suite references unknown decision `{}`",
                    suite.decision
                ),
            );
        }
    }

    // Workflows: id uniqueness, structural/referential integrity (via the ASL
    // compiler), and decision-task references.
    check_unique(
        &mut ctx,
        project.workflows.iter().map(|w| w.id.as_str()),
        "/workflows",
        "DUPLICATE_WORKFLOW_ID",
        "workflow id",
    );
    for (wi, wf) in project.workflows.iter().enumerate() {
        let wp = format!("/workflows/{wi}");
        // Referential integrity of `next`/gateway/catch/on_deadline targets is
        // enforced by the ASL compiler itself (it walks every scope, including
        // nested parallel branches, via the same `target()` check used for
        // `next`), so an unknown `on_deadline` step surfaces here as
        // `WORKFLOW_INVALID`.
        if let Err(e) = ruleflow_workflow::compile_to_asl(wf) {
            ctx.push("WORKFLOW_INVALID", &wp, e.to_string());
        }
        for (si, step) in wf.steps.iter().enumerate() {
            let (kind, decision) = match step {
                ruleflow_model::Step::DecisionTask(d) => ("decision task", Some(&d.decision)),
                ruleflow_model::Step::ServiceTask(s) => ("service task", s.decision.as_ref()),
                _ => continue,
            };
            if let Some(d) = decision {
                if !decision_ids.contains(d.as_str()) {
                    ctx.push(
                        "UNKNOWN_DECISION_REF",
                        format!("{wp}/steps/{si}/decision"),
                        format!("{kind} references unknown decision `{d}`"),
                    );
                }
            }
        }
        check_human_task_deadlines(&mut ctx, &wf.steps, &wp);
    }

    ValidationReport { errors: ctx.errors }
}

fn validate_decision(ctx: &mut Ctx, decision: &Decision, base: &str) {
    check_unique(
        ctx,
        decision.nodes.iter().map(Node::id),
        &format!("{base}/nodes"),
        "DUPLICATE_NODE_ID",
        "node id",
    );

    let output_names: BTreeSet<&str> = decision.outputs.iter().map(|f| f.name.as_str()).collect();

    for (ni, node) in decision.nodes.iter().enumerate() {
        let np = format!("{base}/nodes/{ni}");
        match node {
            Node::Input(_) => {}
            Node::Expression(n) => ctx.check_expr(&n.expr, &format!("{np}/expr")),
            Node::Switch(n) => {
                for (ci, case) in n.cases.iter().enumerate() {
                    ctx.check_expr(&case.when, &format!("{np}/cases/{ci}/when"));
                    ctx.check_term(&case.then, &format!("{np}/cases/{ci}/then"));
                }
                if let Some(default) = &n.default {
                    ctx.check_term(default, &format!("{np}/default"));
                }
            }
            Node::DecisionTable(n) => {
                for (ii, col) in n.inputs.iter().enumerate() {
                    ctx.check_expr(&col.expr, &format!("{np}/inputs/{ii}/expr"));
                }
                for (ri, rule) in n.rules.iter().enumerate() {
                    let rp = format!("{np}/rules/{ri}");
                    if rule.when.len() != n.inputs.len() {
                        ctx.push(
                            "TABLE_INPUT_ARITY",
                            format!("{rp}/when"),
                            format!(
                                "rule has {} condition cell(s) but the table has {} input column(s)",
                                rule.when.len(),
                                n.inputs.len()
                            ),
                        );
                    }
                    if rule.then.len() != n.outputs.len() {
                        ctx.push(
                            "TABLE_OUTPUT_ARITY",
                            format!("{rp}/then"),
                            format!(
                                "rule has {} result cell(s) but the table has {} output column(s)",
                                rule.then.len(),
                                n.outputs.len()
                            ),
                        );
                    }
                    for (ci, cell) in rule.when.iter().enumerate() {
                        if let Err(e) = parse_condition(cell) {
                            ctx.push(
                                "CELL_PARSE_ERROR",
                                format!("{rp}/when/{ci}"),
                                format!("`{cell}`: {e}"),
                            );
                        }
                    }
                    for (ci, term) in rule.then.iter().enumerate() {
                        ctx.check_term(term, &format!("{rp}/then/{ci}"));
                    }
                }
            }
            Node::Output(n) => {
                for (bi, b) in n.bindings.iter().enumerate() {
                    let bp = format!("{np}/bindings/{bi}");
                    if !output_names.contains(b.output.as_str()) {
                        ctx.push(
                            "UNKNOWN_OUTPUT_BINDING",
                            format!("{bp}/output"),
                            format!(
                                "binding targets `{}`, not a declared decision output",
                                b.output
                            ),
                        );
                    }
                    ctx.check_term(&b.value, &format!("{bp}/value"));
                }
            }
        }
    }
}

/// Validate `human_task` deadline fields: `deadline_seconds` (when set) must
/// be >= 1, and `deadline_seconds`/`on_deadline` must be set together — one
/// without the other is either a no-op escalation target (dangling) or a
/// deadline with nowhere to route (silently unhandled `States.Timeout`).
/// Recurses into `parallel` branches so nested human tasks are covered too;
/// `on_deadline`'s *target* validity is checked separately by the ASL
/// compiler (see the `WORKFLOW_INVALID` check above), which already walks
/// every scope correctly.
fn check_human_task_deadlines(ctx: &mut Ctx, steps: &[ruleflow_model::Step], base: &str) {
    for (si, step) in steps.iter().enumerate() {
        let sp = format!("{base}/steps/{si}");
        match step {
            ruleflow_model::Step::HumanTask(h) => {
                if let Some(secs) = h.deadline_seconds {
                    if secs < 1 {
                        ctx.push(
                            "HUMAN_TASK_DEADLINE_TOO_SHORT",
                            format!("{sp}/deadline_seconds"),
                            format!(
                                "human task `{}`: deadline_seconds must be >= 1 (got {secs})",
                                h.id
                            ),
                        );
                    }
                }
                match (h.deadline_seconds.is_some(), h.on_deadline.is_some()) {
                    (true, false) => {
                        ctx.push(
                            "HUMAN_TASK_DEADLINE_MISSING_ON_DEADLINE",
                            format!("{sp}/on_deadline"),
                            format!(
                                "human task `{}` sets deadline_seconds but has no on_deadline escalation target",
                                h.id
                            ),
                        );
                    }
                    (false, true) => {
                        ctx.push(
                            "HUMAN_TASK_DEADLINE_DANGLING_ON_DEADLINE",
                            format!("{sp}/on_deadline"),
                            format!(
                                "human task `{}` sets on_deadline without deadline_seconds (dangling escalation)",
                                h.id
                            ),
                        );
                    }
                    _ => {}
                }
            }
            ruleflow_model::Step::Parallel(p) => {
                for (bi, branch) in p.branches.iter().enumerate() {
                    check_human_task_deadlines(ctx, &branch.steps, &format!("{sp}/branches/{bi}"));
                }
            }
            _ => {}
        }
    }
}

fn check_unique<'a>(
    ctx: &mut Ctx,
    ids: impl Iterator<Item = &'a str>,
    pointer: &str,
    code: &str,
    label: &str,
) {
    let mut seen = BTreeSet::new();
    for id in ids {
        if !seen.insert(id) {
            ctx.push(code, pointer, format!("duplicate {label} `{id}`"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(json: serde_json::Value) -> RuleFlowProject {
        serde_json::from_value(json).expect("project parses")
    }

    #[test]
    fn clean_project_validates() {
        let p = project(serde_json::json!({
            "model_version": "0.1.0",
            "decisions": [{
                "id": "d", "name": "D",
                "inputs": [{"name": "age", "type": {"kind": "integer"}}],
                "outputs": [{"name": "ok", "type": {"kind": "boolean"}}],
                "nodes": [
                    {"type": "decision_table", "id": "t",
                     "inputs": [{"expr": "age"}], "outputs": [{"name": "ok"}],
                     "rules": [{"when": [">= 18"], "then": [{"value": true}]},
                               {"when": ["-"], "then": [{"value": false}]}]},
                    {"type": "output", "id": "o",
                     "bindings": [{"output": "ok", "value": {"expr": "ok"}}]}
                ]
            }]
        }));
        let report = validate_project(&p);
        assert!(report.is_ok(), "unexpected errors: {:?}", report.errors);
    }

    #[test]
    fn catches_bad_version_expr_arity_and_binding() {
        let p = project(serde_json::json!({
            "model_version": "9.9.9",
            "decisions": [{
                "id": "d", "name": "D",
                "inputs": [{"name": "age", "type": {"kind": "integer"}}],
                "outputs": [{"name": "ok", "type": {"kind": "boolean"}}],
                "nodes": [
                    {"type": "expression", "id": "e", "output": "x", "expr": "age +"},
                    {"type": "decision_table", "id": "t",
                     "inputs": [{"expr": "age"}], "outputs": [{"name": "ok"}],
                     "rules": [{"when": [">= 18", "-"], "then": [{"value": true}]}]},
                    {"type": "output", "id": "o",
                     "bindings": [{"output": "nope", "value": {"value": true}}]}
                ]
            }]
        }));
        let report = validate_project(&p);
        let codes: BTreeSet<&str> = report.errors.iter().map(|e| e.code.as_str()).collect();
        assert!(codes.contains("MODEL_VERSION_UNSUPPORTED"));
        assert!(codes.contains("EXPR_PARSE_ERROR"));
        assert!(codes.contains("TABLE_INPUT_ARITY"));
        assert!(codes.contains("UNKNOWN_OUTPUT_BINDING"));
        // Pointers locate the problem precisely.
        assert!(report
            .errors
            .iter()
            .any(|e| e.pointer == "/decisions/0/nodes/0/expr"));
    }

    #[test]
    fn duplicate_decision_ids_are_flagged() {
        let p = project(serde_json::json!({
            "model_version": "0.1.0",
            "decisions": [
                {"id": "dup", "name": "A"},
                {"id": "dup", "name": "B"}
            ]
        }));
        let report = validate_project(&p);
        assert!(report
            .errors
            .iter()
            .any(|e| e.code == "DUPLICATE_DECISION_ID"));
    }

    #[test]
    fn reserved_namespace_in_decision_inputs_is_flagged() {
        let p = project(serde_json::json!({
            "model_version": "0.1.0",
            "decisions": [{
                "id": "d", "name": "D",
                "inputs": [{"name": "decisions", "type": {"kind": "string"}}],
                "outputs": [{"name": "ok", "type": {"kind": "boolean"}}],
                "nodes": [
                    {"type": "output", "id": "o",
                     "bindings": [{"output": "ok", "value": {"value": true}}]}
                ]
            }]
        }));
        let report = validate_project(&p);
        assert!(report
            .errors
            .iter()
            .any(|e| e.code == "RESERVED_NAMESPACE" && e.pointer == "/decisions/0/inputs/0/name"));
    }

    #[test]
    fn reserved_namespace_in_decision_outputs_is_flagged() {
        let p = project(serde_json::json!({
            "model_version": "0.1.0",
            "decisions": [{
                "id": "d", "name": "D",
                "inputs": [{"name": "age", "type": {"kind": "integer"}}],
                "outputs": [{"name": "tasks", "type": {"kind": "boolean"}}],
                "nodes": [
                    {"type": "output", "id": "o",
                     "bindings": [{"output": "tasks", "value": {"value": true}}]}
                ]
            }]
        }));
        let report = validate_project(&p);
        assert!(report
            .errors
            .iter()
            .any(|e| e.code == "RESERVED_NAMESPACE" && e.pointer == "/decisions/0/outputs/0/name"));
    }

    #[test]
    fn decision_without_reserved_namespace_validates() {
        let p = project(serde_json::json!({
            "model_version": "0.1.0",
            "decisions": [{
                "id": "d", "name": "D",
                "inputs": [{"name": "age", "type": {"kind": "integer"}}],
                "outputs": [{"name": "ok", "type": {"kind": "boolean"}}],
                "nodes": [
                    {"type": "output", "id": "o",
                     "bindings": [{"output": "ok", "value": {"value": true}}]}
                ]
            }]
        }));
        let report = validate_project(&p);
        assert!(!report.errors.iter().any(|e| e.code == "RESERVED_NAMESPACE"));
    }

    fn workflow_with_human_task(step_extra: serde_json::Value) -> serde_json::Value {
        let mut step = serde_json::json!({
            "type": "human_task", "id": "review", "assignee": "ops", "next": "done"
        });
        step.as_object_mut()
            .unwrap()
            .extend(step_extra.as_object().unwrap().clone());
        serde_json::json!({
            "model_version": "0.1.0",
            "workflows": [{
                "id": "w", "start": "review",
                "steps": [step, {"type": "end", "id": "done"}, {"type": "end", "id": "escalated"}]
            }]
        })
    }

    #[test]
    fn deadline_without_on_deadline_is_flagged() {
        let p = project(workflow_with_human_task(
            serde_json::json!({"deadline_seconds": 300}),
        ));
        let report = validate_project(&p);
        assert!(
            report
                .errors
                .iter()
                .any(|e| e.code == "HUMAN_TASK_DEADLINE_MISSING_ON_DEADLINE"),
            "expected HUMAN_TASK_DEADLINE_MISSING_ON_DEADLINE, got: {:?}",
            report.errors
        );
    }

    #[test]
    fn on_deadline_unknown_step_is_flagged() {
        let p = project(workflow_with_human_task(serde_json::json!({
            "deadline_seconds": 300, "on_deadline": "nowhere"
        })));
        let report = validate_project(&p);
        assert!(
            report.errors.iter().any(|e| e.code == "WORKFLOW_INVALID"),
            "expected WORKFLOW_INVALID for unknown on_deadline target, got: {:?}",
            report.errors
        );
    }

    #[test]
    fn on_deadline_without_deadline_is_flagged() {
        let p = project(workflow_with_human_task(serde_json::json!({
            "on_deadline": "escalated"
        })));
        let report = validate_project(&p);
        assert!(
            report
                .errors
                .iter()
                .any(|e| e.code == "HUMAN_TASK_DEADLINE_DANGLING_ON_DEADLINE"),
            "expected HUMAN_TASK_DEADLINE_DANGLING_ON_DEADLINE, got: {:?}",
            report.errors
        );
    }

    #[test]
    fn deadline_below_one_second_is_flagged() {
        let p = project(workflow_with_human_task(serde_json::json!({
            "deadline_seconds": 0, "on_deadline": "escalated"
        })));
        let report = validate_project(&p);
        assert!(
            report
                .errors
                .iter()
                .any(|e| e.code == "HUMAN_TASK_DEADLINE_TOO_SHORT"),
            "expected HUMAN_TASK_DEADLINE_TOO_SHORT, got: {:?}",
            report.errors
        );
    }

    #[test]
    fn valid_deadline_combo_validates() {
        let p = project(workflow_with_human_task(serde_json::json!({
            "deadline_seconds": 300, "on_deadline": "escalated"
        })));
        let report = validate_project(&p);
        assert!(report.is_ok(), "unexpected errors: {:?}", report.errors);
    }
}
