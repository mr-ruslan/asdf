"""Tests for BashExecutor and the underlying runner module."""

from __future__ import annotations

import json
import os
import stat
import tempfile
from unittest.mock import MagicMock

import grpc
import pytest

from asdf_backend.bash.executor import BashExecutor
from asdf_backend.exceptions import Abort
from asdf_backend.proto import executor_pb2 as pb
from asdf_backend.bash.runner import (
    build_env,
    build_env_all,
    parse_inline,
    parse_outputs,
    parse_signature,
    run_script,
    run_file,
    value_to_str,
)
from asdf_backend.server import _ExecutorServicer


# ---------------------------------------------------------------------------
# Fixtures
# ---------------------------------------------------------------------------


def _ctx() -> MagicMock:
    ctx = MagicMock(spec=grpc.ServicerContext)
    ctx.abort.side_effect = Exception("aborted_by_context")
    return ctx


def _svc() -> _ExecutorServicer:
    return _ExecutorServicer(BashExecutor())


# ---------------------------------------------------------------------------
# parse_signature
# ---------------------------------------------------------------------------


def test_parse_signature_empty():
    assert parse_signature("()") == []


def test_parse_signature_single():
    assert parse_signature("(ARG)") == ["ARG"]


def test_parse_signature_multiple():
    assert parse_signature("(A, B, C)") == ["A", "B", "C"]


def test_parse_signature_trailing_comma():
    assert parse_signature("(X,)") == ["X"]


def test_parse_signature_invalid():
    with pytest.raises(ValueError, match="argument tuple"):
        parse_signature("not_a_tuple")


# ---------------------------------------------------------------------------
# parse_inline
# ---------------------------------------------------------------------------


def test_parse_inline_basic():
    arg_names, body = parse_inline("(A, B)\necho $A $B")
    assert arg_names == ["A", "B"]
    assert body == "echo $A $B"


def test_parse_inline_empty_raises():
    with pytest.raises(ValueError, match="empty"):
        parse_inline("")


# ---------------------------------------------------------------------------
# value_to_str
# ---------------------------------------------------------------------------


def test_value_to_str_none():
    assert value_to_str(None) == ""


def test_value_to_str_bool():
    assert value_to_str(True) == "1"
    assert value_to_str(False) == "0"


def test_value_to_str_int():
    assert value_to_str(42) == "42"


def test_value_to_str_list():
    assert json.loads(value_to_str([1, 2])) == [1, 2]


# ---------------------------------------------------------------------------
# build_env
# ---------------------------------------------------------------------------


def test_build_env_case_insensitive():
    assert build_env(["LOCAL_PATH"], {"local_path": "/tmp/x"}) == {"LOCAL_PATH": "/tmp/x"}


def test_build_env_missing_skipped():
    env = build_env(["A", "B"], {"a": "1"})
    assert env == {"A": "1"}
    assert "B" not in env


def test_build_env_all_uppercase():
    env = build_env_all({"local_path": "/tmp", "count": 3})
    assert env["LOCAL_PATH"] == "/tmp"
    assert env["COUNT"] == "3"


# ---------------------------------------------------------------------------
# parse_outputs
# ---------------------------------------------------------------------------


def test_parse_outputs_empty():
    assert parse_outputs("") == {}


def test_parse_outputs_plain_string():
    assert parse_outputs("hello") == {"result": "hello"}


def test_parse_outputs_json_object():
    assert parse_outputs('{"a": 1}') == {"a": 1}


def test_parse_outputs_json_non_object_falls_back():
    assert parse_outputs("[1, 2]") == {"result": "[1, 2]"}


# ---------------------------------------------------------------------------
# run_script — integration
# ---------------------------------------------------------------------------


def test_run_script_echo():
    outputs, stdout, aborted = run_script("echo hello", {})
    assert not aborted
    assert outputs == {"result": "hello"}


def test_run_script_env_var():
    outputs, _, aborted = run_script("echo $NAME", {"NAME": "world"})
    assert not aborted
    assert outputs == {"result": "world"}


def test_run_script_json_output():
    outputs, _, aborted = run_script('echo \'{"x": 1}\'', {})
    assert not aborted
    assert outputs == {"x": 1}


def test_run_script_nonzero_raises():
    with pytest.raises(RuntimeError, match="exit 1"):
        run_script("exit 1", {})


def test_run_script_abort():
    _, _, aborted = run_script('asdf_abort "not viable"', {})
    assert aborted


def test_run_script_no_output():
    outputs, _, aborted = run_script("true", {})
    assert not aborted
    assert outputs == {}


# ---------------------------------------------------------------------------
# run_file — integration
# ---------------------------------------------------------------------------


def test_run_file_basic():
    with tempfile.NamedTemporaryFile(mode="w", suffix=".sh", delete=False) as f:
        f.write("#!/usr/bin/env bash\necho $INPUT_VAL\n")
        path = f.name
    try:
        os.chmod(path, stat.S_IRWXU)
        outputs, _, aborted = run_file(path, {"input_val": "hello"})
        assert not aborted
        assert outputs == {"result": "hello"}
    finally:
        os.unlink(path)


# ---------------------------------------------------------------------------
# BashExecutor
# ---------------------------------------------------------------------------


def test_executor_schemes():
    assert set(BashExecutor().schemes) == {"bash", "sh"}


def test_executor_compile_code():
    arg_names, body = BashExecutor().compile_code("(A, B)\necho $A $B")
    assert arg_names == ["A", "B"]


def test_executor_compile_invalid():
    with pytest.raises(ValueError):
        BashExecutor().compile_code("no_sig")


def test_executor_run_compiled():
    exc = BashExecutor()
    compiled = exc.compile_code("(NAME)\necho $NAME")
    outputs, _, = exc.run_compiled(compiled, {"NAME": "test"}, None)
    assert outputs == {"result": "test"}


def test_executor_run_compiled_abort():
    exc = BashExecutor()
    compiled = exc.compile_code('()\nasdf_abort "nope"')
    with pytest.raises(Abort):
        exc.run_compiled(compiled, {}, None)


def test_executor_run_file_not_found():
    with pytest.raises(LookupError, match="not found"):
        BashExecutor().run_file("/nonexistent/script.sh", {}, None)


# ---------------------------------------------------------------------------
# BashExecutor via servicer
# ---------------------------------------------------------------------------


def test_servicer_get_info():
    info = _svc().GetInfo(pb.Empty(), _ctx())
    assert "bash" in info.schemes
    assert info.protocol_version == "2"


def test_servicer_execute_inline():
    svc = _svc()
    res = svc.Execute(
        pb.ExecutionRequest(
            source_type=pb.CodeSourceType.Value("INLINE"),
            uri="()\necho hello",
        ),
        _ctx(),
    )
    assert res.success
    assert res.outputs["result"].str_value == "hello"


def test_servicer_execute_inline_with_input():
    svc = _svc()
    res = svc.Execute(
        pb.ExecutionRequest(
            source_type=pb.CodeSourceType.Value("INLINE"),
            uri="(NAME)\necho $NAME",
            inputs={"NAME": pb.Value(str_value="world")},
        ),
        _ctx(),
    )
    assert res.success
    assert res.outputs["result"].str_value == "world"


def test_servicer_execute_inline_case_insensitive():
    svc = _svc()
    res = svc.Execute(
        pb.ExecutionRequest(
            source_type=pb.CodeSourceType.Value("INLINE"),
            uri="(LOCAL_PATH)\necho $LOCAL_PATH",
            inputs={"local_path": pb.Value(str_value="/tmp/data")},
        ),
        _ctx(),
    )
    assert res.success
    assert res.outputs["result"].str_value == "/tmp/data"


def test_servicer_execute_inline_abort():
    svc = _svc()
    res = svc.Execute(
        pb.ExecutionRequest(
            source_type=pb.CodeSourceType.Value("INLINE"),
            uri='()\nasdf_abort "not viable"',
        ),
        _ctx(),
    )
    assert not res.success
    assert res.aborted


def test_servicer_execute_inline_error():
    svc = _svc()
    res = svc.Execute(
        pb.ExecutionRequest(
            source_type=pb.CodeSourceType.Value("INLINE"),
            uri="()\nexit 1",
        ),
        _ctx(),
    )
    assert not res.success
    assert "exit 1" in res.error


def test_servicer_execute_fragment():
    svc = _svc()
    ctx = _ctx()
    svc.CreateSession(pb.CreateSessionRequest(session_id="s1"), ctx)
    svc.RegisterCode(
        pb.RegisterRequest(
            session_id="s1", model_name="m", operation_name="op",
            code="(MSG)\necho $MSG",
        ),
        ctx,
    )
    res = svc.Execute(
        pb.ExecutionRequest(
            source_type=pb.CodeSourceType.Value("FRAGMENT"),
            uri="s1/m/op",
            inputs={"MSG": pb.Value(str_value="fragment")},
        ),
        ctx,
    )
    assert res.success
    assert res.outputs["result"].str_value == "fragment"


def test_servicer_stream_execute():
    svc = _svc()
    messages = list(svc.StreamExecute(
        pb.ExecutionRequest(
            source_type=pb.CodeSourceType.Value("INLINE"),
            uri="()\necho streamed",
        ),
        _ctx(),
    ))
    assert len(messages) == 1
    assert messages[0].is_final
    assert messages[0].outputs["result"].str_value == "streamed"


def test_servicer_json_output():
    svc = _svc()
    res = svc.Execute(
        pb.ExecutionRequest(
            source_type=pb.CodeSourceType.Value("INLINE"),
            uri='()\necho \'{"x": 42}\'',
        ),
        _ctx(),
    )
    assert res.success
    assert res.outputs["x"].int_value == 42
