## Project Overview

ASDF (Active-knowledge Status-driven Data Flow) is a runtime system for interactive programs that bridges reactive dataflow graphs with goal-oriented planning. Users describe data domains declaratively in `.asdf` files — defining streams, statuses, operations, goals, and processes — and the runtime automatically plans and executes the right operations to satisfy those goals while reacting to real-time state changes. The planner uses GOAP/A* over a status-effect graph; execution dispatches to pluggable language backends (Python, Rust, etc.) over gRPC.

---

## Documentation Map (read on demand, not upfront)

| Document | Path | When to read |
|---|---|---|
| Project Design | `docs/PROJECT.md` | Architecture decisions, core concepts, execution flow, use cases |
| Tech Stack | `docs/STACK.md` | Crate dependencies, protocol definitions, planner architecture, project structure |
| DSL Grammar | `docs/GRAMMAR.md` | Parser implementation, ASDF-Lang syntax, EBNF spec, complete examples |

## Project Structure

```
asdf-core/        Model graph, streams, statuses, operations (petgraph-based)
asdf-parser/      PEG grammar (pest) and AST types
asdf-planner/     GOAP/A* planner + plugin system
asdf-executor/    gRPC backend protocol (tonic) for code execution
asdf-api/         HTTP/WebSocket API (axum) for external interaction
asdf-cli/         CLI entry point: load, run, inspect models
proto/            Protocol Buffer definitions (executor.proto)
docs/             Design documents
.claude/skills/   Claude Code skills (Rust patterns, web, review, etc.)
.claude/agents/   Claude Code subagents (code-reviewer, devops, security, etc.)
```

**Dependency graph**: `asdf-cli -> asdf-api -> asdf-executor -> asdf-core`, `asdf-api -> asdf-planner -> asdf-core`, `asdf-parser -> asdf-core`

---

### 1. Plan Mode Default
- Enter plan mode for ANY not-trivial task (3+ steps or architectural decisions)
- Use plan mode for verification steps, not just building
- Write detailed specs upfront to reduce ambiguity

### 2. Self-Improvement Loop
- After ANY correction from the user: update `tasks/lessons.md` with the pattern
- Write rules for yourself that prevent the same mistake
- Ruthlessly iterate on these lessons until the mistake rate drops
- Review lessons at session start for a project

### 3. Verification Before Done
- Never mark a task complete without proving it works
- Diff behavior between main and your changes when relevant
- Ask yourself: "Would a staff engineer approve this?"
- Run tests, check logs, demonstrate correctness

### 4. Demand Elegance (Balanced)
- For non-trivial changes: pause and ask "is there a more elegant way?"
- If a fix feels hacky: "Knowing everything I know now, implement the elegant solution"
- Skip this for simple, obvious fixes. Don't overengineer
- Challenge your own work before presenting it

### 5. Skills usage
- Use skills for any task that requires a capability
- Load skills from `.claude/skills/`
- Invoke skills with natural language
- Each skill is one independent capability

### 6. Subagents usage
- Use subagents liberally to keep the main context window clean
- Load subagents from `.claude/agents/`
- For complex problems, throw more compute at it via subagents
- One task per subagent for focused execution on a given tech stack

## Core Principles
- **Simplicity First**: Make every change as simple as possible. Impact minimal code
- **No Laziness**: Find root causes. No temporary fixes. Senior developer standards

## Project General Instructions

### Rust Standards
- Use **Rust edition 2024** (`edition = "2024"` in Cargo.toml).
- MSRV: Rust 1.88+.
- Always use the latest stable versions of crates from crates.io.
- Always write idiomatic Rust: ownership, borrowing, error handling with `Result`/`?`.
- Use native `async fn` in traits (Rust 1.75+) — do NOT use the `async-trait` crate.
- Use `std::sync::LazyLock` for lazy statics — do NOT use `once_cell` or `lazy_static` crates.

### Build & Tooling
- Always use Cargo for dependency and build management.
- The Cargo package name must be the same as the parent directory name (snake_case).
- Use semantic versioning for the Cargo package. Each time you generate a new version, bump the PATCH section.
- Run `cargo fmt --check` before considering code complete.
- Run `cargo clippy -- -D warnings` — zero warnings policy.
- Run `cargo deny check` for license and dependency policy.

### Error Handling
- Do not use `unwrap()` or `expect()` in production code — propagate errors with `?` and custom error types.
- Use `thiserror` for library error types and `anyhow` for application-level error handling.
- Add `#[must_use]` on functions/types whose return values should not be silently dropped.

### Async & Networking
- Use `async`/`await` with `tokio` as the async runtime unless a synchronous design is explicitly required.
- Use `axum` for the HTTP/WebSocket API layer (`asdf-api`).
- Use `tonic` for gRPC services (`asdf-executor`).
- Use `toml` for configuration file parsing.
- Enable `tracing` with `tracing-subscriber` for structured logging.

### Performance & Memory
- Prefer borrowing over cloning — clone only when ownership transfer is necessary.
- Prefer stack allocation and fixed-size types; use `Box`/`Vec` only when dynamic sizing is needed.
- Use `Cow<'_, str>` when data may or may not need to be owned.
- Avoid unnecessary heap allocations in hot paths (parser, planner, graph traversal).
- Prefer iterators over collecting into intermediate `Vec`s.
- Use `#[inline]` sparingly — only on small, frequently-called functions across crate boundaries.

### Safety
- No `unsafe` code without a `// SAFETY:` comment explaining the invariant.
- Prefer safe abstractions. If `unsafe` is needed, encapsulate it in a safe API with a minimal `unsafe` surface.
- Validate all external input at system boundaries (CLI args, gRPC messages, ASDF-Lang source).
- Use `cargo deny check` and `cargo audit` to monitor dependency vulnerabilities.

### Testing
- Always create test cases — both unit tests (`#[test]`) and integration tests in `tests/`.
- Use `proptest` for property-based testing of parser and planner logic.
- Use `cargo-nextest` as the default test runner in CI.

### Delivery
- Update README.md each time you generate a new version.
- Minimize the amount of code generated.
