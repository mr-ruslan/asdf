//! Import resolution: merges inherited definitions and resolves nested/imported models.
//!
//! This module operates on already-built [`ModelDef`] values. It handles:
//! - `from` inheritance: clone parent fields, overlay child.
//! - Dependency ordering: ensure imported models are resolved before their consumers.

use std::collections::HashMap;

use tracing::warn;

use crate::error::RuntimeError;
use crate::model::ModelDef;

/// Given a flat map of raw (pre-inheritance) model definitions, produce a map
/// where every model has its parent's declarations merged in.
///
/// Child declarations win on name collision. Models without a `parent` are
/// returned unchanged.
pub fn resolve_inheritance(
    raw: HashMap<String, ModelDef>,
) -> Result<HashMap<String, ModelDef>, RuntimeError> {
    let names: Vec<String> = raw.keys().cloned().collect();
    let mut resolved: HashMap<String, ModelDef> = HashMap::new();

    for name in &names {
        resolve_one(name, &raw, &mut resolved)?;
    }

    Ok(resolved)
}

fn resolve_one(
    name: &str,
    raw: &HashMap<String, ModelDef>,
    resolved: &mut HashMap<String, ModelDef>,
) -> Result<(), RuntimeError> {
    if resolved.contains_key(name) {
        return Ok(());
    }

    let def = raw
        .get(name)
        .ok_or_else(|| RuntimeError::ModelNotFound(name.to_owned()))?
        .clone();

    let merged = if let Some(parent_name) = &def.parent.clone() {
        // Ensure parent is resolved first.
        resolve_one(parent_name, raw, resolved)?;
        let parent = resolved
            .get(parent_name)
            .ok_or_else(|| RuntimeError::ModelNotFound(parent_name.clone()))?
            .clone();
        merge(parent, def)
    } else {
        def
    };

    resolved.insert(name.to_owned(), merged);
    Ok(())
}

/// Merge `child` onto `parent`: child declarations take precedence on collision.
fn merge(mut parent: ModelDef, child: ModelDef) -> ModelDef {
    // Overlay streams: child wins.
    for (k, v) in child.streams {
        parent.streams.insert(k, v);
    }
    for (k, v) in child.statuses {
        parent.statuses.insert(k, v);
    }
    for (k, v) in child.operations {
        parent.operations.insert(k, v);
    }
    for (k, v) in child.goals {
        parent.goals.insert(k, v);
    }
    for (k, v) in child.processes {
        parent.processes.insert(k, v);
    }
    for (k, v) in child.tasks {
        parent.tasks.insert(k, v);
    }
    for (k, v) in child.modes {
        parent.modes.insert(k, v);
    }
    for (k, v) in child.nested {
        parent.nested.insert(k, v);
    }

    // Child import list appends to parent's.
    for entry in child.imports {
        if !parent.imports.iter().any(|e| e.name == entry.name) {
            parent.imports.push(entry);
        }
    }
    // Bindings are additive.
    parent.bindings.extend(child.bindings);
    parent.distinct_bindings.extend(child.distinct_bindings);

    ModelDef {
        name: child.name,
        parent: None, // inheritance already applied
        imports: parent.imports,
        bindings: parent.bindings,
        distinct_bindings: parent.distinct_bindings,
        streams: parent.streams,
        statuses: parent.statuses,
        operations: parent.operations,
        goals: parent.goals,
        processes: parent.processes,
        tasks: parent.tasks,
        modes: parent.modes,
        nested: parent.nested,
    }
}

/// Collect all model names that `def` (eagerly) imports, recursively.
/// Useful for the runtime to pre-instantiate dependencies.
pub fn eager_import_order(
    name: &str,
    defs: &HashMap<String, ModelDef>,
    order: &mut Vec<String>,
    visited: &mut HashMap<String, bool>,
) {
    if visited.contains_key(name) {
        return;
    }
    visited.insert(name.to_owned(), true);

    if let Some(def) = defs.get(name) {
        for import in &def.imports {
            if !import.template {
                if defs.contains_key(&import.name) {
                    eager_import_order(&import.name, defs, order, visited);
                } else {
                    warn!(import = %import.name, "import not found in definitions — skipping");
                }
            }
        }
    }

    order.push(name.to_owned());
}
