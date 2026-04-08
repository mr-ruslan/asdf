# ASDF -- Active-knowledge Status-driven Data Flow

A runtime system that combines reactive dataflow graphs with goal-oriented planning. Describe data domains declaratively, set goals on system state, and let the runtime automatically select and execute algorithms to satisfy those goals in real time.

## Quick Start

```bash
# Build
cargo build --workspace

# Run with a model file (starts REPL + web UI)
cargo run -p asdf-cli -- examples/03_adaptive_monitor.asdf --task doctor

# Run without REPL (server only, exits on Ctrl-C)
cargo run -p asdf-cli -- examples/03_adaptive_monitor.asdf --task doctor --no-repl

# Open the web UI
# → http://127.0.0.1:7070
```

### Web UI

When the CLI starts, it launches an embedded HTTP/WebSocket API server. Open `http://127.0.0.1:7070` in your browser to:

- **Inspect the model graph** — moveable Cytoscape.js canvas with two view modes:
  - **Dataflow** — stream nodes (blue) and operation nodes (amber) connected by I/O edges
  - **Effects** — status nodes (green) and operation nodes connected by condition/effect edges
- **Monitor live values** — status and stream values update in real time via WebSocket
- **Edit values** — click the pencil icon next to any status or stream to inject a new value
- **Manage model lifecycle** — start/stop tasks from the toolbar
- **Floating panels** — draggable panels for Goals (with satisfaction indicator), Processes, and Tasks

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

Create `./asdf.toml` (or `~/.config/asdf/config.toml`):

```toml
[server]
host = "127.0.0.1"
port = 7070

[log]
level = "info"
```

CLI flags `--host` and `--port` override the config file.

## Documentation

Detailed design documents live in [`docs/`](docs/):

- **[PROJECT.md](docs/PROJECT.md)** — System design, core concepts, architecture, execution flow
- **[STACK.md](docs/STACK.md)** — Technology choices, component stack, protocol definitions, project structure
- **[GRAMMAR.md](docs/GRAMMAR.md)** — ASDF-Lang DSL grammar specification with EBNF
- **[API.md](docs/API.md)** — Full HTTP/WebSocket API reference

## Project Structure

```
asdf-core/        Model graph, streams, statuses, operations
asdf-parser/      PEG grammar (pest) and AST
asdf-planner/     GOAP/A* planner + plugin system
asdf-executor/    gRPC backend protocol (tonic)
asdf-api/         HTTP/WebSocket API server (axum) + embedded web UI
asdf-cli/         CLI entry point: REPL, config, startup
proto/            Protocol Buffer definitions
frontend/         Single-file web UI (index.html, embedded in asdf-api)
docs/             Design documents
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
