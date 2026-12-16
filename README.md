# Sericite

Sericite is a scripting language and execution engine built around **cheap, arbitrarily nested VM isolation inside the language itself**, with parent-controlled observation, limits, and disposal.

Its Rust compiler emits register instructions executed through WASM. The Python host loads the artifact with `wasmtime`, without PyO3 or host `exec`/`eval`.

Current version: **0.24.0a0 (Pre-Alpha)**. APIs and the ABI may still change.

## Installation

Python 3.12 or newer:

```bash
pip install sericite
```

The wheel includes a platform-independent WASM artifact, so no Rust toolchain is needed at runtime.

## A first isolated program

```python
from sericite import SericiteEngine

engine = SericiteEngine()
vm = engine.create_root("""
write_file('/before.txt', 'already here')
child = VM('''
print(path_exists('/before.txt'))
print('42')
''')
print(child.run(), end='')
print(read_file('/before.txt'))
""")

print(vm.run(), end="")
vm.dispose()
```

Output:

```text
False
42
already here
```

The root can read its own files. A child starts with an empty workspace and does not inherit parent variables, files, or input. Create another `SericiteEngine` when another independent root is needed.

## Supported surface

- Owned compiler and register VM, arbitrary-precision integers, binary64, Unicode text, and closed container methods;
- Functions, closures, records/schemas, exceptions, f-strings, modules, and addons;
- Nested VMs, exec, virtual IO, VFS, and incremental GC;
- Single-root Python engine, host addons, breakpoints, stepping, snapshots, and bounded observation.

There is currently no CLI, host VFS handle, host output/input callback, or host for other languages. Do not use Sericite as the only OS-level boundary for adversarial code.

## Documentation

- [Documentation index](docs/README.md)
- [Scripting manual](docs/manual/scripting/README.md)
- [Python host manual](docs/manual/host-python/README.md)
- [Language and resource specification](spec/README.zh-CN.md)
- [Architecture](docs/architecture.md) and [security model](docs/security.md)
- [Migrating from 0.23.1](docs/migration.md)

## Build and verify

```bash
cargo test --workspace --locked
python scripts/build_wasm.py
uv run --locked python tests/python/smoke.py
uv run --locked python -m unittest discover -s tests/python -p 'test_*.py'
uv run --locked python conformance/run_conformance.py
uv run --locked python -m unittest discover -s conformance -p 'test_*.py'
uv run --project docs/site --locked mkdocs build -f docs/site/mkdocs.yml --strict
uv build --clear
python scripts/check_distribution.py
```

See `CONTRIBUTING.md` for development, documentation, and release discipline.
