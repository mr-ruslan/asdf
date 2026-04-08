//! Scope: hierarchical name resolution for streams, statuses, and operations.
//!
//! Each model instance owns a `Scope`. Scopes form a parent chain: if a name
//! is not found locally, resolution walks up to the parent.
//!
//! Qualified paths like `foo.bar` are resolved by first finding a `Scope` item
//! registered under `"foo"` in the current (or ancestor) scope, then resolving
//! `"bar"` within that sub-scope.

use std::collections::HashMap;
use std::sync::Arc;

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
    /// Parent scope. Resolution falls back here when a name is not found locally.
    parent: Option<Arc<Scope>>,
}

impl Scope {
    pub fn new(parent: Option<Arc<Scope>>) -> Self {
        Self {
            entries: HashMap::new(),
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
    pub fn resolve_stream(&self, path: &[String]) -> Option<StreamRef> {
        match self.resolve(path)? {
            ScopeItem::Stream(s) => Some(s),
            _ => None,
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
    pub fn resolve_operation(&self, path: &[String]) -> Option<Arc<OperationDef>> {
        match self.resolve(path)? {
            ScopeItem::Operation(op) => Some(op),
            _ => None,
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
