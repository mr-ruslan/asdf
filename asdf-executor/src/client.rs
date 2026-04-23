//! gRPC client wrapping a single connected backend.
//!
//! `BackendClient` holds the tonic channel to one backend instance, its
//! capabilities (from `GetInfo`), and a per-backend [`BackendCache`].
//!
//! Session lifecycle: on connect the client calls `CreateSession` (when the
//! backend declares `session_ttl_seconds > 0`) and spawns a background task
//! that prolongs the session at half its current TTL using a doubling strategy.
//!
//! Named-value caching: when an `ExecRequest` lists `cache_outputs`, those
//! outputs are stored on the backend and referenced by URI.  A second
//! background task prolongs their TTL at half-deadline.

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::Mutex;
use tokio_stream::Stream;
use tonic::transport::Channel;
use uuid::Uuid;

use crate::cache::BackendCache;
use crate::error::ExecutorError;
use crate::proto::{
    CodeSourceType, CreateSessionRequest, DestroySessionRequest, Empty,
    ExecutionOutput as ProtoOutput, ExecutionRequest as ProtoRequest,
    ExecutionResult as ProtoResult, GetValueRequest, ProlongSessionRequest, ProlongValuesRequest,
    RegisterRequest, ReleaseValuesRequest, TaskId, executor_client::ExecutorClient,
};
use crate::value::{Value, inputs_to_proto, outputs_from_proto};

pub const DEFAULT_VALUE_TTL_SECS: u32 = 120;

// ---------------------------------------------------------------------------
// BackendInfo
// ---------------------------------------------------------------------------

/// Capabilities declared by the backend on `GetInfo`.
#[derive(Debug, Clone)]
pub struct BackendInfo {
    pub protocol_version: String,
    pub schemes: Vec<String>,
    pub runtime_version: String,
    pub supported_types: Vec<String>,
    pub capabilities: HashMap<String, String>,
    pub session_ttl_seconds: u32,
}

impl From<crate::proto::BackendInfo> for BackendInfo {
    fn from(p: crate::proto::BackendInfo) -> Self {
        Self {
            protocol_version: p.protocol_version,
            schemes: p.schemes,
            runtime_version: p.runtime_version,
            supported_types: p.supported_types,
            capabilities: p.capabilities,
            session_ttl_seconds: p.session_ttl_seconds,
        }
    }
}

// ---------------------------------------------------------------------------
// ExecRequest / ExecResult / ExecOutput
// ---------------------------------------------------------------------------

pub struct ExecRequest {
    pub backend_id: String,
    pub uri: String,
    pub source_type: CodeSourceType,
    pub inputs: HashMap<String, Value>,
    pub env: HashMap<String, String>,
    pub config: HashMap<String, String>,
    /// Output names to store on the backend (opt-in "hide" mode).
    pub cache_outputs: Vec<String>,
    /// Initial TTL in seconds for any newly cached values.
    pub value_ttl_seconds: u32,
}

pub struct ExecResult {
    pub outputs: HashMap<String, Value>,
    pub effects: HashMap<String, String>,
    pub stdout: String,
    pub aborted: bool,
    pub success: bool,
    pub error: String,
    /// Backend-assigned URIs for hidden outputs (`name → URI`).
    pub cached_uris: HashMap<String, String>,
}

pub struct ExecOutput {
    pub outputs: HashMap<String, Value>,
    pub is_final: bool,
    /// Present on the final message when `cache_outputs` was non-empty.
    pub cached_uris: HashMap<String, String>,
}

// ---------------------------------------------------------------------------
// ValueTtlEntry
// ---------------------------------------------------------------------------

struct ValueTtlEntry {
    current_ttl_secs: u32,
    deadline: Instant,
}

// ---------------------------------------------------------------------------
// BackendClient
// ---------------------------------------------------------------------------

/// A connected gRPC client to one backend instance.
pub struct BackendClient {
    /// Capabilities declared by this backend.
    pub info: BackendInfo,
    inner: ExecutorClient<Channel>,
    cache: BackendCache,
    /// Unique session identifier sent to the backend for code-ID namespacing.
    pub session_id: String,
    session_ttl_secs: u32,
    /// Maps `"{model_name}/{op_name}"` → registered `code_id`.
    code_registry: HashMap<String, String>,
    /// Named-cache URIs → TTL tracking (shared with background prolong task).
    live_values: Arc<Mutex<HashMap<String, ValueTtlEntry>>>,
    _session_prolong_handle: Option<tokio::task::JoinHandle<()>>,
    _value_prolong_handle: Option<tokio::task::JoinHandle<()>>,
}

impl BackendClient {
    /// Connect to the backend at `addr`, call `GetInfo`, create a session if
    /// supported, and spawn TTL prolongation background tasks.
    pub async fn connect(addr: &str) -> Result<Self, ExecutorError> {
        let channel = Channel::from_shared(addr.to_owned())
            .map_err(|e| ExecutorError::Encode(e.to_string()))?
            .connect()
            .await?;

        let mut inner = ExecutorClient::new(channel);

        let info_proto = inner
            .get_info(tonic::Request::new(Empty {}))
            .await?
            .into_inner();

        let session_ttl_secs = info_proto.session_ttl_seconds;
        let info = BackendInfo::from(info_proto);
        let session_id = Uuid::new_v4().to_string();
        let live_values: Arc<Mutex<HashMap<String, ValueTtlEntry>>> =
            Arc::new(Mutex::new(HashMap::new()));

        tracing::info!(
            target: "asdf_executor",
            schemes = ?info.schemes,
            version = %info.runtime_version,
            "backend connected"
        );

        // Create backend session if the backend supports sessions.
        let mut session_prolong_handle = None;
        if session_ttl_secs > 0 {
            let create_resp = inner
                .create_session(tonic::Request::new(CreateSessionRequest {
                    session_id: session_id.clone(),
                }))
                .await?
                .into_inner();
            let granted_ttl = create_resp.ttl_seconds;
            tracing::info!(target: "asdf_executor", session_id = %session_id, ttl = granted_ttl, "session created");

            // Spawn session prolongation task — clones the channel (cheap).
            let mut prolong_inner = inner.clone();
            let prolong_sid = session_id.clone();
            let handle = tokio::spawn(async move {
                prolong_session_loop(&mut prolong_inner, prolong_sid, granted_ttl).await;
            });
            session_prolong_handle = Some(handle);
        }

        // Spawn value-TTL prolongation task.
        let value_live = Arc::clone(&live_values);
        let value_sid = session_id.clone();
        let mut value_inner = inner.clone();
        let value_prolong_handle = Some(tokio::spawn(async move {
            prolong_values_loop(&mut value_inner, value_sid, value_live).await;
        }));

        Ok(Self {
            info,
            inner,
            cache: BackendCache::default(),
            session_id,
            session_ttl_secs,
            code_registry: HashMap::new(),
            live_values,
            _session_prolong_handle: session_prolong_handle,
            _value_prolong_handle: value_prolong_handle,
        })
    }

    /// Register an inline code block on the backend and return its session-scoped ID.
    ///
    /// Cache key is `"{model_name}/{op_name}"` for deterministic IDs; repeated
    /// calls with the same names skip the network round-trip.
    pub async fn get_or_register_code(
        &mut self,
        code: &str,
        model_name: &str,
        op_name: &str,
    ) -> Result<String, ExecutorError> {
        let cache_key = format!("{model_name}/{op_name}");
        if let Some(id) = self.code_registry.get(&cache_key) {
            return Ok(id.clone());
        }
        let resp = self
            .inner
            .register_code(tonic::Request::new(RegisterRequest {
                session_id: self.session_id.clone(),
                code: code.to_owned(),
                model_name: model_name.to_owned(),
                operation_name: op_name.to_owned(),
            }))
            .await?
            .into_inner();
        tracing::info!(target: "asdf_executor", op = %cache_key, code_id = %resp.code_id, "code registered");
        self.code_registry.insert(cache_key, resp.code_id.clone());
        Ok(resp.code_id)
    }

    /// Execute a function synchronously.
    pub async fn execute(&mut self, mut req: ExecRequest) -> Result<ExecResult, ExecutorError> {
        self.cache.substitute_refs(&mut req.inputs);
        let cache_outputs = req.cache_outputs.clone();
        let value_ttl = req.value_ttl_seconds;
        let proto_req = build_proto_request(req);
        let resp: ProtoResult = self.inner.execute(proto_req).await?.into_inner();

        let outputs = outputs_from_proto(resp.outputs)?;

        if resp.success || resp.aborted {
            // Absorb into LRU cache only for outputs not in the named cache.
            let non_cached: HashMap<_, _> = outputs
                .iter()
                .filter(|(k, _)| !cache_outputs.contains(k))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            self.cache.absorb(&non_cached, &resp.cache_ids);
        }

        // Track named-cache URIs for TTL prolongation.
        if !resp.cached_uris.is_empty() {
            let mut guard = self.live_values.lock().await;
            let now = Instant::now();
            for uri in resp.cached_uris.values() {
                guard.insert(
                    uri.clone(),
                    ValueTtlEntry {
                        current_ttl_secs: value_ttl,
                        deadline: now + Duration::from_secs(value_ttl as u64),
                    },
                );
            }
        }

        Ok(ExecResult {
            outputs,
            effects: resp.effects,
            stdout: resp.stdout,
            aborted: resp.aborted,
            success: resp.success,
            error: resp.error,
            cached_uris: resp.cached_uris,
        })
    }

    /// Execute a generator function, streaming intermediate yields.
    pub async fn stream_execute(
        &mut self,
        mut req: ExecRequest,
    ) -> Result<Pin<Box<dyn Stream<Item = Result<ExecOutput, ExecutorError>> + Send>>, ExecutorError>
    {
        self.cache.substitute_refs(&mut req.inputs);
        let value_ttl = req.value_ttl_seconds;
        let live_values = Arc::clone(&self.live_values);
        let proto_req = build_proto_request(req);
        let stream = self.inner.stream_execute(proto_req).await?.into_inner();

        let mapped = tokio_stream::StreamExt::then(stream, move |item| {
            let live_values = Arc::clone(&live_values);
            async move {
                let proto_out: ProtoOutput = item?;
                let outputs = outputs_from_proto(proto_out.outputs)?;

                // Track named-cache URIs on the final message.
                if proto_out.is_final && !proto_out.cached_uris.is_empty() {
                    let mut guard = live_values.lock().await;
                    let now = Instant::now();
                    for uri in proto_out.cached_uris.values() {
                        guard.insert(
                            uri.clone(),
                            ValueTtlEntry {
                                current_ttl_secs: value_ttl,
                                deadline: now + Duration::from_secs(value_ttl as u64),
                            },
                        );
                    }
                }

                Ok(ExecOutput {
                    outputs,
                    is_final: proto_out.is_final,
                    cached_uris: proto_out.cached_uris,
                })
            }
        });

        Ok(Box::pin(mapped))
    }

    /// Cancel a running task by ID.
    pub async fn terminate(&mut self, task_id: String) -> Result<(), ExecutorError> {
        self.inner
            .terminate(tonic::Request::new(TaskId { id: task_id }))
            .await?;
        Ok(())
    }

    /// Release named cached values before their TTL expires.
    pub async fn release_values(&mut self, uris: Vec<String>) -> Result<(), ExecutorError> {
        self.inner
            .release_values(tonic::Request::new(ReleaseValuesRequest {
                session_id: self.session_id.clone(),
                uris: uris.clone(),
            }))
            .await?;
        let mut guard = self.live_values.lock().await;
        for uri in &uris {
            guard.remove(uri);
        }
        Ok(())
    }

    /// Fetch a named cached value by URI.
    pub async fn get_value(&mut self, uri: &str) -> Result<Value, ExecutorError> {
        let resp = self
            .inner
            .get_value(tonic::Request::new(GetValueRequest {
                session_id: self.session_id.clone(),
                uri: uri.to_owned(),
            }))
            .await?
            .into_inner();
        let proto_val = resp.value.unwrap_or_default();
        Value::from_proto(proto_val)
    }

    /// Destroy the backend session and release all its resources.
    pub async fn destroy_session(&mut self) -> Result<(), ExecutorError> {
        if self.session_ttl_secs == 0 {
            return Ok(());
        }
        self.inner
            .destroy_session(tonic::Request::new(DestroySessionRequest {
                session_id: self.session_id.clone(),
            }))
            .await?;
        tracing::info!(target: "asdf_executor", session_id = %self.session_id, "session destroyed");
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Background prolongation loops
// ---------------------------------------------------------------------------

async fn prolong_session_loop(
    inner: &mut ExecutorClient<Channel>,
    session_id: String,
    initial_ttl: u32,
) {
    let mut ttl = initial_ttl;
    loop {
        tokio::time::sleep(Duration::from_secs(ttl as u64 / 2)).await;
        ttl = ttl.saturating_mul(2);
        let req = ProlongSessionRequest {
            session_id: session_id.clone(),
            ttl_seconds: ttl,
        };
        match inner.prolong_session(tonic::Request::new(req)).await {
            Ok(_) => {
                tracing::info!(target: "asdf_executor", session_id = %session_id, ttl, "session prolonged");
            }
            Err(_) => break,
        }
    }
}

async fn prolong_values_loop(
    inner: &mut ExecutorClient<Channel>,
    session_id: String,
    live_values: Arc<Mutex<HashMap<String, ValueTtlEntry>>>,
) {
    let mut interval = tokio::time::interval(Duration::from_secs(30));
    interval.tick().await; // skip the immediate first tick
    loop {
        interval.tick().await;
        let now = Instant::now();

        let uris_to_prolong: Vec<String> = {
            let guard = live_values.lock().await;
            guard
                .iter()
                .filter(|(_, e)| {
                    let remaining = e.deadline.saturating_duration_since(now).as_secs() as u32;
                    remaining <= e.current_ttl_secs / 2
                })
                .map(|(uri, _)| uri.clone())
                .collect()
        };

        if uris_to_prolong.is_empty() {
            continue;
        }

        let new_ttl = {
            let guard = live_values.lock().await;
            uris_to_prolong
                .iter()
                .filter_map(|u| guard.get(u))
                .map(|e| e.current_ttl_secs.saturating_mul(2))
                .max()
                .unwrap_or(DEFAULT_VALUE_TTL_SECS)
        };

        let req = ProlongValuesRequest {
            session_id: session_id.clone(),
            uris: uris_to_prolong.clone(),
            ttl_seconds: new_ttl,
        };

        if inner.prolong_values(tonic::Request::new(req)).await.is_ok() {
            let mut guard = live_values.lock().await;
            for uri in &uris_to_prolong {
                if let Some(entry) = guard.get_mut(uri) {
                    entry.current_ttl_secs = new_ttl;
                    entry.deadline = now + Duration::from_secs(new_ttl as u64);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn build_proto_request(req: ExecRequest) -> tonic::Request<ProtoRequest> {
    tonic::Request::new(ProtoRequest {
        backend_id: req.backend_id,
        uri: req.uri,
        source_type: req.source_type as i32,
        inputs: inputs_to_proto(req.inputs),
        env: req.env,
        config: req.config,
        cache_outputs: req.cache_outputs,
        value_ttl_seconds: req.value_ttl_seconds,
    })
}
