//! A debugger must suspend and resume the same evaluation, not replay it.
use std::cell::{Cell, RefCell};
use std::future::{poll_fn, Future};
use std::task::{Context, Poll, Waker};

use ruleflow_engine::{
    simulate_workflow_json, simulate_workflow_json_debug, WorkflowDebugError, WorkflowDebugEvent,
    WorkflowEvent,
};
use serde_json::{json, Value};

const WORKFLOW: &str = r#"{
  "id":"demo","start":"parallel","steps":[
    {"type":"parallel","id":"parallel","next":"done","branches":[
      {"start":"task","steps":[{"type":"service_task","id":"task","action":"mock","next":"end"},{"type":"end","id":"end"}]},
      {"start":"task","steps":[{"type":"service_task","id":"task","action":"mock","next":"end"},{"type":"end","id":"end"}]}
    ]},
    {"type":"end","id":"done"}
  ]
}"#;

#[test]
fn debugger_suspends_at_real_checkpoint_and_resumes_with_scoped_state() {
    let checkpoints = RefCell::new(Vec::<WorkflowDebugEvent>::new());
    let allowed = Cell::new(false);
    let mut future = std::pin::pin!(simulate_workflow_json_debug(
        WORKFLOW,
        "[]",
        r#"{"seed":42}"#,
        r#"{"task":{"output":{"ok":true}}}"#,
        |event| {
            checkpoints.borrow_mut().push(event);
            poll_fn(|_| {
                if allowed.get() {
                    Poll::Ready(Ok(()))
                } else {
                    Poll::Pending
                }
            })
        },
    ));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(future.as_mut().poll(&mut cx).is_pending());
    assert_eq!(checkpoints.borrow().len(), 1);
    assert!(future.as_mut().poll(&mut cx).is_pending());
    assert_eq!(checkpoints.borrow().len(), 1);
    assert!(matches!(
        &checkpoints.borrow()[0].event,
        WorkflowEvent::StepStarted { step_id, .. } if step_id == "parallel"
    ));
    allowed.set(true);
    let Poll::Ready(Ok(result)) = future.as_mut().poll(&mut cx) else {
        panic!("debugger did not resume");
    };
    assert_eq!(
        result,
        simulate_workflow_json(
            WORKFLOW,
            "[]",
            r#"{"seed":42}"#,
            r#"{"task":{"output":{"ok":true}}}"#
        )
        .unwrap()
    );
    let records = checkpoints.borrow();
    assert_eq!(records.len(), 12);
    let branch_after = records
        .iter()
        .find(|r| {
            matches!(&r.event, WorkflowEvent::StepTrace { scope, trace }
            if scope.len() == 1 && scope[0].branch_index == 0 && trace.step_id == "task")
        })
        .unwrap();
    let snapshot: Value = serde_json::to_value(&branch_after.state).unwrap();
    assert_eq!(snapshot["seed"], 42);
    assert_eq!(snapshot["tasks"]["task"]["ok"], true);
    let branch_two_before = records
        .iter()
        .find(|r| {
            matches!(&r.event, WorkflowEvent::StepStarted { scope, step_id, .. }
            if scope.len() == 1 && scope[0].branch_index == 1 && step_id == "task")
        })
        .unwrap();
    assert_eq!(
        serde_json::to_value(&branch_two_before.state).unwrap(),
        json!({"seed":42})
    );
}

#[test]
fn debugger_can_cancel_before_a_step_executes() {
    let mut future = std::pin::pin!(simulate_workflow_json_debug(
        WORKFLOW,
        "[]",
        "{}",
        "{}",
        |_| std::future::ready(Err(WorkflowDebugError::Cancelled("stop".into()))),
    ));
    let Poll::Ready(Err(error)) = future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    else {
        panic!("debugger did not stop");
    };
    assert!(error.contains("debugger cancelled"));
}
