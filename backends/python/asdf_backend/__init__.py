"""ASDF execution backend — Python and Bash executors over gRPC.

Quick start::

    # Python backend (port 50051)
    asdf-python-backend [--port PORT]

    # Bash backend (port 50052)
    asdf-bash-backend [--port PORT]

Embed a registered Python function::

    from asdf_backend import function

    @function
    def add(a: int, b: int) -> int:
        return a + b
"""

from .exceptions import Abort
from .python.registry import function, registered_names

__all__ = ["Abort", "function", "registered_names"]
