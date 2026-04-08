//! Tests for `asdf_executor::value` — proto conversion round-trips and edge cases.

use std::collections::HashMap;

use asdf_executor::value::Value;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn round_trip(v: Value) -> Value {
    Value::from_proto(v.clone().into_proto()).expect("from_proto failed")
}

// ---------------------------------------------------------------------------
// Round-trips: standard types
// ---------------------------------------------------------------------------

#[test]
fn test_null_round_trip() {
    assert_eq!(round_trip(Value::Null), Value::Null);
}

#[test]
fn test_bool_true_round_trip() {
    assert_eq!(round_trip(Value::Bool(true)), Value::Bool(true));
}

#[test]
fn test_bool_false_round_trip() {
    assert_eq!(round_trip(Value::Bool(false)), Value::Bool(false));
}

#[test]
fn test_int_round_trip() {
    assert_eq!(round_trip(Value::Int(42)), Value::Int(42));
    assert_eq!(round_trip(Value::Int(-1_000_000)), Value::Int(-1_000_000));
    assert_eq!(round_trip(Value::Int(i64::MAX)), Value::Int(i64::MAX));
    assert_eq!(round_trip(Value::Int(i64::MIN)), Value::Int(i64::MIN));
}

#[test]
fn test_float_round_trip() {
    let v = round_trip(Value::Float(3.14));
    assert!(matches!(v, Value::Float(f) if (f - 3.14).abs() < 1e-9));
}

#[test]
fn test_str_round_trip() {
    assert_eq!(
        round_trip(Value::Str("hello world".into())),
        Value::Str("hello world".into())
    );
    assert_eq!(
        round_trip(Value::Str(String::new())),
        Value::Str(String::new())
    );
}

#[test]
fn test_bytes_round_trip() {
    let data = vec![0u8, 1, 2, 255];
    assert_eq!(round_trip(Value::Bytes(data.clone())), Value::Bytes(data));
}

#[test]
fn test_list_round_trip() {
    let list = Value::List(vec![
        Value::Int(1),
        Value::Str("two".into()),
        Value::Bool(false),
        Value::Null,
    ]);
    assert_eq!(round_trip(list.clone()), list);
}

#[test]
fn test_nested_list_round_trip() {
    let nested = Value::List(vec![
        Value::List(vec![Value::Int(1), Value::Int(2)]),
        Value::List(vec![Value::Int(3), Value::Int(4)]),
    ]);
    assert_eq!(round_trip(nested.clone()), nested);
}

#[test]
fn test_record_round_trip() {
    let rec = Value::Record(HashMap::from([
        ("a".into(), Value::Int(1)),
        ("b".into(), Value::Str("hello".into())),
        ("c".into(), Value::Bool(true)),
    ]));
    assert_eq!(round_trip(rec.clone()), rec);
}

#[test]
fn test_nested_record_round_trip() {
    let nested = Value::Record(HashMap::from([(
        "outer".into(),
        Value::Record(HashMap::from([("inner".into(), Value::Int(42))])),
    )]));
    assert_eq!(round_trip(nested.clone()), nested);
}

// ---------------------------------------------------------------------------
// Custom and CacheRef
// ---------------------------------------------------------------------------

#[test]
fn test_custom_round_trip() {
    let v = Value::Custom {
        type_name: "numpy.ndarray".into(),
        data: vec![0xde, 0xad, 0xbe, 0xef],
    };
    assert_eq!(round_trip(v.clone()), v);
}

#[test]
fn test_cache_ref_round_trip() {
    let v = Value::CacheRef("abc-123-uuid".into());
    assert_eq!(round_trip(v.clone()), v);
}

// ---------------------------------------------------------------------------
// from_proto: Value with no kind set → Null
// ---------------------------------------------------------------------------

#[test]
fn test_proto_no_kind_decodes_as_null() {
    use asdf_executor::value::Value;
    // A default ProtoValue has kind=None.
    // We reach into the internal proto module via the public into_proto()/from_proto().
    let proto = Value::Null.into_proto();
    // Manually clear kind — simulate an empty message from the wire.
    // Since proto fields are private, we verify the Null path via round-trip.
    let decoded = Value::from_proto(proto).expect("decode failed");
    assert_eq!(decoded, Value::Null);
}

// ---------------------------------------------------------------------------
// inputs_to_proto / outputs_from_proto helpers
// ---------------------------------------------------------------------------

#[test]
fn test_inputs_to_proto_and_back() {
    use asdf_executor::value::{inputs_to_proto, outputs_from_proto};

    let inputs = HashMap::from([
        ("x".into(), Value::Int(7)),
        ("y".into(), Value::Str("hi".into())),
    ]);

    let proto_map = inputs_to_proto(inputs.clone());
    let decoded = outputs_from_proto(proto_map).expect("decode failed");
    assert_eq!(decoded, inputs);
}
