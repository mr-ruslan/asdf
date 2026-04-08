"""Python ↔ proto Value conversion.

Standard types for protocol version 1:
    null, bool, int, float, str, bytes, list, record

Any Python object whose type is not in this set is serialised as a
``CustomValue`` carrying the type's qualified name and a JSON encoding.
This enables single-backend chain operations: the same backend can decode
its own ``CustomValue`` bytes even when ASDF cannot inspect the payload.
"""

from __future__ import annotations

import json
from typing import Any

from .proto import executor_pb2 as pb

STANDARD_TYPES: frozenset[str] = frozenset(
    ["null", "bool", "int", "float", "str", "bytes", "list", "record"]
)


def to_python(proto_value: pb.Value) -> Any:
    """Convert a proto ``Value`` to a native Python object.

    Raises ``ValueError`` on ``cache_ref`` — those must be resolved against
    the local cache before calling this function.
    """
    kind = proto_value.WhichOneof("kind")
    match kind:
        case "null_value":
            return None
        case "bool_value":
            return proto_value.bool_value
        case "int_value":
            return proto_value.int_value
        case "float_value":
            return proto_value.float_value
        case "str_value":
            return proto_value.str_value
        case "bytes_value":
            return proto_value.bytes_value
        case "list_value":
            return [to_python(item) for item in proto_value.list_value.items]
        case "record_value":
            return {
                k: to_python(v)
                for k, v in proto_value.record_value.fields.items()
            }
        case "custom_value":
            cv = proto_value.custom_value
            try:
                return json.loads(cv.data)
            except Exception:
                return cv.data  # fall back to raw bytes
        case "cache_ref":
            raise ValueError(
                f"cache_ref '{proto_value.cache_ref}' must be resolved from "
                "the cache before conversion to Python"
            )
        case _:
            return None


def to_proto(value: Any) -> pb.Value:
    """Convert a native Python object to a proto ``Value``.

    Types not in the standard set are encoded as ``CustomValue``:
    the ``type`` field holds the qualified class name and ``data`` holds
    a JSON-encoded representation so the same backend can reconstruct it.
    """
    if value is None:
        return pb.Value(null_value=pb.NullValue())
    if isinstance(value, bool):
        # bool must come before int (bool is a subclass of int in Python).
        return pb.Value(bool_value=value)
    if isinstance(value, int):
        return pb.Value(int_value=value)
    if isinstance(value, float):
        return pb.Value(float_value=value)
    if isinstance(value, str):
        return pb.Value(str_value=value)
    if isinstance(value, (bytes, bytearray)):
        return pb.Value(bytes_value=bytes(value))
    if isinstance(value, (list, tuple)):
        return pb.Value(
            list_value=pb.ListValue(items=[to_proto(item) for item in value])
        )
    if isinstance(value, dict):
        return pb.Value(
            record_value=pb.RecordValue(
                fields={str(k): to_proto(v) for k, v in value.items()}
            )
        )

    # Unknown type → CustomValue
    type_name = type(value).__qualname__
    try:
        data = json.dumps({"__type__": type_name, "repr": repr(value)}).encode()
    except Exception:
        data = repr(value).encode()
    return pb.Value(custom_value=pb.CustomValue(type=type_name, data=data))
