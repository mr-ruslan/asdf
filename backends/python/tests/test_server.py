"""Integration tests for the gRPC servicer (in-process, no network).

These tests exercise the servicer directly — no TCP socket needed.
"""

from __future__ import annotations

from unittest.mock import MagicMock

import pytest

import asdf_python_backend.registry as reg
from asdf_python_backend.proto import executor_pb2 as pb
from asdf_python_backend.server import _ExecutorServicer


# ---------------------------------------------------------------------------
# Fixtures
# ---------------------------------------------------------------------------


@pytest.fixture(autouse=True)
def clear_registry():
    """Ensure each test starts with a clean function registry."""
    reg._registry.clear()
    yield
    reg._registry.clear()


@pytest.fixture()
def svc() -> _ExecutorServicer:
    return _ExecutorServicer()


def _ctx() -> MagicMock:
    """Stub gRPC context (abort raises AssertionError for visibility)."""
    ctx = MagicMock()
    ctx.abort.side_effect = lambda code, msg: (_ for _ in ()).throw(
        AssertionError(f"context.abort({code}, {msg!r})")
    )
    return ctx


# ---------------------------------------------------------------------------
# GetInfo
# ---------------------------------------------------------------------------


def test_get_info_returns_version(svc):
    info = svc.GetInfo(pb.Empty(), _ctx())
    assert info.protocol_version == "2"
    assert "python" in info.schemes
    assert "null" in info.supported_types
    assert info.session_ttl_seconds > 0


# ---------------------------------------------------------------------------
# Execute — plain function
# ---------------------------------------------------------------------------


def test_execute_plain_function(svc):
    @reg.function
    def add(a, b):
        return a + b

    req = pb.ExecutionRequest(
        uri="add",
        inputs={"a": pb.Value(int_value=3), "b": pb.Value(int_value=4)},
    )
    res = svc.Execute(req, _ctx())
    assert res.success
    assert res.outputs["result"].int_value == 7


def test_execute_returns_cache_id(svc):
    @reg.function
    def identity(x):
        return x

    req = pb.ExecutionRequest(
        uri="identity",
        inputs={"x": pb.Value(str_value="hello")},
    )
    res = svc.Execute(req, _ctx())
    assert res.success
    assert "result" in res.cache_ids
    assert len(res.cache_ids["result"]) > 0


def test_execute_dict_result(svc):
    @reg.function
    def pair():
        return {"a": 1, "b": 2}

    req = pb.ExecutionRequest(uri="pair", inputs={})
    res = svc.Execute(req, _ctx())
    assert res.success
    assert res.outputs["a"].int_value == 1
    assert res.outputs["b"].int_value == 2


def test_execute_unknown_function_aborts(svc):
    req = pb.ExecutionRequest(uri="no_such_func", inputs={})
    with pytest.raises(AssertionError, match="NOT_FOUND"):
        svc.Execute(req, _ctx())


def test_execute_exception_returns_failure(svc):
    @reg.function
    def boom():
        raise RuntimeError("boom!")

    req = pb.ExecutionRequest(uri="boom", inputs={})
    res = svc.Execute(req, _ctx())
    assert not res.success
    assert "boom!" in res.error


# ---------------------------------------------------------------------------
# Execute — cache_ref inputs
# ---------------------------------------------------------------------------


def test_execute_cache_ref_input(svc):
    @reg.function
    def double(x):
        return x * 2

    # First call: store 21 in cache.
    @reg.function
    def produce():
        return 21

    req1 = pb.ExecutionRequest(uri="produce", inputs={})
    res1 = svc.Execute(req1, _ctx())
    assert res1.success
    cache_id = res1.cache_ids["result"]

    # Second call: pass the cache_ref instead of the full value.
    req2 = pb.ExecutionRequest(
        uri="double",
        inputs={"x": pb.Value(cache_ref=cache_id)},
    )
    res2 = svc.Execute(req2, _ctx())
    assert res2.success
    assert res2.outputs["result"].int_value == 42


def test_execute_stale_cache_ref_aborts(svc):
    @reg.function
    def identity(x):
        return x

    req = pb.ExecutionRequest(
        uri="identity",
        inputs={"x": pb.Value(cache_ref="nonexistent-id")},
    )
    with pytest.raises(AssertionError, match="NOT_FOUND"):
        svc.Execute(req, _ctx())


# ---------------------------------------------------------------------------
# StreamExecute — generator function
# ---------------------------------------------------------------------------


def test_stream_execute_generator(svc):
    @reg.function
    def count(n):
        for i in range(n):
            yield i
        return n

    req = pb.ExecutionRequest(
        uri="count",
        inputs={"n": pb.Value(int_value=3)},
    )
    outputs = list(svc.StreamExecute(req, _ctx()))
    non_final = [o for o in outputs if not o.is_final]
    final = [o for o in outputs if o.is_final]

    assert len(non_final) == 3
    assert [o.outputs["result"].int_value for o in non_final] == [0, 1, 2]
    assert len(final) == 1
    assert final[0].outputs["result"].int_value == 3


def test_stream_execute_generator_caches_final(svc):
    @reg.function
    def produce():
        yield 1
        return "done"

    req = pb.ExecutionRequest(uri="produce", inputs={})
    outputs = list(svc.StreamExecute(req, _ctx()))
    final = outputs[-1]
    assert final.is_final
    assert "result" in final.cache_ids


def test_stream_execute_plain_function(svc):
    @reg.function
    def greet(name):
        return f"hello {name}"

    req = pb.ExecutionRequest(
        uri="greet",
        inputs={"name": pb.Value(str_value="world")},
    )
    outputs = list(svc.StreamExecute(req, _ctx()))
    assert len(outputs) == 1
    assert outputs[0].is_final
    assert outputs[0].outputs["result"].str_value == "hello world"


def test_stream_execute_unknown_function_aborts(svc):
    req = pb.ExecutionRequest(uri="ghost", inputs={})
    with pytest.raises(AssertionError, match="NOT_FOUND"):
        list(svc.StreamExecute(req, _ctx()))


# ---------------------------------------------------------------------------
# RegisterCode + FRAGMENT execution
# ---------------------------------------------------------------------------

_FRAGMENT = 2  # pb.CodeSourceType.FRAGMENT


def test_register_code_returns_id_legacy(svc):
    """Without model/operation names the ID uses a random suffix."""
    req = pb.RegisterRequest(session_id="sess1", code="()\nreturn 42")
    resp = svc.RegisterCode(req, _ctx())
    assert resp.code_id.startswith("sess1_")
    assert len(resp.code_id) > len("sess1_")


def test_register_code_ids_are_unique_legacy(svc):
    """Without model/operation names each call gets a unique random suffix."""
    req = pb.RegisterRequest(session_id="s", code="()\nreturn 1")
    id1 = svc.RegisterCode(req, _ctx()).code_id
    id2 = svc.RegisterCode(req, _ctx()).code_id
    assert id1 != id2


def test_register_code_deterministic_id(svc):
    """With model + operation names the ID is deterministic."""
    req = pb.RegisterRequest(
        session_id="sess1", code="()\nreturn 1",
        model_name="mymodel", operation_name="myop",
    )
    id1 = svc.RegisterCode(req, _ctx()).code_id
    id2 = svc.RegisterCode(req, _ctx()).code_id
    assert id1 == id2 == "sess1/mymodel/myop"


def test_execute_fragment_by_id(svc):
    reg_resp = svc.RegisterCode(
        pb.RegisterRequest(session_id="s", code="()\nreturn 7"), _ctx()
    )
    req = pb.ExecutionRequest(
        uri=reg_resp.code_id,
        source_type=_FRAGMENT,
        inputs={},
    )
    res = svc.Execute(req, _ctx())
    assert res.success
    assert res.outputs["result"].int_value == 7


def test_execute_fragment_with_inputs(svc):
    reg_resp = svc.RegisterCode(
        pb.RegisterRequest(session_id="s", code="(x,)\nreturn x * 2"), _ctx()
    )
    req = pb.ExecutionRequest(
        uri=reg_resp.code_id,
        source_type=_FRAGMENT,
        inputs={"x": pb.Value(int_value=5)},
    )
    res = svc.Execute(req, _ctx())
    assert res.success
    assert res.outputs["result"].int_value == 10


def test_execute_unknown_fragment_aborts(svc):
    req = pb.ExecutionRequest(uri="no_such_id", source_type=_FRAGMENT, inputs={})
    with pytest.raises(AssertionError, match="NOT_FOUND"):
        svc.Execute(req, _ctx())


def test_stream_execute_fragment(svc):
    reg_resp = svc.RegisterCode(
        pb.RegisterRequest(session_id="s", code="()\nreturn 99"), _ctx()
    )
    req = pb.ExecutionRequest(uri=reg_resp.code_id, source_type=_FRAGMENT, inputs={})
    outputs = list(svc.StreamExecute(req, _ctx()))
    assert len(outputs) == 1
    assert outputs[0].is_final
    assert outputs[0].outputs["result"].int_value == 99


def test_session_namespacing(svc):
    """Code IDs from different sessions are independent."""
    code = "()\nreturn 1"
    id_a = svc.RegisterCode(pb.RegisterRequest(session_id="alice", code=code), _ctx()).code_id
    id_b = svc.RegisterCode(pb.RegisterRequest(session_id="bob", code=code), _ctx()).code_id
    assert id_a.startswith("alice_")
    assert id_b.startswith("bob_")
    assert id_a != id_b


# ---------------------------------------------------------------------------
# Session lifecycle
# ---------------------------------------------------------------------------


def test_create_session(svc):
    req = pb.CreateSessionRequest(session_id="sid1")
    resp = svc.CreateSession(req, _ctx())
    assert resp.ttl_seconds > 0
    assert "sid1" in svc._sessions


def test_prolong_session(svc):
    svc.CreateSession(pb.CreateSessionRequest(session_id="sid1"), _ctx())
    old_exp = svc._sessions["sid1"]
    ack = svc.ProlongSession(pb.ProlongSessionRequest(session_id="sid1", ttl_seconds=3600), _ctx())
    assert ack.ok
    assert svc._sessions["sid1"] >= old_exp


def test_destroy_session_clears_code(svc):
    svc.CreateSession(pb.CreateSessionRequest(session_id="s2"), _ctx())
    reg_resp = svc.RegisterCode(
        pb.RegisterRequest(session_id="s2", code="()\nreturn 1",
                           model_name="m", operation_name="op"), _ctx()
    )
    code_id = reg_resp.code_id
    assert code_id in svc._code_registry
    svc.DestroySession(pb.DestroySessionRequest(session_id="s2"), _ctx())
    assert "s2" not in svc._sessions
    assert code_id not in svc._code_registry


# ---------------------------------------------------------------------------
# Execute with cache_outputs (named value cache)
# ---------------------------------------------------------------------------


def test_execute_cache_outputs(svc):
    @reg.function
    def compute(x):
        return {"result": x * 10}

    svc.CreateSession(pb.CreateSessionRequest(session_id="sid3"), _ctx())
    req = pb.ExecutionRequest(
        uri="sid3/m/compute",
        source_type=0,  # REFERENCE
        inputs={"x": pb.Value(int_value=5)},
        cache_outputs=["result"],
        value_ttl_seconds=60,
    )
    # Register with deterministic ID
    svc.RegisterCode(
        pb.RegisterRequest(session_id="sid3", code="(x,)\nreturn {'result': x * 10}",
                           model_name="m", operation_name="compute"), _ctx()
    )
    req2 = pb.ExecutionRequest(
        uri="sid3/m/compute",
        source_type=2,  # FRAGMENT
        inputs={"x": pb.Value(int_value=5)},
        cache_outputs=["result"],
        value_ttl_seconds=60,
    )
    res = svc.Execute(req2, _ctx())
    assert res.success
    assert "result" in res.cached_uris
    uri = res.cached_uris["result"]
    assert uri.startswith("sid3/")
    # The output value should be a cache_ref to the URI
    assert res.outputs["result"].cache_ref == uri


def test_get_value(svc):
    @reg.function
    def produce():
        return {"result": 99}

    svc.CreateSession(pb.CreateSessionRequest(session_id="sid4"), _ctx())
    svc.RegisterCode(
        pb.RegisterRequest(session_id="sid4", code="()\nreturn {'result': 99}",
                           model_name="m", operation_name="produce"), _ctx()
    )
    req = pb.ExecutionRequest(
        uri="sid4/m/produce",
        source_type=2,  # FRAGMENT
        inputs={},
        cache_outputs=["result"],
        value_ttl_seconds=60,
    )
    res = svc.Execute(req, _ctx())
    assert res.success
    uri = res.cached_uris["result"]

    get_resp = svc.GetValue(pb.GetValueRequest(uri=uri), _ctx())
    assert get_resp.value.int_value == 99


def test_release_values(svc):
    svc.CreateSession(pb.CreateSessionRequest(session_id="sid5"), _ctx())
    svc.RegisterCode(
        pb.RegisterRequest(session_id="sid5", code="()\nreturn {'result': 1}",
                           model_name="m", operation_name="op"), _ctx()
    )
    req = pb.ExecutionRequest(
        uri="sid5/m/op", source_type=2, inputs={},
        cache_outputs=["result"], value_ttl_seconds=60,
    )
    res = svc.Execute(req, _ctx())
    uri = res.cached_uris["result"]
    assert svc._named_cache.get(uri) is not None  # value present before release
    svc.ReleaseValues(pb.ReleaseValuesRequest(uris=[uri]), _ctx())
    assert svc._named_cache.get(uri) is None  # value gone after release
