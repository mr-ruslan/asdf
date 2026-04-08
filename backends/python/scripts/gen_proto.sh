#!/usr/bin/env bash
# Regenerate proto stubs from the shared proto/executor.proto definition.
# Run from the backends/python/ directory.
set -euo pipefail

PROTO_DIR="$(cd "$(dirname "$0")/../../.." && pwd)/proto"
OUT_DIR="$(cd "$(dirname "$0")/.." && pwd)/asdf_python_backend/proto"

python3 -m grpc_tools.protoc \
    -I "$PROTO_DIR" \
    --python_out="$OUT_DIR" \
    --grpc_python_out="$OUT_DIR" \
    executor.proto

# grpcio-tools emits bare `import executor_pb2` which breaks when the stubs
# live inside a package.  Fix to a relative import.
sed -i 's/^import executor_pb2 as executor__pb2$/from . import executor_pb2 as executor__pb2/' \
    "$OUT_DIR/executor_pb2_grpc.py"

echo "Generated stubs in $OUT_DIR"
