//! Executor error types.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum ExecutorError {
    #[error("no backend registered for scheme: {0}")]
    BackendNotFound(String),

    #[error("function not found on backend: {0}")]
    FunctionNotFound(String),

    #[error("cache miss for id: {0}")]
    CacheMiss(String),

    #[error("gRPC transport error: {0}")]
    Transport(Box<tonic::Status>),

    #[error("gRPC connection error: {0}")]
    Connect(#[from] tonic::transport::Error),

    #[error("value encode error: {0}")]
    Encode(String),

    #[error("value decode error: {0}")]
    Decode(String),

    #[error("backend execution failed: {0}")]
    Execution(String),
}

impl From<tonic::Status> for ExecutorError {
    fn from(s: tonic::Status) -> Self {
        ExecutorError::Transport(Box::new(s))
    }
}
