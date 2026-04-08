# ASDF Python Backend

The Python backend executes inline and registered Python code for ASDF operations
via a gRPC interface. It is designed to run as a sidecar process alongside the ASDF
runtime.

## Setup

```bash
cd backends/python
pip install -e .
python -m asdf_python_backend        # starts on port 50051 by default
python -m asdf_python_backend 50052  # custom port
```

Configure the ASDF CLI to connect to it by adding to `asdf.toml`:

```toml
[[backends]]
url = "http://localhost:50051"
```

---

## Inline Code Convention

Operations can embed Python code directly in `.asdf` files using the `python @ {:...:}`
syntax. The backend compiles and executes these blocks on demand.

**Rule**: the **first non-empty line** of the inline block must be the argument-tuple
signature. The remaining lines form the function body.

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

### Signature line

| Signature | Meaning |
|-----------|---------|
| `()` | No inputs |
| `(x,)` | One input named `x` |
| `(a, b)` | Two inputs |
| `(a, b,)` | Two inputs (trailing comma OK) |

Argument names must match the stream names declared in `in: [...]`.

### Return values

| Return | Behaviour |
|--------|-----------|
| `return value` | Output stored under key `"result"` |
| `return {"out1": v1, "out2": v2}` | Named outputs |
| *(no return / `return None`)* | No stream output |

### Captured output

Everything written to `sys.stdout` and `sys.stderr` is captured and forwarded to
the ASDF runtime. The UI displays it in the **Output Log** panel.

---

## The `asdf` module

Inside inline code, an `asdf` stub module is automatically available. You can use it
without any explicit import or with `from asdf import Abort`.

### `Abort`

```python
from asdf import Abort

raise Abort("reason")
```

Raising `Abort` signals to the ASDF runtime that this operation **cannot be completed
on this execution path**. The runtime will:

1. Apply the operation's `on_failure:` effects (if declared).
2. Report the failure to the goal monitor / planner.
3. The planner may select an alternative operation sequence.

This is useful for conditional logic that depends on runtime state which is not
representable as a static `when:` condition.

---

## `on_failure` field

Operations can declare status effects that apply **only on failure** (including `Abort`):

```asdf
operation try_quick_fix {
    when: service_status == degraded
    effect: { service_status -> fixed }
    on_failure: { service_status -> failed }
    code: python @ {:
        ()
        from asdf import Abort
        # ... attempt fix ...
        if not success:
            raise Abort("fix did not apply")
    :}
}
```

---

## Registered Functions

For larger or reusable code, register Python functions in a separate module and
reference them by URI:

```python
# my_ops.py
from asdf_python_backend.registry import function

@function("my_ops.poll")
def poll():
    import random
    return round(random.uniform(18.0, 35.0), 1)
```

```asdf
operation poll_temperature {
    out: [raw_temperature]
    code: python: "my_ops.poll"
}
```

---

## Architecture

```
asdf-cli  ──gRPC──▶  asdf_python_backend
                         ├── server.py        gRPC servicer
                         ├── inline.py        inline code compiler/runner
                         ├── exceptions.py    Abort exception
                         ├── registry.py      function registry
                         ├── values.py        proto ↔ Python type conversion
                         └── cache.py         value cache (avoids re-serialisation)
```
