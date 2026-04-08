//! Shared application state passed to all axum handlers.

use std::sync::Arc;

use asdf_core::runtime::Interpreter;
use tokio::sync::RwLock;

/// Thread-safe handle to the interpreter shared across all request handlers.
pub type AppState = Arc<RwLock<Interpreter>>;

pub fn new_app_state(interpreter: Interpreter) -> AppState {
    Arc::new(RwLock::new(interpreter))
}
