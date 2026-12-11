# Sericite

Sericite is a scripting language and execution engine built around cheap, arbitrarily nested VM isolation. Programs run with no ambient capabilities; parents explicitly grant functions, workspaces, and resource ceilings to their children.

[中文说明](README.zh-CN.md)

## Development status

This `develop` workspace contains the experimental, self-owned 0.x implementation. It is not a stable release and is not ready to replace the Python reference engine. The root builds Rust and WASM development artifacts, not a release package.

The owned core now covers compilation, register execution, functions and exceptions, containers, nested VMs, virtual IO, VFS, incremental GC, and persistent host sessions. The full language semantics are not complete; see the [current implementation status](spec/status.zh-CN.md) for exact interfaces and gaps. The detailed working specifications are currently maintained in Chinese.

The reference directory remains unchanged by new engine development. Intentional differences from host-dependent Python behavior must be explicit specification decisions, not implementation drift.

## Documentation

- [Current implementation status](spec/status.zh-CN.md): available subsystems, VM/VFS interface matrices, and major gaps.
- [Owned implementation specifications](spec/README.zh-CN.md): target semantics, resource governance, and the cost model.
- [Conformance guide](conformance/README.zh-CN.md) and [coverage view](conformance/coverage.zh-CN.md): shared cases, execution rules, and evidence boundaries.
- [Sericite 0.23.1 reference implementation](sericite-0.23.1/README.md): frozen Python source, manuals, tests, and historical release configuration.

## Verification

Use Rust and Python 3.12 or newer:

```bash
python conformance/run_reference.py
python -m unittest discover -s conformance -p 'test_*.py'

cargo test --workspace --locked
cargo build --release --target wasm32-unknown-unknown -p sericite-core --locked
uv run --project embedding/python --locked python embedding/python/smoke.py
uv run --project embedding/python --locked python conformance/run_next.py
uv run --project embedding/python --locked python -m unittest discover -s conformance -p 'test_*.py'
```

The Python host loads the same WASM artifact through `wasmtime`, without PyO3. The Rust core itself has no third-party dependencies.
