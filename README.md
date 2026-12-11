# Sericite

Sericite is a scripting language and execution engine built around cheap, arbitrarily nested VM isolation. Programs run with no ambient capabilities; parents explicitly grant functions, workspaces, and resource ceilings to their children.

[中文说明](README.zh-CN.md)

## Development status

This `develop` workspace contains the experimental, self-owned 0.x implementation. It is not a stable release and is not ready to replace the Python reference engine. The root now builds a Rust core and a WASM vertical slice, not a release package.

- [`spec/`](spec/README.zh-CN.md) defines the semantic and resource contracts for the new implementation. The working specifications are currently maintained in Chinese.
- [`conformance/`](conformance/README.zh-CN.md) contains executable semantic cases shared with the reference engine and governance cases for the new engine.
- [`sericite-0.23.1/`](sericite-0.23.1/README.md) is the frozen Python reference implementation, retained with its source, manuals, tests, and release configuration.

The reference directory is not modified as part of the new engine's development. Differences from host-dependent Python behavior are explicit specification decisions, not accidental implementation drift.

## Verify the semantic baseline

With Python 3.12 or newer:

```bash
python conformance/run_reference.py
```

## Verify the owned kernel

The current kernel provides account routes, atomic charging, unified values and heap objects, resumable jobs, incremental Engine-accounted mark/sweep collection, explicit object-graph roots and Engine-level graph-work accounting, incremental decimal and binary64 parsing/rendering, virtual stdout, a minimal compiler, and a register VM. The source subset supports ASCII names, `None`, booleans, decimal integers, binary64 floats, `int`/`float`/`bool` conversion and `str`/`repr`, list/tuple/dict literals, list/tuple conversion and zero-argument `dict()`, basic string literals, string `len` and concatenation, nested `VM(source)` / `VM(entry_file=..., fs=...)`, `run`, `feed_input`, `terminate`, `take_fs` and `dispose`, detached `VFS()` handles with all file methods and exclusive ownership transfer, an independent workspace per VM with `read_file`/`write_file`/`delete_file`/`path_exists`, explicit directories with `make_dir`/`list_dir`, single-file `rename_file`/`copy_file`, recursive `delete_dir`/`rename_dir`/`copy_dir`, parentheses, numeric `+`, `-`, `*`, `/`, `//`, `%`, `**` and unary `-`, `not`, short-circuit `and`/`or`, deep comparisons, `in`/`not in`, indexing, slicing, list and dict index assignment, shallow sequence copy, general `print(...)` with `sep`/`end`, sequence and mapping expansion, and a `None` result, fixed-length nested unpacking, list/dict comprehensions with multiple `for`/`if` clauses, isolated target scope and nested unpacking, nested `def` functions with trailing defaults, `*args/**kwargs`, argument expansion, lexical closures, `global`/`nonlocal`, decorators, augmented assignment, recursion and explicit frame stacks, runtime `class` schemas and records with field access, structural equality, width-checked contracts, parameter/return annotations, annotated assignment, `wrap`/`unwrap`, compile-time diagnostic labels with owned dynamic error text, `try`/`except`/`else`/`finally`, string and bare `raise`, safe exception records, incremental cross-frame unwinding, and space-indented `if`/`elif`/`else`, `while`/`else`, `for`/`else`, `break`, and `continue`; the host can seed files, execute inline source or an `entry_file`, and observe stdout, with a separate debug entry point that reads `result`. The shared JSON conformance runner uses an explicit support manifest and counts only cases it actually executes. Full syntax is not implemented yet; `range` remains deferred to built-in completion, and output-writer callbacks remain a later embedding concern. Nested VMs support construction-time compilation, `run`, `feed_input`, `terminate`, recursive disposal, and depth/descendant limits; `exec`, addons, and custom child-limit options are not connected yet. Persistent HostSession supports slicing, resumption, explicit closure, and trusted input feeding. Basic `input()`, LF/CRLF handling, `waiting_input`, and continuation-preserving recovery are implemented; a waiting child returns its current stdout without restarting. Script-level `vm.feed_input(value)` queues an independently owned, incrementally copied line under the caller/target/ancestor route and wakes the target without implicitly running it.

```bash
rustup target add wasm32-unknown-unknown
cargo test --workspace
cargo build --release --target wasm32-unknown-unknown -p sericite-core
uv run --project embedding/python python embedding/python/smoke.py
uv run --project embedding/python --locked python conformance/run_next.py
python -m unittest discover -s conformance -p 'test_*.py'
```

The Python host loads the same WASM artifact through `wasmtime`, without PyO3. The Rust core itself has no third-party dependencies.
