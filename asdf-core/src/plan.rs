//! Plan type: the output of the planner, consumed by the goal monitor.
//!
//! A `Plan` is an ordered sequence of `PlanStage`s.  Stages are executed
//! sequentially; operations *within* a stage are logically parallel (resource
//! constraints in the planner guarantee they do not conflict).
//!
//! The separation from `asdf-planner` is intentional: `PlannerInterface` lives
//! in `asdf-core` so the interpreter can call the planner without creating a
//! circular dependency.

use std::sync::Arc;

use crate::operation::OperationDef;

// ---------------------------------------------------------------------------
// PlanStage
// ---------------------------------------------------------------------------

/// A single execution stage of a plan.
///
/// All operations in one stage are resource-compatible and write-conflict-free,
/// meaning they *could* execute in parallel.  The current goal monitor runs
/// them sequentially; true concurrent dispatch is left to future work.
pub struct PlanStage {
    /// Operations belonging to this stage, in the order they were added.
    pub ops: Vec<Arc<OperationDef>>,
    /// `true` when this stage was inserted after a `-> ?` (indefinite) effect
    /// to probe / measure the actual status value.  The goal monitor checks
    /// goal satisfaction after a probe stage completes and stops the plan
    /// early if the goal is already met.
    pub is_probe: bool,
}

// ---------------------------------------------------------------------------
// Plan
// ---------------------------------------------------------------------------

/// The complete execution plan returned by `PlannerInterface::plan`.
///
/// Replaces the former `Vec<QPath>` return type.
#[derive(Default)]
pub struct Plan {
    pub stages: Vec<PlanStage>,
}

impl Plan {
    /// An empty plan (goal already satisfied or no action needed).
    pub fn empty() -> Self {
        Self { stages: Vec::new() }
    }

    /// True if the plan contains no stages.
    pub fn is_empty(&self) -> bool {
        self.stages.is_empty()
    }

    /// Total number of operations across all stages.
    pub fn total_ops(&self) -> usize {
        self.stages.iter().map(|s| s.ops.len()).sum()
    }

    /// Names of all operations in stage order (for logging / debug).
    pub fn op_names(&self) -> impl Iterator<Item = String> + '_ {
        self.stages
            .iter()
            .flat_map(|s| s.ops.iter().map(|op| op.name.join(".")))
    }
}
