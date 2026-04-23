# ASDF Development Stack

Technology choices for building the ASDF runtime, with rationale.

## Core Runtime: Rust

The runtime core -- reactive engine, planner, process scheduler, and executor coordination -- is implemented in Rust.

**Why Rust:**

- **Performance without GC** -- A reactive runtime processing many stream events and running a planner with A* search needs predictable latency. Rust's zero-cost abstractions and lack of garbage collector pauses make it ideal for a long-running system where operations must respond within tight time budgets.
- **Async ecosystem (Tokio)** -- Tokio provides a work-stealing async runtime with timers, I/O drivers, and task scheduling. This maps directly to ASDF's needs: parallel process execution, timed loops, and concurrent stream propagation.
- **Type safety** -- Rust's ownership model prevents data races at compile time. With multiple processes running in parallel and sharing the model graph, this is essential.
- **Parser ecosystem** -- `pest` (PEG parser generator) allows defining the ASDF-Lang grammar in a clean `.pest` file, separate from code, with automatic parser derivation.

**Alternatives considered:**

| Language | Pros | Cons for ASDF |
|---|---|---|
| Go | Simple concurrency, fast compilation | GC pauses in reactive hot path; less expressive type system for modeling stream type hierarchy |
| TypeScript | Could share code with future UI; large ecosystem | Not fast enough for core runtime; dynamic typing risks |
| C++ | Maximum performance | Unsafe by default; slower development; worse async story |
| Java/Kotlin | Mature reactive libs (Reactor, RxJava) | JVM startup cost; GC pauses; heavy for a system tool |

## Component Stack

| Component | Technology | Role |
|---|---|---|
| **Async Runtime** | [Tokio](https://tokio.rs/) | Task scheduling, timers, I/O, work-stealing executor |
| **DSL Parser** | [pest](https://pest.rs/) | PEG grammar in `.pest` files, derives parser from grammar |
| **Graph Structure** | [petgraph](https://docs.rs/petgraph/) | Directed graph for model: nodes = streams/statuses/ops, edges = dependencies |
| **HTTP/WebSocket API** | [Axum](https://docs.rs/axum/) `ws` feature | Tokio-native web framework; REST handlers + WebSocket upgrade for real-time push |
| **gRPC (Executor)** | [tonic](https://docs.rs/tonic/) + [prost](https://docs.rs/prost/) | Backend execution protocol; language and URI backends implement this interface |
| **HTTP Client** | [reqwest](https://docs.rs/reqwest/) | Fetching remote code fragments via URI backends |
| **Serialization** | Protocol Buffers (executor), JSON (API) | Protobuf for efficient backend communication; JSON for developer-facing API |
| **Planner Core** | Custom (GOAP-inspired A*) | Domain-specific: searches operation-effect graph to satisfy status goals |
| **Plugin System** | Binary executables + IPC protocol | User-supplied plugins extend built-in planner mechanisms |
| **Configuration** | TOML | Runtime config: `[server]`, `[log.server/executor/runtime]`, `[[backends]]` |
| **Logging** | tracing + tracing-subscriber | Three-channel structured logging: server (HTTP/WS), executor (sessions/gRPC), runtime (ops/planner) |
| **CLI Arg Parsing** | [clap](https://docs.rs/clap/) v4 (derive) | `FILES...`, `--task`, `--model`, `--no-repl`, `--host`, `--port`, `--config` |
| **REPL** | [rustyline](https://docs.rs/rustyline/) v14 | Readline editing, history, `/command` dispatch |
| **Async stream utils** | [futures-util](https://docs.rs/futures-util/) | `SinkExt`/`StreamExt` for WebSocket send/receive loop |
| **Testing** | cargo test + [proptest](https://docs.rs/proptest/) | Unit tests + property-based testing for planner correctness |
| **Documentation** | [mdBook](https://rust-lang.github.io/mdBook/) | Rust ecosystem standard for project documentation |

## Web UI

The browser UI is a single self-contained HTML file (`frontend/index.html`) embedded in the `asdf-api` binary at compile time via `include_str!`. It uses CDN-hosted libraries — no build step required.

| Library | Version | Role |
|---|---|---|
| [Cytoscape.js](https://cytoscape.org/) | 3.30 | Interactive graph canvas with drag/zoom/pan |
| [cytoscape-dagre](https://github.com/cytoscape/cytoscape.js-dagre) | 2.5 | Hierarchical (DAG) auto-layout |
| [dagre](https://github.com/dagrejs/dagre) | 0.8 | Layout engine used by cytoscape-dagre |
| Inter + JetBrains Mono | — | Typography (Google Fonts CDN) |

The UI communicates with the API server over REST (initial load) and WebSocket (live updates). No framework — plain ES2022 with `async/await`.

## Code Execution Protocol

Language and URI backends communicate with the runtime over gRPC. All backends -- whether they execute local code, process inline definitions, or resolve remote URIs -- are standardized identically. The protocol is defined in `.proto` files:

```
service Executor {
    rpc Register(BackendInfo) returns (Ack);
    rpc Execute(ExecutionRequest) returns (ExecutionResult);
    rpc StreamExecute(ExecutionRequest) returns (stream ExecutionOutput);
    rpc Terminate(TaskId) returns (Ack);
}

message BackendInfo {
    repeated string schemes = 1;     // e.g., ["python", "py", "uri"]
    string version = 2;
    map<string, string> capabilities = 3;
    map<string, string> config = 4;  // backend-specific configuration
}

message ExecutionRequest {
    string backend = 1;              // backend identifier (e.g., "python", "uri")
    string uri = 2;                  // resource URI (file path, URL, etc.)
    CodeSourceType source_type = 3;  // REFERENCE, INLINE, FRAGMENT
    bytes input_data = 4;            // serialized input streams
    map<string, string> env = 5;     // environment variables
    map<string, string> config = 6;  // backend-specific configuration
}

enum CodeSourceType {
    REFERENCE = 0;
    INLINE = 1;
    FRAGMENT = 2;
}

message ExecutionResult {
    bool success = 1;
    bytes output_data = 2;           // serialized output streams
    map<string, string> effects = 3; // status changes: key=status, value=new_value
    string error = 4;
}
```

- **Register** -- backend declares supported schemes (languages, URI types) and its configuration/capabilities.
- **Execute** -- synchronous execution: send request, get result.
- **StreamExecute** -- streaming execution: for long-running fragments that produce incremental output. Some backends can yield values, enabling adaptive data exchange.
- **Terminate** -- cancel a running fragment.

The protocol is adaptive: different backends support different methods of data exchange. Some backends operate in batch mode via `Execute`, while others yield values incrementally via `StreamExecute`. Each backend provides its own configuration to ASDF, declaring its capabilities, supported data exchange methods, and communication preferences.

Backends are **not shipped with ASDF**. The project provides the `.proto` definitions, and users implement backends for their languages or URI schemes. Example backends (Python, Bash) may be provided as separate repositories for reference.

### Code Source Handling

The executor handles three code source types:

1. **References** -- resolved from `backend:"uri"` syntax, dispatched to the appropriate backend.
2. **Inline code** -- extracted from `@`-syntax definitions in operations. The backend creates a function on its side and returns a temporary reference (e.g., `python:model1_poll_code_1`).
3. **Fragments** -- named fragment blocks resolved by name, then dispatched like references.

## Planner Architecture

The planner uses **Goal-Oriented Action Planning (GOAP)** adapted for the ASDF model:

1. **State** = current values of all statuses.
2. **Goal** = desired status values (from active goal declarations).
3. **Actions** = operations that declare effects (operations without effects are invisible to the planner).
4. **Cost** = computed by built-in mechanisms and plugins from spec values.
5. **Search** = A* over the state space, where each node is a status-state and edges are operations.

The planner only considers operations that **declare effects**. Routine operations (polling, logging) that don't declare effects are not candidates for plan construction -- they run exclusively through process schedules.

### Built-in Mechanisms

The planner includes built-in mechanisms for:

- **Cost calculation** -- handles the `cost` spec key with numeric summation, preferring the cheapest plan. This ensures a baseline planning capability without any plugin configuration.
- **Resource management** -- tracks and reasons about resource-related spec keys (memory, CPU, etc.) to avoid overcommitting system resources during planning.
- **Data-dependent calculation** -- inspects stream values and status states to make context-aware planning decisions.

These mechanisms are implemented directly in the planner core (`planner.rs`), providing essential planning capabilities out of the box.

### Plugin System

User-supplied plugins extend the built-in planner mechanisms. Plugins are standalone binary executables that communicate with the runtime over a defined IPC protocol.

The `plugin.rs` module in the planner crate manages plugin lifecycle: discovery, launch, communication, and integration into the planning pipeline.

#### Plugin Protocol

Each plugin, upon launch, declares:
- Which spec keys it handles (e.g., `["latency", "reliability"]`).
- What value formats it expects (plugins receive raw strings from spec values and parse them internally).
- What model context it may need to inspect (stream values, graph topology).

During planning, the runtime:
1. Passes operation spec values (as raw strings) to the relevant plugins.
2. Collects cost contributions from all plugins.
3. Checks feasibility constraints reported by plugins.
4. Combines plugin contributions with built-in mechanism results to determine the total cost for operation selection.

#### Context Access

Plugins can request planning context: current status values, stream values, and graph topology. This allows sophisticated plugins (e.g., a latency plugin that estimates network round-trip times, or a reliability plugin that inspects recent failure rates from a stream).

### Planning with Indefinite Effects

When an operation has `?` (indefinite) effects, the planner treats the outcome as uncertain:

- The planner may still select the operation but assigns a lower confidence to the resulting state.
- If available, the planner generates a fallback plan: a secondary operation sequence to try if the indefinite effect doesn't materialize.
- The process scheduler monitors the status after execution and re-invokes the planner if the goal remains unsatisfied.

## Future UI Stack

The UI is not part of the initial deliverable but the architecture anticipates it:

| Component | Technology | Role |
|---|---|---|
| Framework | React or Svelte | Component-based UI |
| Graph Visualization | [Cytoscape.js](https://js.cytoscape.org/) or [D3.js](https://d3js.org/) | Render model graph with interactive nodes/edges |
| Real-time Updates | WebSocket (from Axum) | Live stream values, status changes |
| Language | TypeScript | Type safety in frontend |

## Project Structure

```
asdf/
├── asdf-core/              # Model graph, streams, statuses, operations
│   └── src/
│       ├── model.rs        # Graph structure (petgraph-based)
│       ├── stream.rs       # Stream types and reactive propagation
│       ├── status.rs       # Status types and evaluation
│       ├── operation.rs    # Operation definition and memoization
│       └── import.rs       # Import resolution and model binding
│
├── asdf-parser/            # DSL parser
│   └── src/
│       ├── asdf.pest       # PEG grammar file
│       ├── parser.rs       # pest-derived parser
│       └── ast.rs          # Abstract syntax tree types
│
├── asdf-planner/           # Goal-oriented planner
│   └── src/
│       ├── planner.rs      # A* search engine + built-in cost/resource/data mechanisms
│       ├── plugin.rs       # User-supplied plugin manager and IPC protocol
│       └── state.rs        # Status state representation
│
├── asdf-executor/          # Code execution via backend protocol
│   └── src/
│       ├── server.rs       # gRPC server (tonic)
│       ├── backend.rs      # Unified backend interface
│       ├── lifecycle.rs    # Fragment start/monitor/collect/terminate
│       └── inline.rs       # @-syntax code extraction and dispatch
│
├── asdf-api/               # HTTP/WebSocket API
│   └── src/
│       ├── main.rs         # Axum server entry point
│       ├── routes.rs       # REST endpoints
│       └── ws.rs           # WebSocket handlers
│
├── asdf-cli/               # Command-line interface
│   └── src/
│       └── main.rs         # CLI entry: load, run, inspect models
│
├── proto/                  # Protocol Buffer definitions
│   └── executor.proto      # Executor service definition
│
├── docs/                   # mdBook documentation
│
├── Cargo.toml              # Workspace manifest
├── PROJECT.md
├── GRAMMAR.md
├── STACK.md
└── RESEARCH.md
```

Each component is a separate Rust crate within a Cargo workspace. This enables:

- Independent compilation and testing of each component.
- Clear dependency boundaries (e.g., `asdf-planner` depends on `asdf-core` but not on `asdf-api`).
- Future possibility of publishing crates independently.

## Dependency Graph

```
asdf-cli ──→ asdf-api ──→ asdf-executor ──→ asdf-core
                 │              │                ↑
                 │              └────────────────┘
                 ↓
           asdf-planner ──→ asdf-core
                 ↑
           asdf-parser ──→ asdf-core
```

## Build and Run

```bash
# Build all crates
cargo build --workspace

# Run tests
cargo test --workspace

# Run the CLI with a specific task
cargo run -p asdf-cli -- run model.asdf --task full_monitoring

# Run with server disabled (CLI only)
cargo run -p asdf-cli -- model.asdf --no-repl

# Generate docs
mdbook build docs/
```

### Runtime CLI Commands

| Command | Description |
|---|---|
| `/get <stream\|status>` | Get the current value of a stream or status |
| `/set <status> <value>` | Set a status value |
| `/run <process>` | Start a process |
| `/stop <process>` | Stop a running process |
| `/want <goal>` | Activate a goal |
| `/drop <goal>` | Deactivate a goal |
| `/goal <name>` | Inspect a goal's current constraint satisfaction |
| `/task <name>` | Switch to a named task |
| `/mode <name>` | Switch to a named mode defined in the `.asdf` file |
| `/require <key>: <value>` | Set a non-functional requirement at runtime (mode becomes "custom") |

## Distribution

ASDF is packaged for platform-native installation:

| Platform | Format | Tool |
|---|---|---|
| Debian/Ubuntu | `.deb` package | `dpkg` / `apt` |
| Fedora/RHEL/openSUSE | `.rpm` package | `rpm` / `dnf` / `yum` |
| Windows | Installer (`.msi` or `.exe`) | Windows Installer |

Packages include the runtime core, CLI, API server, and protocol buffer definitions. Language-specific backends are distributed separately.
