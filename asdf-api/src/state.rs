//! Shared application state passed to all axum handlers.

use std::sync::Arc;

use asdf_core::runtime::Interpreter;
use tokio::sync::{RwLock, watch};

/// Shared state accessible by all handlers and the WS loop.
pub struct SharedState {
    pub interpreter: RwLock<Interpreter>,
    /// Bumped every time any model definition (ModelDef) is mutated.
    /// WebSocket handlers subscribe to this to push `model_def` updates.
    pub def_seq: watch::Sender<u64>,
    /// Bumped every time a model instance starts or stops.
    /// WebSocket handlers subscribe to this to re-check instance availability.
    pub instance_seq: watch::Sender<u64>,
}

impl SharedState {
    /// Increment def_seq so WS clients receive an updated model snapshot.
    pub fn notify_def_changed(&self) {
        self.def_seq.send_modify(|v| *v = v.wrapping_add(1));
    }

    /// Increment instance_seq so WS clients re-check whether their model is running.
    pub fn notify_instance_changed(&self) {
        self.instance_seq.send_modify(|v| *v = v.wrapping_add(1));
    }
}

/// Thread-safe handle to the shared state.
pub type AppState = Arc<SharedState>;

pub fn new_app_state(interpreter: Interpreter) -> AppState {
    let (def_tx, _) = watch::channel(0u64);
    let (inst_tx, _) = watch::channel(0u64);
    Arc::new(SharedState {
        interpreter: RwLock::new(interpreter),
        def_seq: def_tx,
        instance_seq: inst_tx,
    })
}
