"""gRPC servicer and server entry-point for the Python backend.

Protocol flow
-------------
GetInfo
    ASDF connects and queries the backend's capabilities.

Execute (unary)
    1. Resolve any ``cache_ref`` inputs from the local cache.
    2. Convert remaining inputs with ``to_python``.
    3. Call the registered function with the resolved kwargs.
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
"""

from __future__ import annotations

import inspect
import sys
from concurrent import futures
from typing import Iterator

import grpc

from .cache import ValueCache
from .proto import executor_pb2 as pb
from .proto import executor_pb2_grpc as rpc
from .registry import get_function
from .values import STANDARD_TYPES, to_proto, to_python

_PROTOCOL_VERSION = "1"
_SCHEMES = ["python", "py"]


class _ExecutorServicer(rpc.ExecutorServicer):
    def __init__(self) -> None:
        self._cache = ValueCache()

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
    # Execute
    # ------------------------------------------------------------------

    def Execute(
        self, request: pb.ExecutionRequest, context: grpc.ServicerContext
    ) -> pb.ExecutionResult:
        func = get_function(request.uri)
        if func is None:
            context.abort(
                grpc.StatusCode.NOT_FOUND, f"function not found: {request.uri}"
            )
            return pb.ExecutionResult()  # unreachable but satisfies type checkers

        kwargs = self._resolve_inputs(request, context)
        if kwargs is None:
            return pb.ExecutionResult()  # context already aborted

        try:
            result = func(**kwargs)
        except Exception as exc:
            return pb.ExecutionResult(success=False, error=str(exc))

        outputs, cache_ids = self._convert_and_cache(result)
        return pb.ExecutionResult(
            success=True,
            outputs=outputs,
            cache_ids=cache_ids,
        )

    # ------------------------------------------------------------------
    # StreamExecute
    # ------------------------------------------------------------------

    def StreamExecute(
        self, request: pb.ExecutionRequest, context: grpc.ServicerContext
    ) -> Iterator[pb.ExecutionOutput]:
        func = get_function(request.uri)
        if func is None:
            context.abort(
                grpc.StatusCode.NOT_FOUND, f"function not found: {request.uri}"
            )
            return

        kwargs = self._resolve_inputs(request, context)
        if kwargs is None:
            return

        try:
            if inspect.isgeneratorfunction(func):
                gen = func(**kwargs)
                return_value = None
                try:
                    while True:
                        yielded = next(gen)
                        outputs, _ = self._convert_and_cache(yielded)
                        yield pb.ExecutionOutput(outputs=outputs, is_final=False)
                except StopIteration as stop:
                    return_value = stop.value
                final_outputs, cache_ids = self._convert_and_cache(return_value)
                yield pb.ExecutionOutput(
                    outputs=final_outputs,
                    is_final=True,
                    cache_ids=cache_ids,
                )
            else:
                result = func(**kwargs)
                outputs, cache_ids = self._convert_and_cache(result)
                yield pb.ExecutionOutput(
                    outputs=outputs,
                    is_final=True,
                    cache_ids=cache_ids,
                )
        except Exception as exc:
            context.abort(grpc.StatusCode.INTERNAL, str(exc))

    # ------------------------------------------------------------------
    # Terminate
    # ------------------------------------------------------------------

    def Terminate(
        self, request: pb.TaskId, context: grpc.ServicerContext
    ) -> pb.Ack:
        # Task cancellation is not yet implemented.
        return pb.Ack(ok=False, message="task cancellation not yet implemented")

    # ------------------------------------------------------------------
    # Helpers
    # ------------------------------------------------------------------

    def _resolve_inputs(
        self,
        request: pb.ExecutionRequest,
        context: grpc.ServicerContext,
    ) -> dict[str, object] | None:
        """Resolve cache_refs and convert all inputs to Python objects.

        Returns ``None`` (after aborting *context*) on cache miss.
        """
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
        """Convert a Python result to proto outputs and cache each value.

        Handles three result shapes:
        - ``dict``   → named outputs directly.
        - ``None``   → empty outputs.
        - anything else → wrapped under the key ``"result"``.
        """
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
    server = grpc.server(futures.ThreadPoolExecutor(max_workers=10))
    rpc.add_ExecutorServicer_to_server(_ExecutorServicer(), server)
    address = f"[::]:{port}"
    server.add_insecure_port(address)
    server.start()
    print(f"asdf-python-backend listening on {address}", flush=True)
    server.wait_for_termination()
