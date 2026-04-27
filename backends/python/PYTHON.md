# ASDF Backend

This package provides two execution backends for ASDF — **Python** and **Bash** — running as gRPC servers alongside the ASDF runtime.

## Setup

```bash
cd backends/python

# Without installing (development)
PYTHONPATH=. python3 -m asdf_backend.python.executor   # Python backend, port 50051
PYTHONPATH=. python3 -m asdf_backend.bash.executor     # Bash backend,   port 50052

# After installing
pip install -e .
asdf-python-backend [--port 50051]
asdf-bash-backend   [--port 50052]
```

Configure the ASDF CLI by adding to `asdf.toml`:

```toml
[[backends]]
url = "http://localhost:50051"   # Python

[[backends]]
url = "http://localhost:50052"   # Bash
```

---

## Python Backend

Executes inline Python blocks and registered Python functions. Schemes: `python`, `py`.

### Inline Code Convention

Operations embed Python code using the `python @ {:...:}` syntax. The **first non-empty
line** must be the argument-tuple signature; the remaining lines form the function body.

```asdf
operation poll_temperature {
    out: [raw_temperature]
    code: python @ {:
        ()
        import random
        return round(random.uniform(18.0, 35.0), 1)
    :}
}

operation print_temperature {
    in: [temperature]
    code: python @ {:
        (temperature,)
        print(f"Temperature: {temperature}°C")
    :}
}
```

#### Signature line

| Signature | Meaning |
|-----------|---------|
| `()` | No inputs |
| `(x,)` | One input named `x` |
| `(a, b)` | Two inputs |
| `(a, b,)` | Two inputs (trailing comma OK) |

Argument names must match the stream names declared in `in: [...]`.

#### Return values

| Return | Behaviour |
|--------|-----------|
| `return value` | Output stored under key `"result"` |
| `return {"out1": v1, "out2": v2}` | Named outputs |
| *(no return / `return None`)* | No stream output |

#### Captured output

Everything written to `sys.stdout` and `sys.stderr` is captured and forwarded to the ASDF runtime.

### Registered Functions

For larger or reusable code, register Python functions in a module and reference by name:

```python
# my_ops.py
from asdf_backend import function

@function
def poll():
    import random
    return round(random.uniform(18.0, 35.0), 1)

@function(name="my_ops.compute")
def compute(x: int, y: int) -> dict:
    return {"sum": x + y, "product": x * y}
```

```asdf
operation poll_temperature {
    out: [raw_temperature]
    code: python: "poll"
}
```

### Generator Functions (Streaming)

Python functions that `yield` produce intermediate `ExecutionOutput(is_final=False)` messages.
The `return` value produces the final `ExecutionOutput(is_final=True)`.

```python
from asdf_backend import function

@function
def count_up(n: int):
    for i in range(n):
        yield i          # → is_final=False
    return n             # → is_final=True
```

### The `asdf` module

Inside inline code an `asdf` stub is automatically available:

```python
from asdf import Abort

raise Abort("sensor unreachable")
```

---

## Bash Backend

Executes inline bash blocks and external script files. Schemes: `bash`, `sh`.
Each script runs in an unprivileged subprocess with a minimal, stripped-down environment.
The server process itself must run as a non-root user.

### Inline Code Convention

Operations embed bash code using the `bash @ {:...:}` (or `sh @ {:...:}`) syntax.
The **first non-empty line** must be the argument-tuple signature; the remaining lines
form the script body.

```asdf
operation read_checksum {
    in: [local_path]
    out: [checksum]
    code: bash @ {:
        (LOCAL_PATH)
        md5sum "$LOCAL_PATH" | awk '{print $1}'
    :}
}
```

#### Signature line

| Signature | Meaning |
|-----------|---------|
| `()` | No inputs |
| `(ARG)` | One input |
| `(A, B)` | Two inputs |
| `(A, B,)` | Two inputs (trailing comma OK) |

Argument names are matched **case-insensitively** against `in: [...]` stream names and
exported as environment variables. By convention use uppercase names (`LOCAL_PATH`, `DEST_IP`).

#### Inputs

| Python type | Bash env var value |
|-------------|-------------------|
| `str` | string as-is |
| `int` / `float` | decimal representation |
| `bool` | `1` or `0` |
| `bytes` | UTF-8 decoded string |
| `list` / `record` | JSON-encoded string |
| `null` | empty string |

#### Outputs

| stdout | Result |
|--------|--------|
| JSON object `{"key": val, ...}` | Named outputs, one per key |
| Any other text | `{"result": stdout.strip()}` |
| Empty | No outputs |

#### Abort

Use the injected `asdf_abort` helper to signal a non-fatal abort:

```bash
(IP)
ping -c1 -W2 "$IP" > /dev/null || asdf_abort "host unreachable"
echo 1
```

Every inline and fragment script has `set -euo pipefail` enabled automatically.

### Reference Scripts

```asdf
operation copy_to_server {
    in: [src, dest_ip, dest_path]
    code: bash: "scripts/copy_to_server.sh"
}
```

All inputs are exported as uppercase env vars (`$SRC`, `$DEST_IP`, `$DEST_PATH`).

### Safe Environment

Every subprocess receives only:

| Variable | Value |
|----------|-------|
| `PATH` | `/usr/local/bin:/usr/bin:/bin` |
| `HOME` | inherited from server process |
| `TMPDIR` | `/tmp` |
| `LANG` / `LC_ALL` | `en_US.UTF-8` |

Additional variables can be injected via `ExecutionRequest.env` (e.g. credentials).

---

## Abort and `on_failure`

Both backends support the `Abort` signal. Operations can declare effects that apply
only on failure:

```asdf
operation try_quick_fix {
    when: service_status == degraded
    effect: { service_status -> fixed }
    on_failure: { service_status -> failed }
    code: python @ {:
        ()
        from asdf import Abort
        if not success:
            raise Abort("fix did not apply")
    :}
}
```

Raising `Abort` (Python) or calling `asdf_abort` (Bash) causes the runtime to:

1. Apply the operation's `on_failure:` effects (if declared).
2. Report the failure to the planner.
3. The planner seeks an alternative operation sequence.

---

## Architecture

```
asdf-cli  ──gRPC──▶  asdf_backend
                         ├── server.py            generic gRPC servicer
                         ├── executor.py          Executor ABC
                         ├── values.py            proto ↔ Python type conversion
                         ├── cache.py             LRU + named value caches
                         ├── exceptions.py        Abort
                         ├── proto/               gRPC stubs
                         ├── python/
                         │   ├── executor.py      PythonExecutor  (asdf-python-backend)
                         │   ├── inline.py        inline code compiler/runner
                         │   └── registry.py      @function decorator
                         └── bash/
                             ├── executor.py      BashExecutor  (asdf-bash-backend)
                             └── runner.py        subprocess helpers
```
