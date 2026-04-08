//! Status state snapshot: an owned, immutable view of all status values at a point in time.
//!
//! `StatusSnapshot` is the currency of the planner — it is cheap to clone and
//! can be used as a visited-set key.

use std::collections::HashMap;

use asdf_core::{model::GoalDef, operation::EffectEntry, status::StatusValue};

/// A point-in-time snapshot of all status values.
pub type StatusSnapshot = HashMap<String, StatusValue>;

/// Check whether a snapshot satisfies every constraint of a goal.
pub fn snapshot_satisfies(snap: &StatusSnapshot, goal: &GoalDef) -> bool {
    goal.is_satisfied(snap)
}

/// Apply a list of effects to a snapshot, returning a new snapshot.
///
/// For each effect entry, picks the value at `choice_idx` (clamped to the
/// `possible_values` length). Use `0` for the optimistic (first) choice.
pub fn apply_effects_with_choices(
    snap: &StatusSnapshot,
    effects: &[EffectEntry],
    choice_idxs: &[usize],
) -> StatusSnapshot {
    let mut next = snap.clone();
    for (i, effect) in effects.iter().enumerate() {
        if effect.possible_values.is_empty() {
            continue;
        }
        let idx = choice_idxs.get(i).copied().unwrap_or(0);
        let idx = idx.min(effect.possible_values.len() - 1);
        let key = effect.target.join(".");
        next.insert(key, effect.possible_values[idx].clone());
    }
    next
}

/// Apply effects using the optimistic (first) possible value for each effect.
pub fn apply_effects_optimistic(snap: &StatusSnapshot, effects: &[EffectEntry]) -> StatusSnapshot {
    apply_effects_with_choices(snap, effects, &[])
}

/// Produce a canonical string key for a snapshot (for visited-set deduplication).
pub fn snapshot_key(snap: &StatusSnapshot) -> String {
    let mut pairs: Vec<_> = snap.iter().collect();
    pairs.sort_by_key(|(k, _)| k.as_str());
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", k, v))
        .collect::<Vec<_>>()
        .join(";")
}
