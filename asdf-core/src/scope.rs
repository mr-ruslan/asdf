//! Scope: hierarchical name resolution for streams, statuses, and operations.
//!
//! Each model instance owns a `Scope`. Scopes form a parent chain: if a name
//! is not found locally, resolution walks up to the parent.
//!
//! Qualified paths like `foo.bar` are resolved by first finding a `Scope` item
//! registered under `"foo"` in the current (or ancestor) scope, then resolving
//! `"bar"` within that sub-scope.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use crate::operation::OperationDef;
use crate::status::StatusRef;
use crate::stream::StreamRef;

// ---------------------------------------------------------------------------
// ScopeItem
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum ScopeItem {
    Stream(StreamRef),
    Status(StatusRef),
    Operation(Arc<OperationDef>),
    /// A sub-scope (e.g., for an imported model). Resolved by descending.
    Scope(Arc<Scope>),
}

// ---------------------------------------------------------------------------
// Scope
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
pub struct Scope {
    entries: HashMap<String, ScopeItem>,
    /// Live-patched operation overrides. Checked before `entries` for `resolve_operation`.
    /// Allows updating running scopes without restarting the model instance.
    op_overrides: RwLock<HashMap<String, Arc<OperationDef>>>,
    /// Live-patched stream name aliases. Maps a new name to an existing `StreamRef`
    /// so renamed streams remain accessible under their new names without restart.
    stream_aliases: RwLock<HashMap<String, StreamRef>>,
    /// Parent scope. Resolution falls back here when a name is not found locally.
    parent: Option<Arc<Scope>>,
}

impl Scope {
    pub fn new(parent: Option<Arc<Scope>>) -> Self {
        Self {
            entries: HashMap::new(),
            op_overrides: RwLock::new(HashMap::new()),
            stream_aliases: RwLock::new(HashMap::new()),
            parent,
        }
    }

    /// Insert a named item into this scope level.
    pub fn insert(&mut self, name: String, item: ScopeItem) {
        self.entries.insert(name, item);
    }

    // -----------------------------------------------------------------------
    // Core resolution
    // -----------------------------------------------------------------------

    /// Resolve an arbitrary path, returning whatever item it points to.
    ///
    /// - Single segment `["x"]`: look in local entries, fall back to parent.
    /// - Multi-segment `["foo", "bar"]`: find `ScopeItem::Scope` at `"foo"`,
    ///   then resolve `["bar"]` within that sub-scope (no parent fallback for
    ///   subsequent segments — they must exist in the sub-scope).
    pub fn resolve(&self, path: &[String]) -> Option<ScopeItem> {
        match path {
            [] => None,
            [single] => self
                .entries
                .get(single.as_str())
                .cloned()
                .or_else(|| self.parent.as_ref()?.resolve(path)),
            [head, rest @ ..] => {
                // First try local entry.
                if let Some(ScopeItem::Scope(sub)) = self.entries.get(head.as_str()) {
                    return sub.resolve(rest);
                }
                // Fall back to parent for the full path.
                self.parent.as_ref()?.resolve(path)
            }
        }
    }

    /// Resolve a path to a `StreamRef`.
    ///
    /// For single-segment paths, live aliases (from `alias_stream`) are checked
    /// first so renamed streams are accessible under their new name immediately.
    pub fn resolve_stream(&self, path: &[String]) -> Option<StreamRef> {
        if let [single] = path
            && let Ok(aliases) = self.stream_aliases.read()
            && let Some(s) = aliases.get(single.as_str())
        {
            return Some(s.clone());
        }
        match self.resolve(path)? {
            ScopeItem::Stream(s) => Some(s),
            _ => None,
        }
    }

    /// Register a live alias so that `new_name` resolves to the same `StreamRef`
    /// as `old_name`. Called when a stream is renamed in the running model.
    pub fn alias_stream(&self, new_name: &str, stream: StreamRef) {
        if let Ok(mut aliases) = self.stream_aliases.write() {
            aliases.insert(new_name.to_owned(), stream);
        }
    }

    /// Resolve a path to a `StatusRef`.
    pub fn resolve_status(&self, path: &[String]) -> Option<StatusRef> {
        match self.resolve(path)? {
            ScopeItem::Status(s) => Some(s),
            _ => None,
        }
    }

    /// Resolve a path to an `OperationDef`.
    ///
    /// For single-segment paths, live overrides (from `patch_operation`) are
    /// checked first so hot-patched definitions take effect immediately.
    pub fn resolve_operation(&self, path: &[String]) -> Option<Arc<OperationDef>> {
        if let [single] = path {
            // Check overrides first (hot-patch support).
            if let Ok(overrides) = self.op_overrides.read()
                && let Some(op) = overrides.get(single.as_str())
            {
                return Some(Arc::clone(op));
            }
        }
        match self.resolve(path)? {
            ScopeItem::Operation(op) => Some(op),
            _ => None,
        }
    }

    /// Hot-patch a single operation in this scope without rebuilding it.
    /// The updated definition is immediately visible to any task holding this `Arc<Scope>`.
    pub fn patch_operation(&self, name: &str, op: Arc<OperationDef>) {
        if let Ok(mut overrides) = self.op_overrides.write() {
            overrides.insert(name.to_owned(), op);
        }
    }

    /// Remove a hot-patch override (e.g. when the operation is deleted from the def).
    pub fn remove_operation_override(&self, name: &str) {
        if let Ok(mut overrides) = self.op_overrides.write() {
            overrides.remove(name);
        }
    }

    /// Iterate over all `StatusRef` items in this scope (non-recursive).
    pub fn local_statuses(&self) -> impl Iterator<Item = (&str, &StatusRef)> {
        self.entries.iter().filter_map(|(k, v)| {
            if let ScopeItem::Status(s) = v {
                Some((k.as_str(), s))
            } else {
                None
            }
        })
    }

    /// Iterate over all `OperationDef` items in this scope (non-recursive).
    pub fn local_operations(&self) -> impl Iterator<Item = (&str, &Arc<OperationDef>)> {
        self.entries.iter().filter_map(|(k, v)| {
            if let ScopeItem::Operation(op) = v {
                Some((k.as_str(), op))
            } else {
                None
            }
        })
    }
}
