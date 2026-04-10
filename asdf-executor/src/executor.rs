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

use crate::client::{ExecOutput, ExecRequest};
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
    ///
    /// The backend's `GetInfo` response determines which schemes it handles.
    pub async fn register_backend(&mut self, addr: &str) -> Result<(), ExecutorError> {
        self.registry.register(addr).await
    }

    /// Register an inline code block on the backend that handles `scheme`.
    ///
    /// Returns the session-scoped `code_id` to use as the URI in subsequent
    /// `execute_full` / `stream_execute` calls with `source_type = Fragment`.
    /// Repeated calls with the same code string are deduplicated locally.
    pub async fn get_or_register_code(
        &mut self,
        scheme: &str,
        code: &str,
    ) -> Result<String, ExecutorError> {
        self.registry
            .get_mut(scheme)
            .ok_or_else(|| ExecutorError::BackendNotFound(scheme.to_owned()))?
            .get_or_register_code(code)
            .await
    }

    /// Execute a function on the backend that handles `scheme`.
    ///
    /// Returns the named output values from the function's return statement.
    pub async fn execute(
        &mut self,
        scheme: &str,
        uri: &str,
        source_type: CodeSourceType,
        inputs: HashMap<String, Value>,
    ) -> Result<HashMap<String, Value>, ExecutorError> {
        let (outputs, _stdout, _aborted, _error) =
            self.execute_full(scheme, uri, source_type, inputs).await?;
        Ok(outputs)
    }

    /// Like `execute` but also returns stdout, aborted flag, and error string.
    ///
    /// Returns `Ok((outputs, stdout, aborted, error))`.
    pub async fn execute_full(
        &mut self,
        scheme: &str,
        uri: &str,
        source_type: CodeSourceType,
        inputs: HashMap<String, Value>,
    ) -> Result<(HashMap<String, Value>, String, bool, Option<String>), ExecutorError> {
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
        };

        let result = client.execute(req).await?;
        let error = if !result.success && !result.aborted {
            Some(result.error.clone())
        } else {
            None
        };
        Ok((result.outputs, result.stdout, result.aborted, error))
    }

    /// Execute a generator function, streaming intermediate yields via `on_output`.
    ///
    /// `on_output` is called once per `yield` in the Python function with that
    /// yield's output values. The final return value is returned from this method.
    pub async fn stream_execute(
        &mut self,
        scheme: &str,
        uri: &str,
        source_type: CodeSourceType,
        inputs: HashMap<String, Value>,
        mut on_output: impl FnMut(HashMap<String, Value>),
    ) -> Result<HashMap<String, Value>, ExecutorError> {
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
        };

        let mut stream = client.stream_execute(req).await?;
        let mut final_outputs = HashMap::new();

        while let Some(item) = stream.next().await {
            let ExecOutput { outputs, is_final } = item?;
            if is_final {
                final_outputs = outputs;
            } else {
                on_output(outputs);
            }
        }

        Ok(final_outputs)
    }
}

impl Default for BackendExecutor {
    fn default() -> Self {
        Self::new()
    }
}
