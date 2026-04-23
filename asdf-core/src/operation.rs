//! Operation definitions: inputs, outputs, conditions, effects, code references, spec.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::model::QPath;
use crate::status::StatusValue;

// ---------------------------------------------------------------------------
// CodeRef
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum CodeRef {
    BackendUri { backend: String, uri: String },
    Inline { backend: String, code: String },
    Named(String),
}

// ---------------------------------------------------------------------------
// EffectEntry
// ---------------------------------------------------------------------------

/// A declared effect of an operation on a status.
///
/// `possible_values` is:
/// - A singleton `[v]` for a definite effect (`-> v`).
/// - All variants of the status type for an indefinite effect (`-> ?`).
///
/// The planner treats an operation as able to transition a status to any value
/// in `possible_values`, allowing it to optimistically plan recovery steps.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EffectEntry {
    /// Qualified path to the target status (e.g. `["monitor_up"]`).
    pub target: QPath,
    /// All values this effect may produce.
    pub possible_values: Vec<StatusValue>,
}

// ---------------------------------------------------------------------------
// CondExpr
// ---------------------------------------------------------------------------

/// A condition expression on statuses (mirrors `ast::LogicExpr` but uses `QPath`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum CondExpr {
    Cmp {
        lhs: QPath,
        op: CmpOp,
        rhs: StatusValue,
    },
    In {
        lhs: QPath,
        values: Vec<StatusValue>,
    },
    Not(Box<CondExpr>),
    And(Box<CondExpr>, Box<CondExpr>),
    Or(Box<CondExpr>, Box<CondExpr>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CmpOp {
    Eq,
    Ne,
    Gt,
    Lt,
    Gte,
    Lte,
}

// ---------------------------------------------------------------------------
// OperationDef
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OperationDef {
    /// Qualified name path (e.g. `["poll_temperature"]` or `["sensor", "poll"]`).
    pub name: QPath,
    /// Input stream paths.
    pub inputs: Vec<QPath>,
    /// Output stream paths.
    pub outputs: Vec<QPath>,
    /// Status output paths: `out: [&status]` — return value updates a status directly.
    pub status_outputs: Vec<QPath>,
    /// Optional precondition (`when:` clause).
    pub condition: Option<CondExpr>,
    /// Declared effects on statuses (applied on success).
    pub effects: Vec<EffectEntry>,
    /// Effects applied when the operation fails or raises `Abort`.
    pub on_failure: Vec<EffectEntry>,
    /// Code reference.
    pub code: Option<CodeRef>,
    /// Raw non-functional spec values.
    pub spec: HashMap<String, String>,
}

impl OperationDef {
    /// Returns true if this operation declares any effects (visible to the planner).
    pub fn has_effects(&self) -> bool {
        !self.effects.is_empty()
    }

    /// Returns true if this operation has at least one *explicitly declared*
    /// effect — i.e. an `effect: { status -> value }` entry whose target is
    /// **not** synthesised from an `out: [&status]` status output.
    ///
    /// The loader auto-converts every `status_output` path into an indefinite
    /// `EffectEntry` so the planner can reason about reachable states, but
    /// those synthetic entries should not make a pure probe operation (one with
    /// only `out: [&status]`) appear as an actionable planning candidate.
    /// Operations that only measure and report state (probes) should be
    /// injected *after* an uncertain action, not chosen instead of one.
    pub fn has_explicit_effects(&self) -> bool {
        use std::collections::HashSet;
        let probe_targets: HashSet<String> =
            self.status_outputs.iter().map(|p| p.join(".")).collect();
        self.effects
            .iter()
            .any(|e| !probe_targets.contains(&e.target.join(".")))
    }

    /// Flat key for use in maps (dot-joined path).
    pub fn key(&self) -> String {
        self.name.join(".")
    }
}
