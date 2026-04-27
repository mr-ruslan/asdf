"""Bash script execution with a safe, unprivileged environment.

Inline code convention
----------------------
The **first non-empty line** of an inline bash block must be the argument-tuple
signature using the same parenthesised format as the Python backend:

    (ARG1, ARG2)

Each name in the signature is exported as an environment variable (with exactly
that casing) before the script body runs.  The names are matched against the
operation's ``in: [...]`` inputs **case-insensitively**, so ``(LOCAL_PATH)``
will receive the value of a stream named ``local_path``.

Output convention
-----------------
- If the script writes a **JSON object** to stdout, every key becomes a named
  output value.
- Otherwise the entire stdout (stripped) is returned as ``{"result": stdout}``.
- Empty stdout produces no outputs.

Abort convention
----------------
Scripts can signal a non-fatal abort — causing the planner to seek an
alternative path — by calling the injected ``asdf_abort`` function::

    asdf_abort "reason"

Internally this writes a sentinel to stderr and exits 100.

Safe environment
----------------
Each script runs in a subprocess with a stripped-down ``PATH`` and no
inherited shell state.  The server process itself must run as a non-root
user; no ``sudo`` or ``setuid`` tricks are performed here.
"""

from __future__ import annotations

import json
import os
import subprocess
import tempfile
from typing import Any

# Injected at the top of every inline/fragment script.
_PREAMBLE = """\
#!/usr/bin/env bash
set -euo pipefail

asdf_abort() {
    echo "ASDF_ABORT:${1:-aborted}" >&2
    exit 100
}

"""

# Exit code reserved for asdf_abort().
_EXIT_ABORT = 100

# Minimal safe PATH; extended by ExecutionRequest.env if needed.
_SAFE_PATH = "/usr/local/bin:/usr/bin:/bin"

# Sentinel prefix written to stderr by asdf_abort().
_ABORT_PREFIX = "ASDF_ABORT:"


# ---------------------------------------------------------------------------
# Signature parsing
# ---------------------------------------------------------------------------


def parse_signature(first_line: str) -> list[str]:
    """Parse ``(ARG1, ARG2)`` → ``["ARG1", "ARG2"]``.

    Raises ``ValueError`` if the line is not a valid parenthesised tuple.
    """
    first_line = first_line.strip()
    if not (first_line.startswith("(") and first_line.endswith(")")):
        raise ValueError(
            f"first line of inline bash block must be an argument tuple, got: {first_line!r}"
        )
    inner = first_line[1:-1].strip()
    if not inner:
        return []
    return [n.strip().rstrip(",").strip() for n in inner.split(",") if n.strip().rstrip(",").strip()]


def parse_inline(code: str) -> tuple[list[str], str]:
    """Split inline code into ``(arg_names, body)``.

    Raises ``ValueError`` on empty input or a malformed signature line.
    """
    lines = [ln for ln in code.splitlines() if ln.strip()]
    if not lines:
        raise ValueError("empty inline bash block")
    arg_names = parse_signature(lines[0])
    body = "\n".join(lines[1:])
    return arg_names, body


# ---------------------------------------------------------------------------
# Value → bash string conversion
# ---------------------------------------------------------------------------


def value_to_str(value: Any) -> str:
    """Convert a Python value to its bash-usable string representation."""
    if value is None:
        return ""
    if isinstance(value, bool):
        return "1" if value else "0"
    if isinstance(value, (int, float)):
        return str(value)
    if isinstance(value, bytes):
        return value.decode("utf-8", errors="replace")
    if isinstance(value, (list, dict)):
        return json.dumps(value)
    return str(value)


# ---------------------------------------------------------------------------
# Input → env-var mapping
# ---------------------------------------------------------------------------


def build_env(arg_names: list[str], inputs: dict[str, Any]) -> dict[str, str]:
    """Map named inputs to env vars using the signature arg names.

    Matching is case-insensitive: signature name ``LOCAL_PATH`` will receive
    the value of input ``local_path``.
    """
    inputs_lower = {k.lower(): v for k, v in inputs.items()}
    return {
        name: value_to_str(inputs_lower[name.lower()])
        for name in arg_names
        if name.lower() in inputs_lower
    }


def build_env_all(inputs: dict[str, Any]) -> dict[str, str]:
    """For REFERENCE mode: export all inputs as uppercase env vars."""
    return {k.upper(): value_to_str(v) for k, v in inputs.items()}


# ---------------------------------------------------------------------------
# Output parsing
# ---------------------------------------------------------------------------


def parse_outputs(stdout: str) -> dict[str, Any]:
    """Parse bash stdout into named output values.

    If stdout is a JSON object it is returned as-is; otherwise the stripped
    text is returned as ``{"result": text}``.  Empty stdout yields ``{}``.
    """
    stripped = stdout.strip()
    if not stripped:
        return {}
    if stripped.startswith("{"):
        try:
            parsed = json.loads(stripped)
            if isinstance(parsed, dict):
                return parsed
        except json.JSONDecodeError:
            pass
    return {"result": stripped}


# ---------------------------------------------------------------------------
# Script execution
# ---------------------------------------------------------------------------


def _safe_env(extra: dict[str, str] | None = None) -> dict[str, str]:
    env = {
        "PATH": _SAFE_PATH,
        "HOME": os.environ.get("HOME", "/tmp"),
        "TMPDIR": "/tmp",
        "LANG": "en_US.UTF-8",
        "LC_ALL": "en_US.UTF-8",
    }
    if extra:
        env.update(extra)
    return env


def run_script(
    body: str,
    env_vars: dict[str, str],
    extra_env: dict[str, str] | None = None,
    timeout: int = 60,
) -> tuple[dict[str, Any], str, bool]:
    """Run a bash script body with the given env vars.

    The preamble (``set -euo pipefail`` + ``asdf_abort`` helper) is prepended
    automatically.

    Returns ``(outputs, combined_stdout_stderr, aborted)``.
    Raises ``RuntimeError`` on non-zero / non-abort exit.
    """
    env = _safe_env(extra_env)
    env.update(env_vars)

    script = _PREAMBLE + body

    with tempfile.NamedTemporaryFile(mode="w", suffix=".sh", delete=False) as f:
        f.write(script)
        tmp_path = f.name

    try:
        os.chmod(tmp_path, 0o700)
        proc = subprocess.run(
            ["bash", tmp_path],
            capture_output=True,
            text=True,
            env=env,
            timeout=timeout,
        )
    finally:
        os.unlink(tmp_path)

    combined = proc.stdout + (proc.stderr if proc.stderr else "")

    if proc.returncode == _EXIT_ABORT:
        reason = "aborted"
        for line in proc.stderr.splitlines():
            if line.startswith(_ABORT_PREFIX):
                reason = line[len(_ABORT_PREFIX):]
        return {}, combined, True

    if proc.returncode != 0:
        raise RuntimeError(f"exit {proc.returncode}: {combined.strip()}")

    return parse_outputs(proc.stdout), combined, False


def run_file(
    path: str,
    inputs: dict[str, Any],
    extra_env: dict[str, str] | None = None,
    timeout: int = 60,
) -> tuple[dict[str, Any], str, bool]:
    """Run an external bash script file.

    All inputs are exported as uppercase env vars.
    Returns ``(outputs, combined_stdout_stderr, aborted)``.
    Raises ``RuntimeError`` on non-zero / non-abort exit.
    """
    env = _safe_env(extra_env)
    env.update(build_env_all(inputs))

    proc = subprocess.run(
        ["bash", path],
        capture_output=True,
        text=True,
        env=env,
        timeout=timeout,
    )

    combined = proc.stdout + (proc.stderr if proc.stderr else "")

    if proc.returncode == _EXIT_ABORT:
        reason = "aborted"
        for line in proc.stderr.splitlines():
            if line.startswith(_ABORT_PREFIX):
                reason = line[len(_ABORT_PREFIX):]
        return {}, combined, True

    if proc.returncode != 0:
        raise RuntimeError(f"exit {proc.returncode}: {combined.strip()}")

    return parse_outputs(proc.stdout), combined, False
