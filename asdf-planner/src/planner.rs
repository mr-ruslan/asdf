//! Smart planner: A* search over the operation-effect graph.
//!
//! `SmartPlanner` replaces the former BFS `SimplePlanner`.  It finds the
//! *minimum-cost* plan (not merely the shortest one) using A* with a
//! cost-admissible heuristic.  After search, it groups the found sequence
//! into parallel `PlanStage`s and injects probe stages after any operation
//! with indefinite (`-> ?`) effects.
//!
//! See `docs/PLANNER.md` for the full algorithm description.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::sync::Arc;

use tracing::debug;

use asdf_core::{
    model::GoalDef,
    operation::{CondExpr, EffectEntry, OperationDef},
    plan::{Plan, PlanStage},
    runtime::PlannerInterface,
    status::{StatusValue, eval_cond},
};

use crate::plugin::PluginManager;
use crate::state::{StatusSnapshot, apply_effects_with_choices, snapshot_key, snapshot_satisfies};

// ---------------------------------------------------------------------------
// SmartPlanner
// ---------------------------------------------------------------------------

/// Maximum number of operations in any plan (prevents infinite search).
const MAX_DEPTH: usize = 10;

/// Planner using A* search with cost plugins and parallel-stage grouping.
pub struct SmartPlanner {
    plugins: PluginManager,
}

impl SmartPlanner {
    /// Create a planner with the default built-in plugin set.
    pub fn new() -> Self {
        Self {
            plugins: PluginManager::new(),
        }
    }

    /// Create a planner with a custom `PluginManager`.
    pub fn with_plugins(plugins: PluginManager) -> Self {
        Self { plugins }
    }
}

impl Default for SmartPlanner {
    fn default() -> Self {
        Self::new()
    }
}

impl PlannerInterface for SmartPlanner {
    fn plan(
        &self,
        snapshot: HashMap<String, StatusValue>,
        goal: &GoalDef,
        ops: &[Arc<OperationDef>],
    ) -> Option<Plan> {
        if snapshot_satisfies(&snapshot, goal) {
            return Some(Plan::empty());
        }

        // Only operations with *explicit* effects are planning candidates.
        // Ops whose effects are entirely synthesised from `status_outputs`
        // (probe / measurement operations) are excluded here — they are
        // injected after uncertain actions by `build_plan`, not chosen as
        // primary planning steps.
        let candidates: Vec<&Arc<OperationDef>> =
            ops.iter().filter(|op| op.has_explicit_effects()).collect();

        if candidates.is_empty() {
            debug!("planner: no candidate operations with effects");
            return None;
        }

        // Use lazy-deletion: states are added to `visited` when POPPED, not
        // when pushed.  This allows multiple paths to the same state to coexist
        // in the queue; A* pops the cheapest one first, so the first time a
        // state is popped it is via the optimal-cost path.
        let mut heap: BinaryHeap<AStarNode> = BinaryHeap::new();
        let mut visited: HashSet<String> = HashSet::new();

        let h0 = heuristic(&snapshot, goal);
        heap.push(AStarNode {
            priority: Reverse(OrdF64(h0)),
            g: 0.0,
            state: snapshot,
            plan_ops: Vec::new(),
        });

        while let Some(node) = heap.pop() {
            let node_key = snapshot_key(&node.state);
            if visited.contains(&node_key) {
                continue; // reached via a cheaper path already
            }
            visited.insert(node_key);

            // Goal check at pop time: the first pop of a state is via the
            // minimum-cost path, so this is the optimal solution.
            if snapshot_satisfies(&node.state, goal) {
                debug!(
                    steps = node.plan_ops.len(),
                    cost = node.g,
                    "planner: found plan"
                );
                return Some(build_plan(node.plan_ops, ops, &self.plugins));
            }

            if node.plan_ops.len() >= MAX_DEPTH {
                continue;
            }

            for op in &candidates {
                // Skip if precondition is not met in current state.
                if op
                    .condition
                    .as_ref()
                    .is_some_and(|c| !eval_cond(c, &node.state))
                {
                    continue;
                }

                let op_cost = self.plugins.total_cost(op);

                // Expand every combination of possible values across this op's
                // effects (same as former SimplePlanner, preserves completeness).
                for choices in effect_value_combos(&op.effects) {
                    let next_state = apply_effects_with_choices(&node.state, &op.effects, &choices);
                    let g_next = node.g + op_cost;

                    // Push only if not yet finalized (visited at pop time).
                    if !visited.contains(&snapshot_key(&next_state)) {
                        let mut next_plan = node.plan_ops.clone();
                        next_plan.push(Arc::clone(op));
                        let h = heuristic(&next_state, goal);
                        heap.push(AStarNode {
                            priority: Reverse(OrdF64(g_next + h)),
                            g: g_next,
                            state: next_state,
                            plan_ops: next_plan,
                        });
                    }
                }
            }
        }

        debug!("planner: exhausted search space — no plan found");
        None
    }
}

// ---------------------------------------------------------------------------
// A* node
// ---------------------------------------------------------------------------

struct AStarNode {
    /// `f = g + h`, wrapped so that lowest f = highest priority in max-heap.
    priority: Reverse<OrdF64>,
    /// Accumulated path cost so far.
    g: f64,
    /// Current status snapshot.
    state: StatusSnapshot,
    /// Sequence of operations from the start to this node.
    plan_ops: Vec<Arc<OperationDef>>,
}

// BinaryHeap is a max-heap; Reverse makes it a min-heap on f-cost.
impl PartialEq for AStarNode {
    fn eq(&self, other: &Self) -> bool {
        self.priority == other.priority
    }
}
impl Eq for AStarNode {}
impl PartialOrd for AStarNode {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for AStarNode {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.priority.cmp(&other.priority)
    }
}

// ---------------------------------------------------------------------------
// OrdF64 — f64 with total order for BinaryHeap
// ---------------------------------------------------------------------------

/// f64 wrapper with total ordering. NaN is treated as +∞ (worst priority).
#[derive(Clone, Copy, PartialEq)]
struct OrdF64(f64);

impl Eq for OrdF64 {}

impl PartialOrd for OrdF64 {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for OrdF64 {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        let a = if self.0.is_nan() { f64::MAX } else { self.0 };
        let b = if other.0.is_nan() { f64::MAX } else { other.0 };
        a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal)
    }
}

// ---------------------------------------------------------------------------
// Heuristic
// ---------------------------------------------------------------------------

/// Admissible heuristic: number of unsatisfied goal constraints.
///
/// Each unsatisfied constraint requires at least one operation to fix.
/// Since every op has cost ≥ 1.0 (enforced by `PluginManager::total_cost`),
/// this count is always a lower bound on the remaining cost.
fn heuristic(snap: &StatusSnapshot, goal: &GoalDef) -> f64 {
    goal.constraints
        .iter()
        .filter(|c| !eval_cond(c, snap))
        .count() as f64
}

// ---------------------------------------------------------------------------
// Stage building
// ---------------------------------------------------------------------------

/// Convert a flat operation sequence into a `Plan` with parallel stages,
/// inserting probe stages after any indefinite (`-> ?`) effects.
fn build_plan(
    seq: Vec<Arc<OperationDef>>,
    all_ops: &[Arc<OperationDef>],
    plugins: &PluginManager,
) -> Plan {
    let mut stages: Vec<PlanStage> = Vec::new();
    let mut current: Vec<Arc<OperationDef>> = Vec::new();

    for op in seq {
        let has_indefinite = op
            .effects
            .iter()
            .any(|e| e.possible_values.contains(&StatusValue::Undefined));

        let fits_in_current = !current.is_empty()
            && current
                .iter()
                .all(|existing| can_coexist(existing, &op, plugins));

        if fits_in_current {
            current.push(Arc::clone(&op));
        } else {
            // Flush current stage before starting a new one.
            if !current.is_empty() {
                let flushed = std::mem::take(&mut current);
                stages.push(PlanStage {
                    ops: flushed,
                    is_probe: false,
                });
            }
            current.push(Arc::clone(&op));
        }

        if has_indefinite {
            // Flush the indefinite-effect op into its own stage immediately.
            let flushed = std::mem::take(&mut current);
            stages.push(PlanStage {
                ops: flushed,
                is_probe: false,
            });

            // Collect probe ops: those with `status_outputs` targeting any
            // status that was affected by an indefinite effect.
            let affected: HashSet<String> = op.effects.iter().map(|e| e.target.join(".")).collect();
            let probes: Vec<Arc<OperationDef>> = all_ops
                .iter()
                .filter(|candidate| {
                    candidate
                        .status_outputs
                        .iter()
                        .any(|so| affected.contains(&so.join(".")))
                })
                .map(Arc::clone)
                .collect();

            if !probes.is_empty() {
                stages.push(PlanStage {
                    ops: probes,
                    is_probe: true,
                });
            }
        }
    }

    // Flush any remaining ops.
    if !current.is_empty() {
        stages.push(PlanStage {
            ops: current,
            is_probe: false,
        });
    }

    Plan { stages }
}

/// True if `a` and `b` can be placed in the same execution stage.
///
/// Both conditions must hold:
/// 1. **No resource conflict**: combined resource usage ≤ capacity.
/// 2. **No write conflict**: they do not write to the same status.
/// 3. **No ordering dependency**: `b`'s precondition does not read a status
///    that `a` writes — that would require sequential execution.
fn can_coexist(a: &OperationDef, b: &OperationDef, plugins: &PluginManager) -> bool {
    // 1. Resource check.
    if !plugins.can_run_parallel(a, b) {
        return false;
    }

    // Writes of `a`: effects targets + status_outputs.
    let a_writes: HashSet<String> = a
        .effects
        .iter()
        .map(|e| e.target.join("."))
        .chain(a.status_outputs.iter().map(|p| p.join(".")))
        .collect();

    // Writes of `b`.
    let b_writes: HashSet<String> = b
        .effects
        .iter()
        .map(|e| e.target.join("."))
        .chain(b.status_outputs.iter().map(|p| p.join(".")))
        .collect();

    // 2. Write conflict: no shared write targets.
    if a_writes.iter().any(|w| b_writes.contains(w)) {
        return false;
    }

    // 3. Ordering dependency: b's condition must not read what a writes.
    let b_reads = cond_statuses(b.condition.as_ref());
    if b_reads.iter().any(|r| a_writes.contains(r)) {
        return false;
    }

    // (Symmetric: a's condition reading b's writes — b cannot be scheduled
    //  before a, but since a is already in the stage, a runs first. However,
    //  in a parallel stage neither "runs first", so we must also check this.)
    let a_reads = cond_statuses(a.condition.as_ref());
    if a_reads.iter().any(|r| b_writes.contains(r)) {
        return false;
    }

    true
}

/// Collect all status keys referenced in a condition expression.
fn cond_statuses(cond: Option<&CondExpr>) -> HashSet<String> {
    let mut out = HashSet::new();
    if let Some(c) = cond {
        visit_cond(c, &mut out);
    }
    out
}

fn visit_cond(expr: &CondExpr, out: &mut HashSet<String>) {
    match expr {
        CondExpr::Cmp { lhs, .. } | CondExpr::In { lhs, .. } => {
            out.insert(lhs.join("."));
        }
        CondExpr::Not(inner) => visit_cond(inner, out),
        CondExpr::And(l, r) | CondExpr::Or(l, r) => {
            visit_cond(l, out);
            visit_cond(r, out);
        }
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Return the Cartesian product of value indices across all effects.
///
/// Each inner `Vec<usize>` is a choice vector: `choices[i]` selects which
/// value from `effects[i].possible_values` to apply.  Definite effects
/// (one value) contribute only index `0`; indefinite effects produce one
/// branch per value so the search covers every reachable state.
fn effect_value_combos(effects: &[EffectEntry]) -> Vec<Vec<usize>> {
    let mut combos: Vec<Vec<usize>> = vec![vec![]];
    for effect in effects {
        let n = effect.possible_values.len().max(1);
        combos = combos
            .into_iter()
            .flat_map(|prefix| {
                (0..n).map(move |i| {
                    let mut c = prefix.clone();
                    c.push(i);
                    c
                })
            })
            .collect();
    }
    combos
}
