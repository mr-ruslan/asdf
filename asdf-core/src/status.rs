//! Status types, values, and shared runtime state.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::error::RuntimeError;
use crate::model::QPath;

// ---------------------------------------------------------------------------
// StatusType
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum StatusType {
    Bool,
    Enum(Vec<String>),
}

impl StatusType {
    /// All possible values for this type. Used by the planner for indefinite effects.
    pub fn all_values(&self) -> Vec<StatusValue> {
        match self {
            Self::Bool => vec![StatusValue::Bool(false), StatusValue::Bool(true)],
            Self::Enum(variants) => variants
                .iter()
                .map(|v| StatusValue::Variant(v.clone()))
                .collect(),
        }
    }

    /// Default value when no initial value is declared: always `Undefined`.
    pub fn default_value(&self) -> StatusValue {
        StatusValue::Undefined
    }
}

// ---------------------------------------------------------------------------
// StatusValue
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StatusValue {
    Bool(bool),
    Variant(String),
    /// No value yet — the default when a status is declared without an initial value.
    ///
    /// Comparisons against `Undefined` always evaluate to `false`: an undefined
    /// status satisfies no condition and triggers no process or planner action.
    /// The only way to assign a real value is via a probe (`out: [&status]`) or a
    /// definite effect (`effect: { status -> value }`).
    #[serde(rename = "?")]
    Undefined,
}

impl StatusValue {
    /// Canonical string representation for display / snapshot keys.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Bool(true) => "true",
            Self::Bool(false) => "false",
            Self::Variant(s) => s.as_str(),
            Self::Undefined => "?",
        }
    }
}

impl std::fmt::Display for StatusValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

// ---------------------------------------------------------------------------
// ChangeEvent
// ---------------------------------------------------------------------------

/// One link in the status-change notification chain.
///
/// Each call to [`StatusState::set`] creates a new `ChangeEvent`, seals the
/// previous head (setting its `next` pointer and waking all waiters), then
/// installs the new one as the head. Old links are dropped by the Arc reference
/// counter once all consumers have advanced past them — no manual cleanup needed.
///
/// # Usage
///
/// Consumers hold an `Arc<ChangeEvent>` as their current position. To wait for
/// the next change, call [`changed`](ChangeEvent::changed), then fast-forward
/// with [`latest`](ChangeEvent::latest) to skip any rapid-fire bursts.
///
/// ```ignore
/// let mut pos = status.event_head().latest();
/// loop {
///     let snap = status.snapshot();
///     // ... react to snap ...
///     pos = pos.changed().await;  // sleep until next change
///     pos = pos.latest();         // skip rapid bursts
/// }
/// ```
pub struct ChangeEvent {
    next: OnceLock<Arc<ChangeEvent>>,
    notify: tokio::sync::Notify,
}

impl ChangeEvent {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            next: OnceLock::new(),
            notify: tokio::sync::Notify::new(),
        })
    }

    /// Seal this link: record its successor and wake all current waiters.
    fn seal(&self, next: Arc<ChangeEvent>) {
        // OnceLock::set silently fails if already set — that is intentional.
        let _ = self.next.set(next);
        self.notify.notify_waiters();
    }

    /// Async-wait until the next change event arrives and return it.
    pub async fn changed(&self) -> Arc<ChangeEvent> {
        loop {
            if let Some(next) = self.next.get() {
                return Arc::clone(next);
            }
            self.notify.notified().await;
        }
    }

    /// Synchronously fast-forward to the latest (unsealed) link in the chain.
    ///
    /// Use this after waking from [`changed`](Self::changed) to skip past any
    /// intermediate changes that occurred while processing the previous one.
    pub fn latest(self: &Arc<Self>) -> Arc<Self> {
        let mut cur = Arc::clone(self);
        while let Some(next) = cur.next.get() {
            cur = Arc::clone(next);
        }
        cur
    }
}

impl std::fmt::Debug for ChangeEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChangeEvent")
            .field("sealed", &self.next.get().is_some())
            .finish()
    }
}

// ---------------------------------------------------------------------------
// StatusNode
// ---------------------------------------------------------------------------

/// A single status variable with its type and current value.
#[derive(Debug)]
pub struct StatusNode {
    pub name: QPath,
    pub ty: StatusType,
    pub value: Arc<RwLock<StatusValue>>,
}

impl StatusNode {
    pub fn new(name: QPath, ty: StatusType, initial: StatusValue) -> Self {
        Self {
            name,
            ty,
            value: Arc::new(RwLock::new(initial)),
        }
    }

    pub fn get(&self) -> StatusValue {
        self.value.read().expect("status lock poisoned").clone()
    }

    pub fn set(&self, v: StatusValue) {
        *self.value.write().expect("status lock poisoned") = v;
    }
}

pub type StatusRef = Arc<StatusNode>;

// ---------------------------------------------------------------------------
// StatusState
// ---------------------------------------------------------------------------

/// Shared, observable map of all status nodes in a model instance.
///
/// Every call to [`set`](Self::set) advances the internal [`ChangeEvent`] chain
/// so any async task holding a position in that chain is woken immediately —
/// no polling, no fixed-size broadcast buffer.
pub struct StatusState {
    nodes: HashMap<String, StatusRef>,
    /// Head of the change-event chain. Advanced on every `set()`.
    head: Mutex<Arc<ChangeEvent>>,
}

impl StatusState {
    pub fn new(nodes: HashMap<String, StatusRef>) -> Self {
        Self {
            nodes,
            head: Mutex::new(ChangeEvent::new()),
        }
    }

    /// Current value of a status by flat key.
    pub fn get(&self, key: &str) -> Option<StatusValue> {
        self.nodes.get(key).map(|n| n.get())
    }

    /// Update a status value and advance the change-event chain.
    pub fn set(&self, key: &str, val: StatusValue) -> Result<(), RuntimeError> {
        let node = self
            .nodes
            .get(key)
            .ok_or_else(|| RuntimeError::StatusNotFound(key.to_owned()))?;
        node.set(val);

        // Seal the current head and install a fresh one.
        let new_head = ChangeEvent::new();
        let mut head = self.head.lock().expect("head lock poisoned");
        head.seal(Arc::clone(&new_head));
        *head = new_head;

        Ok(())
    }

    /// Snapshot of all current status values.
    pub fn snapshot(&self) -> HashMap<String, StatusValue> {
        self.nodes
            .iter()
            .map(|(k, n)| (k.clone(), n.get()))
            .collect()
    }

    /// Return the current head of the change-event chain.
    ///
    /// Store this `Arc<ChangeEvent>` as your position, then call
    /// [`ChangeEvent::changed`] to wait for the next change and
    /// [`ChangeEvent::latest`] to fast-forward past bursts.
    pub fn event_head(&self) -> Arc<ChangeEvent> {
        Arc::clone(&*self.head.lock().expect("head lock poisoned"))
    }

    /// All status keys available.
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.nodes.keys().map(String::as_str)
    }

    /// Map of key → type for all status nodes (used by the API/UI).
    pub fn node_types(&self) -> HashMap<String, StatusType> {
        self.nodes
            .iter()
            .map(|(k, n)| (k.clone(), n.ty.clone()))
            .collect()
    }
}

impl std::fmt::Debug for StatusState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StatusState")
            .field("keys", &self.nodes.keys().collect::<Vec<_>>())
            .finish()
    }
}

// ---------------------------------------------------------------------------
// Condition evaluation (used by goal monitor and process On/If)
// ---------------------------------------------------------------------------

use crate::operation::{CmpOp, CondExpr};

/// Evaluate a [`CondExpr`] against a status snapshot.
pub fn eval_cond(expr: &CondExpr, snap: &HashMap<String, StatusValue>) -> bool {
    match expr {
        CondExpr::Cmp { lhs, op, rhs } => {
            let key = lhs.join(".");
            let Some(val) = snap.get(&key) else {
                warn!("condition references unknown status: {key}");
                return false;
            };
            if val == &StatusValue::Undefined {
                return false;
            }
            match op {
                CmpOp::Eq => val == rhs,
                CmpOp::Ne => val != rhs,
                // For Bool/Variant ordering comparisons we do string fallback.
                CmpOp::Gt | CmpOp::Lt | CmpOp::Gte | CmpOp::Lte => {
                    warn!("ordered comparison on status {key} not supported");
                    false
                }
            }
        }
        CondExpr::In { lhs, values } => {
            let key = lhs.join(".");
            let Some(val) = snap.get(&key) else {
                warn!("condition references unknown status: {key}");
                return false;
            };
            if val == &StatusValue::Undefined {
                return false;
            }
            values.contains(val)
        }
        CondExpr::Not(inner) => !eval_cond(inner, snap),
        CondExpr::And(l, r) => eval_cond(l, snap) && eval_cond(r, snap),
        CondExpr::Or(l, r) => eval_cond(l, snap) || eval_cond(r, snap),
    }
}
