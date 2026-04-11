//! Top-level executor: routes operation calls to the correct backend.
//!
//! `BackendExecutor` is the main entry point used by the ASDF interpreter to
//! execute operations that have a [`CodeRef`]. It:
//! - Parses the scheme from the code reference.
//! - Looks up the registered backend in the [`BackendRegistry`].
//! - Forwards the call with typed [`Value`] inputs.
//! - Returns typed outputs (or streams them via a callback for generator ops).

use std::collections::HashMap;

use tokio_stream::StreamExt as _;
use tracing::debug;

use crate::client::{ExecOutput, ExecRequest, ExecResult};
use crate::error::ExecutorError;
use crate::proto::CodeSourceType;
use crate::registry::BackendRegistry;
use crate::value::Value;

/// Routes operation execution to registered language backends.
pub struct BackendExecutor {
    registry: BackendRegistry,
}

impl BackendExecutor {
    pub fn new() -> Self {
        Self {
            registry: BackendRegistry::new(),
        }
    }

    /// Register a backend by connecting to its gRPC server at `addr`.
    pub async fn register_backend(&mut self, addr: &str) -> Result<(), ExecutorError> {
        self.registry.register(addr).await
    }

    /// Register an inline code block on the backend that handles `scheme`.
    pub async fn get_or_register_code(
        &mut self,
        scheme: &str,
        code: &str,
        model_name: &str,
        op_name: &str,
    ) -> Result<String, ExecutorError> {
        self.registry
            .get_mut(scheme)
            .ok_or_else(|| ExecutorError::BackendNotFound(scheme.to_owned()))?
            .get_or_register_code(code, model_name, op_name)
            .await
    }

    /// Execute a function on the backend, returning the full `ExecResult`.
    pub async fn execute_full(
        &mut self,
        scheme: &str,
        uri: &str,
        source_type: CodeSourceType,
        inputs: HashMap<String, Value>,
        cache_outputs: Vec<String>,
        value_ttl_seconds: u32,
    ) -> Result<ExecResult, ExecutorError> {
        let client = self
            .registry
            .get_mut(scheme)
            .ok_or_else(|| ExecutorError::BackendNotFound(scheme.to_owned()))?;

        debug!(scheme, uri, "executing operation");

        let req = ExecRequest {
            backend_id: scheme.to_owned(),
            uri: uri.to_owned(),
            source_type,
            inputs,
            env: HashMap::new(),
            config: HashMap::new(),
            cache_outputs,
            value_ttl_seconds,
        };

        client.execute(req).await
    }

    /// Execute a generator function, streaming intermediate yields via `on_output`.
    ///
    /// Returns a final `ExecResult` (from the function's `return` statement).
    #[allow(clippy::too_many_arguments)]
    pub async fn stream_execute(
        &mut self,
        scheme: &str,
        uri: &str,
        source_type: CodeSourceType,
        inputs: HashMap<String, Value>,
        cache_outputs: Vec<String>,
        value_ttl_seconds: u32,
        mut on_output: impl FnMut(HashMap<String, Value>),
    ) -> Result<ExecResult, ExecutorError> {
        let client = self
            .registry
            .get_mut(scheme)
            .ok_or_else(|| ExecutorError::BackendNotFound(scheme.to_owned()))?;

        debug!(scheme, uri, "stream-executing operation");

        let req = ExecRequest {
            backend_id: scheme.to_owned(),
            uri: uri.to_owned(),
            source_type,
            inputs,
            env: HashMap::new(),
            config: HashMap::new(),
            cache_outputs,
            value_ttl_seconds,
        };

        let mut stream = client.stream_execute(req).await?;
        let mut final_result = ExecResult {
            outputs: HashMap::new(),
            effects: HashMap::new(),
            stdout: String::new(),
            aborted: false,
            success: true,
            error: String::new(),
            cached_uris: HashMap::new(),
        };

        while let Some(item) = stream.next().await {
            let ExecOutput {
                outputs,
                is_final,
                cached_uris,
            } = item?;
            if is_final {
                final_result.outputs = outputs;
                final_result.cached_uris = cached_uris;
            } else {
                on_output(outputs);
            }
        }

        Ok(final_result)
    }

    /// Retrieve a named-cache value by URI.
    ///
    /// Finds the client whose session owns this URI and calls `get_value`.
    pub async fn get_value_by_uri(&mut self, uri: &str) -> Option<Value> {
        for client in self.registry.clients_mut() {
            if uri.starts_with(&client.session_id) {
                return client.get_value(uri).await.ok();
            }
        }
        None
    }

    /// Destroy sessions on all registered backends.
    pub async fn destroy_all_sessions(&mut self) {
        for client in self.registry.clients_mut() {
            let _ = client.destroy_session().await;
        }
    }
}

impl Default for BackendExecutor {
    fn default() -> Self {
        Self::new()
    }
}
