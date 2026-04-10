//! gRPC client wrapping a single connected backend.
//!
//! `BackendClient` holds the tonic channel to one backend instance, its
//! capabilities (from `GetInfo`), and a per-backend [`BackendCache`].
//!
//! It transparently substitutes cached value IDs for full payloads when
//! calling the backend, and absorbs the returned `cache_ids` so future calls
//! can take the same shortcut.

use std::collections::HashMap;

use tokio_stream::Stream;
use tonic::transport::Channel;
use tracing::debug;
use uuid::Uuid;

use crate::cache::BackendCache;
use crate::error::ExecutorError;
use crate::proto::{
    CodeSourceType, Empty, ExecutionOutput as ProtoOutput, ExecutionRequest as ProtoRequest,
    ExecutionResult as ProtoResult, RegisterRequest, TaskId, executor_client::ExecutorClient,
};
use crate::value::{Value, inputs_to_proto, outputs_from_proto};

// ---------------------------------------------------------------------------
// BackendInfo (Rust mirror of proto BackendInfo)
// ---------------------------------------------------------------------------

/// Capabilities declared by the backend on `GetInfo`.
#[derive(Debug, Clone)]
pub struct BackendInfo {
    pub protocol_version: String,
    pub schemes: Vec<String>,
    pub runtime_version: String,
    pub supported_types: Vec<String>,
    pub capabilities: HashMap<String, String>,
}

impl From<crate::proto::BackendInfo> for BackendInfo {
    fn from(p: crate::proto::BackendInfo) -> Self {
        Self {
            protocol_version: p.protocol_version,
            schemes: p.schemes,
            runtime_version: p.runtime_version,
            supported_types: p.supported_types,
            capabilities: p.capabilities,
        }
    }
}

// ---------------------------------------------------------------------------
// ExecRequest / ExecResult (Rust-friendly wrappers)
// ---------------------------------------------------------------------------

pub struct ExecRequest {
    pub backend_id: String,
    pub uri: String,
    pub source_type: CodeSourceType,
    pub inputs: HashMap<String, Value>,
    pub env: HashMap<String, String>,
    pub config: HashMap<String, String>,
}

pub struct ExecResult {
    pub outputs: HashMap<String, Value>,
    pub effects: HashMap<String, String>,
    pub stdout: String,
    pub aborted: bool,
    pub success: bool,
    pub error: String,
}

pub struct ExecOutput {
    pub outputs: HashMap<String, Value>,
    pub is_final: bool,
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
    session_id: String,
    /// Maps full inline code string → registered code_id on this backend.
    code_registry: HashMap<String, String>,
}

impl BackendClient {
    /// Connect to the backend at `addr`, call `GetInfo`, and return the client.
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

        let session_id = Uuid::new_v4().to_string();

        debug!(
            schemes = ?info_proto.schemes,
            version = %info_proto.runtime_version,
            session_id = %session_id,
            "backend connected"
        );

        Ok(Self {
            info: BackendInfo::from(info_proto),
            inner,
            cache: BackendCache::default(),
            session_id,
            code_registry: HashMap::new(),
        })
    }

    /// Register an inline code block on the backend and return its session-scoped ID.
    ///
    /// If this code has already been registered in this session, the cached ID
    /// is returned immediately without a network call.
    pub async fn get_or_register_code(&mut self, code: &str) -> Result<String, ExecutorError> {
        if let Some(id) = self.code_registry.get(code) {
            return Ok(id.clone());
        }
        let resp = self
            .inner
            .register_code(tonic::Request::new(RegisterRequest {
                session_id: self.session_id.clone(),
                code: code.to_owned(),
            }))
            .await?
            .into_inner();
        debug!(code_id = %resp.code_id, "code block registered");
        self.code_registry
            .insert(code.to_owned(), resp.code_id.clone());
        Ok(resp.code_id)
    }

    /// Execute a function synchronously.
    ///
    /// Input values that were previously cached by this backend are
    /// automatically replaced with `CacheRef` entries.
    pub async fn execute(&mut self, mut req: ExecRequest) -> Result<ExecResult, ExecutorError> {
        self.cache.substitute_refs(&mut req.inputs);

        let proto_req = build_proto_request(req);
        let resp: ProtoResult = self.inner.execute(proto_req).await?.into_inner();

        let outputs = outputs_from_proto(resp.outputs)?;
        if resp.success || resp.aborted {
            self.cache.absorb(&outputs, &resp.cache_ids);
        }

        Ok(ExecResult {
            outputs,
            effects: resp.effects,
            stdout: resp.stdout,
            aborted: resp.aborted,
            success: resp.success,
            error: resp.error,
        })
    }

    /// Execute a generator function, streaming intermediate yields.
    ///
    /// Returns a stream of `ExecOutput` items. Each yield from the Python
    /// function produces `is_final=false`; the return value produces
    /// `is_final=true` as the final item.
    pub async fn stream_execute(
        &mut self,
        mut req: ExecRequest,
    ) -> Result<impl Stream<Item = Result<ExecOutput, ExecutorError>>, ExecutorError> {
        self.cache.substitute_refs(&mut req.inputs);

        let proto_req = build_proto_request(req);
        let stream = self.inner.stream_execute(proto_req).await?.into_inner();

        let mapped = tokio_stream::StreamExt::map(stream, |item| {
            let proto_out: ProtoOutput = item?;
            let outputs = outputs_from_proto(proto_out.outputs)?;
            Ok(ExecOutput {
                outputs,
                is_final: proto_out.is_final,
            })
        });

        Ok(mapped)
    }

    /// Cancel a running task by ID.
    pub async fn terminate(&mut self, task_id: String) -> Result<(), ExecutorError> {
        self.inner
            .terminate(tonic::Request::new(TaskId { id: task_id }))
            .await?;
        Ok(())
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
    })
}
