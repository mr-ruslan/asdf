"""Compile and execute inline ASDF code blocks."""

from __future__ import annotations

import ast
import contextlib
import inspect
import io
import re
import sys
import types
from typing import TYPE_CHECKING, Any

if TYPE_CHECKING:
    from collections.abc import Callable

from ..exceptions import Abort


def compile_inline(code: str) -> "Callable[[dict[str, Any]], tuple[Any, str]]":
    """Compile an inline code block once and return a reusable callable.

    The returned callable takes a ``kwargs`` dict and returns ``(result, stdout)``,
    identical to :func:`exec_inline`.  Because the compiled ``__fn__`` object is
    retained, attributes set on it (e.g. ``__fn__.count``) persist across calls.

    Raises
    ------
    ValueError:
        If the code block is empty, the signature cannot be parsed, or the body
        has a syntax error.
    """
    lines = [ln for ln in code.splitlines() if ln.strip()]
    if not lines:
        raise ValueError("inline code block is empty")

    sig_line = lines[0].strip()
    body_lines = lines[1:]

    arg_names = _parse_signature(sig_line)

    body_src = "\n".join(body_lines) if body_lines else "    pass"
    indented = _reindent(body_src, 4)
    params = ", ".join(arg_names)
    func_src = f"def __fn__({params}):\n{indented}\n"

    asdf_stub = types.ModuleType("asdf")
    asdf_stub.Abort = Abort  # type: ignore[attr-defined]

    safe_globals: dict[str, Any] = {
        "__builtins__": __builtins__,
        "Abort": Abort,
        "asdf": asdf_stub,
    }

    try:
        compiled = compile(func_src, "<inline>", "exec")
        exec(compiled, safe_globals)  # noqa: S102
    except SyntaxError as exc:
        raise ValueError(f"syntax error in inline code: {exc}") from exc

    fn = safe_globals["__fn__"]

    def _call(kwargs: dict[str, Any]) -> tuple[Any, str]:
        buf = io.StringIO()
        call_kwargs = {k: v for k, v in kwargs.items() if k in arg_names}
        with contextlib.redirect_stdout(buf), contextlib.redirect_stderr(buf):
            result = fn(**call_kwargs)
        return result, buf.getvalue()

    return _call


def exec_inline(
    code: str,
    kwargs: dict[str, Any],
) -> tuple[Any, str]:
    """Compile and run an inline code block.

    Parameters
    ----------
    code:
        Raw inline code string. The first non-empty line must be the
        argument-tuple signature, e.g. ``(temperature,)`` or ``()``.
        The remaining lines form the function body.
    kwargs:
        Resolved input values keyed by argument name. Extra keys that
        don't appear in the signature are silently ignored.

    Returns
    -------
    result:
        Return value of the inline function (``None`` if the function
        has no return statement).
    stdout:
        Everything written to ``sys.stdout`` (and ``sys.stderr``) during
        execution as a single string.

    Raises
    ------
    Abort:
        Re-raised transparently so the caller can distinguish it from
        unexpected errors.
    ValueError:
        If the code block is empty or the signature line cannot be parsed.
    """
    lines = [ln for ln in code.splitlines() if ln.strip()]
    if not lines:
        raise ValueError("inline code block is empty")

    # --- Parse signature line ---
    sig_line = lines[0].strip()
    body_lines = lines[1:]

    arg_names = _parse_signature(sig_line)

    # --- Build function source ---
    body_src = "\n".join(body_lines) if body_lines else "    pass"
    # Ensure body is indented by exactly 4 spaces.
    indented = _reindent(body_src, 4)
    params = ", ".join(arg_names)
    func_src = f"def __fn__({params}):\n{indented}\n"

    # --- Build safe execution environment ---
    # Inject a minimal 'asdf' stub module so `from asdf import Abort` works.
    asdf_stub = types.ModuleType("asdf")
    asdf_stub.Abort = Abort  # type: ignore[attr-defined]

    safe_globals: dict[str, Any] = {
        "__builtins__": __builtins__,
        "Abort": Abort,
        "asdf": asdf_stub,
    }

    # Compile + define the function.
    try:
        compiled = compile(func_src, "<inline>", "exec")
        exec(compiled, safe_globals)  # noqa: S102
    except SyntaxError as exc:
        raise ValueError(f"syntax error in inline code: {exc}") from exc

    fn = safe_globals["__fn__"]

    # --- Capture stdout/stderr ---
    buf = io.StringIO()
    call_kwargs = {k: v for k, v in kwargs.items() if k in arg_names}

    with contextlib.redirect_stdout(buf), contextlib.redirect_stderr(buf):
        # Let Abort propagate; catch everything else for error reporting.
        result = fn(**call_kwargs)

    return result, buf.getvalue()


# ---------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------


def _parse_signature(sig_line: str) -> list[str]:
    """Extract argument names from a signature line like ``(a, b,)`` or ``()``."""
    sig_line = sig_line.strip()

    # Must look like a tuple: starts with '(' and ends with ')'
    if not (sig_line.startswith("(") and sig_line.endswith(")")):
        raise ValueError(
            f"first line of inline code must be an argument tuple, got: {sig_line!r}"
        )

    inner = sig_line[1:-1].strip()
    if not inner:
        return []  # no-arg function

    # Use ast to safely parse the list of identifiers.
    try:
        tree = ast.parse(f"__sig__ = ({inner},)", mode="eval")
        tup = tree.body  # type: ignore[attr-defined]
        if isinstance(tup, ast.Tuple):
            names = []
            for elt in tup.elts:
                if not isinstance(elt, ast.Name):
                    raise ValueError(f"signature element is not a plain name: {ast.dump(elt)}")
                names.append(elt.id)
            return names
    except SyntaxError:
        pass

    # Fallback: simple comma-split (handles trailing commas too).
    return [n.strip().rstrip(",").strip() for n in inner.split(",") if n.strip().rstrip(",").strip()]


def _reindent(src: str, spaces: int) -> str:
    """Re-indent ``src`` to ``spaces`` leading spaces, preserving relative indentation."""
    prefix = " " * spaces
    lines = src.splitlines()
    min_indent = min(
        (len(l) - len(l.lstrip()) for l in lines if l.strip()),
        default=0,
    )
    result_lines = []
    for line in lines:
        if not line.strip():
            result_lines.append("")
        else:
            result_lines.append(prefix + line[min_indent:])
    return "\n".join(result_lines) if result_lines else prefix + "pass"
