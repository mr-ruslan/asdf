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

## WebSocket — `GET /ws/:name`

Upgrade to a WebSocket connection for real-time state streaming.

### Protocol

1. On connect, the server immediately sends the current state snapshot.
2. On every status change, the server pushes an updated snapshot.
3. Stream values are included in every snapshot (piggybacked on status changes).
4. The server silently ignores all client messages (read-only subscription).
5. Send a `Close` frame to disconnect cleanly.

### Message format (server → client)

```json
{
  "model": "adaptive_monitor",
  "statuses": {
    "monitor_up": { "value": "false", "ty": "Bool" }
  },
  "streams": {
    "temperature": 23.4,
    "raw_temperature": null
  }
}
```

### Reconnection

The browser UI implements automatic reconnection with exponential back-off (starts at 2 s, caps at 30 s).

### Example (JavaScript)

```js
const ws = new WebSocket('ws://localhost:7070/ws/adaptive_monitor');
ws.onmessage = ({ data }) => {
  const { statuses, streams } = JSON.parse(data);
  console.log('monitor_up:', statuses.monitor_up.value);
  console.log('temperature:', streams.temperature);
};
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
```
