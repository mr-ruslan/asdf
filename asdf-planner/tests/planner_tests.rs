//! Tests for `asdf_planner::planner::SmartPlanner`.

use std::collections::HashMap;
use std::sync::Arc;

use asdf_core::model::GoalDef;
use asdf_core::operation::{CmpOp, CondExpr, EffectEntry, OperationDef};
use asdf_core::runtime::PlannerInterface;
use asdf_core::status::{StatusType, StatusValue};

use asdf_planner::planner::SmartPlanner;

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

fn op_with_cost(name: &str, target: &str, val: StatusValue, cost: f64) -> Arc<OperationDef> {
    let mut spec = HashMap::new();
    spec.insert("cost".to_owned(), cost.to_string());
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
        spec,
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

fn op_indefinite(name: &str, target: &str) -> Arc<OperationDef> {
    // Indefinite effects prepend Undefined so that:
    //   - runtime apply_effects sets status to Undefined (first value)
    //   - planner still explores false/true branches
    //   - has_indefinite detection (contains Undefined) fires → probe stage inserted
    let mut vals = vec![StatusValue::Undefined];
    vals.extend(StatusType::Bool.all_values());
    Arc::new(OperationDef {
        name: vec![name.into()],
        inputs: vec![],
        outputs: vec![],
        status_outputs: vec![],
        condition: None,
        effects: vec![EffectEntry {
            target: vec![target.into()],
            possible_values: vals,
        }],
        on_failure: vec![],
        code: None,
        spec: HashMap::new(),
    })
}

fn probe_op(name: &str, status_target: &str) -> Arc<OperationDef> {
    Arc::new(OperationDef {
        name: vec![name.into()],
        inputs: vec![],
        outputs: vec![],
        status_outputs: vec![vec![status_target.into()]],
        condition: None,
        effects: vec![],
        on_failure: vec![],
        code: None,
        spec: HashMap::new(),
    })
}

// ---------------------------------------------------------------------------
// Tests — ported from SimplePlanner (behaviour must be identical)
// ---------------------------------------------------------------------------

#[test]
fn test_plan_already_satisfied() {
    let planner = SmartPlanner::new();
    let state = snap(&[("up", StatusValue::Bool(true))]);
    let goal = eq_goal("up", StatusValue::Bool(true));
    let ops: Vec<Arc<OperationDef>> = vec![];

    let plan = planner.plan(state, &goal, &ops);
    assert!(plan.is_some());
    assert!(plan.unwrap().is_empty());
}

#[test]
fn test_plan_one_op() {
    let planner = SmartPlanner::new();
    let state = snap(&[("monitor_up", StatusValue::Bool(false))]);
    let goal = eq_goal("monitor_up", StatusValue::Bool(true));
    let ops = vec![op_with_effect(
        "restart",
        "monitor_up",
        StatusValue::Bool(true),
    )];

    let plan = planner.plan(state, &goal, &ops).unwrap();
    assert_eq!(plan.total_ops(), 1);
    assert_eq!(plan.stages[0].ops[0].name, vec!["restart".to_owned()]);
}

#[test]
fn test_plan_two_ops_chain() {
    // Step 1: "bootstrap" sets "ready" → true (precondition for step 2).
    // Step 2: "launch"   sets "running" → true (satisfies goal).
    // They must be in separate stages because launch depends on bootstrap's effect.
    let planner = SmartPlanner::new();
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
    assert_eq!(plan.stages.len(), 2);
    assert_eq!(plan.stages[0].ops[0].name, vec!["bootstrap".to_owned()]);
    assert_eq!(plan.stages[1].ops[0].name, vec!["launch".to_owned()]);
}

#[test]
fn test_plan_no_solution() {
    let planner = SmartPlanner::new();
    let state = snap(&[("target", StatusValue::Bool(false))]);
    let goal = eq_goal("target", StatusValue::Bool(true));
    let ops: Vec<Arc<OperationDef>> = vec![];

    let plan = planner.plan(state, &goal, &ops);
    assert!(plan.is_none());
}

#[test]
fn test_plan_cond_not_satisfied_skips_op() {
    let planner = SmartPlanner::new();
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
    // Indefinite effect: possible_values = [false, true].
    // The planner must try BOTH values and discover that Bool(true) satisfies
    // the goal even though Bool(false) is listed first.
    let planner = SmartPlanner::new();
    let state = snap(&[("up", StatusValue::Bool(false))]);
    let goal = eq_goal("up", StatusValue::Bool(true));
    let op = op_indefinite("maybe_restart", "up");

    let plan = planner
        .plan(state, &goal, &[op])
        .expect("planner should find a plan");
    assert_eq!(plan.total_ops(), 1);
    assert_eq!(plan.stages[0].ops[0].name, vec!["maybe_restart".to_owned()]);
}

#[test]
fn test_plan_prefers_shorter_plan_for_indefinite_effects() {
    // Both quick_restart and full_reload have an indefinite Bool effect and
    // equal costs.  A* must find a 1-step plan; with equal costs either op is
    // acceptable (no tie-breaking guarantee across planners).
    let planner = SmartPlanner::new();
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
    assert_eq!(plan.total_ops(), 1);
    // Either op is valid when costs are equal; just verify a 1-step plan was found.
    let name = &plan.stages[0].ops[0].name;
    assert!(
        name == &vec!["quick_restart".to_owned()] || name == &vec!["full_reload".to_owned()],
        "expected quick_restart or full_reload, got {name:?}"
    );
}

// ---------------------------------------------------------------------------
// Tests — SmartPlanner-specific (cost, resources, parallelism, probes)
// ---------------------------------------------------------------------------

#[test]
fn test_astar_prefers_lower_cost_path() {
    // Two ops both fix "target"; "cheap" costs 1, "expensive" costs 10.
    // A* must choose "cheap".
    let planner = SmartPlanner::new();
    let state = snap(&[("target", StatusValue::Bool(false))]);
    let goal = eq_goal("target", StatusValue::Bool(true));

    let cheap = op_with_cost("cheap_fix", "target", StatusValue::Bool(true), 1.0);
    let expensive = op_with_cost("expensive_fix", "target", StatusValue::Bool(true), 10.0);

    let plan = planner
        .plan(state, &goal, &[expensive, cheap]) // note: expensive listed first
        .expect("should find a plan");
    assert_eq!(plan.total_ops(), 1);
    assert_eq!(plan.stages[0].ops[0].name, vec!["cheap_fix".to_owned()]);
}

#[test]
fn test_parallel_stage_grouping() {
    // Two independent ops (different targets, no conditions) can be grouped
    // into the same stage.
    let planner = SmartPlanner::new();
    let state = snap(&[
        ("a", StatusValue::Bool(false)),
        ("b", StatusValue::Bool(false)),
    ]);
    let goal = GoalDef {
        name: "g".into(),
        constraints: vec![
            CondExpr::Cmp {
                lhs: vec!["a".into()],
                op: CmpOp::Eq,
                rhs: StatusValue::Bool(true),
            },
            CondExpr::Cmp {
                lhs: vec!["b".into()],
                op: CmpOp::Eq,
                rhs: StatusValue::Bool(true),
            },
        ],
    };

    let fix_a = op_with_effect("fix_a", "a", StatusValue::Bool(true));
    let fix_b = op_with_effect("fix_b", "b", StatusValue::Bool(true));

    let plan = planner
        .plan(state, &goal, &[fix_a, fix_b])
        .expect("should find a plan");

    // Both ops have no resource conflict and no write conflict → same stage.
    assert_eq!(
        plan.stages.len(),
        1,
        "independent ops should be grouped into one stage"
    );
    assert_eq!(plan.total_ops(), 2);
}

#[test]
fn test_indefinite_effect_inserts_probe_stage() {
    // When an op has `-> ?` effects AND a probe op exists for the affected
    // status, the planner inserts a `is_probe = true` stage after the uncertain op.
    let planner = SmartPlanner::new();
    let state = snap(&[("system_up", StatusValue::Bool(false))]);
    let goal = eq_goal("system_up", StatusValue::Bool(true));

    let uncertain = op_indefinite("restart", "system_up");
    let probe = probe_op("check_status", "system_up");

    let plan = planner
        .plan(state, &goal, &[uncertain, probe])
        .expect("should find a plan");

    // Expected layout: [restart] → [check_status (probe)]
    assert!(plan.stages.len() >= 2, "should have at least 2 stages");
    assert!(!plan.stages[0].is_probe, "first stage is the uncertain op");
    assert_eq!(plan.stages[0].ops[0].name, vec!["restart".to_owned()]);

    // Find the probe stage.
    let probe_stage = plan.stages.iter().find(|s| s.is_probe);
    assert!(probe_stage.is_some(), "probe stage should exist");
    assert_eq!(
        probe_stage.unwrap().ops[0].name,
        vec!["check_status".to_owned()]
    );
}

#[test]
fn test_resource_conflict_splits_stages() {
    // Two ops both require the single GPU slot → must be in separate stages.
    let make_gpu_op = |name: &str, target: &str| {
        let mut spec = HashMap::new();
        spec.insert("run_unit".to_owned(), "gpu".to_owned());
        Arc::new(OperationDef {
            name: vec![name.into()],
            inputs: vec![],
            outputs: vec![],
            status_outputs: vec![],
            condition: None,
            effects: vec![EffectEntry {
                target: vec![target.into()],
                possible_values: vec![StatusValue::Bool(true)],
            }],
            on_failure: vec![],
            code: None,
            spec,
        })
    };

    let planner = SmartPlanner::new();
    let state = snap(&[
        ("model_a", StatusValue::Bool(false)),
        ("model_b", StatusValue::Bool(false)),
    ]);
    let goal = GoalDef {
        name: "g".into(),
        constraints: vec![
            CondExpr::Cmp {
                lhs: vec!["model_a".into()],
                op: CmpOp::Eq,
                rhs: StatusValue::Bool(true),
            },
            CondExpr::Cmp {
                lhs: vec!["model_b".into()],
                op: CmpOp::Eq,
                rhs: StatusValue::Bool(true),
            },
        ],
    };

    let gpu_a = make_gpu_op("infer_a", "model_a");
    let gpu_b = make_gpu_op("infer_b", "model_b");

    let plan = planner
        .plan(state, &goal, &[gpu_a, gpu_b])
        .expect("should find a plan");

    // GPU capacity = 1, each op uses 1 → they cannot share a stage.
    assert_eq!(
        plan.stages.len(),
        2,
        "GPU-conflicting ops must be in separate stages"
    );
}
