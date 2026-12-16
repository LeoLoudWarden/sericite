# Security model

This document describes Sericite's guarantees, host responsibilities, and known boundaries when running partially trusted scripts. The current release is Pre-Alpha and has not undergone a formal external security audit. Do not use the language layer as the only defense.

## Threat model and responsibilities

A typical host receives partially trusted Sericite source and needs to constrain its information access, effects, and resource consumption.

Responsibility is split:

- **Engine:** zero ambient capabilities, isolated execution, explicit grants, safe diagnostics, resource quotas, and lifecycle governance.
- **Capability providers and host:** addons, observation sinks, seeded files, embedding configuration, and every host callback's internal safety and external effects.

Sericite has no built-in network, model service, or OS device access. A host must grant such capabilities explicitly and evaluate the resulting risk itself.

## Engine guarantees

Without the corresponding grant, a script cannot:

- read parent variables, files, input, or host objects;
- gain capabilities through Python reflection, `exec`, `eval`, or host tracebacks;
- reset finite ancestor work, cumulative allocation, output, or structural limits by creating descendants;
- swallow `resource_exhausted` from itself or an ancestor and continue;
- read definition-side private names through foreign errors, function labels, or module names;
- pass host objects, functions, VM/VFS handles, or mutable host containers through FFI as ordinary data.

Each VM has independent virtual IO, module environments, and a plain-text VFS with logical paths, not direct host disk access. A granted function retains its definition Home: granting a function grants access to that environment, not merely a callable name.

## Resource governance

Work, live heap, cumulative allocation, object count, value sizes, output, the VM tree, and workspaces use separate accounting dimensions. Descendant costs follow caller/home/ancestor routes, and a shared ancestor is charged once per operation.

Long operations prepay bounded slices: completed work is not refunded and unexecuted slices are not charged. Memory accounting measures logical managed-object capacity, not Rust allocator, Wasmtime, or process RSS. Platform memory still needs an independent limit.

Defaults are for development, not untrusted workloads. `None` or script `-1` removes only a local cumulative ceiling; it cannot override a finite ancestor or imply infinite physical resources.

Observation does not retain unbounded history: events are discarded without observers, and at most 1024 GC events wait for delivery. Overflow fails observation sessions. Hosts should still call `poll()` promptly and keep sinks bounded and nonblocking.

## WASM and process boundaries

The Rust core is compiled to WASM and loaded by Python `wasmtime`, without PyO3. WASM linear memory and the runtime add isolation, but the core, Wasmtime, and Python host remain in one process.

Implementation defects in WASM, Rust, or Python can still break isolation. Run genuinely adversarial code behind a separate process, container, or another OS boundary, with external CPU, memory, file, and network restrictions.

Wasmtime fuel is not Sericite's cost model. Sericite's own sliced accounting governs normal execution; platform limits are only an outer safety net.

## Host callbacks and ABI

Addon arguments and results use versioned encoding and deep copies in both directions, restricted to pure data. Callback CPU, memory, blocking, and side effects are outside VM quotas; hosts must implement their own timeouts, cancellation, and input validation.

An ordinary callback exception outside the contract becomes an uncatchable `host_error`, exposing only a restricted type name to script. `BaseException` propagates to the host. Callback reentry into the same engine is rejected.

ABI decoders must not turn malformed responses into host memory access, but they remain an attack surface requiring continuous review. Do not expose real paths, credentials, host tracebacks, or other ungranted information through callback messages, logs, or sinks.

## Debugging, observation, and disposal

Snapshots contain independent safe data and no drivable VM handles. Observation callbacks may only close sessions and take read-only snapshots, not reenter the engine. Ordinary sink exceptions fail only that session; `BaseException` propagates to the host.

`dispose` and GC execute neither script finalizers nor host callbacks. Explicit and unreachable disposal are incremental. Accounts cannot retire while shared resources remain alive.

Automatic GC is a host runtime-policy decision. Threshold-based collection is off by default; hosts must drive it at safe points according to their workload and cannot rely on untrusted programs to cooperate.

## Explicit current boundaries

- The Python engine is single-root. Use another engine or process for an additional independent root.
- Host VFS handles, host output/input callbacks, and a CLI are not provided and must not be inferred from old manuals.
- Compilation can be metered and aborted but is not an externally resumable continuation.
- These are design guarantees and tested behaviors, not a formal security proof.

See the root `SECURITY.md` for supported versions and vulnerability reporting.
