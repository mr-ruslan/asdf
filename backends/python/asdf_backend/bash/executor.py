"""Bash executor — runs bash scripts in a safe, unprivileged subprocess."""

from __future__ import annotations

import argparse
import os
import re
import subprocess
from typing import Any

from ..exceptions import Abort
from ..executor import Executor
from .runner import build_env, build_env_all, parse_inline, run_file, run_script


def _bash_version() -> str:
    try:
        result = subprocess.run(
            ["bash", "--version"], capture_output=True, text=True, timeout=5
        )
        m = re.search(r"version (\d+\.\d+\.\d+)", result.stdout)
        return m.group(1) if m else "unknown"
    except Exception:
        return "unknown"


class BashExecutor(Executor):
    """Executes bash inline blocks and script files.

    Inline / fragment inputs are passed as environment variables using the
    names from the signature line.  Reference scripts receive all inputs as
    uppercase env vars.

    ``extra_env`` (from ``ExecutionRequest.env``) is merged into the subprocess
    environment after the safe baseline but before the input vars, so callers
    can inject credentials or configuration without touching the script source.
    """

    @property
    def schemes(self) -> list[str]:
        return ["bash", "sh"]

    @property
    def runtime_version(self) -> str:
        return _bash_version()

    def compile_code(self, code: str) -> Any:
        """Parse an inline bash block into ``(arg_names, body)`` for reuse.

        Raises ``ValueError`` on empty code or a malformed signature line.
        """
        return parse_inline(code)  # → (list[str], str)

    def run_compiled(
        self,
        compiled: Any,
        inputs: dict[str, Any],
        extra_env: dict[str, str] | None,
    ) -> tuple[dict[str, Any], str]:
        arg_names, body = compiled
        env_vars = build_env(arg_names, inputs)
        outputs, stdout, aborted = run_script(body, env_vars, extra_env)
        if aborted:
            raise Abort(stdout.strip())
        return outputs, stdout

    def run_file(
        self,
        uri: str,
        inputs: dict[str, Any],
        extra_env: dict[str, str] | None,
    ) -> tuple[dict[str, Any], str]:
        """Execute an external bash script file.

        Inputs are exported as uppercase env vars (``$LOCAL_PATH``, etc.).
        Raises ``LookupError`` if the file does not exist.
        """
        if not os.path.isfile(uri):
            raise LookupError(f"script not found: {uri!r}")
        outputs, stdout, aborted = run_file(uri, inputs, extra_env)
        if aborted:
            raise Abort(stdout.strip())
        return outputs, stdout


def main() -> None:
    """Entry point: ``asdf-bash-backend``."""
    from ..server import serve

    parser = argparse.ArgumentParser(description="ASDF Bash execution backend")
    parser.add_argument(
        "--port", type=int, default=50052, help="gRPC listen port (default: 50052)"
    )
    args = parser.parse_args()
    serve(BashExecutor(), port=args.port)


if __name__ == "__main__":
    main()
