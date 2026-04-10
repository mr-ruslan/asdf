//! Tests for `asdf_planner::planner::SimplePlanner`.

use std::collections::HashMap;
use std::sync::Arc;

use asdf_core::model::GoalDef;
use asdf_core::operation::{CmpOp, CondExpr, EffectEntry, OperationDef};
use asdf_core::runtime::PlannerInterface;
use asdf_core::status::{StatusType, StatusValue};

use asdf_planner::planner::SimplePlanner;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn snap(pairs: &[(&str, StatusValue)]) -> HashMap<String, StatusValue> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
}

fn eq_goal(status: &str, val: StatusValue) -> GoalDef {
    GoalDef {
        name: "g".into(),
        constraints: vec![CondExpr::Cmp {
            lhs: vec![status.into()],
            op: CmpOp::Eq,
            rhs: val,
        }],
    }
}

fn op_with_effect(name: &str, target: &str, val: StatusValue) -> Arc<OperationDef> {
    Arc::new(OperationDef {
        name: vec![name.into()],
        inputs: vec![],
        outputs: vec![],
        status_outputs: vec![],
        condition: None,
        effects: vec![EffectEntry {
            target: vec![target.into()],
            possible_values: vec![val],
        }],
        on_failure: vec![],
        code: None,
        spec: HashMap::new(),
    })
}

fn op_with_cond_and_effect(
    name: &str,
    cond_status: &str,
    cond_val: StatusValue,
    target: &str,
    effect_val: StatusValue,
) -> Arc<OperationDef> {
    Arc::new(OperationDef {
        name: vec![name.into()],
        inputs: vec![],
        outputs: vec![],
        status_outputs: vec![],
        condition: Some(CondExpr::Cmp {
            lhs: vec![cond_status.into()],
            op: CmpOp::Eq,
            rhs: cond_val,
        }),
        effects: vec![EffectEntry {
            target: vec![target.into()],
            possible_values: vec![effect_val],
        }],
        on_failure: vec![],
        code: None,
        spec: HashMap::new(),
    })
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn test_plan_already_satisfied() {
    let planner = SimplePlanner;
    let state = snap(&[("up", StatusValue::Bool(true))]);
    let goal = eq_goal("up", StatusValue::Bool(true));
    let ops: Vec<Arc<OperationDef>> = vec![];

    let plan = planner.plan(state, &goal, &ops);
    // Already satisfied → empty plan.
    assert!(plan.is_some());
    assert!(plan.unwrap().is_empty());
}

#[test]
fn test_plan_one_op() {
    let planner = SimplePlanner;
    let state = snap(&[("monitor_up", StatusValue::Bool(false))]);
    let goal = eq_goal("monitor_up", StatusValue::Bool(true));
    let ops = vec![op_with_effect(
        "restart",
        "monitor_up",
        StatusValue::Bool(true),
    )];

    let plan = planner.plan(state, &goal, &ops).unwrap();
    assert_eq!(plan.len(), 1);
    assert_eq!(plan[0], vec!["restart".to_owned()]);
}

#[test]
fn test_plan_two_ops_chain() {
    // Step 1: "bootstrap" sets "ready" → true (precondition for step 2).
    // Step 2: "launch"   sets "running" → true (satisfies goal).
    let planner = SimplePlanner;
    let state = snap(&[
        ("ready", StatusValue::Bool(false)),
        ("running", StatusValue::Bool(false)),
    ]);
    let goal = eq_goal("running", StatusValue::Bool(true));

    let bootstrap = op_with_effect("bootstrap", "ready", StatusValue::Bool(true));
    let launch = op_with_cond_and_effect(
        "launch",
        "ready",
        StatusValue::Bool(true),
        "running",
        StatusValue::Bool(true),
    );

    let plan = planner.plan(state, &goal, &[bootstrap, launch]).unwrap();
    assert_eq!(plan.len(), 2);
    assert_eq!(plan[0], vec!["bootstrap".to_owned()]);
    assert_eq!(plan[1], vec!["launch".to_owned()]);
}

#[test]
fn test_plan_no_solution() {
    let planner = SimplePlanner;
    let state = snap(&[("target", StatusValue::Bool(false))]);
    let goal = eq_goal("target", StatusValue::Bool(true));
    // No operations declared.
    let ops: Vec<Arc<OperationDef>> = vec![];

    let plan = planner.plan(state, &goal, &ops);
    assert!(plan.is_none());
}

#[test]
fn test_plan_cond_not_satisfied_skips_op() {
    let planner = SimplePlanner;
    // Condition requires "gate" == true but it's false → op is skipped.
    let state = snap(&[
        ("gate", StatusValue::Bool(false)),
        ("target", StatusValue::Bool(false)),
    ]);
    let goal = eq_goal("target", StatusValue::Bool(true));

    let gated = op_with_cond_and_effect(
        "gated_op",
        "gate",
        StatusValue::Bool(true),
        "target",
        StatusValue::Bool(true),
    );

    let plan = planner.plan(state, &goal, &[gated]);
    assert!(plan.is_none(), "gated op should be skipped");
}

#[test]
fn test_plan_indefinite_effect_all_values_explored() {
    // Indefinite effect has possible_values = [false, true] (Bool.all_values()).
    // The planner must try EVERY possible value, not just index-0, so it can
    // discover that applying Bool(true) satisfies the goal even though Bool(false)
    // is listed first.  This was the root cause of goal recovery never working in
    // example 03: the BFS always picked false and never found a plan.
    let planner = SimplePlanner;
    let state = snap(&[("up", StatusValue::Bool(false))]);
    let goal = eq_goal("up", StatusValue::Bool(true));

    let op = Arc::new(OperationDef {
        name: vec!["maybe_restart".into()],
        inputs: vec![],
        outputs: vec![],
        status_outputs: vec![],
        condition: None,
        effects: vec![EffectEntry {
            target: vec!["up".into()],
            possible_values: StatusType::Bool.all_values(), // [false, true]
        }],
        on_failure: vec![],
        code: None,
        spec: HashMap::new(),
    });

    let plan = planner
        .plan(state, &goal, &[op])
        .expect("planner should find a plan");
    assert_eq!(plan.len(), 1);
    assert_eq!(plan[0], vec!["maybe_restart".to_owned()]);
}

#[test]
fn test_plan_prefers_shorter_plan_for_indefinite_effects() {
    // Both quick_restart and full_reload have an indefinite Bool effect.
    // BFS should find the 1-step plan (quick_restart appears first in the list).
    let planner = SimplePlanner;
    let state = snap(&[("monitor_up", StatusValue::Bool(false))]);
    let goal = eq_goal("monitor_up", StatusValue::Bool(true));

    let quick = Arc::new(OperationDef {
        name: vec!["quick_restart".into()],
        inputs: vec![],
        outputs: vec![],
        status_outputs: vec![],
        condition: Some(CondExpr::Cmp {
            lhs: vec!["monitor_up".into()],
            op: CmpOp::Eq,
            rhs: StatusValue::Bool(false),
        }),
        effects: vec![EffectEntry {
            target: vec!["monitor_up".into()],
            possible_values: StatusType::Bool.all_values(),
        }],
        on_failure: vec![],
        code: None,
        spec: HashMap::new(),
    });
    let full = Arc::new(OperationDef {
        name: vec!["full_reload".into()],
        inputs: vec![],
        outputs: vec![],
        status_outputs: vec![],
        condition: Some(CondExpr::Cmp {
            lhs: vec!["monitor_up".into()],
            op: CmpOp::Eq,
            rhs: StatusValue::Bool(false),
        }),
        effects: vec![EffectEntry {
            target: vec!["monitor_up".into()],
            possible_values: StatusType::Bool.all_values(),
        }],
        on_failure: vec![],
        code: None,
        spec: HashMap::new(),
    });

    let plan = planner
        .plan(state, &goal, &[quick, full])
        .expect("should find a plan");
    assert_eq!(plan.len(), 1);
    assert_eq!(plan[0], vec!["quick_restart".to_owned()]);
}
