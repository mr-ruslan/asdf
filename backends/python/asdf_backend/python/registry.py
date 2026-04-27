"""Function registry for the Python backend.

Use the ``@function`` decorator to register a Python callable so ASDF can
invoke it by name.  Both plain functions and generator functions (``yield``)
are supported.

Example::

    from asdf_python_backend import function

    @function
    def add(a: int, b: int) -> int:
        return a + b

    @function(name="count")
    def count_up(n: int):
        for i in range(n):
            yield i        # each yield → ExecutionOutput(is_final=False)
        return n           # return → ExecutionOutput(is_final=True)
"""

from __future__ import annotations

from typing import Any, Callable

_registry: dict[str, Callable[..., Any]] = {}


def function(
    func: Callable[..., Any] | None = None,
    *,
    name: str | None = None,
) -> Any:
    """Register a callable as an ASDF backend function.

    Can be used as a bare decorator (``@function``) or with a keyword name
    override (``@function(name="alias")``).
    """

    def decorator(f: Callable[..., Any]) -> Callable[..., Any]:
        fn_name = name if name is not None else f.__name__
        _registry[fn_name] = f
        return f

    if func is not None:
        # Used as @function without parentheses.
        return decorator(func)
    return decorator


def get_function(name: str) -> Callable[..., Any] | None:
    """Look up a registered function by name.  Returns ``None`` if unknown."""
    return _registry.get(name)


def registered_names() -> list[str]:
    """Return the names of all registered functions."""
    return list(_registry.keys())
