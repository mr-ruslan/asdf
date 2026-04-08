//! Tests for `asdf_core::status` — StatusState set/get, event chain, and goal evaluation.

use std::collections::HashMap;
use std::sync::Arc;

use asdf_core::model::GoalDef;
use asdf_core::operation::{CmpOp, CondExpr};
use asdf_core::status::{StatusNode, StatusState, StatusType, StatusValue, eval_cond};

fn bool_state(pairs: &[(&str, bool)]) -> Arc<StatusState> {
    let nodes = pairs
        .iter()
        .map(|(name, val)| {
            let node = Arc::new(StatusNode::new(
                vec![name.to_string()],
                StatusType::Bool,
                StatusValue::Bool(*val),
            ));
            (name.to_string(), node)
        })
        .collect();
    Arc::new(StatusState::new(nodes))
}

// ---------------------------------------------------------------------------
// StatusState
// ---------------------------------------------------------------------------

#[test]
fn test_status_set_get() {
    let state = bool_state(&[("sensor_online", false)]);
    assert_eq!(state.get("sensor_online"), Some(StatusValue::Bool(false)));

    state.set("sensor_online", StatusValue::Bool(true)).unwrap();
    assert_eq!(state.get("sensor_online"), Some(StatusValue::Bool(true)));
}

#[test]
fn test_status_set_unknown_returns_error() {
    let state = bool_state(&[("a", false)]);
    assert!(state.set("unknown", StatusValue::Bool(true)).is_err());
}

#[test]
fn test_status_event_chain() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let state = bool_state(&[("flag", false)]);

        // Capture the current head before making a change.
        let pos = state.event_head();

        state.set("flag", StatusValue::Bool(true)).unwrap();

        // The event should already be sealed; changed() returns immediately.
        let next = pos.changed().await;
        // The new head is the latest; the flag value was updated.
        assert_eq!(state.get("flag"), Some(StatusValue::Bool(true)));
        // next.latest() should be the same node (no further changes).
        assert!(Arc::ptr_eq(&next, &next.latest()));
    });
}

#[test]
fn test_status_snapshot() {
    let state = bool_state(&[("a", true), ("b", false)]);
    let snap = state.snapshot();
    assert_eq!(snap["a"], StatusValue::Bool(true));
    assert_eq!(snap["b"], StatusValue::Bool(false));
}

// ---------------------------------------------------------------------------
// StatusType::all_values
// ---------------------------------------------------------------------------

#[test]
fn test_bool_all_values() {
    let vals = StatusType::Bool.all_values();
    assert_eq!(
        vals,
        vec![StatusValue::Bool(false), StatusValue::Bool(true)]
    );
}

#[test]
fn test_enum_all_values() {
    let ty = StatusType::Enum(vec!["ok".into(), "degraded".into(), "failed".into()]);
    let vals = ty.all_values();
    assert_eq!(
        vals,
        vec![
            StatusValue::Variant("ok".into()),
            StatusValue::Variant("degraded".into()),
            StatusValue::Variant("failed".into()),
        ]
    );
}

// ---------------------------------------------------------------------------
// eval_cond
// ---------------------------------------------------------------------------

fn snap(pairs: &[(&str, StatusValue)]) -> HashMap<String, StatusValue> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
}

#[test]
fn test_eval_cond_eq_true() {
    let s = snap(&[("up", StatusValue::Bool(true))]);
    let cond = CondExpr::Cmp {
        lhs: vec!["up".into()],
        op: CmpOp::Eq,
        rhs: StatusValue::Bool(true),
    };
    assert!(eval_cond(&cond, &s));
}

#[test]
fn test_eval_cond_eq_false() {
    let s = snap(&[("up", StatusValue::Bool(false))]);
    let cond = CondExpr::Cmp {
        lhs: vec!["up".into()],
        op: CmpOp::Eq,
        rhs: StatusValue::Bool(true),
    };
    assert!(!eval_cond(&cond, &s));
}

#[test]
fn test_eval_cond_and() {
    let s = snap(&[
        ("a", StatusValue::Bool(true)),
        ("b", StatusValue::Bool(true)),
    ]);
    let cond = CondExpr::And(
        Box::new(CondExpr::Cmp {
            lhs: vec!["a".into()],
            op: CmpOp::Eq,
            rhs: StatusValue::Bool(true),
        }),
        Box::new(CondExpr::Cmp {
            lhs: vec!["b".into()],
            op: CmpOp::Eq,
            rhs: StatusValue::Bool(true),
        }),
    );
    assert!(eval_cond(&cond, &s));
}

#[test]
fn test_eval_cond_or_one_false() {
    let s = snap(&[
        ("a", StatusValue::Bool(false)),
        ("b", StatusValue::Bool(true)),
    ]);
    let cond = CondExpr::Or(
        Box::new(CondExpr::Cmp {
            lhs: vec!["a".into()],
            op: CmpOp::Eq,
            rhs: StatusValue::Bool(true),
        }),
        Box::new(CondExpr::Cmp {
            lhs: vec!["b".into()],
            op: CmpOp::Eq,
            rhs: StatusValue::Bool(true),
        }),
    );
    assert!(eval_cond(&cond, &s));
}

#[test]
fn test_eval_cond_not() {
    let s = snap(&[("x", StatusValue::Bool(false))]);
    let cond = CondExpr::Not(Box::new(CondExpr::Cmp {
        lhs: vec!["x".into()],
        op: CmpOp::Eq,
        rhs: StatusValue::Bool(true),
    }));
    assert!(eval_cond(&cond, &s));
}

#[test]
fn test_eval_cond_in() {
    let s = snap(&[("state", StatusValue::Variant("degraded".into()))]);
    let cond = CondExpr::In {
        lhs: vec!["state".into()],
        values: vec![
            StatusValue::Variant("ok".into()),
            StatusValue::Variant("degraded".into()),
        ],
    };
    assert!(eval_cond(&cond, &s));
}

// ---------------------------------------------------------------------------
// GoalDef::is_satisfied
// ---------------------------------------------------------------------------

#[test]
fn test_goal_bool_satisfied() {
    let goal = GoalDef {
        name: "g".into(),
        constraints: vec![CondExpr::Cmp {
            lhs: vec!["sensor_up".into()],
            op: CmpOp::Eq,
            rhs: StatusValue::Bool(true),
        }],
    };
    let s = snap(&[("sensor_up", StatusValue::Bool(true))]);
    assert!(goal.is_satisfied(&s));
}

#[test]
fn test_goal_bool_unsatisfied() {
    let goal = GoalDef {
        name: "g".into(),
        constraints: vec![CondExpr::Cmp {
            lhs: vec!["sensor_up".into()],
            op: CmpOp::Eq,
            rhs: StatusValue::Bool(true),
        }],
    };
    let s = snap(&[("sensor_up", StatusValue::Bool(false))]);
    assert!(!goal.is_satisfied(&s));
}
