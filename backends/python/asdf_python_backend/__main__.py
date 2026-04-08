"""Entry point: python -m asdf_python_backend [--port PORT]"""

from __future__ import annotations

import argparse

from .server import serve


def main() -> None:
    parser = argparse.ArgumentParser(description="ASDF Python execution backend")
    parser.add_argument(
        "--port", type=int, default=50051, help="gRPC listen port (default: 50051)"
    )
    args = parser.parse_args()
    serve(port=args.port)


if __name__ == "__main__":
    main()
