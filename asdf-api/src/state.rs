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
}

impl SharedState {
    /// Increment def_seq so WS clients receive an updated model snapshot.
    pub fn notify_def_changed(&self) {
        let v = *self.def_seq.borrow();
        let _ = self.def_seq.send(v.wrapping_add(1));
    }
}

/// Thread-safe handle to the shared state.
pub type AppState = Arc<SharedState>;

pub fn new_app_state(interpreter: Interpreter) -> AppState {
    let (tx, _) = watch::channel(0u64);
    Arc::new(SharedState {
        interpreter: RwLock::new(interpreter),
        def_seq: tx,
    })
}
