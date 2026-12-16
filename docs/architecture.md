# Architecture

This document describes the current Rust/WASM implementation for engine maintainers. Public behavior is defined by [`spec/`](../spec/README.zh-CN.md); usage is covered by the [scripting manual](manual/scripting/README.md) and [Python host manual](manual/host-python/README.md).

## Execution pipeline

```text
Source
  → owned lexer/parser
  → AST, scope, and liveness analysis
  → register CodeUnit
  → ProgramStore
  → HostSession / RegisterVm
  → bounded Job slices
  → WASM ABI / Python wasmtime
```

Source never passes through CPython AST, `exec`, or `eval`. Compiled code contains instructions, constants, variable layouts, source positions, statement entries, and call metadata. `ProgramStore` owns code identities; exec history retains previous programs through a single-predecessor chain.

Every `CompileSession` has independent work, heap, source-size, syntax-nesting, and emitted-instruction limits. Root compilation does not consume the future root's runtime work. Script-triggered creation, exec, and imports also charge caller/home/ancestor routes. Local compilation exhaustion and runtime exhaustion are different errors.

## One control plane for nested VMs

One Kernel hosts the entire VM tree instead of starting an interpreter per layer. Every VM has its own executor, program history, and state, while sharing instruction dispatch, jobs, the heap, GC, and disposal.

`Home` owns the session world: Account, current code identity, the main module environment, import registry, module root, addons, output writer, input, stdout, and VFS. A granted function retains its definition Home. Calls construct a deduplicated `AccountRoute` from caller/home/target and every relevant ancestor, preserving isolation and causal accounting.

`Meter` checks and commits multidimensional charges before trusted operations. An `AllocationReceipt` records the account route and amount of each allocation. Live usage decreases on release; cumulative allocation, work, and output are never refunded. A rejected charge does not partially commit across a route.

## Register execution and incremental jobs

`isa` defines register instructions. `vm` manages PCs, frames, registers, and retired instruction counts. Simple instructions finish in one slice; long operations use explicit continuations:

1. Charge work and required space before each slice.
2. Store progress explicitly without host recursion.
3. Compute into temporary results and commit on completion.
4. Use prepare/commit for external effects so resume cannot repeat them.
5. Never refund completed work and never charge unexecuted slices.

Decimal parsing/rendering, big-integer arithmetic, deep comparison, containers, formatting, VFS, imports, IO, GC, and disposal all follow this model. `instructions_retired` increases only after a logical instruction completes and is distinct from work.

The compiler meters and can abort internal units, but the complete compilation process is not currently an externally resumable continuation.

## Object graph, GC, and disposal

The Rust heap stores Sericite values, capacities, and receipts. `Trace` describes logical reachability, not disposal ownership; temporary VM allocation lists are not GC roots either. Roots include host values, program constants, Home, addons/writers, named environments, live registers, pending continuations, and nested VM states.

`CollectionJob` marks and sweeps in slices. Its cost belongs to the independent `EngineLedger` work/scratch accounts, not script work. The host drives collection at safe points; `CollectionPolicy` does not request threshold-based collection by default.

Explicit dispose and unreachable-VM collection share an incremental `DisposalJob`, split into objects, Home, programs, executors, module environments, stdout, input, and accounts. Disposal never runs script finalizers or host callbacks. Accounts with shared resources still alive enter a retirement queue; shared references are not treated as disposal ownership.

## Modules and workspaces

Modules have independent `ModuleEnvironment` objects and success caches. Their root frames reuse the current VM frame stack. Loading is registered before execution and committed as Loaded only on normal completion. Failures remove Loading and permit retry. Granted functions always use the definition Home's files, cache, and module root.

Each VM has an independent plain-text VFS with logical paths and no host disk access. A detached VFS can move exclusively into a VM and return in an allowed terminal state. File and recursive directory operations preserve failure atomicity through prepare/commit. Workspace storage limits are separate from heap-capacity accounting.

## Debugging and observation

Breakpoints match only explicit statement entries in the target VM's own code. They do not move the PC or run `finally`. `step()` advances to a statement boundary and `step_instruction()` to one retired instruction. Snapshots contain independent safe data.

Observation events are delivered after the registry applies facts. Ordinary events are synchronous; GC tombstones wait for `poll()` or a later safe entry. No history is retained without observers. The GC queue holds at most 1024 events and explicitly fails observers on overflow. Every sink receives an independent deep copy and cannot reenter the engine.

## Rust and Python boundaries

| Module | Responsibility |
|---|---|
| `compiler`, `isa`, `program` | Compilation, register code identities, and program ownership |
| `accounting`, `metered` | Account routes, multidimensional charging, and metered containers |
| `vm`, `function`, `exception` | Instructions, frames, functions, and exception unwinding |
| `heap`, `gc`, `disposal` | Object graph, incremental collection, and disposal |
| `native`, `conversion`, `deep` | Native operations, conversion, and deep semantics |
| `module`, `import` | Module environments, caches, and import continuations |
| `vfs` | Paths, files, directories, and exclusive transfer |
| `session`, `observation`, `snapshot` | Persistent sessions, events, and safe snapshots |
| `wasm`, `host_value` | ABI, HostCall, and value encoding |

Python `_api` exposes the single-root engine and VM handles. `_wasm/host` manages persistent HostSessions. `_wasm/codec` handles SCV1 values, HostCall, and responses. `_observation` manages event copies and observation lifecycles.

Only the Python host is currently shipped. Host VFS handles, host output/input callbacks, a CLI, and other language hosts are not provided.

## WASM and distribution

One `wasm32-unknown-unknown` artifact is embedded in the universal Python wheel without PyO3. The build hook generates it from current Rust source and includes it in both wheel and sdist, so installation needs no Rust.

The dynamic ABI grows host buffers on demand. SCV1 encodes pure values, SCS1 snapshots, and SCE1 observation facts. HostCall suspends by call ID until a host response resumes the continuation. WASM linear memory and Wasmtime provide an additional boundary; they do not replace Sericite quotas, errors, or cost rules.

The [security model](security.md) explains what these implementation boundaries can and cannot guarantee.
