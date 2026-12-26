//! Workflow simulation (interpretation) for RuleFlow.
//!
//! Walks a [`Workflow`] step by step, mirroring the AWS Step Functions (ASL)
//! runtime semantics emitted by `compile_to_asl` — so the same decision logic
//! that would run on AWS can be exercised locally, without a deployment.
//!
//! ## ResultPath / namespace mirroring
//!
//! The interpreter mirrors exactly what `compile_to_asl` emits:
//!
//! | Step kind        | Compiler emission                        | Interpreter behaviour                          |
//! |------------------|------------------------------------------|------------------------------------------------|
//! | `DecisionTask`   | `ResultPath: $.decisions.<id>`           | merge outputs under `state["decisions"][id]`   |
//! | `ServiceTask`    | `ResultPath: $.tasks.<id>`               | set `state["tasks"][id] = {}` (mocked)         |
//! | `HumanTask`      | `ResultPath: $.tasks.<id>`               | set `state["tasks"][id] = {}` (mocked)         |
//! | `Wait`           | *(no ResultPath)*                        | no state change                                |
//! | `Gateway`        | ASL Choice (no state write)              | no state change                                |
//! | `Parallel`       | `ResultPath: $.tasks.<id>`               | merge branch outputs under `state["tasks"][id]`|
//! | `End`            | ASL Succeed                              | stop                                           |
//!
//! Parallel shares the `tasks` namespace with `ServiceTask`/`HumanTask` (step
//! ids are unique per workflow, so there's no collision). Its value is a JSON
//! **array** of each branch's final state — `state["tasks"][id] = [branch_0,
//! branch_1, …]` — while the original state is preserved for downstream
//! states. Previously the compiler emitted no `ResultPath` for Parallel, so
//! ASL replaced the *entire* state with that array, breaking any downstream
//! state reading `$.tasks`/`$.decisions` (proven live in the kyc example:
//! `provision -> welcome` failed with `Unable to apply step "tasks" to input
//! [array]`). This was fixed by namespacing Parallel's output like every
//! other worker step.
//!
//! ## Gateway comparison semantics
//!
//! Mirrors the ASL Choice rule types the compiler selects based on the *branch
//! value's* type:
//!
//! | Branch value type | Valid ops              | State value type mismatch |
//! |-------------------|------------------------|---------------------------|
//! | `Number`          | all six                | no match (ASL Numeric*)   |
//! | `String`          | all six                | no match (ASL String*)    |
//! | `Bool`            | `Eq`, `Ne` only        | no match (ASL Boolean*)   |
//! | `Bool`            | `Lt`/`Le`/`Gt`/`Ge`   | `UnsupportedComparison`   |
//! | other types       | —                      | `UnsupportedComparison`   |

use std::collections::BTreeMap;
use std::future::Future;
use std::task::{Context, Poll, Waker};

use ruleflow_model::{Comparison, Decision, ParallelBranch, Step, Workflow};
use ruleflow_value::Value;
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

/// Per-step record produced by [`simulate_workflow`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WfStepTrace {
    pub step_id: String,
    /// `"service_task"` | `"human_task"` | `"decision_task"` | `"wait"` | `"gateway"` | `"parallel"` | `"end"`
    pub step_type: String,
    /// Reason code.  Vocabulary:
    /// - `"DECISION_OK"` — decision evaluated successfully
    /// - `"MOCKED"` — service/human task mocked (no connector)
    /// - `"WAIT"` — wait step; bindings contain `{"seconds": N}`
    /// - `"GATEWAY:branch[{i}]"` — branch i matched; bindings carry `variable`/`op`/`value`
    /// - `"GATEWAY:default"` — no branch matched, took default
    /// - `"PARALLEL:{n} branches"` — parallel step completed; preceding entries carry branch traces
    /// - `"PARALLEL[{i}]:{inner reason}"` — a step inside parallel branch i
    /// - `"END"` — terminal step
    pub reason: String,
    /// Compact per-step data (decision outputs, chosen-branch info, wait seconds, …).
    pub bindings: BTreeMap<String, Value>,
}

/// Outcome of [`simulate_workflow`]: full step trace and the final workflow state.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowTrace {
    pub steps: Vec<WfStepTrace>,
    /// Final state after all steps have executed.
    pub state: BTreeMap<String, Value>,
}

/// Identifies a nested branch by its owning parallel step and zero-based index.
/// Unlike the legacy reason prefix, this is unambiguous when two parallel
/// steps use the same branch index or step ID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowScope {
    pub parallel_step: String,
    pub branch_index: usize,
}

/// Live interpreter event. The observer receives events synchronously, at the
/// point where execution enters a step or produces its trace, including
/// traces emitted before an uncaught error.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum WorkflowEvent {
    StepStarted {
        scope: Vec<WorkflowScope>,
        step_id: String,
        step_type: String,
    },
    StepTrace {
        scope: Vec<WorkflowScope>,
        trace: WfStepTrace,
    },
}

/// A debugger checkpoint with the state of the exact execution scope.
/// A start checkpoint carries the state before the step; trace checkpoints
/// carry the state after the corresponding interpreter operation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowDebugEvent {
    pub event: WorkflowEvent,
    pub state: BTreeMap<String, Value>,
}

/// Errors that can occur during workflow simulation.
#[derive(Debug, Clone, thiserror::Error)]
pub enum WfSimError {
    #[error("start step `{0}` not found in workflow")]
    UnknownStart(String),

    #[error("step `{from}` transitions to unknown step `{to}`")]
    UnknownTarget { from: String, to: String },

    #[error("decision task `{step}` references unknown decision `{decision}`")]
    UnknownDecision { step: String, decision: String },

    #[error("gateway `{step}` branch tests variable `{variable}` which is absent from state")]
    MissingVariable { step: String, variable: String },

    #[error(
        "gateway `{step}` has an unsupported comparison \
         (ordering on bool, or non-comparable branch value type)"
    )]
    UnsupportedComparison { step: String },

    #[error("decision task `{step}` evaluation failed: {source}")]
    Decision {
        step: String,
        #[source]
        source: ruleflow_decision::SimError,
    },

    #[error("step limit {0} exceeded — workflow contains a cycle")]
    StepLimit(usize),

    #[error("task `{step}` failed in simulation with `{error}` and no catch handled it")]
    TaskFailed { step: String, error: String },
}

/// Debugger-specific error, leaving the legacy simulation error enum intact.
#[derive(Debug, thiserror::Error)]
pub enum WorkflowDebugError {
    #[error(transparent)]
    Simulation(#[from] WfSimError),
    #[error("workflow debugger cancelled: {0}")]
    Cancelled(String),
}

/// Per-task simulation override. `fail: Some(err)` fails the task (routing via
/// the model's `catch`); otherwise the task succeeds writing `output` (or `{}`)
/// to `$.tasks.<id>`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TaskMock {
    #[serde(default)]
    pub output: Option<Value>,
    #[serde(default)]
    pub fail: Option<String>,
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

/// Maximum number of step executions before a cycle guard fires.
const STEP_LIMIT: usize = 10_000;

/// Simulate a workflow by walking its steps from [`Workflow::start`].
///
/// Returns a full [`WorkflowTrace`] (every step that executed, plus the final
/// state) or a [`WfSimError`] if the simulation cannot proceed.
///
/// # Arguments
/// - `wf`        — the workflow to interpret
/// - `decisions` — map of decision id → `Decision` (for `decision_task` steps)
/// - `input`     — initial workflow state (arbitrary key/value pairs)
pub fn simulate_workflow(
    wf: &Workflow,
    decisions: &BTreeMap<String, Decision>,
    input: &BTreeMap<String, Value>,
) -> Result<WorkflowTrace, WfSimError> {
    simulate_workflow_with_mocks(wf, decisions, input, &BTreeMap::new())
}

/// Simulate a workflow by walking its steps from [`Workflow::start`], with
/// caller-supplied per-task mocks.
///
/// Same as [`simulate_workflow`], but `mocks` lets a caller override the
/// simulated outcome of individual `service_task`/`human_task` steps (by id):
/// either a custom output written to `$.tasks.<id>`, or a failure that routes
/// through the step's `catch` handlers (or fails the whole simulation if
/// uncaught).
///
/// # Arguments
/// - `wf`        — the workflow to interpret
/// - `decisions` — map of decision id → `Decision` (for `decision_task` steps)
/// - `input`     — initial workflow state (arbitrary key/value pairs)
/// - `mocks`     — map of step id → [`TaskMock`] override
pub fn simulate_workflow_with_mocks(
    wf: &Workflow,
    decisions: &BTreeMap<String, Decision>,
    input: &BTreeMap<String, Value>,
    mocks: &BTreeMap<String, TaskMock>,
) -> Result<WorkflowTrace, WfSimError> {
    run_synchronous(simulate_workflow_inner(
        wf,
        decisions,
        input,
        mocks,
        SyncObserver(None),
    ))
}

/// Run the same interpreter with a synchronous observer. The callback cannot
/// change workflow state or scheduling. All legacy result fields and reason
/// codes are preserved; no clock, I/O, or asynchronous runtime is required.
pub fn simulate_workflow_observed(
    wf: &Workflow,
    decisions: &BTreeMap<String, Decision>,
    input: &BTreeMap<String, Value>,
    mocks: &BTreeMap<String, TaskMock>,
    observer: &mut dyn FnMut(&WorkflowEvent),
) -> Result<WorkflowTrace, WfSimError> {
    run_synchronous(simulate_workflow_inner(
        wf,
        decisions,
        input,
        mocks,
        SyncObserver(Some(observer)),
    ))
}

/// Simulate a workflow with an asynchronous checkpoint observer. Awaiting a
/// checkpoint suspends the same interpreter, without replaying earlier steps.
/// The observer receives scope-local state snapshots and may cancel execution.
/// No executor, timer, or I/O dependency is needed by the engine.
pub async fn simulate_workflow_debug<F, Fut>(
    wf: &Workflow,
    decisions: &BTreeMap<String, Decision>,
    input: &BTreeMap<String, Value>,
    mocks: &BTreeMap<String, TaskMock>,
    observer: F,
) -> Result<WorkflowTrace, WorkflowDebugError>
where
    F: FnMut(WorkflowDebugEvent) -> Fut,
    Fut: Future<Output = Result<(), WorkflowDebugError>>,
{
    simulate_workflow_inner(wf, decisions, input, mocks, DebugObserver(observer)).await
}

// The synchronous adapter never yields. Polling once preserves the legacy API
// without a runtime or a blocking wait.
fn run_synchronous<T>(
    future: impl Future<Output = Result<T, WorkflowDebugError>>,
) -> Result<T, WfSimError> {
    let mut future = std::pin::pin!(future);
    match future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(Ok(value)) => Ok(value),
        Poll::Ready(Err(WorkflowDebugError::Simulation(error))) => Err(error),
        Poll::Ready(Err(WorkflowDebugError::Cancelled(_))) => {
            unreachable!("synchronous workflow observer cannot cancel")
        }
        Poll::Pending => unreachable!("synchronous workflow observer cannot suspend"),
    }
}

trait Observer {
    fn enabled(&self) -> bool;
    async fn observe(
        &mut self,
        event: WorkflowEvent,
        state: &BTreeMap<String, Value>,
    ) -> Result<(), WorkflowDebugError>;
}

struct SyncObserver<'a>(Option<&'a mut dyn FnMut(&WorkflowEvent)>);

impl Observer for SyncObserver<'_> {
    fn enabled(&self) -> bool {
        self.0.is_some()
    }

    async fn observe(
        &mut self,
        event: WorkflowEvent,
        _state: &BTreeMap<String, Value>,
    ) -> Result<(), WorkflowDebugError> {
        if let Some(callback) = self.0.as_mut() {
            callback(&event);
        }
        Ok(())
    }
}

struct DebugObserver<F>(F);

impl<F, Fut> Observer for DebugObserver<F>
where
    F: FnMut(WorkflowDebugEvent) -> Fut,
    Fut: Future<Output = Result<(), WorkflowDebugError>>,
{
    fn enabled(&self) -> bool {
        true
    }

    async fn observe(
        &mut self,
        event: WorkflowEvent,
        state: &BTreeMap<String, Value>,
    ) -> Result<(), WorkflowDebugError> {
        (self.0)(WorkflowDebugEvent {
            event,
            state: state.clone(),
        })
        .await
    }
}

async fn simulate_workflow_inner<O: Observer>(
    wf: &Workflow,
    decisions: &BTreeMap<String, Decision>,
    input: &BTreeMap<String, Value>,
    mocks: &BTreeMap<String, TaskMock>,
    observer: O,
) -> Result<WorkflowTrace, WorkflowDebugError> {
    let step_map: BTreeMap<&str, &Step> = wf.steps.iter().map(|s| (s.id(), s)).collect();

    if !step_map.contains_key(wf.start.as_str()) {
        return Err(WfSimError::UnknownStart(wf.start.clone()).into());
    }

    let mut state = input.clone();
    let mut execution = Execution {
        traces: Vec::new(),
        step_counter: 0,
        scope: Vec::new(),
        observer,
    };

    run_steps(
        &step_map,
        &wf.start,
        decisions,
        &mut state,
        &mut execution,
        mocks,
    )
    .await?;

    Ok(WorkflowTrace {
        steps: execution.traces,
        state,
    })
}

// ---------------------------------------------------------------------------
// Core interpreter loop (shared between top-level and parallel branches)
// ---------------------------------------------------------------------------

struct Execution<O> {
    traces: Vec<WfStepTrace>,
    step_counter: usize,
    scope: Vec<WorkflowScope>,
    observer: O,
}

impl<O: Observer> Execution<O> {
    async fn started(
        &mut self,
        step: &Step,
        state: &BTreeMap<String, Value>,
    ) -> Result<(), WorkflowDebugError> {
        if self.observer.enabled() {
            self.observer
                .observe(
                    WorkflowEvent::StepStarted {
                        scope: self.scope.clone(),
                        step_id: step.id().to_owned(),
                        step_type: step.type_tag().to_owned(),
                    },
                    state,
                )
                .await?;
        }
        Ok(())
    }

    async fn record(
        &mut self,
        mut trace: WfStepTrace,
        state: &BTreeMap<String, Value>,
    ) -> Result<(), WorkflowDebugError> {
        if !self.scope.is_empty() {
            let prefix: String = self
                .scope
                .iter()
                .map(|scope| format!("PARALLEL[{}]:", scope.branch_index))
                .collect();
            trace.reason = format!("{prefix}{}", trace.reason);
        }
        if self.observer.enabled() {
            self.observer
                .observe(
                    WorkflowEvent::StepTrace {
                        scope: self.scope.clone(),
                        trace: trace.clone(),
                    },
                    state,
                )
                .await?;
        }
        self.traces.push(trace);
        Ok(())
    }
}

async fn run_steps<O: Observer>(
    step_map: &BTreeMap<&str, &Step>,
    start: &str,
    decisions: &BTreeMap<String, Decision>,
    state: &mut BTreeMap<String, Value>,
    execution: &mut Execution<O>,
    mocks: &BTreeMap<String, TaskMock>,
) -> Result<(), WorkflowDebugError> {
    let mut current_id: String = start.to_string();

    loop {
        if execution.step_counter >= STEP_LIMIT {
            return Err(WfSimError::StepLimit(STEP_LIMIT).into());
        }
        execution.step_counter += 1;

        // Deref &&Step → &Step (both & are Copy).
        let step: &Step =
            *step_map
                .get(current_id.as_str())
                .ok_or_else(|| WfSimError::UnknownTarget {
                    from: "(interpreter)".to_string(),
                    to: current_id.clone(),
                })?;

        execution.started(step, state).await?;
        match step {
            // ------------------------------------------------------------------
            // DecisionTask
            //
            // Compiler emits: ResultPath = $.decisions.<step_id>
            // Runtime behaviour: pass whole state as decision input
            // (mirrors Parameters: {"input.$": "$"}), then merge outputs under
            // state["decisions"][step_id] without clobbering sibling namespaces.
            // ------------------------------------------------------------------
            Step::DecisionTask(t) => {
                let decision =
                    decisions
                        .get(&t.decision)
                        .ok_or_else(|| WfSimError::UnknownDecision {
                            step: t.id.clone(),
                            decision: t.decision.clone(),
                        })?;

                // Pass the whole state — the decision ignores undeclared fields.
                let result = ruleflow_decision::simulate(decision, state).map_err(|e| {
                    WfSimError::Decision {
                        step: t.id.clone(),
                        source: e,
                    }
                })?;

                // Merge under state["decisions"][step_id].
                let decisions_ns = state
                    .entry("decisions".to_string())
                    .or_insert_with(|| Value::Object(BTreeMap::new()));
                if let Value::Object(ref mut ns) = decisions_ns {
                    ns.insert(t.id.clone(), Value::Object(result.outputs.clone()));
                }

                execution
                    .record(
                        WfStepTrace {
                            step_id: t.id.clone(),
                            step_type: "decision_task".to_string(),
                            reason: "DECISION_OK".to_string(),
                            bindings: result.outputs,
                        },
                        state,
                    )
                    .await?;

                match advance(&t.id, &t.next, step_map)? {
                    None => break,
                    Some(id) => current_id = id,
                }
            }

            // ------------------------------------------------------------------
            // ServiceTask
            //
            // Compiler emits: ResultPath = $.tasks.<step_id>
            // Mock: write empty object (or caller-supplied output) so the
            // namespace exists (simulation has no real connectors). A caller
            // can also mark the task as failing, routing through `catch`.
            // ------------------------------------------------------------------
            Step::ServiceTask(s) => {
                // Retry is intentionally NOT modeled here: simulation is a deterministic
                // single pass, and re-running the same mock would fail identically.
                let m = mocks.get(&s.id);
                if let Some(err) = m.and_then(|mock| mock.fail.as_ref()) {
                    execution
                        .record(
                            WfStepTrace {
                                step_id: s.id.clone(),
                                step_type: "service_task".to_string(),
                                reason: format!("FAILED:{err}"),
                                bindings: BTreeMap::new(),
                            },
                            state,
                        )
                        .await?;

                    let handler = s
                        .catch
                        .iter()
                        .find(|c| c.errors.iter().any(|e| e == err || e == "States.ALL"));

                    match handler {
                        Some(h) => {
                            let mut bindings = BTreeMap::new();
                            bindings.insert("next".to_string(), Value::from(h.next.clone()));
                            execution
                                .record(
                                    WfStepTrace {
                                        step_id: s.id.clone(),
                                        step_type: "service_task".to_string(),
                                        reason: format!("CAUGHT:{err}"),
                                        bindings,
                                    },
                                    state,
                                )
                                .await?;
                            match advance(&s.id, &Some(h.next.clone()), step_map)? {
                                None => break,
                                Some(id) => current_id = id,
                            }
                        }
                        None => {
                            return Err(WfSimError::TaskFailed {
                                step: s.id.clone(),
                                error: err.clone(),
                            }
                            .into());
                        }
                    }
                } else {
                    let output = m
                        .and_then(|mock| mock.output.clone())
                        .unwrap_or_else(|| Value::Object(BTreeMap::new()));
                    let is_custom = !matches!(&output, Value::Object(o) if o.is_empty())
                        && output != Value::Null;

                    let tasks_ns = state
                        .entry("tasks".to_string())
                        .or_insert_with(|| Value::Object(BTreeMap::new()));
                    if let Value::Object(ref mut ns) = tasks_ns {
                        ns.insert(s.id.clone(), output);
                    }

                    execution
                        .record(
                            WfStepTrace {
                                step_id: s.id.clone(),
                                step_type: "service_task".to_string(),
                                reason: if is_custom {
                                    "MOCKED:custom".to_string()
                                } else {
                                    "MOCKED".to_string()
                                },
                                bindings: BTreeMap::new(),
                            },
                            state,
                        )
                        .await?;

                    match advance(&s.id, &s.next, step_map)? {
                        None => break,
                        Some(id) => current_id = id,
                    }
                }
            }

            // ------------------------------------------------------------------
            // HumanTask
            //
            // Compiler emits: ResultPath = $.tasks.<step_id>
            // Mock: same as ServiceTask.
            //
            // `deadline_seconds` / `on_deadline` are compile-target-only
            // semantics (they compile to ASL `TimeoutSeconds` and a prepended
            // `States.Timeout` Catch entry — see `ruleflow_workflow::lib`).
            // Local simulation has no task-token wait: it completes the task
            // instantly via its mock (or an empty object), so there is no
            // "elapsed time" for a deadline to fire against. No behaviour
            // change here; this is a documentation-only note.
            // ------------------------------------------------------------------
            Step::HumanTask(h) => {
                // Retry is intentionally NOT modeled here: simulation is a deterministic
                // single pass, and re-running the same mock would fail identically.
                let m = mocks.get(&h.id);
                if let Some(err) = m.and_then(|mock| mock.fail.as_ref()) {
                    execution
                        .record(
                            WfStepTrace {
                                step_id: h.id.clone(),
                                step_type: "human_task".to_string(),
                                reason: format!("FAILED:{err}"),
                                bindings: BTreeMap::new(),
                            },
                            state,
                        )
                        .await?;

                    let handler = h
                        .catch
                        .iter()
                        .find(|c| c.errors.iter().any(|e| e == err || e == "States.ALL"));

                    match handler {
                        Some(ch) => {
                            let mut bindings = BTreeMap::new();
                            bindings.insert("next".to_string(), Value::from(ch.next.clone()));
                            execution
                                .record(
                                    WfStepTrace {
                                        step_id: h.id.clone(),
                                        step_type: "human_task".to_string(),
                                        reason: format!("CAUGHT:{err}"),
                                        bindings,
                                    },
                                    state,
                                )
                                .await?;
                            match advance(&h.id, &Some(ch.next.clone()), step_map)? {
                                None => break,
                                Some(id) => current_id = id,
                            }
                        }
                        None => {
                            return Err(WfSimError::TaskFailed {
                                step: h.id.clone(),
                                error: err.clone(),
                            }
                            .into());
                        }
                    }
                } else {
                    let output = m
                        .and_then(|mock| mock.output.clone())
                        .unwrap_or_else(|| Value::Object(BTreeMap::new()));
                    let is_custom = !matches!(&output, Value::Object(o) if o.is_empty())
                        && output != Value::Null;

                    let tasks_ns = state
                        .entry("tasks".to_string())
                        .or_insert_with(|| Value::Object(BTreeMap::new()));
                    if let Value::Object(ref mut ns) = tasks_ns {
                        ns.insert(h.id.clone(), output);
                    }

                    execution
                        .record(
                            WfStepTrace {
                                step_id: h.id.clone(),
                                step_type: "human_task".to_string(),
                                reason: if is_custom {
                                    "MOCKED:custom".to_string()
                                } else {
                                    "MOCKED".to_string()
                                },
                                bindings: BTreeMap::new(),
                            },
                            state,
                        )
                        .await?;

                    match advance(&h.id, &h.next, step_map)? {
                        None => break,
                        Some(id) => current_id = id,
                    }
                }
            }

            // ------------------------------------------------------------------
            // Wait
            //
            // No state change. Record seconds in bindings.
            // ------------------------------------------------------------------
            Step::Wait(w) => {
                let mut bindings = BTreeMap::new();
                bindings.insert("seconds".to_string(), Value::from(w.seconds as i64));

                execution
                    .record(
                        WfStepTrace {
                            step_id: w.id.clone(),
                            step_type: "wait".to_string(),
                            reason: "WAIT".to_string(),
                            bindings,
                        },
                        state,
                    )
                    .await?;

                match advance(&w.id, &w.next, step_map)? {
                    None => break,
                    Some(id) => current_id = id,
                }
            }

            // ------------------------------------------------------------------
            // Gateway (ASL Choice)
            //
            // Evaluate branches in order; first match wins → Next.
            // None match → Default.
            //
            // Variable is addressed as $.{variable} (top-level state field).
            // Absent variable → MissingVariable hard failure (mirrors ASL
            // Choice failing an execution when the referenced path is absent).
            //
            // Comparison semantics are driven by the branch *value* type,
            // exactly as the compiler selects ASL Choice rule keys:
            //   Number → NumericEquals / Numeric{Lt,Le,Gt,Ge}
            //   String → StringEquals  / String{Lt,Le,Gt,Ge}
            //   Bool   → BooleanEquals (Ne via Not); ordering → UnsupportedComparison
            //   other  → UnsupportedComparison
            // Type mismatch (state type ≠ branch value type): no match, not error.
            // ------------------------------------------------------------------
            Step::Gateway(g) => {
                let mut chosen: Option<(usize, String)> = None;
                let mut chosen_bindings = BTreeMap::new();

                for (i, branch) in g.branches.iter().enumerate() {
                    let state_val =
                        state
                            .get(&branch.variable)
                            .ok_or_else(|| WfSimError::MissingVariable {
                                step: g.id.clone(),
                                variable: branch.variable.clone(),
                            })?;

                    if eval_branch(state_val, branch.op, &branch.value, &g.id)? {
                        let mut b = BTreeMap::new();
                        b.insert("variable".to_string(), Value::from(branch.variable.clone()));
                        b.insert(
                            "op".to_string(),
                            Value::from(format!("{:?}", branch.op).to_lowercase()),
                        );
                        b.insert("value".to_string(), branch.value.clone());
                        chosen_bindings = b;
                        chosen = Some((i, branch.next.clone()));
                        break;
                    }
                }

                let (reason, next_id) = if let Some((i, next)) = chosen {
                    (format!("GATEWAY:branch[{i}]"), next)
                } else {
                    ("GATEWAY:default".to_string(), g.default.clone())
                };

                if !step_map.contains_key(next_id.as_str()) {
                    return Err(WfSimError::UnknownTarget {
                        from: g.id.clone(),
                        to: next_id,
                    }
                    .into());
                }

                execution
                    .record(
                        WfStepTrace {
                            step_id: g.id.clone(),
                            step_type: "gateway".to_string(),
                            reason,
                            bindings: chosen_bindings,
                        },
                        state,
                    )
                    .await?;

                current_id = next_id;
            }

            // ------------------------------------------------------------------
            // Parallel (ASL Parallel)
            //
            // Compiler emits: ResultPath = $.tasks.<step_id> (same namespace as
            // ServiceTask/HumanTask; step ids are unique per workflow, so no
            // collision). Runtime behaviour: run each branch on a clone of the
            // current state, then merge the array of branch final states under
            // state["tasks"][step_id] — the original state is preserved for
            // downstream states, exactly like every other worker step.
            //
            // Branch traces are prefixed with "PARALLEL[{i}]:" and appended
            // before the parallel step's own trace entry.  The step budget
            // (STEP_LIMIT) is shared across all branches via `step_counter`.
            // ------------------------------------------------------------------
            Step::Parallel(p) => {
                let n = p.branches.len();
                let mut branch_array = Vec::with_capacity(n);

                for (branch_index, branch) in p.branches.iter().enumerate() {
                    execution.scope.push(WorkflowScope {
                        parallel_step: p.id.clone(),
                        branch_index,
                    });
                    let result =
                        run_branch(branch, decisions, state.clone(), execution, mocks).await;
                    execution.scope.pop();
                    branch_array.push(Value::Object(result?));
                }

                // Merge the branch outputs under state["tasks"][step_id],
                // preserving the original state as before.
                let tasks_ns = state
                    .entry("tasks".to_string())
                    .or_insert_with(|| Value::Object(BTreeMap::new()));
                if let Value::Object(ref mut ns) = tasks_ns {
                    ns.insert(p.id.clone(), Value::Array(branch_array));
                }

                execution
                    .record(
                        WfStepTrace {
                            step_id: p.id.clone(),
                            step_type: "parallel".to_string(),
                            reason: format!("PARALLEL:{n} branches"),
                            bindings: BTreeMap::new(),
                        },
                        state,
                    )
                    .await?;

                match advance(&p.id, &p.next, step_map)? {
                    None => break,
                    Some(id) => current_id = id,
                }
            }

            // ------------------------------------------------------------------
            // End (ASL Succeed) — terminal; stop the loop.
            // ------------------------------------------------------------------
            Step::End(e) => {
                execution
                    .record(
                        WfStepTrace {
                            step_id: e.id.clone(),
                            step_type: "end".to_string(),
                            reason: "END".to_string(),
                            bindings: BTreeMap::new(),
                        },
                        state,
                    )
                    .await?;
                break;
            }
        }
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Parallel branch runner
// ---------------------------------------------------------------------------

/// Run a single parallel branch on a clone of the calling state.
/// The execution context is shared to emit each branch event immediately and
/// enforce the global step budget.
async fn run_branch<O: Observer>(
    branch: &ParallelBranch,
    decisions: &BTreeMap<String, Decision>,
    initial_state: BTreeMap<String, Value>,
    execution: &mut Execution<O>,
    mocks: &BTreeMap<String, TaskMock>,
) -> Result<BTreeMap<String, Value>, WorkflowDebugError> {
    let step_map: BTreeMap<&str, &Step> = branch.steps.iter().map(|s| (s.id(), s)).collect();

    if !step_map.contains_key(branch.start.as_str()) {
        return Err(WfSimError::UnknownStart(branch.start.clone()).into());
    }

    let mut state = initial_state;

    Box::pin(run_steps(
        &step_map,
        &branch.start,
        decisions,
        &mut state,
        execution,
        mocks,
    ))
    .await?;

    Ok(state)
}

// ---------------------------------------------------------------------------
// Continuation helper
// ---------------------------------------------------------------------------

/// Advance to the next step, returning `Ok(None)` for terminal (End: true in
/// ASL) and `Err(UnknownTarget)` when the target id is not in `step_map`.
fn advance(
    from: &str,
    next: &Option<String>,
    step_map: &BTreeMap<&str, &Step>,
) -> Result<Option<String>, WfSimError> {
    match next {
        None => Ok(None),
        Some(n) => {
            if step_map.contains_key(n.as_str()) {
                Ok(Some(n.clone()))
            } else {
                Err(WfSimError::UnknownTarget {
                    from: from.to_string(),
                    to: n.clone(),
                })
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Gateway comparison
// ---------------------------------------------------------------------------

/// Evaluate one gateway branch condition against a state value.
///
/// Returns `true` if the branch matches, `false` if it does not (including
/// type mismatches, which are "no match" in ASL — not an error).
/// Returns `Err(UnsupportedComparison)` for unsupported op/type combinations
/// that would have been rejected at compile time.
fn eval_branch(
    state_val: &Value,
    op: Comparison,
    branch_val: &Value,
    step_id: &str,
) -> Result<bool, WfSimError> {
    let unsupported = || WfSimError::UnsupportedComparison {
        step: step_id.to_string(),
    };

    match branch_val {
        // Numeric* — type mismatch is no match, not an error (ASL behaviour).
        Value::Number(branch_n) => {
            let Value::Number(state_n) = state_val else {
                return Ok(false);
            };
            Ok(apply_ord(state_n.cmp(branch_n), op))
        }

        // String* — same type-mismatch rule.
        Value::String(branch_s) => {
            let Value::String(state_s) = state_val else {
                return Ok(false);
            };
            Ok(apply_ord(state_s.cmp(branch_s), op))
        }

        // BooleanEquals — only Eq/Ne valid; ordering is not representable in ASL.
        Value::Bool(branch_b) => match op {
            Comparison::Eq | Comparison::Ne => {
                let Value::Bool(state_b) = state_val else {
                    return Ok(false);
                };
                let eq = state_b == branch_b;
                Ok(if op == Comparison::Eq { eq } else { !eq })
            }
            _ => Err(unsupported()),
        },

        // Null / Date / Array / Object — unsupported as ASL Choice operands.
        _ => Err(unsupported()),
    }
}

/// Map an `Ordering` to a boolean for the given `Comparison` operator.
#[inline]
fn apply_ord(ord: std::cmp::Ordering, op: Comparison) -> bool {
    use std::cmp::Ordering::{Equal, Greater, Less};
    match op {
        Comparison::Eq => ord == Equal,
        Comparison::Ne => ord != Equal,
        Comparison::Lt => ord == Less,
        Comparison::Le => ord != Greater,
        Comparison::Gt => ord == Greater,
        Comparison::Ge => ord != Less,
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use ruleflow_model::{Decision, Workflow};

    fn wf(json: serde_json::Value) -> Workflow {
        serde_json::from_value(json).expect("workflow parses")
    }

    fn decision_from(json: serde_json::Value) -> Decision {
        serde_json::from_value(json).expect("decision parses")
    }

    fn state(pairs: &[(&str, Value)]) -> BTreeMap<String, Value> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect()
    }

    fn no_decisions() -> BTreeMap<String, Decision> {
        BTreeMap::new()
    }

    /// Minimal decision: input `score` (number) → output `tier` (string).
    fn eligibility_decision() -> Decision {
        decision_from(serde_json::json!({
            "id": "elig",
            "inputs": [{"name": "score", "type": {"kind": "number"}}],
            "outputs": [{"name": "tier", "type": {"kind": "string"}}],
            "nodes": [
                {"type": "decision_table", "id": "dt", "hit_policy": "first",
                 "inputs": [{"expr": "score"}],
                 "outputs": [{"name": "tier"}],
                 "rules": [
                     {"id": "r1", "when": [">= 700"], "then": [{"value": "LOW"}]},
                     {"when": ["-"],  "then": [{"value": "HIGH"}]}
                 ]}
            ]
        }))
    }

    // -----------------------------------------------------------------------
    // 1. Linear service → end: mock writes $.tasks.<id>, trace is MOCKED + END
    // -----------------------------------------------------------------------
    #[test]
    fn linear_service_end() {
        let w = wf(serde_json::json!({
            "id": "w", "start": "svc",
            "steps": [
                {"type": "service_task", "id": "svc", "action": "x", "next": "done"},
                {"type": "end", "id": "done"}
            ]
        }));
        let result = simulate_workflow(&w, &no_decisions(), &state(&[])).unwrap();

        // $.tasks.svc must exist and be an empty object.
        let tasks = result.state.get("tasks").expect("tasks namespace");
        let Value::Object(tasks_map) = tasks else {
            panic!("tasks is not an object");
        };
        assert!(tasks_map.contains_key("svc"), "$.tasks.svc missing");
        assert_eq!(
            tasks_map.get("svc"),
            Some(&Value::Object(BTreeMap::new())),
            "$.tasks.svc should be empty object"
        );

        // Trace: MOCKED, END
        assert_eq!(result.steps.len(), 2);
        assert_eq!(result.steps[0].reason, "MOCKED");
        assert_eq!(result.steps[0].step_type, "service_task");
        assert_eq!(result.steps[1].reason, "END");
    }

    // -----------------------------------------------------------------------
    // 2. Human task also mocks under $.tasks
    // -----------------------------------------------------------------------
    #[test]
    fn human_task_mocked_under_tasks_namespace() {
        let w = wf(serde_json::json!({
            "id": "w", "start": "ht",
            "steps": [
                {"type": "human_task", "id": "ht", "assignee": "ops"},
                {"type": "end", "id": "done"}
            ]
        }));
        // human_task with no `next` is terminal (End: true in ASL)
        let result = simulate_workflow(&w, &no_decisions(), &state(&[])).unwrap();
        let tasks = result.state.get("tasks").expect("tasks namespace");
        let Value::Object(ref tasks_map) = tasks else {
            panic!("tasks not object");
        };
        assert!(tasks_map.contains_key("ht"));
        assert_eq!(result.steps[0].step_type, "human_task");
        assert_eq!(result.steps[0].reason, "MOCKED");
    }

    // -----------------------------------------------------------------------
    // 3. Decision task merges outputs under $.decisions.<step_id>
    // -----------------------------------------------------------------------
    #[test]
    fn decision_merge_under_decisions_namespace() {
        let w = wf(serde_json::json!({
            "id": "w", "start": "dt1",
            "steps": [
                {"type": "decision_task", "id": "dt1", "decision": "elig", "next": "done"},
                {"type": "end", "id": "done"}
            ]
        }));
        let mut decisions = BTreeMap::new();
        decisions.insert("elig".to_string(), eligibility_decision());

        let result =
            simulate_workflow(&w, &decisions, &state(&[("score", Value::from(800i64))])).unwrap();

        // $.decisions.dt1.tier must equal "LOW"
        let decisions_ns = result.state.get("decisions").expect("decisions namespace");
        let Value::Object(ref dm) = decisions_ns else {
            panic!("decisions not object");
        };
        let dt1_out = dm.get("dt1").expect("$.decisions.dt1 missing");
        let Value::Object(ref dt1_map) = dt1_out else {
            panic!("$.decisions.dt1 not object");
        };
        assert_eq!(dt1_map.get("tier"), Some(&Value::from("LOW")));

        // The bindings in the trace are the raw outputs.
        let step = &result.steps[0];
        assert_eq!(step.reason, "DECISION_OK");
        assert_eq!(step.bindings.get("tier"), Some(&Value::from("LOW")));
    }

    // -----------------------------------------------------------------------
    // 4. Two chained decision tasks — namespaces must not clobber each other
    // -----------------------------------------------------------------------
    #[test]
    fn chained_decisions_do_not_clobber_namespaces() {
        let w = wf(serde_json::json!({
            "id": "w", "start": "d1",
            "steps": [
                {"type": "decision_task", "id": "d1", "decision": "elig", "next": "d2"},
                {"type": "decision_task", "id": "d2", "decision": "elig", "next": "done"},
                {"type": "end", "id": "done"}
            ]
        }));
        let mut decisions = BTreeMap::new();
        decisions.insert("elig".to_string(), eligibility_decision());

        let result =
            simulate_workflow(&w, &decisions, &state(&[("score", Value::from(600i64))])).unwrap();

        let dm = match result.state.get("decisions") {
            Some(Value::Object(m)) => m,
            _ => panic!("decisions namespace missing"),
        };
        assert!(dm.contains_key("d1"), "$.decisions.d1 missing");
        assert!(dm.contains_key("d2"), "$.decisions.d2 missing");
        // Both ran with score=600 → HIGH
        let tier = |id: &str| {
            dm.get(id)
                .and_then(|v| match v {
                    Value::Object(m) => m.get("tier").cloned(),
                    _ => None,
                })
                .expect("tier in output")
        };
        assert_eq!(tier("d1"), Value::from("HIGH"));
        assert_eq!(tier("d2"), Value::from("HIGH"));
    }

    // -----------------------------------------------------------------------
    // 5. Wait step passes through without state change; bindings carry seconds
    // -----------------------------------------------------------------------
    #[test]
    fn wait_passthrough() {
        let w = wf(serde_json::json!({
            "id": "w", "start": "pause",
            "steps": [
                {"type": "wait", "id": "pause", "seconds": 30, "next": "done"},
                {"type": "end", "id": "done"}
            ]
        }));
        let result =
            simulate_workflow(&w, &no_decisions(), &state(&[("x", Value::from(1i64))])).unwrap();

        // State unchanged.
        assert_eq!(result.state.get("x"), Some(&Value::from(1i64)));
        assert!(!result.state.contains_key("tasks"));

        let wait_step = &result.steps[0];
        assert_eq!(wait_step.reason, "WAIT");
        assert_eq!(wait_step.bindings.get("seconds"), Some(&Value::from(30i64)));
    }

    // -----------------------------------------------------------------------
    // 6. Gateway — first-match order
    // -----------------------------------------------------------------------
    #[test]
    fn gateway_first_match_wins() {
        let w = wf(serde_json::json!({
            "id": "w", "start": "g",
            "steps": [
                {"type": "gateway", "id": "g",
                 "branches": [
                     {"variable": "score", "op": "ge", "value": 800, "next": "premium"},
                     {"variable": "score", "op": "ge", "value": 700, "next": "standard"},
                     {"variable": "score", "op": "ge", "value": 600, "next": "basic"}
                 ],
                 "default": "rejected"},
                {"type": "end", "id": "premium"},
                {"type": "end", "id": "standard"},
                {"type": "end", "id": "basic"},
                {"type": "end", "id": "rejected"}
            ]
        }));
        // score=750 → should match branch[1] (ge 700), not branch[0] (ge 800).
        let result = simulate_workflow(
            &w,
            &no_decisions(),
            &state(&[("score", Value::from(750i64))]),
        )
        .unwrap();

        let gw = &result.steps[0];
        assert_eq!(gw.reason, "GATEWAY:branch[1]");
        assert_eq!(result.steps[1].step_id, "standard");
    }

    // -----------------------------------------------------------------------
    // 7. Gateway — default taken when no branch matches
    // -----------------------------------------------------------------------
    #[test]
    fn gateway_default_when_no_match() {
        let w = wf(serde_json::json!({
            "id": "w", "start": "g",
            "steps": [
                {"type": "gateway", "id": "g",
                 "branches": [
                     {"variable": "score", "op": "ge", "value": 700, "next": "a"}
                 ],
                 "default": "b"},
                {"type": "end", "id": "a"},
                {"type": "end", "id": "b"}
            ]
        }));
        let result = simulate_workflow(
            &w,
            &no_decisions(),
            &state(&[("score", Value::from(500i64))]),
        )
        .unwrap();

        assert_eq!(result.steps[0].reason, "GATEWAY:default");
        assert_eq!(result.steps[1].step_id, "b");
    }

    // -----------------------------------------------------------------------
    // 8. Gateway — type mismatch is no match (ASL Numeric* on non-numeric)
    // -----------------------------------------------------------------------
    #[test]
    fn gateway_type_mismatch_is_no_match_not_error() {
        let w = wf(serde_json::json!({
            "id": "w", "start": "g",
            "steps": [
                {"type": "gateway", "id": "g",
                 "branches": [
                     // branch value is Number but state has String → no match
                     {"variable": "score", "op": "ge", "value": 700, "next": "a"}
                 ],
                 "default": "b"},
                {"type": "end", "id": "a"},
                {"type": "end", "id": "b"}
            ]
        }));
        // score is a String, not a Number.
        let result = simulate_workflow(
            &w,
            &no_decisions(),
            &state(&[("score", Value::from("high"))]),
        )
        .unwrap();
        // Should take default, not error.
        assert_eq!(result.steps[0].reason, "GATEWAY:default");
    }

    // -----------------------------------------------------------------------
    // 9. Gateway — missing variable is a hard failure
    // -----------------------------------------------------------------------
    #[test]
    fn gateway_missing_variable_is_error() {
        let w = wf(serde_json::json!({
            "id": "w", "start": "g",
            "steps": [
                {"type": "gateway", "id": "g",
                 "branches": [{"variable": "absent", "op": "eq", "value": true, "next": "a"}],
                 "default": "b"},
                {"type": "end", "id": "a"},
                {"type": "end", "id": "b"}
            ]
        }));
        let err = simulate_workflow(&w, &no_decisions(), &state(&[])).unwrap_err();
        assert!(
            matches!(err, WfSimError::MissingVariable { ref step, ref variable }
                if step == "g" && variable == "absent"),
            "expected MissingVariable, got: {err}"
        );
    }

    // -----------------------------------------------------------------------
    // 10. Gateway — bool ordering operators are unsupported
    // -----------------------------------------------------------------------
    #[test]
    fn gateway_bool_ordering_is_unsupported() {
        let w = wf(serde_json::json!({
            "id": "w", "start": "g",
            "steps": [
                {"type": "gateway", "id": "g",
                 "branches": [{"variable": "flag", "op": "lt", "value": true, "next": "a"}],
                 "default": "b"},
                {"type": "end", "id": "a"},
                {"type": "end", "id": "b"}
            ]
        }));
        let err = simulate_workflow(&w, &no_decisions(), &state(&[("flag", Value::Bool(false))]))
            .unwrap_err();
        assert!(
            matches!(err, WfSimError::UnsupportedComparison { ref step } if step == "g"),
            "expected UnsupportedComparison, got: {err}"
        );
    }

    // -----------------------------------------------------------------------
    // 11. Gateway — string comparison
    // -----------------------------------------------------------------------
    #[test]
    fn gateway_string_comparison() {
        let w = wf(serde_json::json!({
            "id": "w", "start": "g",
            "steps": [
                {"type": "gateway", "id": "g",
                 "branches": [
                     {"variable": "tier", "op": "eq", "value": "GOLD", "next": "a"},
                     {"variable": "tier", "op": "gt", "value": "BRONZE", "next": "b"}
                 ],
                 "default": "c"},
                {"type": "end", "id": "a"},
                {"type": "end", "id": "b"},
                {"type": "end", "id": "c"}
            ]
        }));
        // "SILVER" > "BRONZE" but != "GOLD" → branch[1]
        let result = simulate_workflow(
            &w,
            &no_decisions(),
            &state(&[("tier", Value::from("SILVER"))]),
        )
        .unwrap();
        assert_eq!(result.steps[0].reason, "GATEWAY:branch[1]");
    }

    // -----------------------------------------------------------------------
    // 12. Unknown decision error
    // -----------------------------------------------------------------------
    #[test]
    fn unknown_decision_is_error() {
        let w = wf(serde_json::json!({
            "id": "w", "start": "dt",
            "steps": [
                {"type": "decision_task", "id": "dt", "decision": "does_not_exist"}
            ]
        }));
        let err = simulate_workflow(&w, &no_decisions(), &state(&[])).unwrap_err();
        assert!(
            matches!(&err, WfSimError::UnknownDecision { step, decision }
                if step == "dt" && decision == "does_not_exist"),
            "expected UnknownDecision, got: {err}"
        );
    }

    // -----------------------------------------------------------------------
    // 13. Unknown start is an error
    // -----------------------------------------------------------------------
    #[test]
    fn unknown_start_is_error() {
        let w = wf(serde_json::json!({
            "id": "w", "start": "ghost",
            "steps": [{"type": "end", "id": "done"}]
        }));
        let err = simulate_workflow(&w, &no_decisions(), &state(&[])).unwrap_err();
        assert!(matches!(err, WfSimError::UnknownStart(s) if s == "ghost"));
    }

    // -----------------------------------------------------------------------
    // 14. Step limit cycle guard
    // -----------------------------------------------------------------------
    #[test]
    fn step_limit_cycle_guard() {
        // a → b → a → b → … — never terminates; interpreter must hit the guard.
        let w = wf(serde_json::json!({
            "id": "w", "start": "a",
            "steps": [
                {"type": "service_task", "id": "a", "action": "x", "next": "b"},
                {"type": "service_task", "id": "b", "action": "y", "next": "a"}
            ]
        }));
        let err = simulate_workflow(&w, &no_decisions(), &state(&[])).unwrap_err();
        assert!(
            matches!(err, WfSimError::StepLimit(n) if n == STEP_LIMIT),
            "expected StepLimit, got: {err}"
        );
    }

    // -----------------------------------------------------------------------
    // 15. Parallel — two branches, output merges under $.tasks.<id> as an
    //     array, original state is preserved, branch traces are prefixed
    // -----------------------------------------------------------------------
    #[test]
    fn parallel_two_branches() {
        let w = wf(serde_json::json!({
            "id": "w", "start": "fan",
            "steps": [
                {"type": "parallel", "id": "fan", "next": "done",
                 "branches": [
                     {"start": "a1", "steps": [
                         {"type": "service_task", "id": "a1", "action": "x"}
                     ]},
                     {"start": "b1", "steps": [
                         {"type": "wait", "id": "b1", "seconds": 5}
                     ]}
                 ]},
                {"type": "end", "id": "done"}
            ]
        }));
        let result = simulate_workflow(
            &w,
            &no_decisions(),
            &state(&[("input", Value::from("hello"))]),
        )
        .unwrap();

        // Original state is preserved (not replaced) — RFC 0005 result-merge.
        assert_eq!(result.state.get("input"), Some(&Value::from("hello")));

        // Branch outputs land under $.tasks.fan as a 2-element array.
        let tasks = result.state.get("tasks").expect("tasks namespace");
        let Value::Object(ref tasks_map) = tasks else {
            panic!("tasks not object");
        };
        let fan_out = tasks_map.get("fan").expect("$.tasks.fan missing");
        let Value::Array(ref branches) = fan_out else {
            panic!("$.tasks.fan is not an array");
        };
        assert_eq!(branches.len(), 2);

        // Branch 0 ran service_task → $.tasks.a1 should be in branch 0 state.
        let b0 = match &branches[0] {
            Value::Object(m) => m,
            _ => panic!("branch 0 state not an object"),
        };
        let tasks0 = match b0.get("tasks") {
            Some(Value::Object(m)) => m,
            _ => panic!("branch 0 has no tasks namespace"),
        };
        assert!(tasks0.contains_key("a1"));

        // Trace sequence: PARALLEL[0]:MOCKED, PARALLEL[1]:WAIT, PARALLEL:2 branches, END
        let reasons: Vec<&str> = result.steps.iter().map(|s| s.reason.as_str()).collect();
        assert_eq!(reasons[0], "PARALLEL[0]:MOCKED");
        assert_eq!(reasons[1], "PARALLEL[1]:WAIT");
        assert_eq!(reasons[2], "PARALLEL:2 branches");
        assert_eq!(reasons[3], "END");
    }

    // -----------------------------------------------------------------------
    // 16. Integration — loan-ish flow:
    //     input → decision_task → gateway (on top-level field) → end
    //     Asserts full trace sequence + final state namespaces
    // -----------------------------------------------------------------------
    #[test]
    fn loan_flow_integration() {
        // Workflow: score the applicant (decision), gate on top-level `approved`
        // field (gateway reads top-level only), then notify or review.
        let w = wf(serde_json::json!({
            "id": "loan", "start": "score",
            "steps": [
                {"type": "decision_task", "id": "score", "decision": "elig", "next": "gate"},
                {"type": "gateway", "id": "gate",
                 "branches": [{"variable": "approved", "op": "eq", "value": true, "next": "notify"}],
                 "default": "review"},
                {"type": "service_task", "id": "notify", "action": "send-email", "next": "done"},
                {"type": "human_task",   "id": "review", "assignee": "ops",     "next": "done"},
                {"type": "end", "id": "done"}
            ]
        }));
        let mut decisions = BTreeMap::new();
        decisions.insert("elig".to_string(), eligibility_decision());

        // approved=true in input (top-level), score=750 (decision also gets this)
        let input = state(&[
            ("score", Value::from(750i64)),
            ("approved", Value::Bool(true)),
        ]);
        let result = simulate_workflow(&w, &decisions, &input).unwrap();

        // Trace: DECISION_OK, GATEWAY:branch[0], MOCKED (notify), END
        let reasons: Vec<&str> = result.steps.iter().map(|s| s.reason.as_str()).collect();
        assert_eq!(
            reasons,
            vec!["DECISION_OK", "GATEWAY:branch[0]", "MOCKED", "END"]
        );
        assert_eq!(result.steps[2].step_id, "notify"); // went to notify, not review

        // State: $.decisions.score.tier = "LOW" (score 750 ≥ 700)
        let tier = result
            .state
            .get("decisions")
            .and_then(|d| match d {
                Value::Object(m) => m.get("score"),
                _ => None,
            })
            .and_then(|s| match s {
                Value::Object(m) => m.get("tier").cloned(),
                _ => None,
            })
            .expect("$.decisions.score.tier");
        assert_eq!(tier, Value::from("LOW"));

        // $.tasks.notify must exist (mocked)
        let tasks = result.state.get("tasks").expect("tasks ns");
        let Value::Object(ref tm) = tasks else {
            panic!("tasks not object");
        };
        assert!(tm.contains_key("notify"));
        assert!(!tm.contains_key("review")); // review was not executed
    }

    // -----------------------------------------------------------------------
    // 17. Terminal task (next: None → End: true equivalent)
    // -----------------------------------------------------------------------
    #[test]
    fn terminal_task_no_next() {
        let w = wf(serde_json::json!({
            "id": "w", "start": "svc",
            "steps": [
                {"type": "service_task", "id": "svc", "action": "x"}
                // no next → terminal
            ]
        }));
        let result = simulate_workflow(&w, &no_decisions(), &state(&[])).unwrap();
        // One step in trace: MOCKED; no END step (no End node)
        assert_eq!(result.steps.len(), 1);
        assert_eq!(result.steps[0].reason, "MOCKED");
    }

    // -----------------------------------------------------------------------
    // 18. Custom mock output is written to $.tasks.<id>
    // -----------------------------------------------------------------------
    #[test]
    fn custom_output_written_to_tasks_namespace() {
        let w = wf(serde_json::json!({
            "id": "w", "start": "s",
            "steps": [
                {"type": "service_task", "id": "s", "action": "x", "next": "done"},
                {"type": "end", "id": "done"}
            ]
        }));

        let mut output = BTreeMap::new();
        output.insert("risk".to_string(), Value::from("high"));

        let mut mocks = BTreeMap::new();
        mocks.insert(
            "s".to_string(),
            TaskMock {
                output: Some(Value::Object(output.clone())),
                fail: None,
            },
        );

        let result =
            simulate_workflow_with_mocks(&w, &no_decisions(), &state(&[]), &mocks).unwrap();

        let tasks = result.state.get("tasks").expect("tasks namespace");
        let Value::Object(ref tasks_map) = tasks else {
            panic!("tasks not object");
        };
        assert_eq!(tasks_map.get("s"), Some(&Value::Object(output)));
        assert_eq!(result.steps[0].reason, "MOCKED:custom");
    }

    // -----------------------------------------------------------------------
    // 19. Task failure routes to a matching catch handler
    // -----------------------------------------------------------------------
    #[test]
    fn task_failure_routes_to_catch() {
        let w = wf(serde_json::json!({
            "id": "w", "start": "s",
            "steps": [
                {"type": "service_task", "id": "s", "action": "x", "next": "done",
                 "catch": [{"errors": ["States.ALL"], "next": "handler"}]},
                {"type": "end", "id": "handler"},
                {"type": "end", "id": "done"}
            ]
        }));

        let mut mocks = BTreeMap::new();
        mocks.insert(
            "s".to_string(),
            TaskMock {
                output: None,
                fail: Some("BizError".to_string()),
            },
        );

        let result =
            simulate_workflow_with_mocks(&w, &no_decisions(), &state(&[]), &mocks).unwrap();

        let reasons: Vec<&str> = result.steps.iter().map(|s| s.reason.as_str()).collect();
        let failed_idx = reasons
            .iter()
            .position(|r| *r == "FAILED:BizError")
            .expect("FAILED:BizError step present");
        assert_eq!(reasons[failed_idx + 1], "CAUGHT:BizError");

        let last = result.steps.last().expect("at least one step");
        assert_eq!(last.step_id, "handler");
        assert_eq!(last.step_type, "end");

        // Task output was NOT written for the failed task.
        match result.state.get("tasks") {
            None => {}
            Some(Value::Object(m)) => assert!(!m.contains_key("s")),
            Some(_) => panic!("tasks not object"),
        }
    }

    // -----------------------------------------------------------------------
    // 20. Uncaught task failure is a hard error
    // -----------------------------------------------------------------------
    #[test]
    fn uncaught_task_failure_is_error() {
        let w = wf(serde_json::json!({
            "id": "w", "start": "s",
            "steps": [
                {"type": "service_task", "id": "s", "action": "x", "next": "done", "catch": []},
                {"type": "end", "id": "done"}
            ]
        }));

        let mut mocks = BTreeMap::new();
        mocks.insert(
            "s".to_string(),
            TaskMock {
                output: None,
                fail: Some("BizError".to_string()),
            },
        );

        let err =
            simulate_workflow_with_mocks(&w, &no_decisions(), &state(&[]), &mocks).unwrap_err();
        assert!(
            matches!(&err, WfSimError::TaskFailed { step, error }
                if step == "s" && error == "BizError"),
            "expected TaskFailed, got: {err}"
        );
    }

    // -----------------------------------------------------------------------
    // 21. Empty mocks behaves exactly like legacy simulate_workflow
    // -----------------------------------------------------------------------
    #[test]
    fn empty_mocks_behaves_like_legacy_simulate_workflow() {
        let w = wf(serde_json::json!({
            "id": "w", "start": "s",
            "steps": [
                {"type": "service_task", "id": "s", "action": "x", "next": "done"},
                {"type": "end", "id": "done"}
            ]
        }));

        let legacy = simulate_workflow(&w, &no_decisions(), &state(&[])).unwrap();
        let with_mocks =
            simulate_workflow_with_mocks(&w, &no_decisions(), &state(&[]), &BTreeMap::new())
                .unwrap();

        for result in [&legacy, &with_mocks] {
            assert_eq!(result.steps[0].reason, "MOCKED");
            let tasks = result.state.get("tasks").expect("tasks namespace");
            let Value::Object(ref tasks_map) = tasks else {
                panic!("tasks not object");
            };
            assert_eq!(tasks_map.get("s"), Some(&Value::Object(BTreeMap::new())));
        }
    }
}
