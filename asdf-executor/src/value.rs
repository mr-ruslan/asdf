//! Typed value representation mirroring the proto `Value` message.
//!
//! [`Value`] is the Rust-side equivalent of the proto `Value` oneof. It can
//! be converted to/from the generated proto types for wire transport, and
//! passed directly to/from backend executor calls.

use std::collections::HashMap;

use crate::error::ExecutorError;
use crate::proto::{
    CustomValue as ProtoCustom, ListValue as ProtoList, NullValue as ProtoNull,
    RecordValue as ProtoRecord, Value as ProtoValue, value::Kind,
};

// ---------------------------------------------------------------------------
// Value
// ---------------------------------------------------------------------------

/// A typed value transported between ASDF and a backend.
///
/// Mirrors the proto `Value` oneof. `CacheRef` carries a backend-assigned ID
/// that the target backend resolves from its local cache, skipping full
/// serialisation of large or non-serialisable objects.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Bytes(Vec<u8>),
    List(Vec<Value>),
    Record(HashMap<String, Value>),
    /// A backend-specific opaque value (type unknown to ASDF).
    Custom {
        type_name: String,
        data: Vec<u8>,
    },
    /// Reference to a value cached on the target backend.
    CacheRef(String),
}

impl Value {
    /// Convert to the proto wire type.
    pub fn into_proto(self) -> ProtoValue {
        let kind = match self {
            Value::Null => Kind::NullValue(ProtoNull {}),
            Value::Bool(b) => Kind::BoolValue(b),
            Value::Int(i) => Kind::IntValue(i),
            Value::Float(f) => Kind::FloatValue(f),
            Value::Str(s) => Kind::StrValue(s),
            Value::Bytes(b) => Kind::BytesValue(b),
            Value::List(items) => Kind::ListValue(ProtoList {
                items: items.into_iter().map(Value::into_proto).collect(),
            }),
            Value::Record(fields) => Kind::RecordValue(ProtoRecord {
                fields: fields
                    .into_iter()
                    .map(|(k, v)| (k, v.into_proto()))
                    .collect(),
            }),
            Value::Custom { type_name, data } => Kind::CustomValue(ProtoCustom {
                r#type: type_name,
                data,
            }),
            Value::CacheRef(id) => Kind::CacheRef(id),
        };
        ProtoValue { kind: Some(kind) }
    }

    /// Convert from the proto wire type.
    pub fn from_proto(proto: ProtoValue) -> Result<Self, ExecutorError> {
        match proto.kind {
            None => Ok(Value::Null),
            Some(kind) => match kind {
                Kind::NullValue(_) => Ok(Value::Null),
                Kind::BoolValue(b) => Ok(Value::Bool(b)),
                Kind::IntValue(i) => Ok(Value::Int(i)),
                Kind::FloatValue(f) => Ok(Value::Float(f)),
                Kind::StrValue(s) => Ok(Value::Str(s)),
                Kind::BytesValue(b) => Ok(Value::Bytes(b)),
                Kind::ListValue(l) => {
                    let items = l
                        .items
                        .into_iter()
                        .map(Value::from_proto)
                        .collect::<Result<Vec<_>, _>>()?;
                    Ok(Value::List(items))
                }
                Kind::RecordValue(r) => {
                    let fields = r
                        .fields
                        .into_iter()
                        .map(|(k, v)| Value::from_proto(v).map(|val| (k, val)))
                        .collect::<Result<HashMap<_, _>, _>>()?;
                    Ok(Value::Record(fields))
                }
                Kind::CustomValue(c) => Ok(Value::Custom {
                    type_name: c.r#type,
                    data: c.data,
                }),
                Kind::CacheRef(id) => Ok(Value::CacheRef(id)),
            },
        }
    }
}

/// Convert a map of `Value` → proto `Value` map.
pub fn inputs_to_proto(map: HashMap<String, Value>) -> HashMap<String, ProtoValue> {
    map.into_iter().map(|(k, v)| (k, v.into_proto())).collect()
}

/// Convert a proto `Value` map → map of `Value`.
pub fn outputs_from_proto(
    map: HashMap<String, ProtoValue>,
) -> Result<HashMap<String, Value>, ExecutorError> {
    map.into_iter()
        .map(|(k, v)| Value::from_proto(v).map(|val| (k, val)))
        .collect()
}
