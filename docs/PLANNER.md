# ASDF Planner

The planner converts a violated goal into an executable `Plan`: an ordered sequence of `PlanStage`s that, when run, should bring the system back to a satisfying state.

---

## Overview

The planner is invoked by the **goal monitor** in `asdf-core` whenever a goal's constraints are not satisfied by the current status snapshot. It searches for a minimum-cost sequence of operations that transitions the system to a satisfying state, then packages that sequence into a `Plan` with explicit parallelism and probe annotations.

The planner is decoupled from the rest of the system through the `PlannerInterface` trait (defined in `asdf-core`), making it replaceable without changing the runtime or executor.

```
goal monitor detects violation
        │
        ▼
PlannerInterface::plan(snapshot, goal, all_ops)
        │
        ▼
   SmartPlanner
   ┌──────────────────────────────────────────────────┐
   │  A* search over status-snapshot state space       │
   │  ├─ filter: only effect-bearing ops are candidates│
   │  ├─ cost:   PluginManager.total_cost(op)          │
   │  └─ heuristic: unsatisfied constraint count       │
   │                                                   │
   │  build_plan: flat sequence → PlanStage[]          │
   │  ├─ parallel grouping (resources + conflicts)     │
   │  └─ probe injection after indefinite effects      │
   └──────────────────────────────────────────────────┘
        │
        ▼
   Plan { stages: Vec<PlanStage> }
        │
        ▼
   goal monitor executes stages sequentially,
   ops within each stage sequentially (parallel
   dispatch is left to future executor work)
```

---

## Plan Type

```rust
pub struct Plan {
    pub stages: Vec<PlanStage>,
}

pub struct PlanStage {
    pub ops: Vec<Arc<OperationDef>>,
    pub is_probe: bool,
}
```

- **Stage** — a group of operations with no resource conflicts, no write conflicts, and no ordering dependencies between them. They *could* execute in parallel; the current goal monitor runs them sequentially.
- **`is_probe`** — set on stages inserted after an indefinite (`-> ?`) effect. The goal monitor stops the plan early after a probe stage if the goal is already satisfied (the probe confirmed the desired state).

---

## A\* Search Algorithm

### State space

- **Node**: `(StatusSnapshot, g_cost, path)`
  - `StatusSnapshot` = `HashMap<String, StatusValue>` — the complete status state at this point in the plan.
  - `g_cost` — total accumulated operation cost from the initial state to here.
  - `path` — the sequence of operations applied so far.
- **Initial node**: the current live status snapshot, `g = 0`, empty path.
- **Goal test**: `goal.is_satisfied(snapshot)` — all goal constraints hold.

### Cost function

`f(n) = g(n) + h(n)`

| Term | Definition |
|---|---|
| `g(n)` | Sum of `PluginManager::total_cost(op)` for all ops in the path |
| `h(n)` | Number of unsatisfied goal constraints (admissible lower bound) |

**Admissibility**: every operation has cost ≥ 1.0 (enforced by `PluginManager::total_cost`, which returns 1.0 when no plugin fires). Each unsatisfied constraint requires at least one operation, so `h` never overestimates the true remaining cost. A* is therefore optimal.

### Expansion

For each node popped from the min-heap:

1. Filter candidates to operations that declare at least one effect (`op.has_effects()`).
2. Skip any candidate whose `when:` precondition is not satisfied in the current snapshot.
3. Enumerate every combination of possible values across the op's effects (Cartesian product). This handles indefinite effects (`-> ?`): all `possible_values` are tried so the search is not trapped by a pessimistic first pick.
4. For each resulting `next_snapshot`:
   - If `goal.is_satisfied(next_snapshot)` → goal found, call `build_plan` and return.
   - Otherwise: if `snapshot_key(next_snapshot)` has not been visited, push onto the heap with `f = g_next + h(next_snapshot)`.

### Visited set

A state's key is the sorted, semicolon-separated list of `status=value` pairs (from `snapshot_key`). A state is expanded at most once — the first time A* reaches it, which is via the cheapest path (by the admissibility argument above).

### Depth limit

Search is bounded to `MAX_DEPTH = 10` operations per plan. Nodes exceeding this depth are silently discarded. If the heap empties without finding a solution, the planner returns `None` and the goal monitor logs a warning.

---

## Stage Building

After A\* finds the optimal operation sequence, `build_plan` converts it into parallel stages.

### Compatibility check (`can_coexist`)

Two operations `a` and `b` can occupy the same stage when **all** of the following hold:

| Check | Condition |
|---|---|
| Resource capacity | Combined resource usage of `a` + `b` ≤ system capacity for every resource |
| Write conflict | Neither `a` nor `b` writes to the same status (via `effects` or `status_outputs`) |
| Ordering dependency | `b`'s `when:` condition does not read a status that `a` writes (and vice versa) |

The last check is the critical one: two sequentially dependent operations cannot be parallelised even if their resource footprints are compatible.

### Greedy stage packing

Operations are processed in plan order (cheapest-cost sequence from A*):

1. If the new op is compatible with **all** ops already in the current stage, append it.
2. Otherwise, flush the current stage and start a new one containing only the new op.
3. After each op, if it has **indefinite effects** (`possible_values.len() > 1`):
   - Flush it as its own stage immediately.
   - Search `all_ops` for **probe ops**: those whose `status_outputs` include any status affected by the indefinite effect.
   - If any probes are found, insert them as a `PlanStage { is_probe: true }`.

### Example

```
Op sequence: [restart (-> ?), fix_config (definite), check_health (&system_up)]

                                where check_health has status_outputs: [system_up]
                                and restart has effects: [system_up -> ?]

Resulting stages:
  Stage 0: [restart]            is_probe = false
  Stage 1: [check_health]       is_probe = true   ← injected after -> ?
  Stage 2: [fix_config]         is_probe = false
```

---

## Indefinite Effects and Probe Operations

An operation with `effects: [status -> ?]` has **indefinite** effects: the planner does not know which value the status will take at runtime. The planner reasons optimistically (tries the "best" possible value during search), but the actual value depends on execution.

To reconcile planned state with actual state, the planner injects a **probe stage** after the uncertain operation. A probe operation is any operation with `out: [&status_name]` — its return value is routed directly into a status variable, updating it with the real measured value.

```asdf
op restart_monitor:
    effects: [monitor_up -> ?]      # uncertain: might succeed or fail

op check_monitor:
    out: [&monitor_up]              # probe: measures and sets actual value
```

After `restart_monitor` runs, `check_monitor` is inserted as a probe stage. The goal monitor re-checks the goal after the probe stage completes. If the goal is now satisfied (the probe confirmed success), the remaining plan stages are skipped.

If no probe op exists for an affected status, the probe stage is omitted. The goal monitor will still re-plan on the next status change event.

---

## Plugin System

The plugin system provides the per-operation cost used by A\* and the resource constraints used by stage grouping.

### `CostPlugin`

```rust
pub trait CostPlugin: Send + Sync {
    fn cost(&self, op: &OperationDef) -> Option<f64>;
}
```

Returns a cost contribution for the given operation, or `None` to abstain. The planner sums all contributions; if the total is zero, `1.0` is used as default.

### `ResourcePlugin`

```rust
pub trait ResourcePlugin: Send + Sync {
    fn requirements(&self, op: &OperationDef) -> HashMap<String, f64>;
    fn capacity(&self) -> HashMap<String, f64>;
}
```

Declares what resources an operation needs (by name and amount) and the total system capacity for those resources. Two operations can share a stage only if their combined requirements do not exceed capacity.

### Built-in plugins

#### `BaseCostPlugin`

Reads the `cost` spec key as a plain f64 scalar.

```asdf
op expensive_query:
    spec: { cost: "5.0" }
```

#### `ComplexityPlugin`

Reads the `complexity` spec key and scales it by input count:

`cost = complexity × (1 + log₂(1 + input_count))`

This captures the idea that processing more input streams increases cost.

```asdf
op multi_join:
    in: [a, b, c, d]
    spec: { complexity: "2.0" }   # effective cost ≈ 2 × (1 + log₂(5)) ≈ 6.6
```

#### `MemoryPlugin`

Reads the `memory` spec key and contributes a `"memory"` resource requirement. Accepted suffixes: `KB`, `MB`, `GB`. Default capacity: 4 GB.

```asdf
op load_model:
    spec: { memory: "1GB" }
```

#### `RunUnitPlugin`

Reads the `run_unit` spec key and contributes `"cpu"` or `"gpu"` resource requirements. Formats: `"cpu"`, `"gpu"`, `"cpu:N"`, `"gpu:N"`. Default capacity: 4 CPUs, 1 GPU.

```asdf
op inference:
    spec: { run_unit: "gpu" }

op preprocess:
    spec: { run_unit: "cpu:2" }
```

### `PluginManager`

`PluginManager` is pre-loaded with all four built-in plugins and passed to `SmartPlanner::with_plugins`. Custom plugins can be appended:

```rust
let mut plugins = PluginManager::new();
plugins.register_cost_plugin(Box::new(MyLatencyPlugin));
let planner = SmartPlanner::with_plugins(plugins);
```

---

## Comparison: SmartPlanner vs SimplePlanner

| Property | SimplePlanner (former) | SmartPlanner |
|---|---|---|
| Search | BFS | A* (uniform-cost + heuristic) |
| Objective | Minimum steps | Minimum cost |
| Parallelism | None (flat `Vec<QPath>`) | Parallel stages (`Vec<PlanStage>`) |
| Probe injection | None | After `-> ?` effects |
| Plugin support | None | `CostPlugin`, `ResourcePlugin` |
| Optimality | Fewest operations | Lowest-cost path (A* with admissible h) |

BFS and A* with uniform (zero) cost are equivalent. A* with the unsatisfied-constraint heuristic converges faster than BFS for goals with many constraints, because it focuses expansion on states closer to the goal.
