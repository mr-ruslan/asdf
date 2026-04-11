//! Implements `asdf_core::process::ExecutorInterface` for `BackendExecutor`.
//!
//! `SharedExecutor` wraps a `BackendExecutor` in a `tokio::sync::Mutex` so it
//! can be cloned cheaply (`Arc<Mutex<...>>`) and used from concurrent process
//! tasks without multiple mutable borrows.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use tokio::sync::Mutex;
use tracing::warn;

use asdf_core::operation::CodeRef;
use asdf_core::process::{ExecutionOutcome, ExecutorInterface};
use asdf_core::stream::StreamValue;

use crate::client::DEFAULT_VALUE_TTL_SECS;
use crate::executor::BackendExecutor;
use crate::proto::CodeSourceType;
use crate::value::Value;

// ---------------------------------------------------------------------------
// SharedExecutor
// ---------------------------------------------------------------------------

/// A cloneable handle to a `BackendExecutor` protected by an async mutex.
///
/// Passed to `Interpreter::with_executor` so every process task can dispatch
/// operations to the real language backends.
#[derive(Clone)]
pub struct SharedExecutor(pub Arc<Mutex<BackendExecutor>>);

impl SharedExecutor {
    pub fn new(executor: BackendExecutor) -> Self {
        Self(Arc::new(Mutex::new(executor)))
    }
}

impl ExecutorInterface for SharedExecutor {
    fn execute_op<'a>(
        &'a self,
        code: &'a CodeRef,
        inputs: HashMap<String, StreamValue>,
        model_name: &'a str,
        operation_name: &'a str,
        cache_outputs: Vec<String>,
    ) -> Pin<Box<dyn Future<Output = ExecutionOutcome> + Send + 'a>> {
        Box::pin(async move {
            let executor_inputs = stream_values_to_executor(inputs);
            let mut guard = self.0.lock().await;

            let (scheme, uri, source_type): (&str, String, CodeSourceType) = match code {
                CodeRef::BackendUri { backend, uri } => {
                    (backend.as_str(), uri.clone(), CodeSourceType::Reference)
                }
                CodeRef::Inline { backend, code } => {
                    match guard
                        .get_or_register_code(backend, code, model_name, operation_name)
                        .await
                    {
                        Ok(code_id) => (backend.as_str(), code_id, CodeSourceType::Fragment),
                        Err(e) => {
                            warn!(%e, "failed to register inline code — skipping");
                            return ExecutionOutcome::default();
                        }
                    }
                }
                CodeRef::Named(_) => {
                    warn!("named code refs not yet supported — skipping");
                    return ExecutionOutcome::default();
                }
            };

            match guard
                .execute_full(
                    scheme,
                    &uri,
                    source_type,
                    executor_inputs,
                    cache_outputs,
                    DEFAULT_VALUE_TTL_SECS,
                )
                .await
            {
                Ok(res) => {
                    let error = if !res.success && !res.aborted {
                        Some(res.error.clone())
                    } else {
                        None
                    };
                    ExecutionOutcome {
                        outputs: executor_values_to_streams(res.outputs),
                        effects: HashMap::new(),
                        stdout: res.stdout,
                        aborted: res.aborted,
                        error,
                        cached_uris: res.cached_uris,
                    }
                }
                Err(e) => ExecutionOutcome {
                    error: Some(e.to_string()),
                    ..Default::default()
                },
            }
        })
    }

    fn fetch_value<'a>(
        &'a self,
        uri: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<StreamValue>> + Send + 'a>> {
        Box::pin(async move {
            let mut guard = self.0.lock().await;
            guard
                .get_value_by_uri(uri)
                .await
                .and_then(executor_value_to_stream)
        })
    }

    fn shutdown<'a>(&'a self) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            self.0.lock().await.destroy_all_sessions().await;
        })
    }
}

// ---------------------------------------------------------------------------
// Value converters
// ---------------------------------------------------------------------------

fn stream_values_to_executor(map: HashMap<String, StreamValue>) -> HashMap<String, Value> {
    map.into_iter()
        .map(|(k, v)| (k, stream_value_to_executor(v)))
        .collect()
}

fn stream_value_to_executor(v: StreamValue) -> Value {
    match v {
        StreamValue::Int(i) => Value::Int(i),
        StreamValue::Float(f) => Value::Float(f),
        StreamValue::Str(s) => Value::Str(s),
        StreamValue::Bool(b) => Value::Bool(b),
        StreamValue::Bytes(b) => Value::Bytes(b),
        StreamValue::Null => Value::Null,
        StreamValue::List(items) => {
            Value::List(items.into_iter().map(stream_value_to_executor).collect())
        }
        StreamValue::Record(fields) => Value::Record(
            fields
                .into_iter()
                .map(|(k, v)| (k, stream_value_to_executor(v)))
                .collect(),
        ),
        // BackendRef → CacheRef: lets the backend resolve the value from its named cache.
        StreamValue::BackendRef(uri) => Value::CacheRef(uri),
    }
}

fn executor_values_to_streams(map: HashMap<String, Value>) -> HashMap<String, StreamValue> {
    map.into_iter()
        .filter_map(|(k, v)| executor_value_to_stream(v).map(|sv| (k, sv)))
        .collect()
}

pub(crate) fn executor_value_to_stream(v: Value) -> Option<StreamValue> {
    match v {
        Value::Null => Some(StreamValue::Null),
        Value::Bool(b) => Some(StreamValue::Bool(b)),
        Value::Int(i) => Some(StreamValue::Int(i)),
        Value::Float(f) => Some(StreamValue::Float(f)),
        Value::Str(s) => Some(StreamValue::Str(s)),
        Value::Bytes(b) => Some(StreamValue::Bytes(b)),
        Value::List(items) => Some(StreamValue::List(
            items
                .into_iter()
                .filter_map(executor_value_to_stream)
                .collect(),
        )),
        Value::Record(fields) => Some(StreamValue::Record(
            fields
                .into_iter()
                .filter_map(|(k, v)| executor_value_to_stream(v).map(|sv| (k, sv)))
                .collect(),
        )),
        // CacheRef → BackendRef: the value lives on the backend.
        Value::CacheRef(uri) => Some(StreamValue::BackendRef(uri)),
        Value::Custom { .. } => None,
    }
}
