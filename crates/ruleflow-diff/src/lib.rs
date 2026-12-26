//! Semantic diff between two RuleFlow projects.
//!
//! Governance needs to show *what changed* between two release versions in
//! product terms — decisions, nodes, table rules, workflows, steps — not as a
//! raw text or JSON-line diff. Entities are matched by their stable `id`, and
//! equality is decided on `serde_json::Value`, whose object maps are key-ordered
//! (no `preserve_order` feature), so field reordering is not a change and the
//! same pair of projects always yields the identical diff. That determinism is
//! a requirement for an auditable change history.
//!
//! The diff is descriptive, not a merge patch: it answers "what is different"
//! for a reviewer/approver; it does not encode how to transform one side into
//! the other.

use ruleflow_model::{Decision, Node, Rule, RuleFlowProject, Step, Workflow};
use serde::{Deserialize, Serialize};

fn is_false(b: &bool) -> bool {
    !*b
}

fn json_eq<A: Serialize, B: Serialize>(a: &A, b: &B) -> bool {
    serde_json::to_value(a).ok() == serde_json::to_value(b).ok()
}

/// How an entity changed between the two sides of a diff.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Added,
    Removed,
    Modified,
}

/// Aggregate counts across every entity in a diff.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Summary {
    pub added: usize,
    pub removed: usize,
    pub modified: usize,
}

impl Summary {
    fn record(&mut self, change: ChangeKind) {
        match change {
            ChangeKind::Added => self.added += 1,
            ChangeKind::Removed => self.removed += 1,
            ChangeKind::Modified => self.modified += 1,
        }
    }
}

/// Top-level diff of a project: its decisions and workflows.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProjectDiff {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decisions: Vec<DecisionDiff>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub workflows: Vec<WorkflowDiff>,
}

impl ProjectDiff {
    pub fn is_empty(&self) -> bool {
        self.decisions.is_empty() && self.workflows.is_empty()
    }

    /// Counts of added/removed/modified across decisions and workflows.
    pub fn summary(&self) -> Summary {
        let mut s = Summary::default();
        for d in &self.decisions {
            s.record(d.change);
        }
        for w in &self.workflows {
            s.record(w.change);
        }
        s
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DecisionDiff {
    pub id: String,
    pub name: String,
    pub change: ChangeKind,
    /// Whether the declared inputs/outputs changed (only meaningful when modified).
    #[serde(default, skip_serializing_if = "is_false")]
    pub io_changed: bool,
    /// Node-level changes (only populated when modified).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nodes: Vec<NodeDiff>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeDiff {
    pub id: String,
    pub node_type: String,
    pub change: ChangeKind,
    /// Human-readable summary of a modification (e.g. decision-table rule counts).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkflowDiff {
    pub id: String,
    pub name: String,
    pub change: ChangeKind,
    /// Step-level changes (only populated when modified).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<StepDiff>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StepDiff {
    pub id: String,
    pub step_type: String,
    pub change: ChangeKind,
}

/// Diff two whole projects.
pub fn diff_projects(from: &RuleFlowProject, to: &RuleFlowProject) -> ProjectDiff {
    ProjectDiff {
        decisions: diff_decisions(&from.decisions, &to.decisions),
        workflows: diff_workflows(&from.workflows, &to.workflows),
    }
}

/// Diff two projects from their JSON forms (used by the WASM bindings and the
/// engine HTTP service).
pub fn diff_projects_json(from_json: &str, to_json: &str) -> Result<ProjectDiff, String> {
    let from: RuleFlowProject =
        serde_json::from_str(from_json).map_err(|e| format!("invalid 'from' project JSON: {e}"))?;
    let to: RuleFlowProject =
        serde_json::from_str(to_json).map_err(|e| format!("invalid 'to' project JSON: {e}"))?;
    Ok(diff_projects(&from, &to))
}

fn diff_decisions(from: &[Decision], to: &[Decision]) -> Vec<DecisionDiff> {
    let mut out = Vec::new();
    for old in from {
        match to.iter().find(|d| d.id == old.id) {
            None => out.push(DecisionDiff {
                id: old.id.clone(),
                name: old.name.clone(),
                change: ChangeKind::Removed,
                io_changed: false,
                nodes: Vec::new(),
            }),
            Some(new) if !json_eq(old, new) => {
                let io_changed =
                    !json_eq(&old.inputs, &new.inputs) || !json_eq(&old.outputs, &new.outputs);
                out.push(DecisionDiff {
                    id: new.id.clone(),
                    name: new.name.clone(),
                    change: ChangeKind::Modified,
                    io_changed,
                    nodes: diff_nodes(&old.nodes, &new.nodes),
                });
            }
            Some(_) => {} // identical
        }
    }
    for new in to {
        if !from.iter().any(|d| d.id == new.id) {
            out.push(DecisionDiff {
                id: new.id.clone(),
                name: new.name.clone(),
                change: ChangeKind::Added,
                io_changed: false,
                nodes: Vec::new(),
            });
        }
    }
    out
}

fn diff_nodes(from: &[Node], to: &[Node]) -> Vec<NodeDiff> {
    let mut out = Vec::new();
    for old in from {
        match to.iter().find(|n| n.id() == old.id()) {
            None => out.push(NodeDiff {
                id: old.id().to_string(),
                node_type: old.type_tag().to_string(),
                change: ChangeKind::Removed,
                detail: None,
            }),
            Some(new) if !json_eq(old, new) => out.push(NodeDiff {
                id: new.id().to_string(),
                node_type: new.type_tag().to_string(),
                change: ChangeKind::Modified,
                detail: node_detail(old, new),
            }),
            Some(_) => {}
        }
    }
    for new in to {
        if !from.iter().any(|n| n.id() == new.id()) {
            out.push(NodeDiff {
                id: new.id().to_string(),
                node_type: new.type_tag().to_string(),
                change: ChangeKind::Added,
                detail: None,
            });
        }
    }
    out
}

/// Extra context for a modified node. For decision tables we report how the
/// rule set changed, since that is where business logic usually lives.
fn node_detail(old: &Node, new: &Node) -> Option<String> {
    if let (Node::DecisionTable(o), Node::DecisionTable(n)) = (old, new) {
        let s = rule_summary(&o.rules, &n.rules);
        return Some(format!("rules +{} -{} ~{}", s.added, s.removed, s.modified));
    }
    None
}

fn rule_id(r: &Rule, index: usize) -> String {
    r.id.clone().unwrap_or_else(|| format!("r{index}"))
}

/// Match rules by their effective id (`id`, else positional `r{index}`).
fn rule_summary(from: &[Rule], to: &[Rule]) -> Summary {
    let mut s = Summary::default();
    let from_ids: Vec<String> = from
        .iter()
        .enumerate()
        .map(|(i, r)| rule_id(r, i))
        .collect();
    let to_ids: Vec<String> = to.iter().enumerate().map(|(i, r)| rule_id(r, i)).collect();
    for (i, old) in from.iter().enumerate() {
        match to_ids.iter().position(|id| id == &from_ids[i]) {
            None => s.record(ChangeKind::Removed),
            Some(j) if !json_eq(old, &to[j]) => s.record(ChangeKind::Modified),
            Some(_) => {}
        }
    }
    for id in &to_ids {
        if !from_ids.contains(id) {
            s.record(ChangeKind::Added);
        }
    }
    s
}

fn diff_workflows(from: &[Workflow], to: &[Workflow]) -> Vec<WorkflowDiff> {
    let mut out = Vec::new();
    for old in from {
        match to.iter().find(|w| w.id == old.id) {
            None => out.push(WorkflowDiff {
                id: old.id.clone(),
                name: old.name.clone(),
                change: ChangeKind::Removed,
                steps: Vec::new(),
            }),
            Some(new) if !json_eq(old, new) => out.push(WorkflowDiff {
                id: new.id.clone(),
                name: new.name.clone(),
                change: ChangeKind::Modified,
                steps: diff_steps(&old.steps, &new.steps),
            }),
            Some(_) => {}
        }
    }
    for new in to {
        if !from.iter().any(|w| w.id == new.id) {
            out.push(WorkflowDiff {
                id: new.id.clone(),
                name: new.name.clone(),
                change: ChangeKind::Added,
                steps: Vec::new(),
            });
        }
    }
    out
}

fn diff_steps(from: &[Step], to: &[Step]) -> Vec<StepDiff> {
    let mut out = Vec::new();
    for old in from {
        match to.iter().find(|s| s.id() == old.id()) {
            None => out.push(StepDiff {
                id: old.id().to_string(),
                step_type: old.type_tag().to_string(),
                change: ChangeKind::Removed,
            }),
            Some(new) if !json_eq(old, new) => out.push(StepDiff {
                id: new.id().to_string(),
                step_type: new.type_tag().to_string(),
                change: ChangeKind::Modified,
            }),
            Some(_) => {}
        }
    }
    for new in to {
        if !from.iter().any(|s| s.id() == new.id()) {
            out.push(StepDiff {
                id: new.id().to_string(),
                step_type: new.type_tag().to_string(),
                change: ChangeKind::Added,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(decisions: serde_json::Value, workflows: serde_json::Value) -> RuleFlowProject {
        serde_json::from_value(serde_json::json!({
            "model_version": "0.1.0",
            "decisions": decisions,
            "workflows": workflows,
        }))
        .unwrap()
    }

    fn loan_v1() -> serde_json::Value {
        serde_json::json!([{
            "id": "loan", "name": "Loan",
            "inputs": [{"name": "score", "type": {"kind": "integer"}}],
            "outputs": [{"name": "tier", "type": {"kind": "string"}}],
            "nodes": [
                {"type": "decision_table", "id": "t", "hit_policy": "first",
                 "inputs": [{"expr": "score"}], "outputs": [{"name": "tier"}],
                 "rules": [
                    {"id": "r1", "when": [">= 700"], "then": [{"value": "LOW"}]},
                    {"id": "r2", "when": ["-"], "then": [{"value": "HIGH"}]}
                 ]},
                {"type": "output", "id": "o",
                 "bindings": [{"output": "tier", "value": {"expr": "tier"}}]}
            ]
        }])
    }

    #[test]
    fn identical_projects_have_empty_diff() {
        let p = project(loan_v1(), serde_json::json!([]));
        let q = project(loan_v1(), serde_json::json!([]));
        let d = diff_projects(&p, &q);
        assert!(d.is_empty());
        assert_eq!(d.summary(), Summary::default());
    }

    #[test]
    fn detects_added_and_removed_decisions() {
        let from = project(serde_json::json!([]), serde_json::json!([]));
        let to = project(loan_v1(), serde_json::json!([]));
        let added = diff_projects(&from, &to);
        assert_eq!(added.decisions.len(), 1);
        assert_eq!(added.decisions[0].change, ChangeKind::Added);
        assert_eq!(added.summary().added, 1);

        let removed = diff_projects(&to, &from);
        assert_eq!(removed.decisions[0].change, ChangeKind::Removed);
        assert_eq!(removed.summary().removed, 1);
    }

    #[test]
    fn modified_decision_reports_node_and_rule_changes() {
        // v2: add a rule and tweak an output binding's node? Just change rules.
        let mut v2 = loan_v1();
        let nodes = v2[0]["nodes"][0]["rules"].as_array_mut().unwrap();
        // change r1 threshold (modify) and add r3 before the wildcard.
        nodes[0] = serde_json::json!({"id": "r1", "when": [">= 720"], "then": [{"value": "LOW"}]});
        nodes.insert(
            1,
            serde_json::json!({"id": "r3", "when": [">= 650"], "then": [{"value": "MED"}]}),
        );

        let from = project(loan_v1(), serde_json::json!([]));
        let to = project(v2, serde_json::json!([]));
        let d = diff_projects(&from, &to);

        assert_eq!(d.decisions.len(), 1);
        let dec = &d.decisions[0];
        assert_eq!(dec.change, ChangeKind::Modified);
        assert!(!dec.io_changed);
        assert_eq!(dec.nodes.len(), 1);
        let node = &dec.nodes[0];
        assert_eq!(node.node_type, "decision_table");
        assert_eq!(node.change, ChangeKind::Modified);
        // r1 modified, r3 added, r2 unchanged → "+1 -0 ~1"
        assert_eq!(node.detail.as_deref(), Some("rules +1 -0 ~1"));
    }

    #[test]
    fn io_change_is_flagged() {
        let mut v2 = loan_v1();
        v2[0]["inputs"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"name": "income", "type": {"kind": "number"}}));
        let d = diff_projects(
            &project(loan_v1(), serde_json::json!([])),
            &project(v2, serde_json::json!([])),
        );
        assert!(d.decisions[0].io_changed);
    }

    #[test]
    fn detects_workflow_step_changes() {
        let wf_v1 = serde_json::json!([{
            "id": "w", "name": "Onboard", "start": "a",
            "steps": [
                {"type": "service_task", "id": "a", "action": "x", "next": "b"},
                {"type": "end", "id": "b"}
            ]
        }]);
        let wf_v2 = serde_json::json!([{
            "id": "w", "name": "Onboard", "start": "a",
            "steps": [
                {"type": "service_task", "id": "a", "action": "y", "next": "b"},
                {"type": "end", "id": "b"}
            ]
        }]);
        let d = diff_projects(
            &project(serde_json::json!([]), wf_v1),
            &project(serde_json::json!([]), wf_v2),
        );
        assert_eq!(d.workflows.len(), 1);
        assert_eq!(d.workflows[0].change, ChangeKind::Modified);
        assert_eq!(d.workflows[0].steps.len(), 1);
        assert_eq!(d.workflows[0].steps[0].id, "a");
        assert_eq!(d.workflows[0].steps[0].change, ChangeKind::Modified);
    }

    #[test]
    fn json_roundtrip_is_deterministic() {
        let d = diff_projects(
            &project(serde_json::json!([]), serde_json::json!([])),
            &project(loan_v1(), serde_json::json!([])),
        );
        let a = serde_json::to_string(&d).unwrap();
        let b = serde_json::to_string(&d).unwrap();
        assert_eq!(a, b);
    }
}
