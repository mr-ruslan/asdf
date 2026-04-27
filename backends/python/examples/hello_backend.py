"""Example: demonstrates both plain functions and generator functions.

Run with:
    python examples/hello_backend.py [--port 50051]

Then from another terminal use grpcurl or a test script to call the functions.
"""

import sys
import os

# Allow running from the backends/python/ directory without installation.
sys.path.insert(0, os.path.join(os.path.dirname(__file__), ".."))

from asdf_backend import function
from asdf_backend.python.executor import PythonExecutor
from asdf_backend.server import serve as _serve

def serve(port: int = 50051) -> None:
    _serve(PythonExecutor(), port=port)


# ---------------------------------------------------------------------------
# Plain functions (Execute / StreamExecute with single final message)
# ---------------------------------------------------------------------------


@function
def add(a: int, b: int) -> int:
    """Return the sum of two integers."""
    return a + b


@function
def greet(name: str) -> dict:
    """Return a greeting record."""
    return {"message": f"Hello, {name}!", "length": len(name)}


@function
def echo_bytes(data: bytes) -> bytes:
    """Round-trip bytes unchanged."""
    return data


# ---------------------------------------------------------------------------
# Generator functions (StreamExecute with intermediate yield messages)
# ---------------------------------------------------------------------------


@function
def count_up(n: int):
    """Yield 0..n-1 then return n as the final value.

    Each yielded integer produces an ExecutionOutput(is_final=False).
    The return value produces ExecutionOutput(is_final=True).
    """
    for i in range(n):
        yield i  # → ExecutionOutput(outputs={"result": i}, is_final=False)
    return n  # → ExecutionOutput(outputs={"result": n}, is_final=True)


@function
def batch_process(items: list) -> None:
    """Process a list of items, yielding progress updates."""
    total = len(items)
    for idx, item in enumerate(items):
        yield {"progress": idx / total, "current": item}
    return {"processed": total}


# ---------------------------------------------------------------------------
# Custom type demo (value not in standard types → CustomValue)
# ---------------------------------------------------------------------------


class Point:
    def __init__(self, x: float, y: float) -> None:
        self.x = x
        self.y = y

    def __repr__(self) -> str:
        return f"Point({self.x}, {self.y})"


@function
def make_point(x: float, y: float):
    """Return a Point — transported as CustomValue since it is not a standard type."""
    return Point(x, y)


# ---------------------------------------------------------------------------
# Main
# ---------------------------------------------------------------------------

if __name__ == "__main__":
    import argparse

    parser = argparse.ArgumentParser()
    parser.add_argument("--port", type=int, default=50051)
    args = parser.parse_args()

    print(f"Registered functions: {['add', 'greet', 'echo_bytes', 'count_up', 'batch_process', 'make_point']}")
    serve(port=args.port)
