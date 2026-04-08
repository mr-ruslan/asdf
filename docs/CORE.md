# ASDF Core — Developer Reference

`asdf-core` is the runtime layer between the parsed AST (from `asdf-parser`) and the execution backends (from `asdf-executor`). It interprets model definitions as executable statements, maintains live state for all running model instances, and reacts to status changes via an event-chain mechanism.

---

## 1. Overview

```
asdf-parser (AST)
      │  loader::load_program()
      ▼
asdf-core::model::ModelDef   ← pure data, no runtime state
      │  Interpreter::new()
      ▼
asdf-core::runtime::Interpreter  ← orchestrator
      │  Interpreter::start(model, task)
      ▼
ModelInstance                ← live state + running tasks
  ├── StatusState            ← Arc<RwLock<>> per node + ChangeEvent chain
  ├── Scope                  ← hierarchical name resolution (child of global scope)
  ├── process tasks (tokio)  ← one per active process
  └── goal monitor tasks     ← one per active goal → calls planner
```

---

## 2. Data Model

### `ModelDef`

A `ModelDef` is the static description of a model, built from the AST by `asdf-parser::loader`. It owns no live state — it is a blueprint.

```
ModelDef {
    name:       String
    parent:     Option<String>          // for `from` inheritance
    imports:    Vec<ImportEntry>        // eager or template
    bindings:   Vec<(QPath, QPath)>     // stream ~ stream wiring
    streams:    IndexMap<name, StreamDecl>
    statuses:   IndexMap<name, StatusDecl>
    operations: IndexMap<name, OperationDef>
    goals:      IndexMap<name, GoalDef>
    processes:  IndexMap<name, ProcessDef>
    tasks:      IndexMap<name, TaskDef>
    modes:      IndexMap<name, ModeDef>
    nested:     IndexMap<name, ModelDef>
}
```

`IndexMap` preserves declaration order (important for deterministic error messages and test output).

### `QPath`

```rust
pub type QPath = Vec<String>;
```

All names in definition structs use `QPath` — even simple local names like `["monitor_up"]`. Qualified references like `sensor.temperature` become `["sensor", "temperature"]`.

### Type system

**`StreamType`** covers: `Int`, `Float`, `String`, `Bool`, `Bytes`, `Record(fields)`, `List(inner)`, `Enum(variants)`, `Named(String)`, `Optional(inner)`.

**`StatusType`**: either `Bool` or `Enum(Vec<String>)`. The `all_values()` method returns every possible value for the type, used by the effect system.

---

## 3. Effect System

Every operation that is visible to the planner declares one or more effects.

```rust
pub struct EffectEntry {
    pub target: QPath,
    pub possible_values: Vec<StatusValue>,
}
```

| Source syntax | Meaning | `possible_values` |
|---|---|---|
| `monitor_up -> 1` | Definite: always sets to `true` | `[Bool(true)]` |
| `monitor_up -> ok` | Definite: always sets to `ok` | `[Variant("ok")]` |
| `monitor_up -> ?` | Indefinite: outcome uncertain | All values of the status type |

**Planner use**: The planner calls `apply_effects_optimistic`, which picks `possible_values[0]` for each effect. An indefinite effect assumes the best outcome during planning; the goal monitor re-checks after execution and re-plans if needed.

---

## 4. Scope and Name Resolution

### Structure

```rust
pub struct Scope {
    entries: HashMap<String, ScopeItem>,
    parent:  Option<Arc<Scope>>,
}
```

A `Scope` maps single-segment names to `ScopeItem` values. If a lookup fails locally, it walks up the `parent` chain.

### `ScopeItem`

```rust
pub enum ScopeItem {
    Stream(StreamRef),
    Status(StatusRef),
    Operation(Arc<OperationDef>),
    Scope(Arc<Scope>),  // sub-scope for an imported model
}
```

### Multi-segment resolution (`foo.bar`)

1. Look up `"foo"` in `entries`. Must be a `ScopeItem::Scope(sub)`.
2. Recursively resolve `["bar"]` within `sub`.
3. If `"foo"` is not found locally, fall back to `parent.resolve(["foo", "bar"])`.

### Scope hierarchy

```
GlobalScope (root, no parent)
  └── ModelScope (parent = GlobalScope)
        └── entries: statuses, streams, ops, imported sub-scopes
```

The **global scope** is owned by `Interpreter` and is the common parent of all model-level scopes. It starts empty and serves as the hook point for future built-in definitions.

### How imports populate scopes

When model A imports model B (Python-style `import foo` puts `foo` in the current namespace):
1. B is instantiated first (if not already running).
2. B's `Arc<Scope>` is inserted into A's scope under the key `"B"` as `ScopeItem::Scope(B.scope)`.
3. A's processes and goal monitors can now resolve `B.some_stream` or `B.some_status`.

---

## 5. Import Mechanism

### `import foo` (eager)

- At `Interpreter::start` time, `foo` is instantiated (if not already) before the importing model.
- `foo`'s scope is wired in as a sub-scope in the importing model's scope.
- `foo`'s processes/goals are started independently.

### `~import foo` (template)

- The definition of `foo` is loaded but no instance is created.
- Template imports are stored in `ModelDef.imports` with `template: true`.

### Inheritance (`from`)

`model child from parent { ... }` is resolved by `asdf_core::import::resolve_inheritance` before the interpreter starts:

1. Parent's declarations are cloned as a base.
2. Child's declarations are overlaid (child wins on name collision).
3. After merging, `parent` field is set to `None` (inheritance fully applied).

---

## 6. StatusState and the ChangeEvent Chain

```rust
pub struct StatusState {
    nodes: HashMap<String, StatusRef>,
    head:  Mutex<Arc<ChangeEvent>>,
}
```

- Every status variable is an `Arc<StatusNode>` holding an `Arc<RwLock<StatusValue>>`.
- `StatusState::set(key, val)` updates the node value and advances the `ChangeEvent` chain.
- `StatusState::event_head()` returns the current head — consumers store this as their position.

### ChangeEvent chain

```
head  →  ChangeEvent(sealed=false)
                ↑ waiters block here via .changed().await

after set():
old_head →  ChangeEvent(sealed=true, next=new_head)  ← waiters wake up
new_head →  ChangeEvent(sealed=false)                ← new position
```

Each `ChangeEvent` is an `OnceLock<Arc<ChangeEvent>>` + `Notify`. When a new value is set, the old head is sealed (its `next` is set and all waiters are notified), and the new head is installed. Old chain links are dropped by Arc reference counting once all consumers have moved past them — **no fixed-size buffer, no dropped events, no GC needed**.

### Consumer pattern

```rust
let mut pos = status.event_head().latest();
loop {
    let snap = status.snapshot();
    // ... react to snap ...
    pos = pos.changed().await;  // zero-CPU wait until next change
    pos = pos.latest();         // fast-forward past any rapid bursts
}
```

This replaces both the 50ms polling in `On` processes and the 256-capacity broadcast channel in the goal monitor.

---

## 7. Process Execution

Each active process runs as an independent tokio task, executing statements from its `ProcessDef.body`.

### Statement types

| Statement | Semantics |
|---|---|
| `Loop(body)` | Repeat body indefinitely (until stop flag) |
| `On { cond, body }` | Event-driven: wait for a status change, evaluate `cond`, execute `body` if true |
| `Delay(ms)` | `tokio::time::sleep(Duration::from_millis(ms))` |
| `Run(path)` | Resolve operation via scope → call executor → apply effects + outputs |
| `Set { target, value }` | `status.set(key, val)` |
| `If { cond, then, else_ }` | Snapshot status, evaluate `cond`, branch |

### `On` — event-driven, no polling

```rust
let mut pos = ctx.status.event_head().latest();
loop {
    if ctx.is_stopped() { return; }
    let snap = ctx.status.snapshot();
    if eval_cond(&cond, &snap) {
        run_stmts(body).await;
        pos = ctx.status.event_head().latest();
    } else {
        tokio::select! {
            new_pos = pos.changed() => { pos = new_pos.latest(); }
            _ = ctx.stop_notify.notified() => { return; }
        }
    }
}
```

No sleep — the task is suspended by the async runtime and wakes only when a status actually changes.

### Stop signal

`ProcessContext` holds two stop mechanisms:
- `stopped: Arc<AtomicBool>` — synchronous check between statement iterations.
- `stop_notify: Arc<tokio::sync::Notify>` — wakes tasks blocked inside `select!`.

`ModelInstance::stop()` sets the flag AND calls `stop_notify.notify_waiters()`.

### Recursive execution

`run_stmts` and `run_stmt` are mutually recursive async functions. Rust requires `Box::pin` to break the infinite size:

```rust
fn run_stmts(stmts: Vec<ProcessStmt>, ctx: ProcessContext)
    -> Pin<Box<dyn Future<Output = ()> + Send>>
```

---

## 8. Goal Monitoring

One tokio task is spawned per active goal. Each monitor:

1. Starts at the current head of the `ChangeEvent` chain.
2. Takes a snapshot and evaluates all goal constraints.
3. If the goal is **satisfied** → waits for the next change via `select! { pos.changed() | stop_notify }`.
4. If the goal is **violated** → calls `PlannerInterface::plan(snapshot, goal, ops_with_effects)`.
5. If a plan is returned → executes each operation in sequence via the executor, applying effects.
6. If no plan is found → logs a warning, waits for the next change.

After plan execution, the monitor fast-forwards to the latest event and re-evaluates. If the plan produced the wrong outcome (indefinite effects), the next change triggers re-planning automatically.

---

## 9. OperationExecutor

```rust
pub enum Executor {
    Mock,
    // Future: Backend(BackendExecutor)
}
```

**`MockExecutor`**: picks the first `possible_value` from each effect (optimistic). Returns no stream outputs.

---

## 10. Interpreter Lifecycle

```
Interpreter::new(definitions, planner)
  └── resolve_inheritance(definitions) → flattened map
  └── global_scope = Arc::new(Scope::new(None))

Interpreter::start(model_name, task_name)
  1. eager_import_order() → topological sort of imports
  2. For each dep:
     instantiate_model(name)
       - Build StatusNode map → StatusState (with ChangeEvent chain)
       - Build StreamNode map
       - Build Scope (parent = global_scope; inserts statuses, streams, ops, imported sub-scopes)
       - Spawn stream binding propagation tasks
  3. activate_task(model_name, task_name)
     - Resolve task (expand included sub-tasks)
     - Spawn process tokio tasks (with ProcessContext including stop_notify)
     - Spawn goal monitor tokio tasks
  4. Return Arc<ModelInstance>
```

`ModelInstance` holds `Arc`s to `def`, `scope`, `status`, a stop `AtomicBool`, and a `stop_notify: Arc<Notify>`. Calling `ModelInstance::stop()` sets the flag and notifies all blocked tasks.

---

## 11. PlannerInterface

```rust
pub trait PlannerInterface: Send + Sync {
    fn plan(
        &self,
        snapshot: HashMap<String, StatusValue>,
        goal: &GoalDef,
        ops: &[Arc<OperationDef>],
    ) -> Option<Vec<QPath>>;
}
```

- Defined in `asdf-core` so the interpreter can call it without depending on `asdf-planner`.
- `asdf-planner::SimplePlanner` implements it.
- Returning `None` means no plan was found. `Some(vec![])` means the goal is already satisfied.

---

## 12. Extension Points

### Real backends

Replace `Executor::Mock` with a `Backend(BackendExecutor)` variant communicating over gRPC.

### Cross-file imports

`loader::load_program` currently sees models within a single file. Cross-file imports require a `ModelRegistry` mapping model names to file paths, loaded on demand.

### Custom planners

Implement `PlannerInterface` for any search strategy (A*, BFS, constraint solver) and pass it to `Interpreter::new`.

### Global built-ins

The `global_scope` in `Interpreter` starts empty. Inject `ScopeItem::Operation` entries there to make built-in operations available to all models without explicit import.
