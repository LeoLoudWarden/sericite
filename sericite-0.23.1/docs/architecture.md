# Sericite Architecture Notes

This document describes the internal structure and current implementation status of Sericite-PY (the Python reference implementation). For the design rationale see [design](design.md); for language behavior see the [scripting manual](manual/scripting/README.md); for security boundaries see the [security model](security.md).

## 1. Execution pipeline

```text
source → ast.parse → node-whitelist validation → compile to internal instruction stream → engine dispatch loop, one instruction at a time
```

`exec`/`eval` are never used. Source execution naturally passes through the unified metering, IO, and debugging control plane, rather than "a few dangerous names being banned".

## 2. Module structure

| Module | Responsibility |
|---|---|
| `isa` | Instruction, code-unit, and exception-handler-table definitions (stack machine) |
| `compiler` | AST whitelist and except-kind validation + compilation to the instruction stream (the only entry point for source code); includes static stack-depth analysis so the stack can be safely truncated on exception catch |
| `engine` | Dispatch loop, frames/evaluation stack, operator semantics, exception unwinding (across frames and VMs), built-ins, VM lifecycle and exec delivery, resource quotas, debug snapshots, and observation-event dispatch |
| `accounting` | Causal account routes, unified meters, atomic charging, and one-shot resource-mutation permits |
| `vfs` | Transferable-workspace virtual filesystem (pure memory, text only; flat file dictionary + direct-child directory tree, name metadata, and subtree aggregates for prepaid recursive directory costs). The VFS holds no quotas or accounts; the engine manages exclusive attachment |
| `io` | Per-VM virtual input and output (output byte cap and optional buffering; script input mutations require permits, while host preconfiguration uses explicit trusted channels). Stdout commit is separate from forwarding: observation events follow the former and precede the latter. Output can be forwarded through an explicitly configured writer: script side in the [VM output reference](manual/scripting/reference/06-vm.md#output-forwarding-and-buffering), host-side root callback in the [engine input and output reference](manual/host-python/reference/01-engine-and-limits.md#input-and-output) |
| `errors` | `SericiteError`, the central error-kind registry, and fixed compile-time except-filter groups |
| `events` | Public `SericiteEvent` data and `SericiteObservation` session lifecycle, closure, failure state, polling, and read-only snapshot entry |
| `cli` / `__main__` | Command-line entry points: source loading, filtered VFS snapshots of statically reachable project modules and explicitly included text with source-line mapping, default trusted-addon discovery beside the entry or in the current directory, explicit addon override and disablement, root argv initialization, one-shot execution and a REPL built on persistent `exec()`, and host-side diagnostics. Does not change compilation, dispatch, or isolation invariants (command-line contract: [CLI reference](manual/cli/reference/01-cli.md)) |

The `compiler` package is split into cohesive parts:

- `_rules`: whitelist tables, operator maps, reserved/VM/VFS-method names
- `_validate`: AST whitelist and except-kind validation
- `_scopes`: lexical scope/cell analysis
- `_stack`: static stack-depth analysis so the stack can be safely truncated on exception catch
- `_compiler`: the `_Compiler` emitting the instruction stream
- `__init__`: holds `compile_source`, which orchestrates the pipeline

The `engine` package is split into cohesive parts:

- `_model`: limits, frames, functions, schemas/records, module objects, native wrappers, VMContext, and VM/VFS handles
- `_values`: value semantics, rendering, contract helpers, FFI deep-copy
- `_core`: lifecycle, entry-file loading, dispatch loop, exception unwinding, call machinery, VFS attachment/removal, state commits, and observation dispatch
- `_builtins`: built-in functions, child-VM and detached-VFS creation
- `_operators`: operator/index/attribute semantics, container/record/handle natives
- `_modules`: module-name, VM-module-root, and VFS-path resolution, packages and module frames, import resumption, loading/success caches, and home-route accounting
- `_hostdbg`: VM-handle method charging, debug snapshots
- `_vfs`: detached-VFS handle validation, caller charging, and file-operation dispatch
- `__init__`: assembles `SericiteEngine` from these parts and re-exports the public API

## 3. Design invariants

Anyone modifying the engine must preserve the following invariants (numbered for reference only):

1. All VMs must be executed directly by the same `SericiteEngine`; never wrap another interpreter layer per nesting level. A nested VM is just another execution context in the same engine — this is the structural foundation of "creating a child VM is cheap" (measured in [benchmarks/vm_creation.py](https://github.com/LeoLoudWarden/sericite/blob/main/benchmarks/vm_creation.py)).
2. A child VM must not implicitly read its parent's or the host's stdin, nor write directly to the host's stdout; a child VM's filesystem starts fresh and empty by default, sharing no files with its parent. Only explicit transfer of a detached VFS can choose another workspace, subject to exclusive ownership invariant 19.
3. A child VM by default cannot obtain parent locals, parent handles, host objects, or Python reflection entry points.
4. Script capabilities are provided through controlled native functions and VM handle methods; arbitrary Python attributes must not be exposed.
5. Execution must go through the internal instruction stream and the unified dispatch loop; `run()`, `exec()`, `step()`, and `step_instruction()` share the same execution path — no bypassing execution semantics. `run()` takes no per-statement snapshots; snapshots are produced only by explicit `step()/snapshot()` calls.
6. New syntax must first pass the compiler whitelist and then be compiled to instructions; introducing `exec`/`eval` for convenience is forbidden.
7.
  - a. Error and debug views may only contain logical source locations and safe values; host tracebacks and real paths must not leak by default; a script cannot tell its own nesting depth.
  - b. Host `RecursionError` becomes `resource_exhausted`, `OverflowError` becomes `conversion_error`, and raw host exceptions never enter scripts.
  - c. `SericiteError.filename` embeds the engine-local vm_id and is host-only. Script-facing error surfaces — the value bound by `except kind as e`, the snapshot `error` view, and message text — must contain no leak channel.
  - d. Capture call frames before exception unwinding and store them per VM. Same-VM rethrows preserve the original trace; cross-VM propagation neither joins nor overwrites another layer's trace.
  - e. Frame names follow invariant 16's sanitization; lines from code defined in another VM are redacted to `None`, and the error site's `error.line` uses the same sanitized error-site frame.
  - f. A corrupted caller `pc` degrades to an unknown line rather than raising a diagnostic-side exception.
  - g. Trace capture, snapshot formatting, and script record materialization are metered.
  - h. When diagnostic construction exhausts quotas: an ordinary error may become the current VM's `resource_exhausted`; if the original error is already `resource_exhausted`, `internal_error`, or `host_error`, preserve it and degrade to an empty trace instead of recursively replacing it.
8. When adding a capability, consider isolation, resource accounting, lifecycle, and debugging semantics together — not just making the syntax runnable. All dynamic consumption must go through the unified Meter and AccountRoute; a child VM's consumption must be charged to its ancestors.
9. Sericite value semantics are defined by engine helper functions and do not directly inherit Python operators' implicit behavior (e.g. bool does not participate in arithmetic).
10.
  - a. A `resource_exhausted` originating in the current VM or any of its ancestors must not be catchable by script `try/except` — a VM must not swallow its own or an ancestor's execution budget.
  - b. A `resource_exhausted` arriving from another, terminated VM may be caught by a living parent.
  - c. `internal_error` is always uncatchable.
  - d. A cross-VM resource error internally records the VM that owns the actually exhausted account on the causal route, and that identifier must never enter script-visible values.
  - e. File-count, per-file, and file-storage constraints are VM limits on the current VFS operation, not VFS accounts. Rejection uses the ordinary, catchable `file_limit_error`, is unrelated to execution-account exhaustion, and terminates neither caller nor target; failed attempts and retries still use the same metering route.
11. The VM/VFS handle-method whitelists each have exactly one source (defined on the compiler side); the engine references them, and the two sides must not diverge.
12.
  - a. The host boundary (FFI) must deep-copy in both directions with a type whitelist (None/bool/int/float/str/list/dict/tuple, recursive): handles, functions, records/schemas, and host-native objects must never cross.
  - b. FFI exception contract: host callbacks signal failure only by raising `SericiteError` with a contract kind; any `Exception` outside the contract is a governance failure and kills the VM with the uncatchable `host_error`. The full contract is in the [addon callback failure contract](manual/host-python/reference/04-addons.md#callback-failure).
  - c. Functions granted between VMs are passed by reference within the same engine trust domain, not copied.
13.
  - a. A granted sericite function executes on the **calling VM's frame stack**, with instructions charged to the caller and its ancestors.
  - b. The function also retains the **definition-side environment**: the defining function's closure cells, the defining VM's module variables, the definition side's granted-function environment, and the defining VM's builtin services (IO / filesystem / child-VM creation all resolve back to the defining VM — the function's home).
  - c. Reverse or cross combinations are not allowed; re-granting must preserve all of these definition-side environments.
  - d. A script output writer is invoked synchronously after output accounting. Its frames have an exception-unwinding boundary at the triggering `print()`, and writer suspension is rejected rather than suspending a native call midway.
14. Every resource that can grow must have a quota. Every instruction and dynamic operation must go through a Meter and AccountRoute; post-hoc charging, ledger-delta mirroring, and bypassing resource permits are forbidden. Debugging, errors, suspension, and cross-VM paths follow the same rule. See section 5 for the concrete contracts.
15. The dispatch entry has re-entrancy protection: the same VM must not be driven by two dispatch loops at once (e.g. the host calling `run()`, `exec()`, or `step()` on the same VM from inside an `input_provider`/FFI callback).
16.
  - a. Only structure crosses VMs: records/schemas carry no names, and schema equality compares the structure of field sets and contracts; class names, annotation names, and other labels are compile-time, scope-local diagnostic data that expires at scope exit.
  - b. Errors raised by foreign code (a CodeUnit whose `origin_vm` differs) in the current VM — attribute hints, parameter/return contracts, arity — must fall back to structural descriptions and the granted name; definition-side function names, type labels, and parameter names (replaced by positional indices) must not appear. Foreign `name_error` uses a generic undefined-name message without the definition-side local, closure, or module variable name;
  - c. New value forms or cross-layer channels must likewise guarantee that names do not cross layers with values. Design rationale is in [design](design.md) §6.4; script-visible semantics in [records and schemas](manual/scripting/reference/01-language.md#records-and-schemas).
17.
  - a. The engine's VM index and permanent accounting structures must not own a `VMContext`; handles and execution environments retain it, and live descendants retain their ancestors' accounting chain through their routes.
  - b. An unreachable context is eventually unregistered by Python GC through a finalizer; self-references and cross-VM cycles must not become permanent leaks. Finalizers must not execute scripts, FFI, or output writers.
  - c. `dispose()` can unregister a target subtree in any state; a running target stops after the current instruction exits safely, without executing the target script's `finally` blocks.
18.
  - a. Module imports reuse the calling VM's frame stack and unified dispatch rather than creating a child VM. Name resolution, VFS reads, and module caches belong to the definition-side home; loading and cache creation use caller/home causal accounting.
  - b. A module enters the success cache only after its frame completes. Exception unwinding or `exec()` discarding unfinished execution must clear the corresponding loading state, leaving no partial module to contaminate later imports.
19.
  - a. A VFS is attached to at most one VM at a time; detached handles operate only while unattached and unconsumed. `fs=` consumes the handle and commits attachment only after VM creation fully succeeds, never losing the workspace on failure.
  - b. `take_fs()` requires a terminal state. Every file access through the old VM, old home functions, old bound natives, and old VFS handles must check the current attachment and must stop working after removal. The detached VM accepts no further `exec()`. Failure leaves ownership unchanged.
  - c. A VFS enters neither the VM registry nor resource accounts. Module roots, module caches, IO, locals, and function homes do not transfer with it. Script VM handles expose no file proxies; trusted host file management is a separate channel.
20.
  - a. Breakpoint checks live in the unified `_execute_one()` before instruction charging and dispatch, and hit only at `stmt_start`. A hit neither advances the PC nor executes script `except/finally`, and the unexecuted instruction is not charged.
  - b. Breakpoint locations are constrained by both the target `origin_vm` and source identity. Main-source locations rebind across successful `exec()` using the installed module frame's `source_id`; file locations use the target VM's normalized logical paths. Foreign granted code must never hit accidentally.
  - c. `paused` is a recoverable nonterminal state. Resume exempts only the current breakpoint once and never propagates to ancestors. Breakpoint tables hold only pure location data and must not alter VM GC or live-count quotas. Script-driven table growth is charged to the controller's general accounts; there is no target-specific count cap, and hit lookup remains constant-time.
21.
  - a. Host observation reports committed facts, never speculative execution: VM creation is emitted only after registration, hierarchy counts, and VFS attachment commit; state changes follow the state and debugging-scene commit; output events follow stdout commit and precede forwarding. Observation must not change script semantics or execution accounts.
  - b. Ordinary events are synchronous and monotonically sequenced per engine. Each observation receives independent event and nested-data copies; closing one stops its subsequent delivery. An ordinary sink `Exception` closes only that observation and never becomes an FFI-style `host_error`; `BaseException` remains a host process-level event.
  - c. Observation callbacks may close observations and take read-only snapshots, but must not reenter other operations on the same engine, including creation, driving, disposal, VFS operations, new subscriptions, or `poll()`.
  - d. GC finalizers unregister contexts and queue pure-data tombstones only; they must never invoke observation sinks. Delivery is deferred to `poll()` or a safe engine entry, while preserving sequence order. Explicit disposal must not also queue a GC tombstone.
  - e. `SericiteObservation.snapshot()` exposes the host-safe snapshot of a live VM by engine-local ID, including during callbacks. It must not return or cache VM handles or contexts, grant driving or mutation authority, or retain a VM against collection. Disposed VMs are no longer snapshot-able.

## 4. Script interface

The script-visible built-in functions and container methods are owned by the [general built-ins](manual/scripting/reference/02-builtins.md), [value type methods](manual/scripting/reference/03-types.md), and [files and directories](manual/scripting/reference/04-files.md) references; VM/VFS handle methods and VM states are owned by the [VM](manual/scripting/reference/06-vm.md) and [VFS](manual/scripting/reference/07-vfs.md) references. On the engine side, this interface carries only two internal responsibilities: the compiler-side whitelist is the single source of these names (invariant 11), and container/string methods dispatch through closed native paths that never expose arbitrary Python attributes. Charging rules for method calls are in section 5.

Error kinds and fixed compile-time filter groups are centrally registered in the `errors` module. The compiler accepts concrete catchable kinds and fixed group names, expanding groups into actual kinds in handler tables; it rejects unknown filter names and always-uncatchable kinds. Group names never become runtime error kinds. The runtime catchability of `resource_exhausted` is determined by its source VM (invariant 10), while `file_limit_error` is an ordinary catchable error unrelated to execution-account exhaustion. The full kind list and fixed group memberships are in the [script errors and exceptions reference](manual/scripting/reference/05-errors.md).

## 5. Resource quotas

Quotas are defined by `SericiteLimits`; the field list and defaults are in the [Python host `SericiteLimits` reference](manual/host-python/reference/01-engine-and-limits.md#sericitelimits). This section covers only the charging model.

### 5.1 Basic rules

- A child VM inherits its parent's quotas by default; `VM()` arguments can only tighten them.
- Only cumulative quota fields accept `-1` for no local cap; the live-count field `max_descendant_vms`, like other structural fields, always remains finite.
- Instruction, memory, and child-VM consumption is charged to all ancestors; exceeding the quota at any finite ring fails. Unlimited accounts still accumulate their ledgers.
- The memory ledger is an approximate, monotonically increasing high-water mark; closure cells and captured environments are included. `max_fs_storage_bytes` instead compares the file world's current approximate size before and after an operation, allowing shrinkage and operations without further growth without turning that current size into a cumulative VFS-owned ledger.
- O(n)-and-above work is charged to `instruction_count` at a scale-proportional rate, not treated as one instruction.

### 5.2 Time costs: prepaid or incremental

- The unified Meter handles the base cost of every instruction.
- Every native explicitly declares `home`, `work`, and `allocation`; constant costs must be explicit too.
- Every native `work`, `allocation`, and `execute` callback receives a per-invocation `_NativeCall` as its internal first parameter; argument binding uses the public signature with that parameter removed. The caller, caller/home/target meters, and `AllocationPermit` travel only through this context, never through script `kwargs` or public parameter names.
- Predictable dynamic costs are charged before execution. Copying, rendering, comparison, snapshots, and other composite workloads are charged per node or small slice, never after completion.
- Validation, estimation, failures, and result construction are work too; they must not become free channels.

### 5.3 Space costs: owners and permits

- Script-driven IO/VFS mutations consume a one-shot `AllocationPermit`, bound to the owner, resource kind, and amount; permits cannot be reused or redirected.
- A VFS supplies only its file tree and current-size metadata. File-operation limits come from VM limits on the current causal route and tighten jointly across caller, home, target, and ancestors.
- Logical allocations such as containers are metered by trusted primitives; Python containers need not be wrapped.
- Each charge checks every account on its route before committing anywhere. Rejected charges are not partially committed; charges for completed work are retained.
- Direct host preconfiguration and management use explicit trusted channels, which scripts cannot use to bypass permits.

### 5.4 Causal routes and result ownership

- An AccountRoute is constructed from caller, home, and target when a call begins; every instruction in that execution scope uses it.
- Shared ancestors are charged once per causal charge, with no special cross-sibling delta mirroring.
- VM-method execution is normally jointly constrained by target and caller; result ownership enters only the actual caller's route.
- Exception: read-only handle operations on a terminal target execute no target code and are charged only to the caller; write and driving operations do not use this exception.
- `dispose()` is another caller-only management operation: traversal, unregistration, and temporary-container costs are prepaid from the live subtree size, never charged to the target being destroyed. Internal nodes do not each update every ancestor during a cascade; the whole subtree is unregistered first, then external ancestor counts are refunded once.
- Breakpoint addition, removal, and listing are also caller-only management: path validation, storage, and result construction charge only the controller's general accounts, never the target's execution accounts. Duplicate addition allocates no new entry. There is no target-specific count cap; table growth remains bounded by the controller's ordinary resource budgets, and hit lookup remains constant-time.
- Calling an escaped function or native whose home has been disposed is rejected with `runtime_error`. A missing accounting ancestor instead means an internal invariant is broken and must raise an explicit `internal_error`; a missing node must never be treated as the end of a route.
- A child VM created through a granted function is an empty environment attached causally under its initiator, with quotas tightened elementwise across home and caller.

### 5.5 Checklist for new language features

When adding an opcode, native, VM method, or cross-boundary channel, answer these questions in order:

1. **What is the work?** Include validation, sorting, copying, hashing, comparison, error text, and hidden complexity in host primitives.
2. **When is it charged?** Can it be prepaid? If not, is it split into interruptible slices rather than charged after completion?
3. **Who owns the resource?** Which owner accounts for new objects, queue entries, directories, or temporary structures, and is a permit required?
4. **Who triggers and receives it?** Are home, caller, target, and result ownership separately explicit?
5. **What about unusual paths?** Do failures, suspension, resumption, debugging, and cross-VM calls still use the same Meter and permits?
6. **Are tests isolated?** Use before/after checkpoints for small/large inputs, tight quotas, mid-operation failures, and pre-mutation blocking instead of only checking whole-VM totals.

## 6. Measured performance

Latest recorded runs use an Intel i3-9100 on Linux x86_64 with CPython 3.13.13 (2026-11-08). All values are medians.

| Operation | Measured cost | Reproduction |
|---|---:|---|
| Create a child VM inside a script | ~105 µs/VM | [vm_creation.py](../benchmarks/vm_creation.py) |
| Create and run a root VM from the host | ~73 µs/VM | [vm_creation.py](../benchmarks/vm_creation.py) |
| Execute a representative counting loop with `run()` | ~0.93 µs/instruction | [instruction.py](../benchmarks/instruction.py) |
| Drive the same loop with `step_instruction()` | ~3.67 µs/instruction (3.89× `run()`) | [debugging.py](../benchmarks/debugging.py) |
| Drive the same loop with `step()` | ~7.84 µs/step call (~1.74 µs/instruction) | [debugging.py](../benchmarks/debugging.py) |

Caveats:

- The instruction figure is a workload-weighted average, not a uniform per-opcode cost.
- VM creation and compilation are excluded from the table.
- Stepping figures include single-step control and a safe snapshot after every step.
- The workload has a single simple local variable.
- These are measurements of the Python prototype, not performance guarantees; future engine changes require re-measurement.

## 7. Current prototype capability overview

- Built-in types: int, float, str, bool, None, list, dict, tuple; operators, comparisons, membership, short-circuit logic.
- Records and schemas: `class` defines a runtime structural contract (fields + per-field contracts), dot member access, fixed shape, `wrap`/`unwrap` conversion to and from dicts; annotations (parameters / return / annotated assignment) execute as real runtime contracts with blame-style errors; class and annotation names are compile-time labels used only in error text.
- Control flow: `if/elif/else`, `while`, `for`, `break/continue`, `try/except/else/finally`, `raise`, ternary expressions, and list/dict comprehensions with independent scopes.
- Functions: definitions, recursion, positional and keyword arguments, default arguments, `*args`/`**kwargs`, `*`/`**` argument expansion, `global`/`nonlocal` declarations, decorators, independent call frames, lexical closures with by-reference capture.
- VMs within VMs: any layer can create child VMs; a child cannot tell its depth; the parent can preset files, feed input, set breakpoints, single-step (statement- and instruction-level), snapshot, and terminate.
- Host observation: `engine.observe()` reports committed creation, state, output, and disposal events across the whole VM tree; the observation session can also take read-only snapshots by VM ID without obtaining driving authority.
- Capability granting (FFI): the host injects functions into the root VM; any layer can grant functions to the next layer down; bidirectional deep copy across the host boundary with a pure-data type whitelist.
- Resource governance: see the previous section. The prototype went through one round of adversarial security review (including an independent third-party perspective); all discovered denial-of-service and information-leak paths were fixed and locked in with regression tests.
- Every VM has a blank VFS by default; a detached workspace can be configured, exclusively moved into a VM, and retrieved after a terminal state without transferring module caches or IO.
- Module system: supports VFS modules, packages, and relative imports through the unified execution, debugging, and quota paths.

Deliberate trade-offs: additional container methods and chained comparisons are not yet supported — these are usability or expressiveness matters, to be added on demand; they do not affect the design's main line.

## 8. Known limits and semantic deviations

- Host callback execution time and memory are self-policed by the host and are not metered. Engine-side FFI argument/result copying is charged per node, and host return structures are also bounded by a node budget and depth limit.
- The total memory ledger is approximate (strings counted as chars ×4, list/tuple slots ×8, dict entries ×16), monotonically increasing (high-water mark), with no simulated release — conservative but safe.
- `repr` applies `max_string_bytes` to the fully rendered result, including quotes and escapes. An input string that is itself within the limit can therefore produce a `resource_exhausted` uncatchable in the current VM when its rendered result exceeds the limit; propagation to another VM follows the cross-VM resource-error rules (invariant 10).
- Recursive safe rendering uses placeholders for cycles and repeated references. Shared non-cyclic containers can therefore render as `[...]`, `(...)`, `{...}`, or `record(...)` instead of being expanded repeatedly.
- `for` iterates lists as a live view and dicts as a key snapshot.
- Automatic VM collection is not immediate: a context may outlive its last explicit reference, and its timing is not tied to a statement or scope boundary (contract in [`VM.dispose`](manual/scripting/reference/06-vm.md#vmdispose)). Observation adds a second delay: GC tombstones are queued by finalizers and delivered only by `poll()` or a later safe engine entry, so notification timing is not collection timing.
- Each charge checks every account on its route before committing anywhere; a rejected new charge is not partially committed, while charges for completed work are retained.
- Cross-VM calls charge shared ancestors once; the full charging rules are in section 5.4.

## 9. Explicitly not supported yet

String, list, dict, and tuple methods outside the documented closed sets; keyword-only parameters, set comprehensions, generator expressions, `*`/`**` expansion in literals, starred destructuring, chained comparisons, slice assignment, wildcard imports, `del`, class field defaults/methods/inheritance.
