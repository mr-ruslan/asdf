//! Tests for `asdf_core::import` — inheritance merging and effect building.

use std::collections::HashMap;

use asdf_core::import::resolve_inheritance;
use asdf_core::model::{ModelDef, StatusDecl, StreamDecl};
use asdf_core::operation::{EffectEntry, OperationDef};
use asdf_core::status::{StatusType, StatusValue};
use asdf_core::stream::StreamType;

fn simple_model(name: &str) -> ModelDef {
    ModelDef {
        name: name.to_owned(),
        ..Default::default()
    }
}

// ---------------------------------------------------------------------------
// resolve_inheritance
// ---------------------------------------------------------------------------

#[test]
fn test_no_parent_unchanged() {
    let mut defs = HashMap::new();
    let mut m = simple_model("foo");
    m.statuses.insert(
        "up".into(),
        StatusDecl {
            name: "up".into(),
            ty: StatusType::Bool,
            default: None,
        },
    );
    defs.insert("foo".into(), m);

    let resolved = resolve_inheritance(defs).unwrap();
    assert!(resolved["foo"].statuses.contains_key("up"));
}

#[test]
fn test_child_inherits_parent_statuses() {
    let mut defs = HashMap::new();

    let mut parent = simple_model("base");
    parent.statuses.insert(
        "health".into(),
        StatusDecl {
            name: "health".into(),
            ty: StatusType::Enum(vec!["ok".into(), "failed".into()]),
            default: None,
        },
    );
    defs.insert("base".into(), parent);

    let mut child = simple_model("child");
    child.parent = Some("base".into());
    child.statuses.insert(
        "extra".into(),
        StatusDecl {
            name: "extra".into(),
            ty: StatusType::Bool,
            default: None,
        },
    );
    defs.insert("child".into(), child);

    let resolved = resolve_inheritance(defs).unwrap();
    let child = &resolved["child"];
    assert!(
        child.statuses.contains_key("health"),
        "inherited from parent"
    );
    assert!(child.statuses.contains_key("extra"), "own declaration");
}

#[test]
fn test_child_overrides_parent_stream() {
    let mut defs = HashMap::new();

    let mut parent = simple_model("base");
    parent.streams.insert(
        "data".into(),
        StreamDecl {
            name: "data".into(),
            ty: StreamType::Int,
            expr: None,
        },
    );
    defs.insert("base".into(), parent);

    let mut child = simple_model("child");
    child.parent = Some("base".into());
    // Override same stream name with a different type.
    child.streams.insert(
        "data".into(),
        StreamDecl {
            name: "data".into(),
            ty: StreamType::Float, // overridden
            expr: None,
        },
    );
    defs.insert("child".into(), child);

    let resolved = resolve_inheritance(defs).unwrap();
    let ty = &resolved["child"].streams["data"].ty;
    assert_eq!(*ty, StreamType::Float, "child should win on collision");
}

// ---------------------------------------------------------------------------
// EffectEntry possible_values
// ---------------------------------------------------------------------------

#[test]
fn test_effect_entry_definite() {
    let effect = EffectEntry {
        target: vec!["monitor_up".into()],
        possible_values: vec![StatusValue::Bool(true)],
    };
    assert_eq!(effect.possible_values.len(), 1);
    assert_eq!(effect.possible_values[0], StatusValue::Bool(true));
}

#[test]
fn test_effect_entry_indefinite_bool() {
    let ty = StatusType::Bool;
    let effect = EffectEntry {
        target: vec!["monitor_up".into()],
        possible_values: ty.all_values(),
    };
    assert_eq!(effect.possible_values.len(), 2);
    assert!(effect.possible_values.contains(&StatusValue::Bool(false)));
    assert!(effect.possible_values.contains(&StatusValue::Bool(true)));
}

#[test]
fn test_effect_entry_indefinite_enum() {
    let ty = StatusType::Enum(vec!["ok".into(), "degraded".into(), "failed".into()]);
    let effect = EffectEntry {
        target: vec!["health".into()],
        possible_values: ty.all_values(),
    };
    assert_eq!(effect.possible_values.len(), 3);
}
