# ASDF -- Active-knowledge Status-driven Data Flow

A runtime system that combines reactive dataflow graphs with goal-oriented planning. Describe data domains declaratively, set goals on system state, and let the runtime automatically select and execute algorithms to satisfy those goals in real time.

## Quick Start

```bash
# Build
cargo build --workspace

# Run with a model file (starts REPL + web UI)
cargo run -p asdf-cli -- examples/02_simple_monitor.asdf

# Open the web UI
# → http://127.0.0.1:7070
```

## Python Backend

Operations with `code: python @ {:...:}` require the Python backend running alongside the CLI.

### Install

```bash
cd backends/python
pip install -e .
```

### Run

```bash
python3 -m asdf_python_backend          # default port 50051
python3 -m asdf_python_backend --port 50052  # custom port
```

### Connect to ASDF

Add a `[[backends]]` entry to `asdf.toml`:

```toml
[server]
host = "127.0.0.1"
port = 7070

[log]
level = "info"

[[backends]]
url = "http://localhost:50051"
```

Then restart the CLI — it will register the Python backend automatically on startup.

### Regenerating Protobuf Stubs

After editing `proto/executor.proto`, regenerate the Python stubs:

```bash
python3 -m grpc_tools.protoc \
  -I proto \
  --python_out=backends/python/asdf_python_backend/proto \
  --grpc_python_out=backends/python/asdf_python_backend/proto \
  proto/executor.proto
```

Then fix the generated import in `executor_pb2_grpc.py` (protoc emits absolute imports):

```python
# Change:
import executor_pb2 as executor__pb2
# To:
from . import executor_pb2 as executor__pb2
```

The Rust side regenerates automatically via `tonic_build` in `asdf-executor/build.rs`.

## Writing Operations

Inline Python operations use a leading tuple signature on the first non-empty line:

```asdf
operation poll_temperature {
    out: [raw_temperature]
    code: python @ {:
        ()                               # no arguments
        import random
        return round(random.uniform(18.0, 35.0), 1)
    :}
}

operation compute {
    in: [a, b]
    out: [result]
    code: python @ {:
        (a, b)                           # argument names must match declared inputs
        return a + b
    :}
}
```

To signal that an operation cannot complete its goal (triggers `on_failure` effects and planner re-planning):

```python
from asdf import Abort
raise Abort("sensor offline")
```

Declare `on_failure` effects on the operation to update statuses when it aborts:

```asdf
operation restart_sensor {
    effects: { sensor_online -> false }
    on_failure: { sensor_online -> false }
    code: python @ {:
        ()
        from asdf import Abort
        raise Abort("unreachable")
    :}
}
```

See [`backends/python/PYTHON.md`](backends/python/PYTHON.md) for the full Python backend reference.

## Web UI

When the CLI starts, it launches an embedded HTTP/WebSocket API server. Open `http://127.0.0.1:7070` in your browser.

### Graph Views

Two graph modes (toggle bottom-left of sidebar):

**Dataflow mode** (default):
- Blue pill nodes = streams (click to inspect type, expression, live value)
- Amber rectangle nodes = operations (hover to see inputs → outputs, conditions, effects)
- Green ellipse nodes = statuses (same graph, alongside streams)
- Purple pill nodes = per-operation stdout capture (click to view that op's output log)
- Solid grey arrows = stream I/O edges (operation reads/writes)
- Solid green arrows = effect edges (operation → status)
- Dashed blue arrows = reactive derivation (stream → derived stream, from `expr`)
- Dashed purple arrows = stdout connection (operation → `_output` node)

**Effects mode**:
- Shows only statuses and operations
- Dashed blue = condition edges, solid green = effect edges
- Violated status nodes turn red

### Panels

| Panel | Description |
|---|---|
| **Statuses** (right) | Live status values; click pencil to edit |
| **Streams** (right) | Live stream values; click pencil to inject |
| **Goals** (floating, draggable) | Goal constraints with ✓/✗ satisfaction indicator |
| **Processes** (floating) | Running processes with live phase badge: `Idle`, `Running(op)`, `Waiting(cond)`, `Sleeping` |
| **Tasks** (floating) | Task definitions |
| **Output** (floating, appears on first stdout) | Combined stdout log; click an `_output` node to filter by operation; "all" button shows combined |
| **Stream detail** (floating, appears on stream click) | Name, type, expression, live value |

### REPL Commands

```
/help                       show all commands
/models                     list models and running status
/start <model> [task]       activate a task
/stop  <model>              stop a running model
/get   <model> <key>        read a status or stream value
/set   <model> <key> <val>  write a status value
/goal  <model> <goal>       show goal + satisfaction
/task  <model> <task>       show task definition
/quit                       exit
```

### Configuration

`./asdf.toml` (or `~/.config/asdf/config.toml`):

```toml
[server]
host = "127.0.0.1"
port = 7070

[log]
level = "info"              # trace | debug | info | warn | error
web_file = "logs/web.log"   # optional: HTTP/WS access log (also in main log)
model_file = "logs/model.log" # optional: operation/status/process events (also in main log)
# gRPC (tonic) and all other logs go to main log (console) only.

[[backends]]
url = "http://localhost:50051"   # Python backend (or any gRPC executor)

# Add more backends as needed:
# [[backends]]
# url = "http://localhost:50052"
```

CLI flags `--host` and `--port` override the config file.

## API Reference

```
GET  /api/models                         list all models + running status
GET  /api/models/:name                   model structure (streams, ops, statuses, goals)
GET  /api/models/:name/state             live state snapshot
POST /api/models/:name/start             {"task": "taskname"}
POST /api/models/:name/stop              {}
POST /api/models/:name/statuses/:key     {"value": "true"}
POST /api/models/:name/streams/:key      {"value": 42}
GET  /ws/:name                           WebSocket — pushes snapshot on every state change
```

WebSocket snapshot shape:

```json
{
  "model": "temperature_monitor",
  "statuses": { "monitor_running": { "value": "true", "ty": "Bool" } },
  "streams":  { "temperature": 23.5 },
  "processes": { "poller": "Running(poll_temperature)" },
  "output_log": ["[poll_temperature] Temperature: 23.5°C"],
  "per_op_output": { "poll_temperature": ["Temperature: 23.5°C"] }
}
```

See [`docs/API.md`](docs/API.md) for the full reference.

## Documentation

- **[PROJECT.md](docs/PROJECT.md)** — System design, core concepts, architecture
- **[STACK.md](docs/STACK.md)** — Technology choices, project structure
- **[GRAMMAR.md](docs/GRAMMAR.md)** — ASDF-Lang DSL grammar specification
- **[API.md](docs/API.md)** — HTTP/WebSocket API reference
- **[PYTHON.md](backends/python/PYTHON.md)** — Python backend: inline code, Abort, on_failure

## Project Structure

```
asdf-core/        Model graph, streams, statuses, operations, process runtime
asdf-parser/      PEG grammar (pest) and AST
asdf-planner/     GOAP/A* planner + plugin system
asdf-executor/    gRPC backend client + ExecutorInterface trait
asdf-api/         HTTP/WebSocket API server (axum) + embedded web UI
asdf-cli/         CLI entry point: REPL, config, backend registration
proto/            Protocol Buffer definitions (executor.proto)
frontend/         Single-file web UI (index.html, embedded in asdf-api)
backends/python/  Python execution backend
docs/             Design documents
examples/         Example .asdf model files
```

## Build & Test

```bash
cargo build --workspace
cargo test --workspace
cargo clippy -- -D warnings
cargo fmt --check
```

## License

MIT
