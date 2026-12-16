# Sericite

Sericite is a scripting language and execution engine built around cheap, arbitrarily nested VM isolation. Programs run with no ambient capabilities; parents explicitly grant functions, workspaces, and resource ceilings to their children.

[中文说明](README.zh-CN.md)

## Development status

This `develop` workspace contains the experimental, self-owned 0.x implementation. It is not a stable release and is not ready to replace the Python reference engine. The root builds the Rust core, WASM, and an experimental Python distribution, not a stable release.

The owned core now covers compilation, register execution, functions and exceptions, containers, nested VMs, virtual IO, VFS, incremental GC, and persistent host sessions. The 3.33 semantic evidence pass is complete: 39 public topics have a coverage matrix, 354 shared cases run on both engines, all 13 governance scenarios map to executable tests, and deterministic differential and per-budget adversarial checks are in place. This is not a release-readiness claim; see the [language and resource specification](spec/README.zh-CN.md) and the host manual for the supported interfaces. The detailed working specifications are currently maintained in Chinese.

The reference directory remains unchanged by new engine development. Intentional differences from host-dependent Python behavior must be explicit specification decisions, not implementation drift.

## Documentation

- [Language and resource specification](spec/README.zh-CN.md): language semantics, quotas, ownership, cost, and compatibility boundaries.
- [Owned implementation specifications](spec/README.zh-CN.md): target semantics, resource governance, and the cost model.
- [Accepted semantic differences](spec/differences.zh-CN.md): decisions and executable evidence for intentional differences from the reference engine.
- [Conformance guide](conformance/README.zh-CN.md), [coverage view](conformance/coverage.zh-CN.md), and [public behavior matrix](conformance/public_coverage.zh-CN.md): shared cases, execution rules, evidence, and remaining semantic gaps.
- [Sericite 0.23.1 reference implementation](sericite-0.23.1/README.md): frozen Python source, manuals, tests, and historical release configuration.

## Verification

Use Rust and Python 3.12 or newer:

```bash
python conformance/run_reference.py
python -m unittest discover -s conformance -p 'test_*.py'

cargo test --workspace --locked
python scripts/build_wasm.py
uv run --locked python tests/python/smoke.py
uv run --locked python conformance/run_next.py
uv run --locked python -m unittest discover -s conformance -p 'test_*.py'
```

The Python host loads the same WASM artifact through `wasmtime`, without PyO3. The Rust core itself has no third-party dependencies.

## Build the Python distribution

```bash
uv build
```

The Hatchling build hook generates WASM from the current Rust source and includes it in both the wheel and sdist. The sdist also carries that artifact, so installation does not require a Rust toolchain. The distribution is named `sericite` at version `0.24.0a0`, built with Rust 1.100.1.

`python scripts/check_distribution.py` checks release metadata and compares the embedded WASM byte-for-byte with the current core. CI installs and tests the distributions on Python 3.12, 3.13, and 3.14.

The experimental `SericiteEngine` and `VMHandle` share one module while each engine has a single root. They support creation, execution, input, stdout, state views, and disposal. ABI input and output buffers grow on demand rather than being limited to 64 KiB. Host `snapshot()`, `step()`, `step_instruction()`, and breakpoint management use versioned SCS1 encoding and return independent safe data.

The experimental `SericiteObservation` API observes the whole VM tree through `engine.observe(sink)`. It delivers creation, state, output, and explicit/GC disposal events, flushes GC tombstones through `poll()`, and reads any live descendant through `snapshot(vm_id)`. Events have engine-local monotonic sequences and independent deep copies per session; an ordinary sink exception closes only that session, and callback reentry is rejected. Complete host VFS handles, host output callbacks, a CLI, and a JS host are not available yet.

The Rust core now provides versioned `SCV1` value encoding and HostCall continuations. Host functions reuse normal addon imports and argument collection; calls suspend and resume after a matching response is decoded. Python `create_root(addons=...)` now registers and invokes callbacks with deep-copied values, exec/regrant support, contractual errors, and uncatchable `host_error`. `BaseException` is left to the host, and reentrant driving of the same VM is rejected.
