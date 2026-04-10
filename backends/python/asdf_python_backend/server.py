"""gRPC servicer and server entry-point for the Python backend.

Protocol flow
-------------
GetInfo
    ASDF connects and queries the backend's capabilities.

Execute (unary)
    1. Resolve any ``cache_ref`` inputs from the local cache.
    2. Convert remaining inputs with ``to_python``.
    3. Execute the operation (inline or registered function).
    4. Convert the return value with ``to_proto``.
    5. Cache each output and include the assigned IDs in ``cache_ids``.

StreamExecute (server-streaming)
    Same input resolution as Execute.
    If the function is a generator:
      • Each ``yield`` sends ``ExecutionOutput(is_final=False)``.
      • The ``return`` value (from ``StopIteration``) sends
        ``ExecutionOutput(is_final=True, cache_ids=…)``.
    If the function is plain:
      • A single ``ExecutionOutput(is_final=True)`` is sent.

Inline code
    When ``source_type == INLINE`` the ``uri`` field contains the raw
    code block. The first non-empty line must be the argument-tuple
    signature; remaining lines form the function body (see ``inline.py``).
    ``Abort`` is injected into the execution context automatically.
"""

from __future__ import annotations

import inspect
import logging
import sys
import uuid
from concurrent import futures
from typing import Iterator

import grpc

logger = logging.getLogger(__name__)

from .cache import ValueCache
from .exceptions import Abort
from .inline import exec_inline
from .proto import executor_pb2 as pb
from .proto import executor_pb2_grpc as rpc
from .registry import get_function
from .values import STANDARD_TYPES, to_proto, to_python

_PROTOCOL_VERSION = "1"
_SCHEMES = ["python", "py"]
_INLINE = 1     # pb.CodeSourceType.INLINE
_FRAGMENT = 2   # pb.CodeSourceType.FRAGMENT


class _ExecutorServicer(rpc.ExecutorServicer):
    def __init__(self) -> None:
        self._cache = ValueCache()
        # Maps code_id → inline code string. Session-namespaced via session_id prefix.
        self._code_registry: dict[str, str] = {}

    # ------------------------------------------------------------------
    # GetInfo
    # ------------------------------------------------------------------

    def GetInfo(self, request: pb.Empty, context: grpc.ServicerContext) -> pb.BackendInfo:
        return pb.BackendInfo(
            protocol_version=_PROTOCOL_VERSION,
            schemes=_SCHEMES,
            runtime_version=f"{sys.version_info.major}.{sys.version_info.minor}.{sys.version_info.micro}",
            supported_types=list(STANDARD_TYPES),
        )

    # ------------------------------------------------------------------
    # RegisterCode
    # ------------------------------------------------------------------

    def RegisterCode(
        self, request: pb.RegisterRequest, context: grpc.ServicerContext
    ) -> pb.RegisterResponse:
        code_id = f"{request.session_id}_{uuid.uuid4().hex[:8]}"
        self._code_registry[code_id] = request.code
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
        logger.info("execute  code_id=%s inputs=%s", label, list(request.inputs.keys()))

        kwargs = self._resolve_inputs(request, context)
        if kwargs is None:
            return pb.ExecutionResult()

        # Resolve the callable for REFERENCE type before entering the try block so
        # that context.abort() propagates immediately (grpc mock raises in tests).
        func = None
        if code is None:
            func = get_function(request.uri)
            if func is None:
                context.abort(grpc.StatusCode.NOT_FOUND, f"function not found: {request.uri}")
                return pb.ExecutionResult()

        try:
            if code is not None:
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

        outputs, cache_ids = self._convert_and_cache(result)
        logger.info("execute  code_id=%s → ok outputs=%s", label, list(outputs.keys()))
        return pb.ExecutionResult(success=True, outputs=outputs, cache_ids=cache_ids, stdout=stdout)

    # ------------------------------------------------------------------
    # StreamExecute
    # ------------------------------------------------------------------

    def StreamExecute(
        self, request: pb.ExecutionRequest, context: grpc.ServicerContext
    ) -> Iterator[pb.ExecutionOutput]:
        code, label = self._resolve_code(request, context)
        if code is None and label is None:
            return
        logger.info("stream_execute  code_id=%s inputs=%s", label, list(request.inputs.keys()))

        kwargs = self._resolve_inputs(request, context)
        if kwargs is None:
            return

        # Resolve callable for REFERENCE type before the try block so context.abort propagates.
        func = None
        if code is None:
            func = get_function(request.uri)
            if func is None:
                context.abort(grpc.StatusCode.NOT_FOUND, f"function not found: {request.uri}")
                return

        try:
            if code is not None:
                result, stdout = exec_inline(code, kwargs)
                outputs, cache_ids = self._convert_and_cache(result)
                logger.info("stream_execute  code_id=%s → final outputs=%s", label, list(outputs.keys()))
                yield pb.ExecutionOutput(outputs=outputs, is_final=True, cache_ids=cache_ids, stdout=stdout)
                return

            if inspect.isgeneratorfunction(func):
                gen = func(**kwargs)
                return_value = None
                n = 0
                try:
                    while True:
                        yielded = next(gen)
                        outputs, _ = self._convert_and_cache(yielded)
                        logger.debug("stream_execute  code_id=%s → yield #%d", label, n)
                        n += 1
                        yield pb.ExecutionOutput(outputs=outputs, is_final=False, stdout="")
                except StopIteration as stop:
                    return_value = stop.value
                final_outputs, cache_ids = self._convert_and_cache(return_value)
                logger.info("stream_execute  code_id=%s → final (%d yields) outputs=%s", label, n, list(final_outputs.keys()))
                yield pb.ExecutionOutput(outputs=final_outputs, is_final=True, cache_ids=cache_ids, stdout="")
            else:
                result = func(**kwargs)
                outputs, cache_ids = self._convert_and_cache(result)
                logger.info("stream_execute  code_id=%s → final outputs=%s", label, list(outputs.keys()))
                yield pb.ExecutionOutput(outputs=outputs, is_final=True, cache_ids=cache_ids, stdout="")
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
    ) -> tuple[str | None, str | None]:
        """Return (code_string, label) for inline/fragment types, or (None, label) for references.

        Returns (None, None) if the context has been aborted.
        """
        if request.source_type == _FRAGMENT:
            code = self._code_registry.get(request.uri)
            if code is None:
                context.abort(grpc.StatusCode.NOT_FOUND, f"code_id not registered: {request.uri!r}")
                return None, None
            return code, request.uri
        if request.source_type == _INLINE:
            # Legacy inline path: derive a short label from the URI hash.
            label = f"inline:{hash(request.uri) & 0xFFFF:04x}"
            return request.uri, label
        # REFERENCE: no code to inline-execute, caller uses get_function.
        return None, request.uri

    def _resolve_inputs(
        self,
        request: pb.ExecutionRequest,
        context: grpc.ServicerContext,
    ) -> dict[str, object] | None:
        """Resolve cache_refs and convert all inputs to Python objects."""
        kwargs: dict[str, object] = {}
        for name, proto_val in request.inputs.items():
            if proto_val.WhichOneof("kind") == "cache_ref":
                cached = self._cache.get(proto_val.cache_ref)
                if cached is None:
                    context.abort(
                        grpc.StatusCode.NOT_FOUND,
                        f"cache miss for ref '{proto_val.cache_ref}' in input '{name}'",
                    )
                    return None
                kwargs[name] = cached
            else:
                kwargs[name] = to_python(proto_val)
        return kwargs

    def _convert_and_cache(
        self, result: object
    ) -> tuple[dict[str, pb.Value], dict[str, str]]:
        """Convert a Python result to proto outputs and cache each value."""
        if result is None:
            return {}, {}

        if isinstance(result, dict):
            raw: dict[str, object] = result
        else:
            raw = {"result": result}

        outputs: dict[str, pb.Value] = {}
        cache_ids: dict[str, str] = {}
        for key, val in raw.items():
            outputs[key] = to_proto(val)
            cache_ids[key] = self._cache.store(val)

        return outputs, cache_ids


def serve(port: int = 50051) -> None:
    """Start the gRPC server and block until interrupted."""
    logging.basicConfig(
        level=logging.DEBUG,
        format="%(asctime)s %(levelname)-5s %(name)s  %(message)s",
        datefmt="%H:%M:%S",
    )
    server = grpc.server(futures.ThreadPoolExecutor(max_workers=10))
    rpc.add_ExecutorServicer_to_server(_ExecutorServicer(), server)
    address = f"[::]:{port}"
    server.add_insecure_port(address)
    server.start()
    logger.info("asdf-python-backend listening on %s", address)
    server.wait_for_termination()
