//! Plugin manager stub.
//!
//! User-supplied plugins extend the planner with custom spec key handling.
//! This stub satisfies the module requirement; full IPC protocol is future work.

/// No-op plugin manager.
#[derive(Default)]
pub struct PluginManager;

impl PluginManager {
    pub fn new() -> Self {
        Self
    }
}
