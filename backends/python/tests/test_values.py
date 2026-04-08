"""Unit tests for value conversion (Python ↔ proto)."""

import pytest

from asdf_python_backend.proto import executor_pb2 as pb
from asdf_python_backend.values import to_proto, to_python


# ---------------------------------------------------------------------------
# Standard types — round-trip (Python → proto → Python)
# ---------------------------------------------------------------------------


def test_null_round_trip():
    assert to_python(to_proto(None)) is None


def test_bool_true_round_trip():
    assert to_python(to_proto(True)) is True


def test_bool_false_round_trip():
    assert to_python(to_proto(False)) is False


def test_bool_not_confused_with_int():
    v = to_proto(True)
    assert v.WhichOneof("kind") == "bool_value"


def test_int_round_trip():
    assert to_python(to_proto(42)) == 42


def test_negative_int_round_trip():
    assert to_python(to_proto(-1_000_000)) == -1_000_000


def test_float_round_trip():
    assert to_python(to_proto(3.14)) == pytest.approx(3.14)


def test_str_round_trip():
    assert to_python(to_proto("hello world")) == "hello world"


def test_empty_str_round_trip():
    assert to_python(to_proto("")) == ""


def test_bytes_round_trip():
    data = b"\x00\x01\x02\xff"
    assert to_python(to_proto(data)) == data


def test_bytearray_round_trip():
    data = bytearray(b"abc")
    assert to_python(to_proto(data)) == b"abc"


def test_list_round_trip():
    lst = [1, "two", 3.0, None, True]
    assert to_python(to_proto(lst)) == lst


def test_nested_list_round_trip():
    nested = [[1, 2], [3, 4]]
    assert to_python(to_proto(nested)) == nested


def test_record_round_trip():
    rec = {"a": 1, "b": "hello", "c": [1, 2, 3]}
    assert to_python(to_proto(rec)) == rec


def test_nested_record_round_trip():
    rec = {"outer": {"inner": 42}}
    assert to_python(to_proto(rec)) == rec


def test_tuple_converts_as_list():
    # Tuples are serialised as lists.
    result = to_python(to_proto((1, 2, 3)))
    assert result == [1, 2, 3]


# ---------------------------------------------------------------------------
# CustomValue — unknown Python types
# ---------------------------------------------------------------------------


class _CustomType:
    def __init__(self, x: int) -> None:
        self.x = x


def test_custom_type_becomes_custom_value():
    v = to_proto(_CustomType(7))
    assert v.WhichOneof("kind") == "custom_value"
    assert "CustomType" in v.custom_value.type


def test_custom_value_data_is_non_empty():
    v = to_proto(_CustomType(7))
    assert len(v.custom_value.data) > 0


# ---------------------------------------------------------------------------
# proto Value → Python (from_proto edge cases)
# ---------------------------------------------------------------------------


def test_null_value_from_empty_kind():
    # A Value with no kind set should decode as None.
    v = pb.Value()
    assert to_python(v) is None


def test_cache_ref_raises():
    v = pb.Value(cache_ref="some-id")
    with pytest.raises(ValueError, match="cache_ref"):
        to_python(v)


# ---------------------------------------------------------------------------
# Direct proto construction → to_python
# ---------------------------------------------------------------------------


def test_proto_bool_to_python():
    assert to_python(pb.Value(bool_value=True)) is True


def test_proto_int_to_python():
    assert to_python(pb.Value(int_value=-99)) == -99


def test_proto_str_to_python():
    assert to_python(pb.Value(str_value="hi")) == "hi"


def test_proto_list_to_python():
    lst = pb.Value(
        list_value=pb.ListValue(
            items=[pb.Value(int_value=1), pb.Value(int_value=2)]
        )
    )
    assert to_python(lst) == [1, 2]


def test_proto_record_to_python():
    rec = pb.Value(
        record_value=pb.RecordValue(
            fields={"x": pb.Value(float_value=1.5)}
        )
    )
    assert to_python(rec) == {"x": pytest.approx(1.5)}
