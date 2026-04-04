# ASDF -- Active-knowledge Status-driven Data Flow

A runtime system that combines reactive dataflow graphs with goal-oriented planning. Describe data domains declaratively, set goals on system state, and let the runtime automatically select and execute algorithms to satisfy those goals in real time.

## Documentation

Detailed design documents live in [`docs/`](docs/):

- **[PROJECT.md](docs/PROJECT.md)** -- System design, core concepts, architecture, execution flow
- **[STACK.md](docs/STACK.md)** -- Technology choices, component stack, protocol definitions, project structure
- **[GRAMMAR.md](docs/GRAMMAR.md)** -- ASDF-Lang DSL grammar specification with EBNF

## Project Structure

```
asdf-core/        Model graph, streams, statuses, operations
asdf-parser/      PEG grammar (pest) and AST
asdf-planner/     GOAP/A* planner + plugin system
asdf-executor/    gRPC backend protocol (tonic)
asdf-api/         HTTP/WebSocket API (axum)
asdf-cli/         CLI entry point
proto/            Protocol Buffer definitions
docs/             Design documents
```

## Build

```bash
cargo build --workspace
cargo test --workspace
cargo run -p asdf-cli -- run model.asdf --task main
```

## License

MIT
