"""Python executor — runs Python functions and inline blocks."""

from __future__ import annotations

import argparse
import inspect
import sys
from typing import Any, Iterator

from ..exceptions import Abort
from ..executor import Executor
from .inline import compile_inline, exec_inline
from .registry import get_function


class PythonExecutor(Executor):
    """Executes Python inline code blocks and registered functions.

    Inline and fragment code receives inputs as keyword arguments.
    ``extra_env`` is ignored (Python functions use kwargs, not env vars).
    """

    @property
    def schemes(self) -> list[str]:
        return ["python", "py"]

    @property
    def runtime_version(self) -> str:
        v = sys.version_info
        return f"{v.major}.{v.minor}.{v.micro}"

    def compile_code(self, code: str) -> Any:
        """Compile an inline Python block into a reusable callable.

        Raises ``ValueError`` on empty or syntactically invalid code.
        """
        return compile_inline(code)

    def run_compiled(
        self,
        compiled: Any,
        inputs: dict[str, Any],
        extra_env: dict[str, str] | None,
    ) -> tuple[dict[str, Any], str]:
        """Execute a compiled inline callable.

        ``compiled`` is the ``_call(kwargs)`` closure returned by
        ``compile_inline``.  ``Abort`` propagates naturally; other
        exceptions are re-raised as ``RuntimeError``.
        """
        try:
            result, stdout = compiled(inputs)
        except Abort:
            raise
        except Exception as exc:
            raise RuntimeError(str(exc)) from exc
        return self._to_outputs(result), stdout

    def run_inline(
        self,
        code: str,
        inputs: dict[str, Any],
        extra_env: dict[str, str] | None,
    ) -> tuple[dict[str, Any], str]:
        """Compile-and-execute an inline Python block in one step."""
        try:
            result, stdout = exec_inline(code, inputs)
        except Abort:
            raise
        except Exception as exc:
            raise RuntimeError(str(exc)) from exc
        return self._to_outputs(result), stdout

    def run_file(
        self,
        uri: str,
        inputs: dict[str, Any],
        extra_env: dict[str, str] | None,
    ) -> tuple[dict[str, Any], str]:
        """Execute a registered Python function by name."""
        func = get_function(uri)
        if func is None:
            raise LookupError(f"function not found: {uri!r}")
        try:
            result = func(**inputs)
        except Abort:
            raise
        except Exception as exc:
            raise RuntimeError(str(exc)) from exc
        return self._to_outputs(result), ""

    def stream_file(
        self,
        uri: str,
        inputs: dict[str, Any],
        extra_env: dict[str, str] | None,
    ) -> Iterator[tuple[dict[str, Any], str, bool]]:
        """Stream a registered Python function, supporting generator functions.

        Generator functions yield intermediate ``is_final=False`` messages and
        a final ``is_final=True`` message from their ``return`` value.
        Plain functions produce a single ``is_final=True`` message.
        """
        func = get_function(uri)
        if func is None:
            raise LookupError(f"function not found: {uri!r}")

        try:
            if inspect.isgeneratorfunction(func):
                gen = func(**inputs)
                return_value = None
                try:
                    while True:
                        yielded = next(gen)
                        yield self._to_outputs(yielded), "", False
                except StopIteration as stop:
                    return_value = stop.value
                yield self._to_outputs(return_value), "", True
            else:
                result = func(**inputs)
                yield self._to_outputs(result), "", True
        except Abort:
            raise
        except Exception as exc:
            raise RuntimeError(str(exc)) from exc

    # ------------------------------------------------------------------

    @staticmethod
    def _to_outputs(result: Any) -> dict[str, Any]:
        if result is None:
            return {}
        if isinstance(result, dict):
            return result
        return {"result": result}


def main() -> None:
    """Entry point: ``asdf-python-backend``."""
    from ..server import serve

    parser = argparse.ArgumentParser(description="ASDF Python execution backend")
    parser.add_argument(
        "--port", type=int, default=50051, help="gRPC listen port (default: 50051)"
    )
    args = parser.parse_args()
    serve(PythonExecutor(), port=args.port)


if __name__ == "__main__":
    main()
