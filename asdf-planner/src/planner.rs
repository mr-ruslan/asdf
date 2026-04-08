//! Simple BFS planner: returns the first operation sequence that satisfies a goal.
//!
//! No cost optimisation — just finds *a* solution, not the cheapest one.
//! The goal monitor in `asdf-core` calls this whenever a goal is violated.

use std::collections::{HashSet, VecDeque};
use std::sync::Arc;

use tracing::debug;

use asdf_core::{
    model::{GoalDef, QPath},
    operation::OperationDef,
    runtime::PlannerInterface,
    status::StatusValue,
};

use crate::state::{StatusSnapshot, apply_effects_optimistic, snapshot_key, snapshot_satisfies};

// ---------------------------------------------------------------------------
// SimplePlanner
// ---------------------------------------------------------------------------

/// Maximum number of operations in a plan (prevents infinite search).
const MAX_DEPTH: usize = 10;

pub struct SimplePlanner;

impl PlannerInterface for SimplePlanner {
    fn plan(
        &self,
        snapshot: std::collections::HashMap<String, StatusValue>,
        goal: &GoalDef,
        ops: &[Arc<OperationDef>],
    ) -> Option<Vec<QPath>> {
        // Fast path: already satisfied.
        if snapshot_satisfies(&snapshot, goal) {
            return Some(Vec::new());
        }

        // Only consider operations that declare effects.
        let candidates: Vec<&Arc<OperationDef>> =
            ops.iter().filter(|op| op.has_effects()).collect();

        if candidates.is_empty() {
            debug!("planner: no candidate operations with effects");
            return None;
        }

        // BFS state: (current snapshot, plan so far).
        type Node = (StatusSnapshot, Vec<QPath>);

        let mut queue: VecDeque<Node> = VecDeque::new();
        let mut visited: HashSet<String> = HashSet::new();

        let start_key = snapshot_key(&snapshot);
        visited.insert(start_key);
        queue.push_back((snapshot, Vec::new()));

        while let Some((state, plan)) = queue.pop_front() {
            if plan.len() >= MAX_DEPTH {
                continue;
            }

            for op in &candidates {
                // Check precondition.
                if op
                    .condition
                    .as_ref()
                    .is_some_and(|cond| !asdf_core::status::eval_cond(cond, &state))
                {
                    continue;
                }

                // Apply effects optimistically.
                let next_state = apply_effects_optimistic(&state, &op.effects);
                let mut next_plan = plan.clone();
                next_plan.push(op.name.clone());

                if snapshot_satisfies(&next_state, goal) {
                    debug!(steps = next_plan.len(), "planner: found plan");
                    return Some(next_plan);
                }

                let key = snapshot_key(&next_state);
                if !visited.contains(&key) {
                    visited.insert(key);
                    queue.push_back((next_state, next_plan));
                }
            }
        }

        debug!("planner: exhausted search space — no plan found");
        None
    }
}
