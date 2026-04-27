"""Generic gRPC servicer for ASDF language backends.

The servicer owns all protocol-level concerns:
  - session lifetime (create / prolong / destroy)
  - code fragment registry
  - LRU and named value caches
  - proto Value serialisation / deserialisation

Language-specific execution is delegated to an ``Executor`` instance so that
the same servicer drives both the Python and Bash backends.
"""

from __future__ import annotations

import logging
import time
import uuid
from concurrent import futures
from typing import Any, Iterator

import grpc

from .cache import NamedValueCache, ValueCache
from .exceptions import Abort
from .executor import Executor
from .proto import executor_pb2 as pb
from .proto import executor_pb2_grpc as rpc
from .values import STANDARD_TYPES, to_proto, to_python

logger = logging.getLogger(__name__)

_PROTOCOL_VERSION = "2"
_DEFAULT_SESSION_TTL = 3600

_INLINE = pb.CodeSourceType.Value("INLINE")
_FRAGMENT = pb.CodeSourceType.Value("FRAGMENT")


class _ExecutorServicer(rpc.ExecutorServicer):
    def __init__(
        self,
        executor: Executor,
        session_ttl: int = _DEFAULT_SESSION_TTL,
    ) -> None:
        self._executor = executor
        self._session_ttl = session_ttl
        self._cache = ValueCache()
        self._named_cache = NamedValueCache()
        # code_id → opaque compiled object (from executor.compile_code)
        self._code_registry: dict[str, Any] = {}
        # session_id → expires_at (monotonic)
        self._sessions: dict[str, float] = {}

    # ------------------------------------------------------------------
    # GetInfo
    # ------------------------------------------------------------------

    def GetInfo(self, request: pb.Empty, context: grpc.ServicerContext) -> pb.BackendInfo:
        return pb.BackendInfo(
            protocol_version=_PROTOCOL_VERSION,
            schemes=self._executor.schemes,
            runtime_version=self._executor.runtime_version,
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
            context.abort(grpc.StatusCode.NOT_FOUND, f"value not found: {request.uri!r}")
            return pb.GetValueResponse()
        return pb.GetValueResponse(value=to_proto(val))

    # ------------------------------------------------------------------
    # RegisterCode
    # ------------------------------------------------------------------

    def RegisterCode(
        self, request: pb.RegisterRequest, context: grpc.ServicerContext
    ) -> pb.RegisterResponse:
        if request.model_name and request.operation_name:
            code_id = f"{request.session_id}/{request.model_name}/{request.operation_name}"
        else:
            code_id = f"{request.session_id}_{uuid.uuid4().hex[:8]}"
        try:
            self._code_registry[code_id] = self._executor.compile_code(request.code)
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
        inputs = self._resolve_inputs(request, context)
        if inputs is None:
            return pb.ExecutionResult()

        extra_env = dict(request.env) if request.env else None
        label = self._label(request)
        logger.info("execute  %s inputs=%s", label, list(inputs))

        try:
            outputs_raw, stdout = self._dispatch(request, inputs, extra_env)
        except LookupError as exc:
            context.abort(grpc.StatusCode.NOT_FOUND, str(exc))
            return pb.ExecutionResult()
        except ValueError as exc:
            context.abort(grpc.StatusCode.INVALID_ARGUMENT, str(exc))
            return pb.ExecutionResult()
        except Abort as exc:
            logger.info("execute  %s → aborted: %s", label, exc)
            return pb.ExecutionResult(success=False, aborted=True, error=str(exc))
        except Exception as exc:
            logger.warning("execute  %s → error: %s", label, exc)
            return pb.ExecutionResult(success=False, error=str(exc))

        outputs, cache_ids, cached_uris = self._convert_selective(outputs_raw, request)
        logger.info("execute  %s → %s", label, list(outputs_raw))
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
        inputs = self._resolve_inputs(request, context)
        if inputs is None:
            return

        extra_env = dict(request.env) if request.env else None
        label = self._label(request)
        logger.info("stream   %s inputs=%s", label, list(inputs))

        # Compiled / inline: always a single final result.
        if request.source_type in (_FRAGMENT, _INLINE):
            try:
                outputs_raw, stdout = self._dispatch(request, inputs, extra_env)
            except LookupError as exc:
                context.abort(grpc.StatusCode.NOT_FOUND, str(exc))
                return
            except ValueError as exc:
                context.abort(grpc.StatusCode.INVALID_ARGUMENT, str(exc))
                return
            except Abort as exc:
                context.set_details(f"ABORTED:{exc}")
                context.set_code(grpc.StatusCode.ABORTED)
                return
            except Exception as exc:
                context.abort(grpc.StatusCode.INTERNAL, str(exc))
                return
            outputs, cache_ids, cached_uris = self._convert_selective(outputs_raw, request)
            yield pb.ExecutionOutput(
                outputs=outputs, is_final=True,
                cache_ids=cache_ids, cached_uris=cached_uris, stdout=stdout,
            )
            return

        # REFERENCE: executor may yield intermediate messages (e.g. Python generators).
        try:
            for outputs_raw, stdout, is_final in self._executor.stream_file(
                request.uri, inputs, extra_env
            ):
                if is_final:
                    outputs, cache_ids, cached_uris = self._convert_selective(outputs_raw, request)
                    logger.info("return   %s → %s", label, list(outputs_raw))
                    yield pb.ExecutionOutput(
                        outputs=outputs, is_final=True,
                        cache_ids=cache_ids, cached_uris=cached_uris, stdout=stdout,
                    )
                else:
                    outputs, cache_ids, _ = self._convert_selective(outputs_raw, None)
                    logger.info("yield    %s → %s", label, list(outputs_raw))
                    yield pb.ExecutionOutput(outputs=outputs, is_final=False, stdout=stdout)
        except LookupError as exc:
            context.abort(grpc.StatusCode.NOT_FOUND, str(exc))
        except Abort as exc:
            logger.info("stream   %s → aborted: %s", label, exc)
            context.set_details(f"ABORTED:{exc}")
            context.set_code(grpc.StatusCode.ABORTED)
        except Exception as exc:
            logger.warning("stream   %s → error: %s", label, exc)
            context.abort(grpc.StatusCode.INTERNAL, str(exc))

    # ------------------------------------------------------------------
    # Terminate
    # ------------------------------------------------------------------

    def Terminate(self, request: pb.TaskId, context: grpc.ServicerContext) -> pb.Ack:
        return pb.Ack(ok=False, message="task cancellation not implemented")

    # ------------------------------------------------------------------
    # Helpers
    # ------------------------------------------------------------------

    def _dispatch(
        self,
        request: pb.ExecutionRequest,
        inputs: dict[str, Any],
        extra_env: dict[str, str] | None,
    ) -> tuple[dict[str, Any], str]:
        """Route to executor.run_compiled / run_inline / run_file.

        Raises:
        - ``LookupError``  — code_id or URI not found
        - ``ValueError``   — invalid inline code
        - ``Abort``        — operation signalled abort
        - any other ``Exception`` — execution error
        """
        if request.source_type == _FRAGMENT:
            compiled = self._code_registry.get(request.uri)
            if compiled is None:
                raise LookupError(f"code_id not registered: {request.uri!r}")
            return self._executor.run_compiled(compiled, inputs, extra_env)

        if request.source_type == _INLINE:
            return self._executor.run_inline(request.uri, inputs, extra_env)

        # REFERENCE
        return self._executor.run_file(request.uri, inputs, extra_env)

    def _resolve_inputs(
        self,
        request: pb.ExecutionRequest,
        context: grpc.ServicerContext,
    ) -> dict[str, Any] | None:
        kwargs: dict[str, Any] = {}
        for name, proto_val in request.inputs.items():
            if proto_val.WhichOneof("kind") == "cache_ref":
                ref = proto_val.cache_ref
                cached = self._named_cache.get(ref) if "/" in ref else self._cache.get(ref)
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

    def _convert_selective(
        self,
        result: dict[str, Any],
        request: pb.ExecutionRequest | None,
    ) -> tuple[dict[str, pb.Value], dict[str, str], dict[str, str]]:
        if not result:
            return {}, {}, {}

        cache_output_names: set[str] = set()
        value_ttl = 0
        session_id = model_name = op_name = ""
        if request is not None and request.cache_outputs and request.value_ttl_seconds > 0:
            cache_output_names = set(request.cache_outputs)
            value_ttl = request.value_ttl_seconds
            session_id, model_name, op_name = self._split_uri(request.uri)

        outputs: dict[str, pb.Value] = {}
        cache_ids: dict[str, str] = {}
        cached_uris: dict[str, str] = {}

        for key, val in result.items():
            if key in cache_output_names:
                uri = self._named_cache.next_uri(session_id, model_name, op_name)
                self._named_cache.store(uri, val, value_ttl)
                outputs[key] = pb.Value(cache_ref=uri)
                cached_uris[key] = uri
            else:
                outputs[key] = to_proto(val)
                cache_ids[key] = self._cache.store(val)

        return outputs, cache_ids, cached_uris

    @staticmethod
    def _split_uri(uri: str) -> tuple[str, str, str]:
        """Split ``{session_id}/{model}/{operation}`` into parts."""
        parts = uri.split("/", 2)
        if len(parts) == 3:
            return parts[0], parts[1], parts[2]
        return uri, "unknown", "unknown"

    @staticmethod
    def _label(request: pb.ExecutionRequest) -> str:
        if request.source_type == _INLINE:
            return f"inline:{hash(request.uri) & 0xFFFF:04x}"
        return request.uri[:40]


def serve(
    executor: Executor,
    port: int = 50051,
    session_ttl: int = _DEFAULT_SESSION_TTL,
) -> None:
    """Start the gRPC server for ``executor`` and block until interrupted."""
    logging.basicConfig(
        level=logging.DEBUG,
        format="%(asctime)s %(levelname)-5s %(name)s  %(message)s",
        datefmt="%H:%M:%S",
    )
    servicer = _ExecutorServicer(executor, session_ttl=session_ttl)
    server = grpc.server(futures.ThreadPoolExecutor(max_workers=10))
    rpc.add_ExecutorServicer_to_server(servicer, server)
    address = f"[::]:{port}"
    server.add_insecure_port(address)
    server.start()
    logger.info(
        "asdf-backend listening on %s  schemes=%s",
        address,
        executor.schemes,
    )
    server.wait_for_termination()
