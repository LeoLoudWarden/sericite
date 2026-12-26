# Sericite Manual

Project repository: <https://github.com/LeoLoudWarden/sericite>

This manual explains how to write and run Sericite programs, and how to create and control Sericite VMs in Python programs. It covers public behavior and usage contracts rather than the project's design history or engine internals.

## Choose a manual

| Manual | Intended reader | Contents |
|---|---|---|
| [Scripting manual](scripting/README.md) | Sericite script authors | Language, built-ins, records, errors, files, VMs, and VFSs |
| [CLI manual](cli/README.md) | Program operators | Commands, projects, trusted addons, standard IO, and exit codes |
| [Python library manual](host-python/README.md) | Python library users | Engine API, VM lifecycle, workspaces, addons, debugging, and observation |

The scripting manual can be read independently. Read the CLI manual to run programs from a terminal, or the Python library manual to create and control VMs from Python.

The Python library requires Python 3.12 or later and loads the WASM artifact shipped in the distribution through `wasmtime`; no Rust toolchain is needed at runtime:

```bash
pip install sericite
```

## Guides and API references

Each manual contains two kinds of pages:

- **Guides** organize examples and explanations around tasks. Start here when learning a workflow.
- **API references** define parameters, return values, errors, and other precise contracts. Use them to look up a specific interface.

The guides do not replace the references, and the references do not repeat every introductory example.

## Safety essentials

Sericite is designed for isolation, but the current prototype requires careful deployment:

- The engine runs in the same process as the Python program through WASM/Wasmtime. For untrusted code, add OS-level isolation such as a separate process or container; do not rely on Sericite alone.
- Default limits are intended for development and debugging, not as safety recommendations. Set explicit limits for code that is not fully trusted.
- CLI addon files and Python callbacks are trusted code outside the sandbox. Their argument validation, CPU, memory, blocking, external effects, and secret protection are the Python caller's responsibility.
- Grant only the capabilities a program needs. A granted function may expose state and capabilities available in its defining environment, not merely a function name.

For examples of isolation, limits, and capability granting, see the [scripting safety guide](scripting/guides/07-vm-safety.md), [CLI addon guide](cli/guides/03-addons.md), and [Python addon guide](host-python/guides/03-addons.md).
