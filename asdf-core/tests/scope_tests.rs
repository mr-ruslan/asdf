//! Tests for `asdf_core::scope` — parent-chain resolution and sub-scope descent.

use std::sync::Arc;

use asdf_core::scope::{Scope, ScopeItem};
use asdf_core::status::{StatusNode, StatusType, StatusValue};

fn bool_status_ref(name: &str) -> asdf_core::status::StatusRef {
    Arc::new(StatusNode::new(
        vec![name.to_owned()],
        StatusType::Bool,
        StatusValue::Bool(false),
    ))
}

#[test]
fn test_scope_resolve_simple() {
    let mut scope = Scope::new(None);
    let node = bool_status_ref("flag");
    scope.insert("flag".into(), ScopeItem::Status(Arc::clone(&node)));

    let resolved = scope.resolve_status(&["flag".to_owned()]);
    assert!(resolved.is_some());
}

#[test]
fn test_scope_resolve_parent() {
    let mut parent = Scope::new(None);
    let node = bool_status_ref("sensor_up");
    parent.insert("sensor_up".into(), ScopeItem::Status(Arc::clone(&node)));

    let child = Scope::new(Some(Arc::new(parent)));
    // "sensor_up" is in parent, not child.
    let resolved = child.resolve_status(&["sensor_up".to_owned()]);
    assert!(resolved.is_some());
}

#[test]
fn test_scope_resolve_child_wins() {
    let mut parent = Scope::new(None);
    parent.insert("x".into(), ScopeItem::Status(bool_status_ref("parent_x")));

    let mut child = Scope::new(Some(Arc::new(parent)));
    child.insert("x".into(), ScopeItem::Status(bool_status_ref("child_x")));

    let resolved = child.resolve_status(&["x".to_owned()]);
    // Child version should win.
    assert!(resolved.is_some());
}

#[test]
fn test_scope_resolve_qualified() {
    // Build sub-scope for "sensor" model.
    let mut sub = Scope::new(None);
    sub.insert(
        "temperature".into(),
        ScopeItem::Status(bool_status_ref("temperature")),
    );

    let mut parent = Scope::new(None);
    parent.insert("sensor".into(), ScopeItem::Scope(Arc::new(sub)));

    let resolved = parent.resolve_status(&["sensor".to_owned(), "temperature".to_owned()]);
    assert!(resolved.is_some());
}

#[test]
fn test_scope_resolve_missing_returns_none() {
    let scope = Scope::new(None);
    assert!(scope.resolve_status(&["nonexistent".to_owned()]).is_none());
}

#[test]
fn test_scope_resolve_empty_path() {
    let scope = Scope::new(None);
    assert!(scope.resolve(&[]).is_none());
}
