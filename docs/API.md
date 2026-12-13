# ASDF HTTP / WebSocket API Reference

The API server is embedded in `asdf-cli` and starts automatically when the CLI runs. By default it listens on `http://127.0.0.1:7070`.

---

## Configuration

Config file (`./asdf.toml` or `~/.config/asdf/config.toml`):

```toml
[server]
host = "127.0.0.1"
port = 7070

[log]
level = "info"       # trace | debug | info | warn | error
```

CLI overrides: `--host <HOST>` and `--port <PORT>`.

---

## REST Endpoints

All JSON endpoints use `Content-Type: application/json`.

### `GET /`

Returns the embedded single-page web UI (HTML).

---

### `GET /api/models`

List all loaded model definitions and their running status.

**Response `200`**:
```json
[
  {
    "name": "adaptive_monitor",
    "running": true,
    "tasks": ["monitor", "doctor"]
  }
]
```

---

### `GET /api/models/:name`

Full static definition of a model (graph structure, operations, goals, etc.).

**Response `200`**:
```json
{
  "name": "adaptive_monitor",
  "streams": [
    { "name": "temperature", "ty": "Float" },
    { "name": "raw_temperature", "ty": { "Optional": "Float" } }
  ],
  "statuses": [
    { "name": "monitor_up", "ty": "Bool", "default": "false" },
    { "name": "temp_state", "ty": { "Enum": ["cold", "warm", "hot"] }, "default": "cold" }
  ],
  "operations": [
    {
      "name": "poll_temperature",
      "inputs": [],
      "outputs": ["raw_temperature"],
      "condition": null,
      "effects": [
        { "target": "monitor_up", "values": ["true"] }
      ],
      "code": "BackendUri { backend: \"python\", uri: \"poll\" }"
    }
  ],
  "goals": [
    {
      "name": "monitor_running",
      "constraints": [{ "cmp": { "lhs": "monitor_up", "op": "==", "rhs": "true" } }]
    }
  ],
  "processes": ["status_updater"],
  "tasks": [
    { "name": "doctor", "processes": ["status_updater"], "goals": ["monitor_running"] }
  ]
}
```

**Response `404`**: `{ "error": "model not found" }`

---

### `GET /api/models/:name/state`

Current runtime state of a running model instance (status values + stream values).

**Response `200`**:
```json
{
  "model": "adaptive_monitor",
  "statuses": {
    "monitor_up": { "value": "false", "ty": "Bool" },
    "temp_state":  { "value": "warm",  "ty": { "Enum": ["cold", "warm", "hot"] } }
  },
  "streams": {
    "temperature": 23.4,
    "raw_temperature": null
  }
}
```

**Response `404`**: `{ "error": "model not running" }`

---

### `POST /api/models/:name/statuses/:key`

Set a status value.

**Request body**:
```json
{ "value": "true" }
```

For `Bool` statuses: `"true"` / `"false"` / `"1"` / `"yes"`.
For `Enum` statuses: any declared variant name.

**Response `200`**: `{ "ok": true }`
**Response `400`**: `{ "error": "status not found" }`
**Response `404`**: `{ "error": "model not found" }`

---

### `POST /api/models/:name/streams/:key`

Inject a value into a stream.

**Request body**:
```json
{ "value": 42.5 }
```

The `value` field is any JSON value (number, string, boolean, array, object, null).

**Response `200`**: `{ "ok": true }`
**Response `404`**: `{ "error": "..." }`

---

### `POST /api/models/:name/start`

Activate a task on a model, spawning its processes and goal monitors.

**Request body**:
```json
{ "task": "doctor" }
```

`task` defaults to `"default"` if omitted.

**Response `200`**: `{ "ok": true, "task": "doctor" }`
**Response `400`**: `{ "error": "task not found: doctor" }`

---

### `POST /api/models/:name/stop`

Stop a running model instance (signals all spawned tasks to terminate).

**Response `200`**: `{ "ok": true }`
**Response `404`**: `{ "error": "model not running" }`

---

## Model Definition CRUD

These endpoints mutate the in-memory model definition at runtime (hot-patching where supported). All successful responses return `{ "ok": true, "model": <full model detail> }`.

### Streams

#### `POST /api/models/:name/def/streams`

Add a stream declaration.

**Request body**:
```json
{ "name": "cpu_temp", "ty": "Float" }
```

`ty` defaults to `"Float"` if omitted. Accepted type strings: `"Int"`, `"Float"`, `"String"`, `"Bool"`, `"Bytes"`.

**Response `200`**: `{ "ok": true, "model": { ... } }`
**Response `400`**: `{ "error": "name required" }`
**Response `404`**: `{ "error": "model not found" }`
**Response `409`**: `{ "error": "stream already exists" }`

---

#### `PUT /api/models/:name/def/streams/:key`

Update a stream's type or expression. Only supplied fields are changed.

**Request body** (all fields optional):
```json
{ "ty": "Int", "expr": "raw_temp * 1.8 + 32" }
```

Pass `"expr": null` to clear a derived expression.

**Response `200`**: `{ "ok": true, "model": { ... } }`
**Response `404`**: `{ "error": "stream not found" }` / `{ "error": "model not found" }`

---

#### `DELETE /api/models/:name/def/streams/:key`

Remove a stream. Cascades: removes owned statuses (e.g. `stream.ready`, `stream.null`) and drops the stream from all operation `in`/`out` lists.

**Response `200`**: `{ "ok": true, "model": { ... } }`
**Response `404`**: `{ "error": "stream not found" }` / `{ "error": "model not found" }`

---

#### `POST /api/models/:name/def/streams/:key/rename`

Rename a stream and cascade all references (owned statuses, operation I/O, stream expressions, binding tables, running scope).

**Request body**:
```json
{ "new_name": "ambient_temp" }
```

**Response `200`**: `{ "ok": true, "model": { ... } }`
**Response `400`**: `{ "error": "new_name required" }`
**Response `404`**: `{ "error": "stream not found" }` / `{ "error": "model not found" }`
**Response `409`**: `{ "error": "name already exists" }`

---

### Statuses

#### `POST /api/models/:name/def/statuses`

Add a status declaration.

**Request body**:
```json
{ "name": "heater_on", "ty": "Bool", "default": "false" }
```

`ty` defaults to `"Bool"`. Use `"enum(a, b, c)"` for enum types. `default` is optional.

**Response `200`**: `{ "ok": true, "model": { ... } }`
**Response `400`**: `{ "error": "name required" }`
**Response `404`**: `{ "error": "model not found" }`
**Response `409`**: `{ "error": "status already exists" }`

---

#### `PUT /api/models/:name/def/statuses/:key`

Update a status's type or default. Only supplied fields are changed.

**Request body** (all optional):
```json
{ "ty": "enum(off, low, high)", "default": "off" }
```

Pass `"default": null` to clear the default.

**Response `200`**: `{ "ok": true, "model": { ... } }`
**Response `404`**: `{ "error": "status not found" }` / `{ "error": "model not found" }`

---

#### `DELETE /api/models/:name/def/statuses/:key`

Remove a status. Cascades: strips the status from all operation effects, `status_outputs`, and conditions.

**Response `200`**: `{ "ok": true, "model": { ... } }`
**Response `404`**: `{ "error": "status not found" }` / `{ "error": "model not found" }`

---

### Operations

#### `POST /api/models/:name/def/operations`

Add an operation. Hot-patches the running scope immediately.

**Request body**:
```json
{
  "name": "poll_sensor",
  "inputs": [],
  "outputs": ["raw_temp"],
  "effects": [{ "target": "monitor_up", "values": ["true"] }],
  "code": { "backend": "python", "uri": "poll" }
}
```

`code` forms: `{ "backend": "python", "uri": "poll" }` (backend URI), `{ "backend": "python", "code": "..." }` (inline), or a plain string (named backend). All fields except `name` are optional.

**Response `200`**: `{ "ok": true, "model": { ... } }`
**Response `400`**: `{ "error": "name required" }`
**Response `404`**: `{ "error": "model not found" }`
**Response `409`**: `{ "error": "operation already exists" }`

---

#### `PUT /api/models/:name/def/operations/:key`

Update an operation. Only supplied fields are changed. Hot-patches immediately.

Pass `"condition": null` to clear the condition.

**Response `200`**: `{ "ok": true, "model": { ... } }`
**Response `404`**: `{ "error": "operation not found" }` / `{ "error": "model not found" }`

---

#### `DELETE /api/models/:name/def/operations/:key`

Remove an operation and clear any hot-patch override for it.

**Response `200`**: `{ "ok": true, "model": { ... } }`
**Response `404`**: `{ "error": "operation not found" }` / `{ "error": "model not found" }`

---

### Goals

#### `POST /api/models/:name/def/goals`

Add a goal.

**Request body**:
```json
{
  "name": "monitor_running",
  "constraints": [{ "cmp": { "lhs": "monitor_up", "op": "==", "rhs": "true" } }]
}
```

**Response `200`**: `{ "ok": true, "model": { ... } }`
**Response `400`**: `{ "error": "name required" }`
**Response `404`**: `{ "error": "model not found" }`

---

#### `PUT /api/models/:name/def/goals/:key`

Replace a goal's constraint list.

**Request body**:
```json
{ "constraints": [{ "cmp": { "lhs": "temp_state", "op": "==", "rhs": "warm" } }] }
```

**Response `200`**: `{ "ok": true, "model": { ... } }`
**Response `404`**: `{ "error": "goal not found" }` / `{ "error": "model not found" }`

---

#### `DELETE /api/models/:name/def/goals/:key`

Remove a goal. Cascades: drops the goal from all task `want` lists.

**Response `200`**: `{ "ok": true, "model": { ... } }`
**Response `404`**: `{ "error": "goal not found" }` / `{ "error": "model not found" }`

---

### Tasks

#### `POST /api/models/:name/def/tasks`

Add a task.

**Request body**:
```json
{ "name": "doctor", "processes": ["status_updater"], "goals": ["monitor_running"] }
```

**Response `200`**: `{ "ok": true, "model": { ... } }`
**Response `400`**: `{ "error": "name required" }`
**Response `404`**: `{ "error": "model not found" }`

---

#### `PUT /api/models/:name/def/tasks/:key`

Update a task's process and/or goal lists.

**Request body** (all optional):
```json
{ "processes": ["status_updater"], "goals": ["monitor_running", "temp_warm"] }
```

**Response `200`**: `{ "ok": true, "model": { ... } }`
**Response `404`**: `{ "error": "task not found" }` / `{ "error": "model not found" }`

---

#### `DELETE /api/models/:name/def/tasks/:key`

Remove a task.

**Response `200`**: `{ "ok": true, "model": { ... } }`
**Response `404`**: `{ "error": "task not found" }` / `{ "error": "model not found" }`

---

## Source Generation & Save

### `GET /api/models/:name/source`

Generate and return the ASDF source text for the current in-memory model definition. Optionally pass UI layout metadata to embed `#@ui pos:x,y` comments.

**Query parameters**:

| Parameter | Type | Description |
|---|---|---|
| `layout` | JSON string (URL-encoded) | Optional `LayoutMeta` object (see below) |

**Response `200`**:
```json
{ "source": "model adaptive_monitor {\n    stream temperature: Float\n    ...\n}\n" }
```

**Response `404`**: `{ "error": "model not found" }`

---

### `POST /api/models/:name/source/save`

Write the generated ASDF source to disk. Overwrites the original source file by default; supply `path` to save to a different location ("Save As").

**Request body**:
```json
{
  "layout": {
    "positions": { "stream:temperature": [120, 80], "op:poll_temperature": [300, 200] },
    "views": { "op:poll_temperature": "expanded" },
    "detachments": { "status:monitor_up": [500, 100] }
  },
  "path": "/optional/override/path.asdf"
}
```

All fields are optional. `layout` encodes UI node positions and view states so they are preserved as `#@ui` comments in the saved file.

**Response `200`**:
```json
{ "ok": true, "path": "/absolute/path/to/file.asdf" }
```

**Response `400`**: `{ "error": "no source file path known — use Save As" }` (no `path` given and no original file recorded)
**Response `404`**: `{ "error": "model not found" }`
**Response `500`**: `{ "error": "<fs error message>" }`

---

## WebSocket — `GET /ws/:name`

Upgrade to a WebSocket connection for real-time state streaming.

The connection is accepted regardless of whether the model is currently running. The server waits for the model to start and notifies the client when it does.

### Connection lifecycle

1. **Model not running** — server waits silently. A `model_def` push is still delivered if the definition is edited while stopped.
2. **Model starts** — server sends `model_started`, then an immediate full snapshot.
3. **While running** — server pushes a message on every status change, stream value change, operation output, or process phase transition.
4. **Model stops** — server sends `model_stopped` and returns to the waiting state. The connection stays open.
5. **Ping** — the server sends a WebSocket `Ping` frame every 25 seconds to keep the connection alive; clients must respond with `Pong` (browsers do this automatically).
6. **Disconnect** — send a `Close` frame to terminate cleanly.

### Server → client messages

All messages are JSON text frames. The `type` field distinguishes event messages from state snapshots.

#### State snapshot (no `type` field)

Sent on connect and on any status, stream, or output change. Contains the complete current state.

```json
{
  "model": "adaptive_monitor",
  "statuses": {
    "monitor_up": { "value": "true",  "ty": "Bool" },
    "temp_state":  { "value": "warm",  "ty": { "Enum": ["cold", "warm", "hot"] } }
  },
  "streams": {
    "temperature": 23.4,
    "raw_temperature": null
  },
  "processes": {
    "status_updater": "running"
  },
  "output_log": [
    "[poll_temperature] fetched 23.4",
    "[poll_temperature] fetched 24.1"
  ],
  "per_op_output": {
    "poll_temperature": ["fetched 23.4", "fetched 24.1"]
  },
  "cached_outputs": {
    "poll_temperature": ["23.4"]
  }
}
```

| Field | Description |
|---|---|
| `statuses` | All status values with their declared type. `ty` is `"Bool"` or `{ "Enum": [...] }`. |
| `streams` | All stream values. `null` means the stream has no value yet. |
| `processes` | Process name → current phase string (e.g. `"running"`, `"waiting"`, `"done"`). |
| `output_log` | Last 50 lines of combined operation output. Lines are prefixed `[op_name] `. |
| `per_op_output` | Same lines grouped by operation name. Key `"_"` holds unprefixed lines. |
| `cached_outputs` | Per-operation outputs marked as cached by the client. |

#### `model_started`

Sent when the model transitions from stopped to running.

```json
{ "type": "model_started", "task": "doctor" }
```

#### `model_stopped`

Sent when the running model instance is torn down.

```json
{ "type": "model_stopped" }
```

#### `process_phase`

Sent when a single process changes its execution phase (more granular than a full snapshot).

```json
{ "type": "process_phase", "process": "status_updater", "phase": "waiting" }
```

#### `model_def`

Sent when the model definition is changed via a `def` CRUD endpoint, both while running and while stopped. Contains the full model detail object (same shape as `GET /api/models/:name`).

```json
{ "type": "model_def", "model": { "name": "adaptive_monitor", "streams": [...], ... } }
```

### Client → server messages

The server accepts one incoming message type. All other messages are silently ignored.

#### `set_output_cached`

Mark or unmark an operation output as cached. The change is reflected in the next snapshot's `cached_outputs` field.

```json
{ "type": "set_output_cached", "operation": "poll_temperature", "output": "raw_temperature", "cached": true }
```

### Reconnection

The browser UI implements automatic reconnection with exponential back-off (starts at 2 s, caps at 30 s).

### Example (JavaScript)

```js
const ws = new WebSocket('ws://localhost:7070/ws/adaptive_monitor');

ws.onmessage = ({ data }) => {
  const msg = JSON.parse(data);

  if (msg.type === 'model_started') {
    console.log('model running, task:', msg.task);
  } else if (msg.type === 'model_stopped') {
    console.log('model stopped');
  } else if (msg.type === 'process_phase') {
    console.log(`process ${msg.process} → ${msg.phase}`);
  } else if (msg.type === 'model_def') {
    console.log('definition updated:', msg.model);
  } else {
    // Full state snapshot
    const { statuses, streams, processes, output_log } = msg;
    console.log('monitor_up:', statuses.monitor_up.value);
    console.log('temperature:', streams.temperature);
    console.log('status_updater phase:', processes.status_updater);
    console.log('last output:', output_log.at(-1));
  }
};

// Mark an output as cached
ws.send(JSON.stringify({
  type: 'set_output_cached',
  operation: 'poll_temperature',
  output: 'raw_temperature',
  cached: true,
}));
```

---

## curl examples

```bash
# List models
curl http://localhost:7070/api/models

# Get model structure
curl http://localhost:7070/api/models/adaptive_monitor

# Get live state
curl http://localhost:7070/api/models/adaptive_monitor/state

# Start a task
curl -X POST http://localhost:7070/api/models/adaptive_monitor/start \
     -H 'Content-Type: application/json' \
     -d '{"task":"doctor"}'

# Set a status
curl -X POST http://localhost:7070/api/models/adaptive_monitor/statuses/monitor_up \
     -H 'Content-Type: application/json' \
     -d '{"value":"true"}'

# Stop a model
curl -X POST http://localhost:7070/api/models/adaptive_monitor/stop \
     -H 'Content-Type: application/json' \
     -d '{}'

# WebSocket (using websocat)
websocat ws://localhost:7070/ws/adaptive_monitor

# Add a stream
curl -X POST http://localhost:7070/api/models/adaptive_monitor/def/streams \
     -H 'Content-Type: application/json' \
     -d '{"name":"cpu_temp","ty":"Float"}'

# Rename a stream
curl -X POST http://localhost:7070/api/models/adaptive_monitor/def/streams/cpu_temp/rename \
     -H 'Content-Type: application/json' \
     -d '{"new_name":"ambient_temp"}'

# Update an operation
curl -X PUT http://localhost:7070/api/models/adaptive_monitor/def/operations/poll_temperature \
     -H 'Content-Type: application/json' \
     -d '{"code":{"backend":"python","uri":"poll_v2"}}'

# Get generated source
curl http://localhost:7070/api/models/adaptive_monitor/source

# Save source to disk (overwrite original file)
curl -X POST http://localhost:7070/api/models/adaptive_monitor/source/save \
     -H 'Content-Type: application/json' \
     -d '{}'

# Save As — write to a new path
curl -X POST http://localhost:7070/api/models/adaptive_monitor/source/save \
     -H 'Content-Type: application/json' \
     -d '{"path":"/tmp/adaptive_monitor_backup.asdf"}'
```
