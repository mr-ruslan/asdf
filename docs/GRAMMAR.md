# ASDF-Lang Grammar Specification

The ASDF domain-specific language for describing model graphs: streams, statuses, operations, goals, processes, and their activation.

## Design Principles

- **Declarative** -- describe what exists and what should hold, not step-by-step instructions.
- **Typed** -- every stream has an explicit type; the parser validates consistency.
- **Reactive-first** -- stream composition uses familiar reactive combinators with a pipe operator.
- **Planning-aware** -- operations explicitly declare conditions and effects on statuses, giving the planner the information it needs.
- **Composable** -- processes are built from primitives (`loop`, `delay`, `on`, etc.) rather than monolithic constructs.

Files use the `.asdf` extension.

## Lexical Conventions

### Keywords

```
type stream status operation goal process task model mode
fragment import as from in
in out when effect code spec
loop on delay run set if else want
not and or
true false null
enum Bool Int Float String Bytes
```

### Identifiers

Identifiers start with a letter or underscore, followed by letters, digits, or underscores:

```
identifier = [a-zA-Z_][a-zA-Z0-9_]*
```

Qualified identifiers use dot notation for model references:

```
qualified_id = identifier { "." identifier }
```

### Literals

```
integer    = ["+" | "-"] [0-9]+ [suffix]
float      = ["+" | "-"] [0-9]* "." [0-9]+ [("e" | "E") ["+" | "-"] [0-9]+]
string     = '"' (any_char | '\' escape | '{' expr '}')* '"'
boolean    = "true" | "false"
```

Integer literals support an optional text suffix. The suffix is stored as metadata and interpreted contextually by the runtime or plugins. This provides a unified mechanism for duration values (`30s`, `100ms`, `2h`), memory sizes (`500MB`), and other annotated numbers (`100f` can be interpreted as `100.0`).

Float literals can omit digits before the decimal point, where the missing part is treated as zero (e.g., `.5` is `0.5`, `-.5` is `-0.5`).

String interpolation uses `{expr}` inside double-quoted strings.

### Shorthand Notation

For brevity in effects and conditions on boolean statuses:

| Shorthand | Meaning |
|---|---|
| `1` | `true` |
| `0` | `false` |
| `?` | **undefined** — the default when no initial value is given; also used in effects (`status -> ?`) to mean the operation resets the status to undefined |

`1` and `0` are syntax sugar — the parser expands them to their full forms. `?` is a first-class status value: a status is `?` until a probe (`out: [&status]`) or a definite effect sets it to a real value.

### Comments

```
# single-line comment
/* multi-line
   comment */
```

### Whitespace

Whitespace (spaces, tabs, newlines) is insignificant except as a token separator. Commas are optional separators in lists -- newlines work as well.

## Type System

### Primitive Types

| Type | Description |
|---|---|
| `Int` | Integer numbers |
| `Float` | Floating-point numbers |
| `String` | UTF-8 text |
| `Bool` | `true` / `false` (shorthand: `1` / `0`) |
| `Bytes` | Raw byte data |

### Composite Types

**Records** -- named fields in braces:
```asdf
type SensorReading = {
    sensor_id: String
    value: Float
    timestamp: Int
}
```

**Lists** -- square brackets:
```asdf
type Readings = [SensorReading]
```

**Optionals** (nullable) -- `?` suffix:
```asdf
type MaybeFloat = Float?
```

**Enums** -- named variants:
```asdf
type HealthLevel = enum(ok, degraded, critical)
```

### Named Types

The `type` keyword creates a named alias:
```asdf
type Temperature = Float
type Config = { threshold: Temperature, interval: Int }
```

Named types can reference other named types.

## Model Structure

ASDF programs are organized around models. A model is a named container for streams, statuses, operations, processes, goals, tasks, modes, and nested models.

### Declaration

```asdf
model <name> {
    <declarations>
}
```

### Imports

The `import` statement within a model ensures that another model instance is running and adds its name to the current context for connections:

```asdf
model monitoring_system {
    import sensor_hub

    stream local_data: Float
    local_data ~ sensor_hub.output_stream
}
```

The `~import` syntax imports a model definition without starting an instance. This is useful for templates and inheritance:

```asdf
~import log

model my_log from log {
    # Custom logging streams using inherited output mechanisms
    stream custom_output: String
}
```

The `from` keyword indicates model inheritance. The derived model inherits all declarations from the parent and can extend or override them.

### Nested Models

Models can contain other models:

```asdf
model sensor_system {
    import alerts_model

    model data_processor {
        stream a: Float
        stream b: Float
    }

    stream main_data: Float
    data_processor.a ~ main_data
    data_processor.b ~ alerts_model.signal

    operation process_data {
        in:  [main_data]
        out: [data_processor.a]
        code: python:"processing/transform.py"
    }

    process monitor {
        loop {
            run(process_data)
            delay(30s)
        }
    }

    goal data_available {
        data_ready == 1
    }

    task main {
        run monitor
        want data_available
    }

    mode safe {
        resource.memory: stable
    }
}
```

### Top-Level Structure

A complete `.asdf` file contains type definitions, fragment definitions, and model declarations at the top level:

```asdf
type Temperature = Float

fragment check_health = sh @ {:
    curl -sf "$URL/health"
:}

model main_system {
    import subsystem

    stream temp: Temperature
    status healthy: Bool = 0

    operation check {
        effect: {healthy -> ?}
        code: check_health
    }

    goal stay_healthy {
        healthy == 1
    }

    task main {
        want stay_healthy
    }
}
```

### Stream/Status Binding

The `~` operator binds a local stream or status to one from another model, creating a data connection:

```asdf
model pipeline {
    import sensors
    import analytics

    # Bind local stream to imported model's stream
    raw_data ~ sensors.output_stream
    analytics.input_data ~ raw_data

    # Bind statuses across models
    sensor_online ~ sensors.is_connected
}
```

Bindings are directional when used with streams (data flows from right to left: `local ~ imported.source`). For statuses, bindings synchronize values bidirectionally.

## Streams

### Declaration

```asdf
stream <name> : <type> [= <stream_expr>]
```

A stream has a name, a type, and an optional definition expression. Streams without a definition are **external** -- their values come from operations or the API.

```asdf
stream raw_readings: SensorReading?          # external, nullable
stream threshold: Temperature = 100.0        # constant default value
```

### Built-in Stream Properties

Every stream exposes two built-in boolean properties, accessible via dot notation. They can be used anywhere a status is expected — in `on()` triggers, `if` conditions, goal constraints, and operation conditions/effects.

| Property | Type | Description |
|---|---|---|
| `null` | Bool | `1` when the stream holds no value (is null); `0` when it has a value |
| `ready` | Bool | `1` while the stream's current value has not yet been consumed by an operation; resets to `0` once consumed. `on()` fires only on the `0 → 1` transition. |

```asdf
# React whenever a new value arrives
process printer {
    on(temperature.ready == 1) {
        run(print_temperature)
    }
}

# Guard: only run when data is present
process analyzer {
    on(raw_readings.null == 0) {
        run(analyze)
    }
}
```

Because `.ready` persists until consumed, there is no need to manually track new-value flags with explicit status variables and `set()` calls.

### Reactive Combinators

Streams compose using the **pipe operator** (`|>`) and **source combinators**.

**Source combinators** create streams from multiple inputs:

| Combinator | Description |
|---|---|
| `combineLatest(a, b, ...)` | Emits when any input emits, combining latest values |
| `merge(a, b, ...)` | Emits whenever any input emits, passing the value through |
| `zip(a, b, ...)` | Pairs values from inputs one-to-one |
| `concat(a, b, ...)` | Emits all values from first input, then second, etc. |

**Pipe stages** transform a stream:

| Stage | Description |
|---|---|
| `map(fn)` | Transform each value |
| `filter(fn)` | Keep values matching a predicate |
| `scan(init, fn)` | Accumulate values (like reduce, but emits each step) |
| `window(duration)` | Collect values over a time window |
| `debounce(duration)` | Suppress rapid emissions |
| `throttle(duration)` | Limit emission rate |
| `distinct()` | Skip consecutive duplicates |
| `take(n)` | Take first N values |
| `skip(n)` | Skip first N values |
| `switchMap(fn)` | Map to a stream, switch to latest |
| `flatMap(fn)` | Map to a stream, merge all |
| `withLatest(stream)` | Attach latest value from another stream |

### Lambda Syntax

Transformations use lambdas:

```asdf
# Single parameter
stream doubled: Int = raw_count |> map(x => x * 2)

# Multiple parameters (from combinators)
stream alert: String =
    combineLatest(avg_temp, threshold)
    |> filter(([temp, thresh]) => temp > thresh)
    |> map(([temp, _]) => "High temperature: {temp}")

# Field access shorthand
stream values: Float = readings |> map(.value)
```

### Full Example

```asdf
stream raw_readings: SensorReading?

stream avg_temperature: Temperature? =
    raw_readings
    |> window(60s)
    |> map(avg(.value))

stream alert_message: String? =
    combineLatest(avg_temperature, threshold)
    |> filter(([temp, thresh]) => temp > thresh)
    |> map(([temp, _]) => "High temp: {temp}")

stream threshold: Temperature = 100.0
```

## Statuses

### Declaration

```asdf
status <name> : <status_type> [= <default_value>]
```

Status types are `Bool` or an inline/named enum:

```asdf
status sensor_online: Bool = 0
status system_healthy: enum(ok, degraded, critical) = ok
status pipeline_state: PipelineState = idle     # using named enum type
```

If no `= <default_value>` is provided, the status starts as `?` (undefined). A status remains undefined until a probe operation (`out: [&status]`) writes its first real value or a definite effect (`effect: { status -> value }`) sets it explicitly. While undefined:

- All condition comparisons against it evaluate to `false` — `on(status == false)` does **not** fire, and `when: status == false` blocks an operation.
- The goal monitor treats the status as not satisfying any constraint (goal violated), but operations gated on a specific value cannot run.
- The planner waits for an external change (a probe setting the real value) before it can plan recovery.

### Relationship to Streams

A status can optionally derive from a stream expression, creating a reactive status that updates automatically:

```asdf
status sensor_online: Bool = raw_readings |> map(x => x != null)
```

However, statuses that are targets of operation effects should generally *not* be stream-derived, since the planner needs to control their values.

## Operations

### Declaration

```asdf
operation <name> {
    in:     [<stream_refs>]
    out:    [<stream_refs>]
    when:   <status_condition>
    effect: {<status_effects>}
    code:   <code_reference>
    spec: {
        <key>: <value>
        ...
    }
}
```

All fields are optional (defaults to empty / no code / no spec).

### In and Out

Ordered arrays of stream references. Because order matters (positional binding to fragment signatures), arrays are used instead of unordered sets:

```asdf
in:  [raw_readings]
out: [avg_temperature, processed_readings]
```

#### Status Dereference (`&`)

Prefixing a name in `out` with `&` routes the operation's output into the named **status's internal datastream** rather than a regular stream variable. This is the idiomatic way to implement probe/check operations that only observe and record a boolean result — no `effect` declaration needed, because the status is updated reactively from the output value.

```asdf
operation check_host {
    in:  [host_ip]
    out: [&host_up]      # writes 1/0 directly into the host_up status
    code: ping_check
}
```

The operation's code must emit a value compatible with the status type (`1`/`0` for `Bool`).

### When

A single boolean condition expression that must hold for the operation to run. The planner checks this before including an operation in a plan. Multiple constraints are combined with `and`, `or`, and `not`:

```asdf
# Single constraint
when: sensor_online == 1

# Combined constraints
when: dest_host_up == 1 and tmp_exist == 1

# Complex expression with grouping
when: (sensor_online == 1 and data_fresh == 1) or override_mode == 1

# Negation
when: not sensor_online == 0

# Union membership
when: system_healthy in <ok, degraded>
```

The `in` operator tests whether a status value is a member of a **union**, expressed with angle brackets `<value1, value2, ...>`.

Supported comparison operators: `==`, `!=`, `>`, `<`, `>=`, `<=`, `in`.

### Effect

Status values the operation sets upon successful completion. Effects are what the planner uses to determine which operations can satisfy goals. **Only declare effects on operations intended for goal satisfaction** -- routine operations (polling, logging) should not declare effects, so the planner won't select them as recovery actions.

```asdf
effect: {
    sensor_online -> ?     # reset to undefined: probe follows to re-determine real value
    system_healthy -> ok   # definite: will set to ok
    data_fresh -> 1        # definite: will set to true (shorthand)
}
```

| Syntax | Meaning |
|---|---|
| `status -> value` | Definite: operation guarantees this status value on success |
| `status -> ?` | Reset to undefined: the runtime sets the status to `?` after the operation runs; a probe must follow to re-determine the real value |
| `status -> 1` | Shorthand for `-> true` |
| `status -> 0` | Shorthand for `-> false` |

After a `-> ?` effect, the status reverts to undefined. The planner inserts a probe stage (an operation with `out: [&status]`) automatically after any operation with a `-> ?` effect to re-measure the real value.

### Code References

Code references specify what code to execute. All external references use a unified backend syntax, and inline code uses the `@`-syntax.

#### Backend Reference

Format: `<backend>:"<uri>"`

All code references to external resources (local files, remote URIs, code databases) use a unified backend reference format. The backend identifier determines which executor backend handles the request. Paths are always quoted to support whitespace and special characters.

```asdf
code: python:"sensors/poll.py"
code: rust:"analytics/average"
code: sh:"scripts/restart.sh"
code: uri:"https://cbs.example.com/fragments/v1/check_sensor"
code: uri:"grpc://codebase.local:9090/fragments/diagnostic"
```

URI backends and language backends are standardized identically from ASDF's perspective. Each backend registers with the runtime, provides its own configuration, and communicates through the executor protocol.

#### Named Fragment Reference

Reference a globally defined fragment by name:

```asdf
code: check_online
```

#### Inline Code (@-syntax)

Embed code directly in the operation using the `@`-syntax with customizable delimiters (the same mechanism used for global fragments).

Each backend defines its own convention for declaring inputs and returning results within inline code blocks.

For **Python**:

- The **first statement** is an optional **signature tuple** listing input stream names as local variables — the runtime binds each declared `inputs` stream value to the corresponding name. Omit for operations with no inputs.
- Each input is the direct Python value for its ASDF type: a `Float` stream is a `float`, `String` is `str`, `Bool` is `bool`, record types are objects with attribute access. Optional Python type hints can be added: `(name:float, msg:str)`.
- Use `return` to produce output. The value must match the output dimension: a single value for one output stream, a tuple (in `outputs` declaration order) for multiple, or `yield` to push values incrementally.

For **sh** (and compatible shell backends):

- The **first line** is an optional **signature** `(VAR1 VAR2 ...)` — uppercase, no commas — listing local variable names in order. The backend binds the declared `inputs` positionally to these names; they do not need to match the ASDF stream names.
- The script uses `$VAR1` to access the injected values.
- The script's stdout becomes the output. For multiple outputs, emit lines in `outputs` declaration order.
- Global fragments use the same convention and are fully self-contained.

```asdf
# Reusable fragment: positional inputs SRC, DEST_IP, DEST_PATH
fragment copy_to_server = sh @ {:
    (SRC DEST_IP DEST_PATH)
    scp "$SRC" "root@$DEST_IP:$DEST_PATH"
:}

operation check_host {
    in:     [host_url]
    effect: {sensor_online -> ?}
    code: sh @ {:
        (HOST_URL)
        curl -sf "$HOST_URL/health" > /dev/null
    :}
}

# Operation in binds positionally to the fragment's (SRC DEST_IP DEST_PATH)
operation copy_file {
    in:     [local_path, dest_ip, dest_path]
    effect: {dest_actual -> 1}
    code: copy_to_server
}

operation poll_temperature {
    out: [temperature]
    code: python @ {:
        import random
        return round(random.uniform(18.0, 35.0), 1)
    :}
}

operation scale_temperature {
    in:  [temperature]
    out: [fahrenheit]
    code: python @ {:
        (temperature,)
        return temperature * 1.8 + 32
    :}
}

operation compare_checksums {
    in:  [local_checksum, dest_checksum]
    out: [match]
    code: python @ {:
        (local_checksum:str, dest_checksum:str)
        return local_checksum == dest_checksum
    :}
}
```

When the backend receives inline code via the `@`-syntax, it creates a function on its side and returns a temporary reference using the naming convention `<backend>:<model>_<operation_name>_code_<count>` (e.g., `python:sensor_monitor_scale_temperature_code_1`).

### Global Fragments

Top-level code fragment definitions for reuse across operations. Fragments use the `@`-syntax with customizable delimiters to safely embed code that may contain braces or other special characters.

#### Declaration

```asdf
fragment <name> = <language> @ <delimiter>
```

The `@` keyword introduces an inline code block. The delimiter mechanism works as follows:

1. The token after `@` is a **start flag** with the pattern: `<some_id><symbol_sequence>`
2. The **end flag** is the **mirrored reversed symbol sequence** followed by `<some_id>`
3. Mirroring applies only to bracket-type characters: `(` ↔ `)`, `[` ↔ `]`, `{` ↔ `}`, `<` ↔ `>`
4. Underscores and digits are NOT treated as symbols; they are part of the identifier portion

The simplest form uses an empty identifier with just `{:` and `:}`:

```asdf
fragment check_online = sh @ {:
    curl -sf "$SENSOR_URL/health" > /dev/null && echo "1" || echo "0"
:}

fragment compute_stats = python @ {:
    (readings,)
    import statistics
    values = [r.value for r in readings]
    return (
        statistics.mean(values),
        statistics.stdev(values) if len(values) > 1 else 0,
    )
:}
```

For code that contains the default closing sequence `:}`, a custom delimiter can be used:

```asdf
fragment complex_code = python @ name>{:+
    # Code here can safely contain :} without issues
    data = {"key": "value"}
    if data:
        process(data)
+:}<name
```

In this example, the start flag is `name>{:+`. The identifier part is `name`, and the symbol sequence is `>{:+`. The end flag mirrors and reverses the symbol sequence (`+:}<`) and appends the identifier (`name`), producing `+:}<name`.

#### Reference in Operations

```asdf
operation check_sensor {
    code: check_online
}

operation analyze_readings {
    in: [raw_readings]
    code: compute_stats
}
```

### Non-Functional Specifications

Key-value pairs that inform the planner's operation selection. The parser does not interpret the structure of spec values -- all values after `:` are treated as raw strings, to be parsed and interpreted by planner plugins.

```asdf
spec: {
    resource.memory: 500MB
    complexity.time: O(n)
    type: network
    cost: 10
    reliability: 0.95
}
```

Spec keys can use dot notation for namespacing (e.g., `resource.memory`, `complexity.time`).

The planner has built-in mechanisms for cost calculation, resource management, and data-dependent analysis. These handle common spec keys like `cost` out of the box. User-supplied plugins can extend these default mechanisms with additional spec key interpretations (see [STACK.md](STACK.md) for plugin system details). Unknown keys are ignored, allowing models to carry metadata for plugins not yet installed.

The user specifies which planner plugins to use in the `.asdf` file.

Values can use the `@`-syntax for multiline content:

```asdf
spec: {
    cost: 10
    description: @ {:
        This operation performs a full diagnostic
        of the sensor array and takes approximately
        5 minutes to complete.
    :}
}
```

### Full Example

```asdf
# A recovery operation -- declares effect for planner use
operation restart_sensor {
    when:   sensor_online == 0
    effect: {
        sensor_online -> ?         # might fix the sensor
    }
    code: sh:"sensors/restart.sh"
    spec: {
        cost: 10
        latency: high
    }
}

# A routine polling operation -- no effect, not used by planner
operation poll_sensor {
    out: [raw_readings]
    code: python:"sensors/poll.py"
    spec: {
        cost: 1
    }
}

# A heavy recovery operation -- definite effects, high cost
operation full_diagnostic {
    in:     [raw_readings]
    effect: {
        system_healthy -> ok
        sensor_online -> 1
        data_fresh -> 1
    }
    code: python:"diagnostics/full_check.py"
    spec: {
        cost: 50
        latency: high
        complexity: O(n^2)
    }
}
```

## Goals

### Declaration

```asdf
goal <name> {
    <status_constraint>
    ...
}
```

A goal is a named set of constraints on statuses. Constraints within a goal body are combined with implicit AND -- all listed constraints must hold simultaneously for the goal to be satisfied. Constraints support the same logical expressions as operation conditions, including the `in` operator:

```asdf
goal maintain_health {
    system_healthy == ok
    sensor_online == 1
    data_fresh == 1
}

goal minimal_operation {
    sensor_online == 1
}

goal acceptable_state {
    system_healthy in <ok, degraded>
}
```

Goals are **declared but not active** by default. They must be activated in a `task` block or via the API. When active, the planner monitors the constraints and searches for operations to restore them when violated.

Multiple goals can be active simultaneously. If goals conflict (require contradictory status values), the runtime reports an error.

## Processes

Processes define *how* and *when* operations execute. They are built from composable primitives.

### Declaration

```asdf
process <name> {
    <statements>
}
```

### Statements

All process statements follow a uniform pattern: an identifier with optional arguments and an optional block.

| Primitive | Description |
|---|---|
| `loop { ... }` | Repeat a block indefinitely |
| `on(condition) { ... }` | React when a condition expression becomes true |
| `delay(duration)` | Pause execution |
| `run(operation)` | Execute a specific operation |
| `set(status, value)` | Change a status value |
| `if condition { ... } [else { ... }]` | Conditional execution |

**`loop { ... }`** -- repeat a block indefinitely:
```asdf
process monitor {
    loop {
        run(poll_sensor)
        delay(30s)
    }
}
```

**`on(condition) { ... }`** -- trigger on the `false → true` transition of a condition expression:
```asdf
process alert_handler {
    on(not alert_message.null) {
        run(notify_admin)
    }
}
```

**`delay(duration)`** -- pause before continuing:
```asdf
delay(5s)
```

**`run(operation)`** -- execute an operation directly:
```asdf
run(check_sensor)
```

**`set(status, value)`** -- change a status value:
```asdf
set(data_fresh, 0)
set(system_healthy, degraded)
```

**`if <condition> { ... } [else { ... }]`** -- conditional execution:
```asdf
if system_healthy == critical {
    run(full_diagnostic)
} else {
    run(log_status)
}
```

### Composition

Statements nest and compose freely:

```asdf
# Poll every 30 seconds
process sensor_polling {
    loop {
        run(poll_sensor)
        delay(30s)
    }
}

# Retry with backoff
process sensor_recovery {
    on(sensor_online == 0) {
        run(restart_sensor)
        delay(10s)
        if sensor_online == 0 {
            delay(30s)
            run(restart_sensor)
        }
    }
}
```

Processes are **declared but not active** by default. They must be started in a `task` block or via the API. All active processes run in parallel.

## Tasks

Tasks define activation configurations -- which processes to run and which goals to pursue. Each task describes a self-sufficient set of activations.

### Declaration

```asdf
task <name> {
    run <process_or_task_name> [, <name>, ...]
    want <goal_name> [, <goal_name>, ...]
    ...
}
```

- `run` starts declared processes. Multiple targets can be specified in a single statement, separated by commas.
- `want` activates declared goals (the planner begins monitoring their constraints). Multiple targets can be specified in a single statement, separated by commas.
- Tasks can include other tasks by name, incorporating their activations.

### Example

```asdf
task full_monitoring {
    run sensor_polling, freshness_tracker
    run alert_handler, emergency_recovery
    want maintain_health
}

task minimal {
    run sensor_polling
    want minimal_operation
}

task main {
    run sensor_polling, alert_handler, emergency_recovery
    full_monitoring
    minimal
}
```

When running an `.asdf` file, the user specifies a task name. If no task is specified, the `main` task runs (if present). Only one task is active at a time, but goals and processes can be added or removed dynamically via the API after startup.

## Modes

Run modes define named sets of non-functional requirements that can be selected when running the model:

```asdf
mode safe {
    resource.memory: stable
    type.priority: network > local
}

mode performance {
    resource.memory: unlimited
    type.priority: local > network
}
```

Mode values follow the same raw-string convention as spec values. The user selects a mode when starting the model. When the user defines a new requirement at runtime (e.g., via the CLI command `/require resources.memory: < 1GB`), the active mode becomes `custom`. The user can restore a named mode with the `/mode` CLI command (e.g., `/mode safe`).

Non-functional requirements can also be set programmatically via API methods.

Values inside modes can use the `@`-syntax for multiline content.

## Preprocessing Pipeline

Before the PEG parser runs, a **preprocessor** scans the raw source and extracts every `@`-syntax inline code block. This step is necessary because block content is arbitrary text that may contain characters (braces, colons, etc.) that would otherwise confuse the grammar.

### What the preprocessor does

For each occurrence of `@ <start_flag> ... <end_flag>` in the source:

1. The `@` marker and following whitespace are consumed.
2. The start flag immediately after the whitespace is parsed (see delimiter rules below).
3. The matching end flag is located; everything between the two flags is extracted as the block content.
4. The entire `@ <start_flag> ... <end_flag>` span is replaced with `@ __inline_<n>`, where `n` is the zero-based index of the block in source order.

`__inline_<n>` is a regular ASDF identifier. The PEG grammar therefore sees `@ identifier` in every position where an inline block appeared.

### Delimiter rules

A *start flag* is the maximal non-whitespace token immediately following `@`. It is split into two parts for end-flag computation — both parts may be empty:

- **`id_part`** — leading `[a-zA-Z0-9_]` characters.
- **`symbol_seq`** — remaining characters that are not alphanumeric, not `_`, and not whitespace.

The *end flag* is derived from the start flag by:

1. Reversing `symbol_seq`.
2. Mirroring bracket characters in the reversed sequence: `(↔)`, `[↔]`, `{↔}`, `<↔>`.
3. Appending `id_part`.

When `symbol_seq` is empty the end flag equals the start flag (heredoc-style).

| Start flag | `id_part` | `symbol_seq` | Reversed+mirrored | End flag |
|---|---|---|---|---|
| `{:` | `` | `{:` | `:}` | `:}` |
| `---` | `` | `---` | `---` | `---` |
| `name>{:+` | `name` | `>{:+` | `+:}<` | `+:}<name` |
| `EOF` | `EOF` | `` | `` | `EOF` |

### Placeholder format

Placeholders use the form `__inline_<n>` (double-underscore prefix). This format is a reserved namespace — user code must not define identifiers matching `__inline_*`.

### Inline block lookup

After preprocessing, the caller maps each `__inline_<n>` placeholder back to its extracted `InlineBlock` (content, start flag, end flag) using the index `n`. The PEG parser treats the placeholder as an opaque identifier and delegates content interpretation to the appropriate backend.

## Formal Grammar (EBNF)

```ebnf
(* === ASDF-Lang Formal Grammar === *)

program          = { top_level_decl } ;

top_level_decl   = type_decl
                 | fragment_decl
                 | model_decl ;

(* --- Models --- *)

model_decl       = "model" , identifier , [ "from" , identifier ] , "{"
                   , { model_member }
                   , "}" ;

model_member     = import_decl
                 | binding_decl
                 | stream_decl
                 | status_decl
                 | operation_decl
                 | goal_decl
                 | process_decl
                 | task_decl
                 | mode_decl
                 | model_decl ;

(* --- Imports --- *)

import_decl      = "import" , identifier
                 | "~import" , identifier ;

binding_decl     = qualified_id , "~" , qualified_id ;

qualified_id     = identifier , { "." , identifier } ;

(* --- Types --- *)

type_decl        = "type" , identifier , "=" , type_expr ;

type_expr        = primitive_type
                 | record_type
                 | list_type
                 | enum_type
                 | identifier
                 | type_expr , "?" ;                (* optional / nullable *)

primitive_type   = "Int" | "Float" | "String" | "Bool" | "Bytes" ;

record_type      = "{" , field_def , { sep , field_def } , [ sep ] , "}" ;
field_def        = identifier , ":" , type_expr ;

list_type        = "[" , type_expr , "]" ;

enum_type        = "enum" , "(" , identifier , { "," , identifier } , ")" ;

sep              = "," | NEWLINE ;

(* --- Streams --- *)

stream_decl      = "stream" , identifier , ":" , type_expr
                   , [ "=" , stream_expr ] ;

stream_expr      = literal
                 | qualified_id
                 | combinator_call
                 | stream_expr , "|>" , pipe_stage
                 | "(" , stream_expr , ")" ;

combinator_call  = combinator_name , "(" , stream_expr
                   , { "," , stream_expr } , ")" ;
combinator_name  = "combineLatest" | "merge" | "zip" | "concat"
                 | "switchMap" | "withLatest" ;

pipe_stage       = function_call ;

function_call    = identifier , "(" , [ arg , { "," , arg } ] , ")" ;
arg              = stream_expr | lambda | literal
                 | "." , identifier ;                (* field access shorthand *)

lambda           = params , "=>" , expr ;
params           = identifier
                 | "(" , [ param , { "," , param } ] , ")" ;
param            = identifier | destructure ;
destructure      = "[" , identifier , { "," , identifier } , "]"
                 | "{" , identifier , { "," , identifier } , "}" ;

expr             = literal
                 | qualified_id
                 | expr , bin_op , expr
                 | "(" , expr , ")"
                 | function_call
                 | string_interp ;

bin_op           = "+" | "-" | "*" | "/" | "%" | ">"  | "<"
                 | ">=" | "<=" | "==" | "!=" ;

string_interp    = '"' , { char | "{" , expr , "}" } , '"' ;

literal          = integer | float | string | "true" | "false" | "null"
                 | "0" | "1" ;                       (* boolean shorthand *)
integer          = [ "+" | "-" ] , digit , { digit } , [ suffix ] ;
float            = [ "+" | "-" ] , [ digit , { digit } ] , "." , digit , { digit }
                   , [ ( "e" | "E" ) , [ "+" | "-" ] , digit , { digit } ] ;
suffix           = letter , { letter | digit | "_" } ;
string           = '"' , { any_char - '"' } , '"' ;

(* --- Statuses --- *)

status_decl      = "status" , identifier , ":" , status_type
                   , [ "=" , ( status_value | stream_expr ) ] ;
status_type      = "Bool" | enum_type | identifier ;
status_value     = literal | identifier | "?" ;    (* ? = undefined *)

(* --- Operations --- *)

operation_decl   = "operation" , identifier , "{"
                   , { operation_field }
                   , "}" ;

operation_field  = "in"     , ":" , ref_array
                 | "out"    , ":" , ref_array
                 | "when"   , ":" , logic_expr
                 | "effect" , ":" , effect_set
                 | "code"   , ":" , code_ref
                 | "spec"   , ":" , spec_block ;

ref_array        = "[" , [ ref_item , { sep , ref_item } ] , "]" ;
ref_item         = [ "&" ] , qualified_id ;        (* & = status dereference *)

logic_expr       = comparison
                 | in_expr
                 | "not" , logic_expr
                 | logic_expr , "and" , logic_expr
                 | logic_expr , "or"  , logic_expr
                 | "(" , logic_expr , ")" ;
comparison       = qualified_id , comparison_op , status_value ;
comparison_op    = "==" | "!=" | ">" | "<" | ">=" | "<=" ;
in_expr          = qualified_id , "in" , union_type ;
union_type       = "<" , status_value , { "," , status_value } , ">" ;

effect_set       = "{" , [ effect , { sep , effect } ] , "}" ;
effect           = qualified_id , "->" , effect_value ;
effect_value     = status_value | "?" ;              (* ? = reset to undefined; requires probe to re-determine *)

code_ref         = identifier , ":" , string          (* backend:"uri" *)
                 | identifier , "@" , identifier       (* preprocessed inline block *)
                 | identifier ;                       (* named fragment ref *)

spec_block       = "{" , { spec_entry , [ sep ] } , "}" ;
spec_entry       = spec_key , ":" , raw_value ;
spec_key         = identifier , { "." , identifier } ;
raw_value        = { any_char - ( NEWLINE | sep ) }   (* raw string until end of line *)
                 | "@" , identifier ;                 (* preprocessed inline block *)

(* --- Goals --- *)

goal_decl        = "goal" , identifier , "{"
                   , { logic_expr }                   (* implicitly ANDed *)
                   , "}" ;

(* --- Processes --- *)

process_decl     = "process" , identifier , "{"
                   , { statement }
                   , "}" ;

statement        = call_statement
                 | set_statement
                 | if_statement
                 | binding_decl ;

call_statement   = identifier , [ "(" , [ arg_list ] , ")" ] , [ block ] ;
                   (* "on" takes a logic_expr as its argument *)
arg_list         = call_arg , { "," , call_arg } ;
call_arg         = qualified_id | literal | logic_expr ;

set_statement    = "set" , "(" , qualified_id , "," , status_value , ")" ;

if_statement     = "if" , logic_expr , block , [ "else" , block ] ;

block            = "{" , { statement } , "}" ;

(* --- Tasks --- *)

task_decl        = "task" , identifier , "{"
                   , { task_statement }
                   , "}" ;

task_statement   = "run" , identifier , { "," , identifier }
                 | "want" , identifier , { "," , identifier }
                 | identifier ;                       (* task inclusion by name *)

(* --- Modes --- *)

mode_decl        = "mode" , identifier , "{"
                   , { mode_entry , [ sep ] }
                   , "}" ;

mode_entry       = spec_key , ":" , raw_value ;

(* --- Fragments --- *)

fragment_decl    = "fragment" , identifier , "=" , identifier
                   , "@" , identifier ;

(* --- Inline block delimiters (handled by preprocessor, not PEG grammar) ---
   delimited_block  = start_flag , (* opaque content until matching end_flag *) ;
   start_flag       = non_whitespace_token ;          (* maximal run of non-whitespace chars *)
   end_flag         = mirrored_reversed_symbol_seq , id_part ;
   id_part          = { letter | digit | "_" } ;      (* may be empty *)
   symbol_seq       = { symbol } ;                    (* may be empty; pure-id flag → end=start *)
   symbol           = (* any non-alphanumeric, non-underscore, non-whitespace character *) ;
                      (* bracket chars are mirrored: ( <-> ), [ <-> ], { <-> }, < <-> > *)
   See the "Preprocessing Pipeline" section for the extraction algorithm.
--- *)

(* --- Lexical --- *)

identifier       = letter , { letter | digit | "_" } ;
letter           = "a"-"z" | "A"-"Z" | "_" ;
digit            = "0"-"9" ;
```

## Reserved Words

```
type stream status operation goal process task model mode
fragment import as from in
in out when effect code spec
loop on delay run set if else want
not and or
true false null
enum Bool Int Float String Bytes
combineLatest merge zip concat switchMap withLatest
map filter scan window debounce throttle distinct
take skip flatMap
```

### Built-in Stream Property Names

The following identifiers are reserved as built-in properties on every stream and must not be used as stream or status names:

```
null  ready
```

## Complete Example

A sensor monitoring system that tracks temperature, detects anomalies, manages data freshness, and auto-recovers from failures:

```asdf
# === Types ===

type Temperature = Float
type SensorReading = {
    sensor_id: String
    value: Temperature
    timestamp: Int
}

# === Fragments ===

fragment quick_health = sh @ {:
    curl -sf "$SENSOR_URL/health" > /dev/null && echo "1" || echo "0"
:}

# === Model ===

model sensor_monitor {
    import alerts

    # === Streams ===

    stream raw_readings: SensorReading?

    stream avg_temperature: Temperature? =
        raw_readings
        |> window(60s)
        |> map(avg(.value))

    stream max_temperature: Temperature? =
        raw_readings
        |> window(5m)
        |> map(max(.value))

    stream threshold: Temperature = 100.0

    stream alert_message: String? =
        combineLatest(avg_temperature, threshold)
        |> filter(([temp, thresh]) => temp > thresh)
        |> map(([temp, _]) => "High temperature: {temp}")

    stream readings_per_minute: Int? =
        raw_readings
        |> window(60s)
        |> map(count)

    # Bind alert_message to imported alerts model
    alert_message ~ alerts.incoming

    # === Statuses ===

    status sensor_online: Bool = 0
    status system_healthy: enum(ok, degraded, critical) = ok
    status data_fresh: Bool = 0

    # === Operations ===

    # Routine: polls sensor on schedule, no effect (planner won't use this)
    operation poll_sensor {
        out: [raw_readings]
        code: python:"sensors/poll.py"
        spec: { cost: 1 }
    }

    # Recovery: attempts to restore sensor (planner can select this)
    operation restart_sensor {
        when:   sensor_online == 0
        effect: {
            sensor_online -> ?
        }
        code: sh:"sensors/restart.sh"
        spec: {
            cost: 10
            latency: high
        }
    }

    # Recovery: refreshes data by forcing a read (planner can select this)
    operation refresh_data {
        out:    [raw_readings]
        when:   sensor_online == 1
        effect: {
            data_fresh -> ?
        }
        code: python:"sensors/poll.py"
        spec: {
            cost: 5
            latency: medium
        }
    }

    # Recovery: expensive nuclear option (planner uses as fallback)
    operation full_diagnostic {
        in:     [raw_readings]
        effect: {
            system_healthy -> ok
            sensor_online -> 1
            data_fresh -> 1
        }
        code: python:"diagnostics/full_check.py"
        spec: {
            cost: 50
            latency: high
            complexity: O(n^2)
        }
    }

    # Routine: sends notification, no effect
    operation notify_admin {
        in:   [alert_message]
        when: system_healthy != critical
        code: python:"alerts/notify.py"
        spec: {
            cost: 5
            latency: medium
        }
    }

    # Uses remote code from a Code Base Server
    operation deep_analysis {
        in:   [raw_readings]
        when: sensor_online == 1 and data_fresh == 1
        code: uri:"https://cbs.example.com/fragments/v1/deep_analysis@1.2"
        spec: {
            cost: 30
            latency: high
            complexity: O(n^2)
        }
    }

    # Uses inline code
    operation quick_health_check {
        effect: {
            sensor_online -> ?
        }
        code: sh @ {:
            curl -sf "$SENSOR_URL/health" > /dev/null
        :}
        spec: { cost: 1 }
    }

    # === Goals ===

    goal maintain_health {
        system_healthy == ok
        sensor_online == 1
        data_fresh == 1
    }

    goal minimal_operation {
        sensor_online == 1
    }

    goal acceptable_state {
        system_healthy in <ok, degraded>
    }

    # === Processes ===

    # Poll sensor every 30 seconds
    process sensor_polling {
        loop {
            run(poll_sensor)
            delay(30s)
        }
    }

    # Mark data as stale if not refreshed within 2 minutes
    process freshness_tracker {
        loop {
            delay(2m)
            set(data_fresh, 0)
        }
    }

    # React to alerts
    process alert_handler {
        on(not alert_message.null) {
            run(notify_admin)
        }
    }

    # React to critical state
    process emergency_recovery {
        on(system_healthy == critical) {
            run(full_diagnostic)
        }
    }

    # === Tasks ===

    task full_monitoring {
        run sensor_polling, freshness_tracker
        run alert_handler, emergency_recovery
        want maintain_health
    }

    task minimal {
        run sensor_polling
        want minimal_operation
    }

    task main {
        full_monitoring
    }

    # === Modes ===

    mode safe {
        resource.memory: stable
        type.priority: network > local
    }

    mode performance {
        resource.memory: unlimited
        type.priority: local > network
    }
}
```

## Extension Points

The grammar is designed for extensibility:

- **New combinator names**: additional reactive combinators can be registered at runtime and used in pipe stages without grammar changes (they follow the `identifier(args)` pattern).
- **New spec keys**: non-functional specification keys are open-ended; plugins interpret the keys they recognize and ignore others.
- **New process statements**: since process statements use the uniform `identifier(args) [block]` pattern, new built-in functions (e.g., `fork`, `await`, `emit`) can be added without grammar changes.
- **New backend types**: additional `backend:"uri"` schemes can be registered for new backends or transport protocols.
- **Custom delimiters**: the `@`-syntax delimiter mechanism allows embedding arbitrary code regardless of its content.
