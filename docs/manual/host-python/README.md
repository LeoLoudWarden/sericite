# Python Library Manual

This section collects guides and API references for creating, configuring, driving, and observing VMs through the Python library. Sericite is an independent scripting language; this manual presents the public Python interface without requiring knowledge of the engine's internal architecture.

## Installation and preparation

The runtime environment requires Python ≥ 3.12. Install the distribution:

```bash
pip install sericite
```

The distribution name and the import package are both `sericite`. The Python library uses `wasmtime` to load the WASM artifact shipped with the distribution; no Rust toolchain is needed at runtime.

In this manual's examples, the outer code is Python and the string passed to `create_root()` is Sericite source. To write these scripts, see the [scripting manual](../scripting/README.md); to run programs from a terminal, prepare project files, or write a trusted addon configuration, see the [CLI manual](../cli/README.md).

## Guides

| Page | Contents |
|---|---|
| [Quick start](guides/01-quick-start.md) | Create an engine and a root VM, run the first piece of code, get output, and release resources |
| [Execution sessions and virtual IO](guides/02-sessions-and-io.md) | Keep session state, run more code, provide input, forward and buffer output |
| [Providing Python functions](guides/03-addons.md) | Provide addons, pass pure data, translate callback errors, manage capability boundaries |
| [Preparing a workspace](guides/04-workspaces.md) | Preset files and modules, choose an entry, transfer a VFS exclusively between sessions |
| [Debugging VMs](guides/05-debugging.md) | Use breakpoints, stepping, snapshots, termination, and disposal |
| [Observing VM activity](guides/06-observation.md) | Subscribe to events across the whole VM tree, read read-only snapshots by VM ID |

On first use, read the quick start, then pick later guides by task. When you need to provide Python functions, reading the addon guide together with the security model is recommended.

## API reference

| Page | Contents |
|---|---|
| [Engine and limits](reference/01-engine-and-limits.md) | `SericiteEngine`, root creation, VFS creation, `SericiteLimits` |
| [VM handle](reference/02-vm.md) | Driving, input, debugging, snapshots, lifecycle, and Python management methods of `VMHandle` |
| [VFS and files](reference/03-vfs-and-files.md) | `VFSHandle` ownership, and the 11 file and directory methods of the VM/VFS handles |
| [addon](reference/04-addons.md) | Grant names, data boundary, callback exceptions, reentrancy, and cost responsibility |
| [Observation](reference/05-observation.md) | `SericiteObservation`, `SericiteEvent`, event payloads, and delivery rules |
| [Errors and diagnostics](reference/06-errors.md) | `SericiteError`, `SericiteFrame`, call stacks, and Python error handling |

## Security boundary

Sericite is responsible for language-level isolation and resource governance; the Python caller is responsible for addon argument validation, execution time, memory, external side effects, and secret protection. When executing untrusted code in production, tighten quotas explicitly, grant only necessary capabilities, and add operating-system-level isolation such as a separate process or container. For the shared usage precautions, see the manual's [safety essentials](../README.md#safety-essentials).
