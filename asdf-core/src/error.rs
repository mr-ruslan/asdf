//! Runtime error types for asdf-core.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum RuntimeError {
    #[error("import not found: {0}")]
    ImportNotFound(String),

    #[error("model not found: {0}")]
    ModelNotFound(String),

    #[error("task not found: {0}")]
    TaskNotFound(String),

    #[error("goal constraint violated: {0}")]
    GoalViolation(String),

    #[error("status not found: {0}")]
    StatusNotFound(String),

    #[error("stream not found: {0}")]
    StreamNotFound(String),

    #[error("operation not found: {0}")]
    OperationNotFound(String),

    #[error("invalid condition: {0}")]
    InvalidCondition(String),

    #[error("process not found: {0}")]
    ProcessNotFound(String),

    #[error("type mismatch: {0}")]
    TypeMismatch(String),

    #[error("invalid duration literal: {0}")]
    InvalidDuration(String),
}
