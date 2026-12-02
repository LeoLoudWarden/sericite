# Sericite

Sericite is a scripting language and execution engine built around cheap, arbitrarily nested VM isolation. Programs run with no ambient capabilities; parents explicitly grant functions, workspaces, and resource ceilings to their children.

[中文说明](README.zh-CN.md)

## Development status

This `develop` workspace contains the experimental, self-owned 0.x implementation. It is not a stable release and is not ready to replace the Python reference engine. No package or native runtime is currently produced from this root.

- [`spec/`](spec/README.zh-CN.md) defines the semantic and resource contracts for the new implementation. The working specifications are currently maintained in Chinese.
- [`conformance/`](conformance/README.zh-CN.md) contains executable semantic cases shared with the reference engine and governance cases for the new engine.
- [`sericite-0.23.1/`](sericite-0.23.1/README.md) is the frozen Python reference implementation, retained with its source, manuals, tests, and release configuration.

The reference directory is not modified as part of the new engine's development. Differences from host-dependent Python behavior are explicit specification decisions, not accidental implementation drift.

## Verify the semantic baseline

With Python 3.12 or newer:

```bash
python conformance/run_reference.py
```

The new engine is still in stage 0: semantics, compilation accounting, and cost rules are being fixed before the runtime is implemented.
