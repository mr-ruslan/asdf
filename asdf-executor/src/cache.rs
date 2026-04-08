//! Per-backend value cache.
//!
//! When a backend returns outputs alongside `cache_ids`, ASDF stores the full
//! [`Value`] keyed by the backend-assigned ID. On the next call to the *same*
//! backend that uses a previously cached value as input, ASDF substitutes
//! [`Value::CacheRef`] for the full value, skipping serialisation.
//!
//! The cache is bounded by `max_entries`. When full, the least-recently-used
//! entry is evicted (insertion-order approximation via [`IndexMap`]).

use indexmap::IndexMap;

use crate::value::Value;

/// LRU-approximated cache of values keyed by backend-assigned IDs.
pub struct BackendCache {
    /// Ordered map: oldest entry first (for eviction). Key = cache ID.
    entries: IndexMap<String, Value>,
    max_entries: usize,
}

impl BackendCache {
    pub fn new(max_entries: usize) -> Self {
        Self {
            entries: IndexMap::new(),
            max_entries,
        }
    }

    /// Store a value under the backend-assigned ID.
    ///
    /// Evicts the oldest entry if the cache is full.
    pub fn store(&mut self, id: String, val: Value) {
        if self.entries.len() >= self.max_entries {
            self.entries.shift_remove_index(0);
        }
        self.entries.insert(id, val);
    }

    /// Retrieve a stored value by ID (marks as recently used).
    pub fn get(&mut self, id: &str) -> Option<&Value> {
        // Move to end to approximate LRU.
        if let Some(idx) = self.entries.get_index_of(id) {
            self.entries.move_index(idx, self.entries.len() - 1);
            self.entries.get(id)
        } else {
            None
        }
    }

    /// Check membership without updating recency.
    pub fn contains(&self, id: &str) -> bool {
        self.entries.contains_key(id)
    }

    /// Absorb cache_ids from a backend response:
    /// store each (id → value) pair for future CacheRef substitution.
    pub fn absorb(
        &mut self,
        outputs: &std::collections::HashMap<String, Value>,
        cache_ids: &std::collections::HashMap<String, String>,
    ) {
        for (output_name, cache_id) in cache_ids {
            if let Some(val) = outputs.get(output_name) {
                self.store(cache_id.clone(), val.clone());
            }
        }
    }

    /// Replace any input value that was previously cached on this backend with
    /// a [`Value::CacheRef`], avoiding re-serialisation of the full payload.
    ///
    /// The original values are preserved in the local cache as fallbacks in
    /// case the backend has evicted the entry.
    pub fn substitute_refs(&self, inputs: &mut std::collections::HashMap<String, Value>) {
        // Build a reverse lookup: Value pointer → cache_id
        // (Identity comparison is not feasible for Value, so we check by content.)
        // Simple approach: if a value was stored and matches, substitute.
        // For efficiency we iterate cache entries and check inputs.
        for (output_name, val) in inputs.iter_mut() {
            // Find a cache entry whose value matches this input.
            if let Some((id, _)) = self
                .entries
                .iter()
                .find(|(_, cached)| *cached == val && !matches!(val, Value::CacheRef(_)))
            {
                let _ = output_name; // name not needed for substitution
                *val = Value::CacheRef(id.clone());
            }
        }
    }
}

impl Default for BackendCache {
    fn default() -> Self {
        Self::new(512)
    }
}
