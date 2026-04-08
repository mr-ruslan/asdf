"""ASDF Python execution backend.

Usage::

    from asdf_python_backend import function, serve

    @function
    def add(a: int, b: int) -> int:
        return a + b

    @function
    def count_up(n: int):
        for i in range(n):
            yield i          # ASDF receives ExecutionOutput(is_final=False)
        return n             # ASDF receives ExecutionOutput(is_final=True)

    if __name__ == "__main__":
        serve(port=50051)
"""

from .exceptions import Abort
from .registry import function, registered_names
from .server import serve

__all__ = ["Abort", "function", "registered_names", "serve"]
