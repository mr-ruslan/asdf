//! Stream types and reactive value propagation.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use serde::{Deserialize, Serialize};

use crate::model::QPath;

// ---------------------------------------------------------------------------
// StreamType
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum StreamType {
    Int,
    Float,
    String,
    Bool,
    Bytes,
    Record(Vec<(String, StreamType)>),
    List(Box<StreamType>),
    Enum(Vec<String>),
    Named(String),
    Optional(Box<StreamType>),
}

// ---------------------------------------------------------------------------
// StreamValue
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum StreamValue {
    Int(i64),
    Float(f64),
    Str(String),
    Bool(bool),
    Bytes(Vec<u8>),
    Record(HashMap<String, StreamValue>),
    List(Vec<StreamValue>),
    Null,
    /// Value stored on a backend; URI = `{session_id}/{model}/{op}/res{N}`.
    /// The value itself remains on the backend until explicitly fetched.
    BackendRef(String),
}

// ---------------------------------------------------------------------------
// StreamNode
// ---------------------------------------------------------------------------

/// A named stream with a current (nullable) value.
#[derive(Debug)]
pub struct StreamNode {
    pub name: QPath,
    pub ty: StreamType,
    pub value: Arc<RwLock<Option<StreamValue>>>,
}

impl StreamNode {
    pub fn new(name: QPath, ty: StreamType) -> Self {
        Self {
            name,
            ty,
            value: Arc::new(RwLock::new(None)),
        }
    }

    pub fn get(&self) -> Option<StreamValue> {
        self.value.read().expect("stream lock poisoned").clone()
    }

    pub fn set(&self, v: StreamValue) {
        *self.value.write().expect("stream lock poisoned") = Some(v);
    }

    pub fn clear(&self) {
        *self.value.write().expect("stream lock poisoned") = None;
    }
}

pub type StreamRef = Arc<StreamNode>;
