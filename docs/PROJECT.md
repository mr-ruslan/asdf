# ASDF System -- Active-knowledge Status-driven Data Flow

A runtime system for interactive programs that combines reactive dataflow graphs with goal-oriented planning. ASDF lets users describe data domains declaratively, set goals on system state, and have the runtime automatically select and execute algorithms to satisfy those goals -- all while responding to dynamic changes in real time.

## Motivation

Classical computational models -- directed graphs of variables and operations -- are powerful for automatically deriving algorithms. Given a desired output and a set of available operations, a system can search for the right sequence of computations. But these models are static: they lack mechanisms for interactivity, I/O, and dynamic state management.

On the other side, reactive programming frameworks (RxJS, Reactor, Akka Streams) handle data flow and event-driven interactions well, but they don't reason about *goals* or *plan* which operations to execute.

ASDF bridges these two worlds:

- From computational graphs, it takes the idea of **operations with declared inputs, outputs, and costs** that a planner can reason about.
- From reactive programming, it takes **streams, combinators, and event-driven execution** for real-time data flow.
- It adds a **goal-oriented planner** that monitors system state and automatically selects operations to drive the system toward desired states.

The result is a system where users describe *what* they want (goals on statuses) and *what's available* (operations with their capabilities and costs), and the runtime figures out *how* to get there -- while continuously reacting to new data and state changes.

## Core Concepts

### Model Structure

ASDF programs are organized around **models**. A model is a named container for streams, statuses, operations, processes, goals, tasks, and modes. The model graph is a directed graph where nodes are streams, statuses, and operations, and edges represent data dependencies, conditions, and effects.

Models support an object-oriented structure:

- **`import`** -- ensures a model instance is running and adds its name to the current context for connections.
- **`~import`** -- imports a model definition without starting an instance (lazy/template import).
- **Model inheritance** -- `model child from parent { ... }` creates a model that inherits all declarations from the parent.
- **Nesting** -- models can contain other models, creating hierarchical structures.

Streams and statuses in different models can be **bound** using the `~` operator (e.g., `local_stream ~ imported.output`).

### Streams

Streams are typed, nullable data channels. They carry values over time and are described using reactive combinators.

- Each stream has a declared type (primitives, records, lists, optionals).
- Streams can derive from other streams using pipe operators and combinators like `combineLatest`, `merge`, `map`, `filter`, `window`, `scan`.
- Streams are **pull-based with push notifications**: values propagate lazily, but downstream consumers are notified when upstream changes occur.
- A stream can be nullable (`?` suffix), meaning it may have no current value.

### Statuses

Statuses are state indicators -- either **boolean** or **enum** values. They represent the "health" or "readiness" of some aspect of the system.

- Statuses are the primary target of **goals**: the user declares what status values the system should maintain.
- While statuses can be thought of as specialized streams internally, they have distinct semantics: the planner reasons about status transitions, not arbitrary data flow.
- Statuses default to `?` (undefined) unless an explicit initial value is declared. Boolean statuses use `1`/`0` shorthand for `true`/`false`. A status remains `?` until a probe operation (`out: [&status]`) or a definite effect sets it to a real value. While undefined, all condition comparisons evaluate to `false` — processes and planner operations gated on a specific value are suppressed until the real value is known.

### Operations

Operations are the computational units. Each operation is lazy (only executes when needed) and can memoize its results. An operation has six facets:

| Facet | Description |
|---|---|
| **Inputs** | Streams the operation reads from |
| **Outputs** | Streams the operation writes to |
| **Conditions** | Logical expressions on statuses (supports `&&`, `\|\|`, `in`, grouping) |
| **Effects** | Status transitions on success (`->` definite, `-> ?` indefinite) |
| **Code** | Backend reference, named fragment, or inline code block |
| **Spec** | Non-functional specifications (cost, complexity, latency) |

The key design insight is separating **data flow** (inputs/outputs on streams) from **control flow** (conditions/effects on statuses). The planner reasons about status transitions to select operations, while the reactive engine handles data propagation.

**Effects vs. routine behavior**: operations only need effects if they are intended for goal satisfaction. A routine polling operation that runs on a schedule should *not* declare effects -- otherwise the planner would incorrectly select it as a recovery action. Only recovery/repair operations should declare effects (definite or indefinite via `?`).

**Code references** can be specified in three ways:

1. **Backend reference** -- `<backend>:"<uri>"` (e.g., `python:"sensors/poll.py"`, `uri:"https://cbs.example.com/fragments/check"`). All external code sources use a unified format with quoted URIs. Language backends and URI backends are standardized identically from ASDF's perspective.
2. **Named fragment** -- reference a globally defined `fragment` block by name.
3. **Inline code** -- embed code directly using the `@`-syntax with customizable delimiters: `<language> @ {: <code> :}`.

Code fragments are self-sufficient programs or functions that execute and terminate. They run in external backends (Python, Rust, Bash, etc.) via a defined protocol. The runtime does not ship these backends -- it defines the communication protocol, and backends are plugged in. Each backend provides its own configuration, supports URIs and raw definitions for code setup, and exchanges data streams with the runtime through an adaptive protocol.

**Non-functional specifications** (cost, complexity, latency) inform the planner's choices. The parser treats all spec values as raw strings to be interpreted by planner mechanisms and plugins. The planner has built-in mechanisms for cost calculation, resource management, and data-dependent analysis. User-supplied plugins can extend these default mechanisms with additional spec key interpretations (see [STACK.md](STACK.md)). Non-functional requirements can also be set via API methods and through named **modes** defined in the `.asdf` file. Users select a mode when running the model, and can switch modes or set custom requirements at runtime via CLI commands.

### Goals

A goal is a named set of constraints on statuses -- the desired system state. Constraints within a goal body are combined with implicit AND -- all listed constraints must hold simultaneously. Constraints support full logical expressions, including the `in` operator for union membership:

```
goal maintain_health {
    system_healthy == ok
    sensor_online == 1
    data_fresh == 1
}

goal acceptable_state {
    system_healthy in <ok, degraded>
}
```

- Goals are **declared but not active** by default. They must be activated in a `task` block or via the API.
- When active, the planner monitors constraints and automatically searches for operations to restore them when violated.
- Multiple goals can be active simultaneously. Conflicting goals are reported as errors.

### Processes

Processes define *how* and *when* operations execute. They are built from composable primitives:

| Primitive | Description |
|---|---|
| `loop { ... }` | Repeat a block indefinitely |
| `on(condition) { ... }` | React when a condition expression becomes true |
| `delay(duration)` | Pause execution |
| `run(operation)` | Execute a specific operation |
| `set(status, value)` | Change a status value |
| `if condition { ... } [else { ... }]` | Conditional execution |

Processes are **declared but not active** by default. They must be started in a `task` block or via the API. All active processes run in parallel.

### Tasks

Tasks define activation configurations. Each task describes a self-sufficient set of processes to run and goals to pursue:

```
task full_monitoring {
    run sensor_polling, alert_handler, freshness_tracker
    want maintain_health, acceptable_state
}

task minimal {
    run sensor_polling
    want minimal_operation
}

task main {
    full_monitoring
    minimal
}
```

- `run` starts declared processes. Multiple targets can be listed in one statement.
- `want` activates declared goals. Multiple targets can be listed in one statement.
- Tasks can include other tasks by name.

When running an `.asdf` file, the user specifies a task name. If not specified, the `main` task runs (if present). Only one task is active at a time, but goals and processes can be added/removed dynamically via the API after startup.

### Modes

Run modes define named sets of non-functional requirements:

```
mode safe {
    resource.memory: stable
    type.priority: network > local
}
```

The user selects a mode when starting the model. Requirements can be changed at runtime via CLI commands (`/require`, `/mode`), and modes can also be set via API methods.

## Architecture

```
+------------------+     +------------------+     +------------------+
|   ASDF DSL       |     |   REST / WS API  |     |   Future UI      |
|   (.asdf files)  |     |                  |     |   (graph editor) |
+--------+---------+     +--------+---------+     +--------+---------+
         |                        |                        |
         v                        v                        v
+--------+------------------------+------------------------+---------+
|                         Runtime Core                               |
|                                                                    |
|  +-------------+  +-------------+  +--------------+  +-----------+ |
|  | Parser      |  | Reactive    |  | Planner      |  | Process   | |
|  | (DSL->Graph)|  | Engine      |  | (GOAP/A*)    |  | Scheduler | |
|  +-------------+  | (streams)   |  | + plugins    |  | (loops,   | |
|                    +-------------+  +--------------+  | triggers) | |
|                                                       +-----------+ |
+----------------------------------+---------------------------------+
                                   |
                                   v
                    +--------------+--------------+
                    |     Executor (Backend       |
                    |     Protocol - gRPC)        |
                    +--------------+--------------+
                       |         |         |
              +--------+-+  +---+-----+  +-+----------+
              | Python   |  | Rust    |  | URI        |
              | Backend  |  | Backend |  | Backend    |  ...
              +----------+  +---------+  +------------+
```

### Runtime Core

The reactive graph engine. It maintains the model graph in memory, resolves imports and bindings between models, propagates stream values when inputs change, evaluates status conditions, and coordinates the planner and process scheduler.

### Planner

Goal-oriented action planning, inspired by GOAP (Goal-Oriented Action Planning). Given the current status state and a goal state, the planner searches for a sequence of operations whose effects transition statuses to satisfy the goal. It uses A* search over the operation-effect graph, with non-functional specs as cost heuristics.

The planner has built-in mechanisms for cost calculation, resource management, and data-dependent analysis. User-supplied plugins extend these default mechanisms with additional spec key interpretations and cost functions. Plugins receive raw string values and parse them internally.

### Executor

Communicates with language-specific and URI backends over a unified protocol (gRPC). All backends -- whether they execute local code, process inline definitions, or resolve remote URIs -- are standardized identically. The executor handles:

1. **Code setup** -- sending URIs and raw definitions (`@`-syntax inline code) to backends for initialization.
2. **Data streaming** -- providing input data streams to backends and receiving output data streams. The protocol is adaptive: different backends support different methods of data exchange (e.g., some backends can yield values incrementally).
3. **Configuration** -- each backend provides its own configuration to ASDF, declaring its capabilities and communication preferences.

Each backend registers with the runtime, declaring which languages or URI schemes it supports.

### API Layer

A REST and WebSocket API for external interaction:

- **Monitor** the model graph: inspect streams, statuses, operations, goals, processes.
- **Modify** the model at runtime: add/remove streams, operations, goals; inject values into streams; start/stop processes; activate/deactivate goals; set non-functional requirements.
- **Observe** real-time changes via WebSocket subscriptions.

### API Layer

The `asdf-api` crate implements a Tokio/axum HTTP and WebSocket server that starts automatically alongside the CLI. It exposes:

- `GET /api/models` — list all loaded model definitions
- `GET /api/models/:name` — full static model structure (streams, statuses, operations, goals, tasks)
- `GET /api/models/:name/state` — live runtime state snapshot (status values + stream values)
- `POST /api/models/:name/statuses/:key` — inject a status value
- `POST /api/models/:name/streams/:key` — inject a stream value
- `POST /api/models/:name/start` / `stop` — lifecycle management
- `GET /ws/:name` — WebSocket subscription for real-time state streaming (pushes on every status change)

See [`docs/API.md`](API.md) for the full reference.

### Web UI

The `frontend/index.html` single-page application is embedded in the `asdf-api` binary at compile time and served at `GET /`. It provides:

- **Graph canvas** (Cytoscape.js) with two modes:
  - **Dataflow** — stream nodes (blue pill) + status nodes (green ellipse) + operation nodes (amber rect) all in one graph; per-operation `_output` nodes (purple pill) for stdout; reactive derivation edges (dashed blue) parsed from stream `expr` fields; effect edges (solid green) from operations to statuses
  - **Effects** — status nodes + operation nodes with condition (dashed blue) and effect (solid green) edges; violated statuses turn red
- **Clickable stream nodes** — opens a floating Stream Detail panel showing name, type, expression, and live value
- **Informative op tooltips** — hover any operation to see its inputs → outputs, `when` condition, and `effects`
- **Clickable `_output` nodes** — opens the Output panel filtered to that operation's stdout
- **Live right panel** — status and stream values updated in real time via WebSocket
- **Draggable floating panels** — Goals (✓/✗ per constraint), Processes (with live phase: `Running(op)`, `Waiting(cond)`, `Sleeping`, `Idle`), Tasks, Output log, Stream detail
- **Output log** — captures and displays stdout from Python operations; filterable by operation; auto-scrolls
- **Model switcher** — sidebar lists all loaded models with running indicator
- **Inline value editing** — click the pencil icon to set any status or stream value
- **Task activation** — start/stop model tasks from the toolbar

### CLI (asdf-cli)

The `asdf-cli` crate provides:
- `clap`-based argument parsing (`FILES...`, `--task`, `--model`, `--no-repl`, `--host`, `--port`, `--config`)
- Config loading: `./asdf.toml` → `~/.config/asdf/config.toml` → defaults
- REPL (via `rustyline`) with commands: `/models`, `/start`, `/stop`, `/get`, `/set`, `/goal`, `/task`, `/help`, `/quit`

## Execution Flow

1. **Load**: User writes model definitions in `.asdf` files. The parser loads them, resolves imports, and builds the model graph.
2. **Task**: The runtime activates a task, starting the specified processes and goals.
3. **Plan**: The planner analyzes current statuses vs. active goals and generates execution plans (operation sequences) automatically.
4. **Run**: Processes execute operations according to their schedules (loops, triggers, delays).
5. **Propagate**: Operation outputs flow through the reactive stream graph. Statuses update.
6. **React**: If a status deviates from an active goal, the planner re-plans and the runtime adapts.
7. **Interact**: At any point, the user can observe state via API/UI, inject values, change goals, switch modes, start/stop processes, or modify the model.

## Use Cases

- **Data pipeline monitoring**: streams carry ETL metrics, statuses track pipeline health, operations retry failed stages, planner auto-recovers from failures.
- **IoT sensor networks**: streams carry sensor readings, statuses track device connectivity, operations restart or recalibrate devices, freshness tracking detects stale data.
- **CI/CD orchestration**: operations are build/test/deploy steps, statuses gate progression, planner selects the cheapest path to a green build.
- **Trading systems**: streams carry market data, statuses track risk thresholds, operations execute hedging strategies when risk goals are violated.
- **Game AI**: streams carry world state, statuses represent NPC conditions, planner selects behaviors to achieve NPC goals.

## Distribution

ASDF is distributed as platform-native packages:

- **Linux**: `.deb` packages (Debian, Ubuntu) and `.rpm` packages (Fedora, RHEL, openSUSE)
- **Windows**: Windows installer (`.msi` or `.exe`)

Packages include the runtime core, CLI, API server, and protocol buffer definitions. Language-specific backends are distributed separately.

## License

MIT
