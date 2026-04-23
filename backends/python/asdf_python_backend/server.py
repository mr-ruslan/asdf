"""gRPC servicer and server entry-point for the Python backend.

Protocol flow (v2)
------------------
GetInfo
    ASDF connects and queries the backend's capabilities, including
    ``session_ttl_seconds``.

CreateSession / ProlongSession / DestroySession
    The interpreter creates a session on connect (namespaces code fragments
    and named cached values), prolongs it at half its TTL, and destroys it on
    shutdown.

RegisterCode
    Registers an inline code block.  When ``model_name`` and ``operation_name``
    are provided the ID is deterministic:
        ``{session_id}/{model_name}/{operation_name}``

Execute (unary)
    1. Resolve any ``cache_ref`` inputs from the caches.
    2. Convert remaining inputs with ``to_python``.
    3. Execute the operation (inline or registered function).
    4. Convert the return value.
    5. For each output listed in ``request.cache_outputs``: store in the named
       cache with the requested TTL, return a ``cache_ref`` URI and record the
       URI in ``cached_uris``.
    6. Cache all other outputs in the local LRU cache (``cache_ids``).

StreamExecute (server-streaming)
    Same as Execute for plain functions.
    For generators each ``yield`` produces ``is_final=False``; the ``return``
    produces ``is_final=True`` (with ``cache_ids`` / ``cached_uris``).

ProlongValues / ReleaseValues / GetValue
    Manage named cached value TTLs.  The interpreter drives prolongation at
    half-deadline using a doubling strategy.
"""

from __future__ import annotations

import inspect
import logging
import sys
import time
import uuid
from concurrent import futures
from typing import Iterator

import grpc

logger = logging.getLogger(__name__)

from .cache import NamedValueCache, ValueCache
from .exceptions import Abort
from .inline import compile_inline, exec_inline
from .proto import executor_pb2 as pb
from .proto import executor_pb2_grpc as rpc
from .registry import get_function
from .values import STANDARD_TYPES, to_proto, to_python

_PROTOCOL_VERSION = "2"
_SCHEMES = ["python", "py"]
_INLINE = 1     # pb.CodeSourceType.INLINE
_FRAGMENT = 2   # pb.CodeSourceType.FRAGMENT

# Default session TTL in seconds (1 hour).  Override via serve(session_ttl=…).
_DEFAULT_SESSION_TTL = 3600


class _ExecutorServicer(rpc.ExecutorServicer):
    def __init__(self, session_ttl: int = _DEFAULT_SESSION_TTL) -> None:
        self._cache = ValueCache()
        self._named_cache = NamedValueCache()
        # code_id → compiled callable (kwargs -> (result, stdout))
        self._code_registry: dict[str, object] = {}
        # session_id → expires_at (monotonic)
        self._sessions: dict[str, float] = {}
        self._session_ttl = session_ttl

    # ------------------------------------------------------------------
    # GetInfo
    # ------------------------------------------------------------------

    def GetInfo(self, request: pb.Empty, context: grpc.ServicerContext) -> pb.BackendInfo:
        return pb.BackendInfo(
            protocol_version=_PROTOCOL_VERSION,
            schemes=_SCHEMES,
            runtime_version=f"{sys.version_info.major}.{sys.version_info.minor}.{sys.version_info.micro}",
            supported_types=list(STANDARD_TYPES),
            session_ttl_seconds=self._session_ttl,
        )

    # ------------------------------------------------------------------
    # Session lifecycle
    # ------------------------------------------------------------------

    def CreateSession(
        self, request: pb.CreateSessionRequest, context: grpc.ServicerContext
    ) -> pb.CreateSessionResponse:
        self._sessions[request.session_id] = time.monotonic() + self._session_ttl
        logger.info("create_session  session_id=%s ttl=%ds", request.session_id, self._session_ttl)
        return pb.CreateSessionResponse(ttl_seconds=self._session_ttl)

    def ProlongSession(
        self, request: pb.ProlongSessionRequest, context: grpc.ServicerContext
    ) -> pb.Ack:
        self._sessions[request.session_id] = time.monotonic() + request.ttl_seconds
        logger.debug("prolong_session  session_id=%s new_ttl=%ds", request.session_id, request.ttl_seconds)
        return pb.Ack(ok=True)

    def DestroySession(
        self, request: pb.DestroySessionRequest, context: grpc.ServicerContext
    ) -> pb.Ack:
        self._sessions.pop(request.session_id, None)
        self._named_cache.release_session(request.session_id)
        prefix = request.session_id + "/"
        stale = [k for k in self._code_registry if k.startswith(prefix)]
        for k in stale:
            del self._code_registry[k]
        logger.info("destroy_session  session_id=%s", request.session_id)
        return pb.Ack(ok=True)

    # ------------------------------------------------------------------
    # Value lifecycle
    # ------------------------------------------------------------------

    def ProlongValues(
        self, request: pb.ProlongValuesRequest, context: grpc.ServicerContext
    ) -> pb.Ack:
        for uri in request.uris:
            self._named_cache.prolong(uri, request.ttl_seconds)
        logger.debug("prolong_values  count=%d ttl=%ds", len(request.uris), request.ttl_seconds)
        return pb.Ack(ok=True)

    def ReleaseValues(
        self, request: pb.ReleaseValuesRequest, context: grpc.ServicerContext
    ) -> pb.Ack:
        for uri in request.uris:
            self._named_cache.release(uri)
        logger.debug("release_values  count=%d", len(request.uris))
        return pb.Ack(ok=True)

    def GetValue(
        self, request: pb.GetValueRequest, context: grpc.ServicerContext
    ) -> pb.GetValueResponse:
        val = self._named_cache.get(request.uri)
        if val is None:
            logger.warning("fetch    uri=%s (ref%s) → not found", request.uri, self._ref_num(request.uri))
            context.abort(grpc.StatusCode.NOT_FOUND, f"value not found: {request.uri!r}")
            return pb.GetValueResponse()
        logger.info("fetch    uri=%s (ref%s)", request.uri, self._ref_num(request.uri))
        return pb.GetValueResponse(value=to_proto(val))

    # ------------------------------------------------------------------
    # RegisterCode
    # ------------------------------------------------------------------

    def RegisterCode(
        self, request: pb.RegisterRequest, context: grpc.ServicerContext
    ) -> pb.RegisterResponse:
        if request.model_name and request.operation_name:
            # Deterministic ID: {session_id}/{model}/{operation}
            code_id = f"{request.session_id}/{request.model_name}/{request.operation_name}"
        else:
            # Backward-compat fallback: random suffix
            code_id = f"{request.session_id}_{uuid.uuid4().hex[:8]}"
        try:
            self._code_registry[code_id] = compile_inline(request.code)
        except ValueError as exc:
            context.abort(grpc.StatusCode.INVALID_ARGUMENT, str(exc))
            return pb.RegisterResponse()
        logger.info("register  code_id=%s", code_id)
        return pb.RegisterResponse(code_id=code_id)

    # ------------------------------------------------------------------
    # Execute
    # ------------------------------------------------------------------

    def Execute(
        self, request: pb.ExecutionRequest, context: grpc.ServicerContext
    ) -> pb.ExecutionResult:
        code, label = self._resolve_code(request, context)
        if code is None and label is None:
            return pb.ExecutionResult()  # context already aborted
        logger.info("execute  code_id=%s inputs %s", label, self._fmt_inputs(request))

        kwargs = self._resolve_inputs(request, context)
        if kwargs is None:
            return pb.ExecutionResult()

        func = None
        if code is None:
            func = get_function(request.uri)
            if func is None:
                context.abort(grpc.StatusCode.NOT_FOUND, f"function not found: {request.uri}")
                return pb.ExecutionResult()

        try:
            if callable(code):
                # Compiled fragment — call cached function object directly.
                result, stdout = code(kwargs)
            elif code is not None:
                result, stdout = exec_inline(code, kwargs)
            else:
                result = func(**kwargs)
                stdout = ""
        except Abort as exc:
            logger.info("execute  code_id=%s → aborted: %s", label, exc)
            return pb.ExecutionResult(success=False, aborted=True, error=str(exc), stdout="")
        except Exception as exc:
            logger.warning("execute  code_id=%s → error: %s", label, exc)
            return pb.ExecutionResult(success=False, error=str(exc), stdout="")

        outputs, cache_ids, cached_uris = self._convert_selective(result, request)
        logger.info("return   code_id=%s %s", label, self._fmt_outputs(outputs, cached_uris, stdout))
        return pb.ExecutionResult(
            success=True,
            outputs=outputs,
            cache_ids=cache_ids,
            cached_uris=cached_uris,
            stdout=stdout,
        )

    # ------------------------------------------------------------------
    # StreamExecute
    # ------------------------------------------------------------------

    def StreamExecute(
        self, request: pb.ExecutionRequest, context: grpc.ServicerContext
    ) -> Iterator[pb.ExecutionOutput]:
        code, label = self._resolve_code(request, context)
        if code is None and label is None:
            return
        logger.info("execute  code_id=%s inputs %s", label, self._fmt_inputs(request))

        kwargs = self._resolve_inputs(request, context)
        if kwargs is None:
            return

        func = None
        if code is None:
            func = get_function(request.uri)
            if func is None:
                context.abort(grpc.StatusCode.NOT_FOUND, f"function not found: {request.uri}")
                return

        try:
            if code is not None:
                if callable(code):
                    result, stdout = code(kwargs)
                else:
                    result, stdout = exec_inline(code, kwargs)
                outputs, cache_ids, cached_uris = self._convert_selective(result, request)
                logger.info("return   code_id=%s %s", label, self._fmt_outputs(outputs, cached_uris, stdout))
                yield pb.ExecutionOutput(
                    outputs=outputs, is_final=True, cache_ids=cache_ids,
                    cached_uris=cached_uris, stdout=stdout,
                )
                return

            if inspect.isgeneratorfunction(func):
                gen = func(**kwargs)
                return_value = None
                n = 0
                try:
                    while True:
                        yielded = next(gen)
                        # Intermediate yields: LRU-cache only, no named caching
                        outputs, cache_ids, _ = self._convert_selective(yielded, None)
                        logger.info("yield    code_id=%s %s", label, self._fmt_outputs(outputs, {}))
                        n += 1
                        yield pb.ExecutionOutput(outputs=outputs, is_final=False, stdout="")
                except StopIteration as stop:
                    return_value = stop.value
                final_outputs, final_cache_ids, cached_uris = self._convert_selective(return_value, request)
                logger.info("return   code_id=%s %s", label, self._fmt_outputs(final_outputs, cached_uris))
                yield pb.ExecutionOutput(
                    outputs=final_outputs, is_final=True,
                    cache_ids=final_cache_ids, cached_uris=cached_uris, stdout="",
                )
            else:
                result = func(**kwargs)
                outputs, cache_ids, cached_uris = self._convert_selective(result, request)
                logger.info("return   code_id=%s %s", label, self._fmt_outputs(outputs, cached_uris))
                yield pb.ExecutionOutput(
                    outputs=outputs, is_final=True, cache_ids=cache_ids,
                    cached_uris=cached_uris, stdout="",
                )
        except Abort as exc:
            logger.info("stream_execute  code_id=%s → aborted: %s", label, exc)
            context.set_details(f"ABORTED:{exc}")
            context.set_code(grpc.StatusCode.ABORTED)
        except Exception as exc:
            logger.warning("stream_execute  code_id=%s → error: %s", label, exc)
            context.abort(grpc.StatusCode.INTERNAL, str(exc))

    # ------------------------------------------------------------------
    # Terminate
    # ------------------------------------------------------------------

    def Terminate(
        self, request: pb.TaskId, context: grpc.ServicerContext
    ) -> pb.Ack:
        return pb.Ack(ok=False, message="task cancellation not yet implemented")

    # ------------------------------------------------------------------
    # Helpers
    # ------------------------------------------------------------------

    def _resolve_code(
        self,
        request: pb.ExecutionRequest,
        context: grpc.ServicerContext,
    ) -> tuple[object, str | None]:
        """Return (callable_or_code, label).

        - FRAGMENT: returns (compiled_fn, uri) — fn(kwargs) -> (result, stdout)
        - INLINE:   returns (code_str, label) — exec_inline called at call site
        - other:    returns (None, uri) — named function via get_function()

        Returns (None, None) if the context has been aborted.
        """
        if request.source_type == _FRAGMENT:
            fn = self._code_registry.get(request.uri)
            if fn is None:
                context.abort(grpc.StatusCode.NOT_FOUND, f"code_id not registered: {request.uri!r}")
                return None, None
            return fn, request.uri
        if request.source_type == _INLINE:
            label = f"inline:{hash(request.uri) & 0xFFFF:04x}"
            return request.uri, label
        return None, request.uri

    def _resolve_inputs(
        self,
        request: pb.ExecutionRequest,
        context: grpc.ServicerContext,
    ) -> dict[str, object] | None:
        """Resolve cache_refs (named and LRU) and convert inputs to Python objects."""
        kwargs: dict[str, object] = {}
        for name, proto_val in request.inputs.items():
            if proto_val.WhichOneof("kind") == "cache_ref":
                ref = proto_val.cache_ref
                # Try named cache first (URIs contain '/'), then LRU cache.
                if "/" in ref:
                    cached = self._named_cache.get(ref)
                else:
                    cached = self._cache.get(ref)
                if cached is None:
                    context.abort(
                        grpc.StatusCode.NOT_FOUND,
                        f"cache miss for ref '{ref}' in input '{name}'",
                    )
                    return None
                kwargs[name] = cached
            else:
                kwargs[name] = to_python(proto_val)
        return kwargs

    # ------------------------------------------------------------------
    # Logging helpers
    # ------------------------------------------------------------------

    @staticmethod
    def _ref_num(uri: str) -> str:
        """Extract N from the trailing '/resN' segment of a URI."""
        last = uri.rsplit("/", 1)[-1]
        return last[3:] if last.startswith("res") else "?"

    def _fmt_inputs(self, request: pb.ExecutionRequest) -> str:
        """Format inputs as ['name'(val), 'name'(refN), ...].

        LRU cache refs (UUID, no '/') are transparent optimisations — shown as
        '(val)'.  Named cache refs (full URI with '/') are explicitly hidden
        outputs — shown as '(refN)'.
        """
        parts = []
        for n, v in request.inputs.items():
            if v.WhichOneof("kind") == "cache_ref" and "/" in v.cache_ref:
                parts.append(f"'{n}'(ref{self._ref_num(v.cache_ref)})")
            else:
                parts.append(f"'{n}'(val)")
        return "[" + ", ".join(parts) + "]"

    def _fmt_outputs(
        self,
        outputs: dict[str, pb.Value],
        cached_uris: dict[str, str],
        stdout: str = "",
    ) -> str:
        """Format outputs as name(val)/name(refN); result(null) when empty; stdout flag appended if non-empty."""
        if outputs:
            parts = []
            for n in outputs:
                if n in cached_uris:
                    parts.append(f"{n}(ref{self._ref_num(cached_uris[n])})")
                else:
                    parts.append(f"{n}(val)")
        else:
            parts = ["result(null)"]
        result = ", ".join(parts)
        if stdout:
            result += ", stdout"
        return result

    def _extract_session_model_op(self, uri: str) -> tuple[str, str, str]:
        """Parse session_id, model, operation from a FRAGMENT URI.

        URI format: {session_id}/{model_name}/{operation_name}
        The session_id is a UUID (contains hyphens).
        """
        parts = uri.split("/", 2)
        if len(parts) == 3:
            # session_id may itself contain hyphens but the UUID is the first
            # 36-character segment; model and operation follow.
            return parts[0], parts[1], parts[2]
        # Fallback for legacy {session_id}_{random} style IDs
        return uri, "unknown", "unknown"

    def _convert_selective(
        self,
        result: object,
        request: pb.ExecutionRequest | None,
    ) -> tuple[dict[str, pb.Value], dict[str, str], dict[str, str]]:
        """Convert a Python result to proto outputs.

        Outputs listed in ``request.cache_outputs`` are stored in the named
        cache; all others are stored in the LRU cache.

        Returns ``(outputs, cache_ids, cached_uris)``.
        """
        if result is None:
            return {}, {}, {}

        raw: dict[str, object] = result if isinstance(result, dict) else {"result": result}

        cache_output_names: set[str] = set()
        value_ttl: int = 0
        session_id = model_name = op_name = ""
        if request is not None and request.cache_outputs and request.value_ttl_seconds > 0:
            cache_output_names = set(request.cache_outputs)
            value_ttl = request.value_ttl_seconds
            session_id, model_name, op_name = self._extract_session_model_op(request.uri)

        outputs: dict[str, pb.Value] = {}
        cache_ids: dict[str, str] = {}
        cached_uris: dict[str, str] = {}

        for key, val in raw.items():
            if key in cache_output_names:
                uri = self._named_cache.next_uri(session_id, model_name, op_name)
                self._named_cache.store(uri, val, value_ttl)
                outputs[key] = pb.Value(cache_ref=uri)
                cached_uris[key] = uri
            else:
                outputs[key] = to_proto(val)
                cache_ids[key] = self._cache.store(val)

        return outputs, cache_ids, cached_uris


def serve(port: int = 50051, session_ttl: int = _DEFAULT_SESSION_TTL) -> None:
    """Start the gRPC server and block until interrupted."""
    logging.basicConfig(
        level=logging.DEBUG,
        format="%(asctime)s %(levelname)-5s %(name)s  %(message)s",
        datefmt="%H:%M:%S",
    )
    server = grpc.server(futures.ThreadPoolExecutor(max_workers=10))
    rpc.add_ExecutorServicer_to_server(_ExecutorServicer(session_ttl=session_ttl), server)
    address = f"[::]:{port}"
    server.add_insecure_port(address)
    server.start()
    logger.info("asdf-python-backend listening on %s", address)
    server.wait_for_termination()
