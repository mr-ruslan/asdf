"""Abstract Executor interface.

Each language backend implements this to plug into the generic gRPC servicer.
"""

from __future__ import annotations

from abc import ABC, abstractmethod
from typing import Any, Iterator


class Executor(ABC):
    """Language-specific execution engine.

    The gRPC servicer (``server.py``) calls these methods; it owns all session,
    cache, and value-conversion logic.  Executor implementations only need to
    know how to compile, store, and run code in their target environment.

    All methods raise:
    - ``Abort``       — operation signalled a non-fatal abort (planner seeks alternative)
    - ``LookupError`` — URI / fragment not found (servicer maps → NOT_FOUND)
    - ``ValueError``  — invalid code (servicer maps → INVALID_ARGUMENT)
    - any other ``Exception`` → servicer returns a failure result
    """

    @property
    @abstractmethod
    def schemes(self) -> list[str]:
        """URI schemes handled by this executor (e.g. ``["python", "py"]``)."""
        ...

    @property
    @abstractmethod
    def runtime_version(self) -> str:
        """Human-readable runtime version string (e.g. ``"3.11.2"``)."""
        ...

    @abstractmethod
    def compile_code(self, code: str) -> Any:
        """Parse / compile an inline code block for repeated execution.

        The returned object is opaque to the servicer; it is passed back
        to ``run_compiled`` on each invocation.

        Raises ``ValueError`` on empty or syntactically invalid code.
        """
        ...

    @abstractmethod
    def run_compiled(
        self,
        compiled: Any,
        inputs: dict[str, Any],
        extra_env: dict[str, str] | None,
    ) -> tuple[dict[str, Any], str]:
        """Execute a compiled fragment.

        Parameters
        ----------
        compiled:
            Object returned by a previous ``compile_code`` call.
        inputs:
            Resolved input values keyed by name (Python objects, not proto).
        extra_env:
            Extra environment variables from ``ExecutionRequest.env``
            (relevant for subprocess-based executors; Python executor ignores it).

        Returns
        -------
        outputs:
            Named output values (Python objects).
        stdout:
            Text written to stdout / stderr during execution.

        Raises
        ------
        Abort:
            Script / function signalled a non-fatal abort.
        RuntimeError:
            Any other execution failure.
        """
        ...

    def run_inline(
        self,
        code: str,
        inputs: dict[str, Any],
        extra_env: dict[str, str] | None,
    ) -> tuple[dict[str, Any], str]:
        """Execute inline code without prior compilation.

        Default: compile then run.  Override for executors that have a cheaper
        one-shot path.
        """
        return self.run_compiled(self.compile_code(code), inputs, extra_env)

    @abstractmethod
    def run_file(
        self,
        uri: str,
        inputs: dict[str, Any],
        extra_env: dict[str, str] | None,
    ) -> tuple[dict[str, Any], str]:
        """Execute a file / URI reference.

        Raises ``LookupError`` if the URI cannot be resolved.
        """
        ...

    def stream_file(
        self,
        uri: str,
        inputs: dict[str, Any],
        extra_env: dict[str, str] | None,
    ) -> Iterator[tuple[dict[str, Any], str, bool]]:
        """Stream a file / URI reference.

        Yields ``(outputs, stdout, is_final)`` tuples.  The last message always
        has ``is_final=True``.

        Default implementation: single final yield from ``run_file``.
        Override (e.g. ``PythonExecutor``) to support generator functions that
        produce intermediate ``is_final=False`` messages.
        """
        outputs, stdout = self.run_file(uri, inputs, extra_env)
        yield outputs, stdout, True
