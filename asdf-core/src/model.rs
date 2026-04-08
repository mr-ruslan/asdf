//! Model definitions: the static description of a model parsed from `.asdf` source.

use std::collections::HashMap;

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::operation::{CondExpr, OperationDef};
use crate::process::ProcessDef;
use crate::status::{StatusType, StatusValue, eval_cond};
use crate::stream::StreamType;

// ---------------------------------------------------------------------------
// QPath
// ---------------------------------------------------------------------------

/// A qualified path: one or more dot-separated identifier segments.
///
/// `["foo", "bar"]` represents `foo.bar` in the source language.
/// Single-segment paths like `["my_status"]` are common for local names.
pub type QPath = Vec<String>;

/// Parse a dot-separated string into a QPath.
pub fn qpath(s: &str) -> QPath {
    s.split('.').map(str::to_owned).collect()
}

// ---------------------------------------------------------------------------
// ImportEntry
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportEntry {
    /// Name of the model to import.
    pub name: String,
    /// If true, this is a `~import` (template/lazy — definition only, no instance).
    pub template: bool,
}

// ---------------------------------------------------------------------------
// StreamDecl
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamDecl {
    pub name: String,
    pub ty: StreamType,
    /// Raw expression string (stored as metadata; reactive eval is future work).
    pub expr: Option<String>,
}

// ---------------------------------------------------------------------------
// StatusDecl
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusDecl {
    pub name: String,
    pub ty: StatusType,
    /// Initial value. Defaults to `StatusType::default_value()` if absent.
    pub default: Option<StatusValue>,
}

impl StatusDecl {
    pub fn initial_value(&self) -> StatusValue {
        self.default
            .clone()
            .unwrap_or_else(|| self.ty.default_value())
    }
}

// ---------------------------------------------------------------------------
// GoalDef
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoalDef {
    pub name: String,
    /// All constraints must hold (implicit AND).
    pub constraints: Vec<CondExpr>,
}

impl GoalDef {
    /// Returns true when all constraints are satisfied by the given snapshot.
    pub fn is_satisfied(&self, snap: &HashMap<String, StatusValue>) -> bool {
        self.constraints.iter().all(|c| eval_cond(c, snap))
    }
}

// ---------------------------------------------------------------------------
// TaskDef
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskDef {
    pub name: String,
    /// Process names to start.
    pub processes: Vec<String>,
    /// Goal names to activate.
    pub goals: Vec<String>,
}

// ---------------------------------------------------------------------------
// ModeDef
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModeDef {
    pub name: String,
    /// Raw key→value spec entries (dot-keyed, e.g. "resource.memory" → "stable").
    pub entries: HashMap<String, String>,
}

// ---------------------------------------------------------------------------
// ModelDef
// ---------------------------------------------------------------------------

/// Complete static definition of a model, built from the AST.
///
/// Declaration order is preserved via [`IndexMap`] so deterministic iteration
/// is possible (important for stable test output and error messages).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModelDef {
    pub name: String,
    /// Name of parent model for inheritance (`from` clause).
    pub parent: Option<String>,
    /// Imported models (eager or template).
    pub imports: Vec<ImportEntry>,
    /// Stream bindings: `lhs ~ rhs` wires two stream paths together.
    pub bindings: Vec<(QPath, QPath)>,
    pub streams: IndexMap<String, StreamDecl>,
    pub statuses: IndexMap<String, StatusDecl>,
    pub operations: IndexMap<String, OperationDef>,
    pub goals: IndexMap<String, GoalDef>,
    pub processes: IndexMap<String, ProcessDef>,
    pub tasks: IndexMap<String, TaskDef>,
    pub modes: IndexMap<String, ModeDef>,
    /// Inline nested model definitions.
    pub nested: IndexMap<String, ModelDef>,
}

impl ModelDef {
    /// Resolve a task by name, expanding included sub-tasks recursively.
    ///
    /// Returns a resolved `TaskDef` with all `run`/`want` items collected.
    pub fn resolve_task(&self, name: &str) -> Option<TaskDef> {
        let task = self.tasks.get(name)?;
        Some(self.expand_task(task))
    }

    fn expand_task(&self, task: &TaskDef) -> TaskDef {
        // TaskDef already stores flat lists after loader expansion.
        task.clone()
    }
}
