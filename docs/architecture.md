# Sericite architecture

This document describes the current Rust/WASM implementation (loaded by the Python host through `wasmtime`), its internal structure, and its implementation status. For design ideas see [design](design.md); for language behavior see the [scripting manual](manual/scripting/README.md); for security boundaries see the [security model](security.md).

## 1. Execution pipeline

```text
source
  → owned lexer/parser
  → AST, scope and liveness analysis
  → register CodeUnit
  → ProgramStore
  → HostSession / RegisterVm
  → bounded Job scheduling slices
  → WASM ABI / Python wasmtime
```

Source never passes through CPython AST, `exec`, or `eval`. Compiled artifacts contain instructions, constants, variable layouts, source positions, statement entries, and call metadata. `ProgramStore` owns code identities; `exec` history retains previous programs through a single-predecessor chain.

Each compilation session has its own work, heap, source-size, syntax-nesting, and emitted-instruction limits, defined by `CompileLimits`. Root compilation does not consume the future root's runtime work; compilation triggered by VM creation, `exec()`, or imports during script execution is also charged along the caller/home/ancestor route to runtime work. Exhausting local compilation quotas uses `compile_resource_exhausted`, distinct from the runtime account's `resource_exhausted`.

## 2. Module structure

Rust core (`crates/sericite-core/src/`) responsibilities:

| Module | Responsibility |
|---|---|
| `compiler`, `isa`, `program` | Lexing/parsing, scope and liveness analysis, register instructions, code identity, and program ownership |
| `vm`, `function`, `exception` | Instruction dispatch, frames and registers, function calls, and exception unwinding |
| `accounting`, `metered` | Account/AccountRoute, unified Meter, multi-dimensional charging, AllocationReceipt, and metered containers |
| `heap`, `gc`, `disposal` | Object graph, incremental GC, Home, VM state, and incremental disposal queue |
| `native`, `conversion`, `deep` | Native operations, value conversion, deep comparison, rendering, and deep copying |
| `module`, `import` | Module environments, loading state, success cache, and resumable import jobs |
| `vfs` | Paths, file and directory operations, workspace mutation atomicity, and exclusive transfer |
| `session`, `observation`, `snapshot` | Persistent HostSession, events, and host-safe snapshot/SCS1 encoding |
| `wasm`, `host_value` | WASM ABI, HostCall, SCV1 value encoding, and dynamic buffers |
| `input`, `output`, `format`, etc. | Virtual input/output, formatting, and text processing |

Python host (`src/sericite/`) responsibilities:

- `_api`: single-root `SericiteEngine`, `VMHandle`, `VFSHandle`, and `SessionView`.
- `_limits`: `SericiteLimits` and `CompileLimits` definitions and validation.
- `_errors`: `SericiteError` and error-kind mapping.
- `_observation`: `SericiteEvent`, `SericiteObservation`, independent event copies, and the bounded GC notification queue.
- `_wasm/host`, `_wasm/codec`, `_wasm/snapshot`, `_wasm/events`: persistent HostSession and SCV1/SCS1/SCE1 codec and call responses.
- `cli`: source reading, project snapshot, trusted addon configuration, root argv, one-shot execution, REPL, and host diagnostics. The CLI does not change compilation, scheduling, or isolation invariants (see the [CLI reference](manual/cli/reference/01-cli.md)).

## 3. Design invariants

Changes to the engine must preserve the following invariants (numbers are only for reference):

1. All VMs are executed directly by the same WASM Kernel/engine instance; do not add another interpreter layer per level. A nested VM is only another execution context in the same control plane, which is the structural basis for cheap child VM creation.
2. A child VM must not implicitly read parent or host stdin, nor write directly to host stdout; a child's file system is a fresh blank workspace that shares no parent files. Only an explicitly transferred detached VFS can change the workspace source, and it must obey the exclusive ownership in invariant 19.
3. A child VM cannot obtain parent locals, parent handles, host objects, or Python reflection entry points by default.
4. Script capabilities are provided through controlled native functions, addons, and VM/VFS handle methods; arbitrary host attributes or objects must not be exposed.
5. Execution must go through the internal register instruction stream and unified scheduler; `run()`, `exec()`, `step()`, and `step_instruction()` share the same execution path with no semantic bypass. Long operations advance through bounded Jobs/continuations; `instructions_retired` counts only fully retired logical instructions and is distinct from work. `run()` does not take per-statement snapshots; snapshots are produced only on explicit `step()/snapshot()`.
6. New syntax must pass the owned compiler first and compile to instructions; never introduce host `exec`/`eval` or bypass the owned execution path to save work.
7.
  - a. Error and debug views contain only logical source positions and safe values, and must not pass through host tracebacks or real paths by default; scripts cannot observe their VM nesting depth.
  - b. Host or native implementation failures are converted to uncatchable `host_error`/`internal_error`; raw host exception text must not enter scripts.
  - c. Host `SericiteError` exposes only `kind` and `message`; snapshot error views contain `kind`, `message`, `line`, `column`, and `frames`, with each frame containing only safe `function`, `line`, and `filename`. Defining-side line numbers and filenames from another VM are redacted to `None`, and names fall back to granted names or structural descriptions.
  - d. Call stacks are captured before exception unwinding; same-VM rethrow keeps the original stack, and cross-VM propagation does not splice or overwrite another layer's context.
  - e. A damaged caller `pc` degrades to an unknown line and must not raise diagnostic-side exceptions.
  - f. Stack capture, snapshots, and script record materialization are metered.
  - g. When quota runs out during diagnostic construction: an ordinary error may become the current VM's `resource_exhausted`; an existing `resource_exhausted`, `internal_error`, or `host_error` is preserved with an empty call stack, never recursively replaced.
8. New capabilities must consider isolation, resource accounting, lifecycle, and debug semantics together, not merely runnable syntax. All script-side dynamic consumption goes through the unified Meter and AccountRoute; child VM consumption is charged to relevant ancestors.
9. Sericite value semantics are defined by the engine itself and do not directly inherit host-language implicit behavior (for example, bool does not participate in arithmetic).
10.
  - a. `resource_exhausted` produced by the current VM or any ancestor cannot be caught by script try/except—scripts cannot swallow their own or ancestor execution budgets.
  - b. `resource_exhausted` coming from another terminated VM can be caught by a still-live parent.
  - c. `internal_error` and `host_error` are always uncatchable.
  - d. Cross-VM resource errors internally record which VM owns the actually exhausted account on the causal route; that identity must not enter script-visible values.
  - e. `max_workspace_*` file constraints are VM restrictions on a workspace operation, not VFS accounts. Refusing a change uses ordinary catchable `file_limit_error`, unrelated to execution-account exhaustion, and does not terminate caller or target; failures and retries are metered along the same route.
11. VM/VFS handle method whitelists have a single source (compiler/native dispatch table); engine and host sides must not fork it.
12.
  - a. The host boundary (HostCall/SCV1) must deep-copy in both directions and obey the type whitelist: `None`, bool, int, float, str, list, dict, tuple; handles, functions, records/schemas, and host native objects must never cross.
  - b. Callback exception contract: addon callbacks may raise only contract-kind `SericiteError`; `compile_resource_exhausted`, `host_error`, and `internal_error` are not accepted contract kinds. Any `Exception` outside the contract is a governance failure; the current VM terminates with uncatchable `host_error` whose message contains only the exception type name. `BaseException` is returned to the host. For the complete contract see [addon callback failure contract](manual/host-python/reference/04-addons.md#callback-failure).
  - c. Sericite functions granted across VMs pass by reference within the same engine trust domain without copying; defining-side environment and ownership follow invariant 13.
13.
  - a. A granted Sericite function executes on the **caller VM's frame stack**, and its instructions are charged to the caller and its ancestors.
  - b. The function also retains the **definer's environment**: closure cells, module variables in the defining Home, previously granted function environments, and built-in services such as IO/file system/child VM creation still resolve to the defining Home.
  - c. Reverse or cross combinations are not allowed; re-granting must fully preserve these defining-side environments.
  - d. A script output writer is called synchronously after output metering; its frame has an exception-unwinding boundary at the triggering `print()`, and a writer attempting to pause is rejected so a native call cannot hang halfway.
14. Every growing script resource must have a quota. Script-side instructions and dynamic operations must use Meter, AccountRoute, and AllocationReceipt; no retroactive accounting, delta mirroring, or bypassing resource permission is allowed. The same applies to debugging, exceptions, pauses, and cross-VM paths. Internal GC/disposal/graph-traversal costs are carried by a separate EngineLedger and not mixed into script work. See section 5 for the complete contract.
15. Scheduler entry points have reentry protection: the same VM cannot be driven by two scheduling loops at once (for example, a host re-entering `run()`, `exec()`, or `step()` on the same VM from an `input_provider`/addon callback); different engines can run independently. Observation callbacks have stricter reentry restrictions (invariant 21).
16.
  - a. Only structure crosses VMs: records/schemas carry no names, and schema equality compares field sets and contracts structurally; class and annotation labels are compile-time, scope-local diagnostic data that expires when leaving scope.
  - b. Errors involving foreign code (code from a different `origin_vm`/Home) in the current VM (attribute hints, parameter/return contracts, argument counts) fall back to structural descriptions and granted names; defining-side function names, type labels, and parameter names must not appear. Foreign-code `name_error` uses a generic undefined-name message without exposing definer locals, closure variables, or module variable names.
  - c. New value forms or cross-layer channels must likewise ensure names do not cross layers with values. The design argument is in section 6.4 of the [design notes](design.md).
17.
  - a. The engine's account graph and permanent accounting structures do not own Python host handles; the host holds WasmHost/handles through weak references, and live descendants retain the ancestor quota chain through account parent-child links.
  - b. Unreachable VMs are eventually deregistered by Python weak-reference collection and Rust incremental GC/disposal queues; self-references and cross-VM cycles must not cause permanent leaks. Disposal/collection paths must not run scripts, addons, or output writers.
  - c. `dispose()` can cascade-deregister a target subtree from any state; a running target stops after the current instruction exits safely without running its `finally`. Consumed work, cumulative allocation, and output are not refunded.
18.
  - a. Module imports reuse the caller VM frame stack and unified scheduling without creating a child VM; name resolution, VFS reads, and module cache belong to the defining Home, and loading/cache establishment use caller/home causal metering.
  - b. Only after a module frame succeeds may it enter the success cache; exception unwinding or `exec()` discarding unfinished execution must clean up Loading state and leave no half-built state that pollutes later imports.
19.
  - a. A VFS attaches to at most one VM at a time; a detached handle can operate only while detached and unconsumed. `fs=` consumes the handle and commits attachment only after the whole VM creation succeeds; failure must not lose the workspace.
  - b. `take_fs()` is allowed only in `done`, `error`, `resource_exhausted`, or `terminated`. All file access through old VM, old Home functions, old bound natives, and old VFS handles must check current attachment; after taking, no old access may remain. The original VM no longer accepts `exec()`. Ownership is unchanged on failure.
  - c. VFS does not enter the VM registry and owns no quota or account; module roots, module cache, IO, locals, and function Home do not move with the VFS. Script VM handles provide no file proxy; trusted host file management is a separate channel.
20.
  - a. Breakpoint checks run before unified instruction metering and dispatch, and hit only at `stmt_start` statement entries; a hit does not move the PC, run script `except/finally`, or charge instructions not yet executed.
  - b. Breakpoint positions are constrained by both target `origin_vm` and source identity. Main-source locations rebind across successful `exec()` by the installed module frame's `source_id`; file locations use the target VM's normalized logical paths; foreign granted code must not hit them.
  - c. `paused` is a resumable non-terminal state. Resuming exempts the current breakpoint once and is not propagated to ancestors; the breakpoint table holds only pure location data and must not change VM GC or liveness quotas through debug configuration. Script-driven breakpoint table growth is charged to the controller's general account, has no target-specific count limit, and keeps hit lookup constant-time.
21.
  - a. Host observation may report only committed facts, never speculative execution: VM creation events are produced only after registration, hierarchy accounting, and VFS attachment commit; state events follow state and debug context commits; output events follow stdout commit and precede forwarding. Observation must not change script semantics or execution accounts.
  - b. Ordinary events are delivered synchronously by sequence number. Each observation session receives independent event and nested-data copies and stops receiving after close. An ordinary `Exception` from a sink closes only that session and must not become an addon-style `host_error`; `BaseException` remains a process-level event.
  - c. An observation callback may only close observation sessions and read read-only snapshots; it must not re-enter other operations of the same engine, including creation, driving, disposal, VFS operations, new subscriptions, or `poll()`.
  - d. GC disposal notifications may only queue plain-data tombstones; collection paths must never call observation sinks. Delivery is delayed to `poll()` or a safe engine entry while preserving sequence order. At most 1024 pending GC events are retained; overflow clears the queue and fails observation sessions. Explicit disposal must not queue an extra GC tombstone.
  - e. `SericiteObservation.snapshot()` exposes host-safe snapshots of live VMs by in-engine ID, including inside callbacks. It must not return or cache VM handles or context, grant driving or modification permission, or retain references that block VM collection. Disposed VMs cannot be snapshotted.

## 4. Script interface

Script-visible built-ins and container methods are defined by the [built-ins](manual/scripting/reference/02-builtins.md), [value methods](manual/scripting/reference/03-types.md), and [files and directories](manual/scripting/reference/04-files.md) references; VM/VFS handle methods and VM state are defined by the [VM](manual/scripting/reference/06-vm.md) and [VFS](manual/scripting/reference/07-vfs.md) references. The engine has only two internal responsibilities for this interface: the compiler/native dispatch whitelist for these names has one source (invariant 11); container and string methods use closed native dispatch and expose no arbitrary host attributes.

Error kinds and fixed compile-time filter groups are defined centrally by the Rust error registry. The compiler accepts concrete catchable kinds and fixed group names, expands groups to actual kinds in the handler table, and rejects unknown filter names and always-uncatchable kinds; group names never become runtime error kinds. `compile_resource_exhausted` reports local compilation-session exhaustion; runtime catchability of `resource_exhausted` depends on the source VM (invariant 10), while `file_limit_error` is an ordinary catchable error unrelated to execution-account exhaustion. For the complete kind list and fixed groups see the [script errors and exceptions reference](manual/scripting/reference/05-errors.md).

## 5. Resource quotas

Quotas are defined by `SericiteLimits`; field lists and defaults are in the [Python host `SericiteLimits` reference](manual/host-python/reference/01-engine-and-limits.md#sericitelimits). Compilation quotas are defined by `CompileLimits`. This section describes only the accounting model.

### 5.1 Basic rules

- A child VM inherits its parent's quotas by default, and `VM()` arguments can only tighten them; on the Python side cumulative fields use `None` for no local upper bound, while the script side uses `-1`.
- Only cumulative quota fields accept unbounded values; structural fields such as `max_live_descendants`, `max_nesting_depth`, `max_frames`, and workspace limits are always finite.
- Work, cumulative allocation, output, and child VM consumption are charged to all relevant ancestors; any finite ancestor is a hard ceiling. Unlimited accounts still accumulate ledgers.
- Live heap and cumulative allocation are separate: collection may reduce live bytes, but cumulative allocation, work, and output are never refunded. Memory accounting describes the logical capacity of Sericite-managed objects, not host-process RSS.
- `max_workspace_*` compares the current workspace's file count, per-file body bytes, and total storage before and after an operation, allowing shrinkage and operations that do not expand beyond the limit; this current size is not treated as a cumulative VFS ledger.
- O(n) and larger work is charged by scale into work or the relevant resource, never waved through as one instruction.

### 5.2 Time cost: prepaid or incremental

- Every instruction's base cost goes through the unified Meter.
- Native operations and long operations must explicitly declare work and allocation; even constant costs must be stated, never omitted.
- Predictable dynamic costs are deducted before execution. Copying, rendering, comparison, snapshots, VFS, and module operations are charged by node or small slice, never accounted after completion.
- Long operations are split into bounded scheduling slices with explicit progress: completed work is not refunded and unexecuted slices are not charged; external side effects use a prepare-commit protocol so resumption does not commit twice.
- Argument validation, cost estimation, failure paths, and result construction are also work and cannot be free paths.
- Internal GC, graph traversal, and disposal costs are carried by EngineLedger work/scratch and do not add to script-account work.

### 5.3 Space cost: owners and permission

- Every committed allocation corresponds to an account route and quantity (AllocationReceipt); object release or ownership transfer updates the ledger accordingly.
- Work, live heap bytes, object count, output, container size, and workspace have separate dimensions; per-value and structural limits are checked jointly against the effective caller/home/target configuration of the operation.
- Logical container allocations are handled through metered containers and controlled native operations, without wrapping host-language objects.
- A charge checks all accounts on the route before committing atomically. A rejected new charge is not partially committed; completed work charges remain.
- Host-preset or host-managed resources use an explicit trusted channel; scripts cannot bypass permission through that channel. Workspace changes commit only after path, conflict, quota, and memory preparation all succeed, keeping failures atomic.

### 5.4 Causal routes and result ownership

- At call start, caller, home, and target form an AccountRoute; every instruction in the execution scope uses it.
- A shared ancestor is charged once in a causal operation; no special delta mirroring between sibling VMs.
- VM method execution is normally constrained jointly by target and caller; ownership of the result enters only the actual caller's route.
- Exception: a read-only handle operation on a terminal target runs no target code and is charged only to caller; write and driving operations do not use this exception.
- `dispose()` is another caller-only management operation: traversal, deregistration, and temporary container costs are prepaid by the live subtree's size, not charged to the target being disposed. Internal per-node deregistration does not repeatedly update ancestor counts; after whole-subtree deregistration, the count is returned once to ancestors outside the subtree.
- Breakpoint add, remove, and enumeration are likewise caller-only management: path validation, storage, and result construction count only against the controller's general account, not the target execution account. Duplicate adds allocate no new entry; there is no target-specific count limit, and hit lookup stays constant-time.
- Calling an escaped function or native whose home has been disposed is rejected with `runtime_error`; a missing accounting ancestor indicates a broken internal invariant and must explicitly raise `internal_error`, never treat the missing node as the route endpoint.
- A child VM created by a granted function has an empty environment, is attached under the triggering side by causality, and has quotas tightened item by item between home and caller.
- Module imports are charged along caller, home, and ancestor routes; imported VFS reads and module cache belong to the defining Home.

### 5.5 Checklist for new language features

When adding an opcode, native, VM method, or cross-boundary channel, answer in order:

1. **What is the work?** Does it include hidden complexity in validation, sorting, copying, hashing, comparison, exception text, and host primitives?
2. **When is it charged?** Can it be prepaid? If not, is it split into interruptible slices rather than accounted after completion?
3. **Who owns the resource?** Which owner accounts for new objects, queue entries, directory entries, or temporary structures, and is permission or a receipt needed?
4. **Who triggers, who receives?** Are home, caller, target, and result ownership separately clear?
5. **What about failure paths?** Do failure, pause, resume, debugging, and cross-VM calls still use the same Meter and routes?
6. **Are tests isolated?** Do before/after checkpoints cover small/large scale, tight quotas, mid-operation failure, and pre-change rejection instead of only whole-VM totals?

## 6. Measured performance

The current benchmark entry point is [benchmarks/instruction.py](../benchmarks/instruction.py). It measures root execution of a 1000-iteration loop and reports retired instructions, work, and median time side by side. Results describe only the current machine, workload, and WASM artifact and are not a cross-platform performance promise. When comparing implementation changes, repeat runs on the same machine, Python/Wasmtime version, and quotas, and check semantics and budget tests as well.

## 7. Current implementation capabilities

- Built-in types: int, float, str, bool, None, list, dict, tuple; operators, comparisons, membership tests, short-circuit logic.
- Records and schemas: `class` defines a runtime structural contract (fields plus per-field contracts), dot member access, fixed shape, `wrap`/`unwrap` conversion with dicts; annotations execute as runtime contracts; class and annotation names are compile-time labels only for error text.
- Control flow: `if/elif/else`, `while`, `for`, `break/continue`, `try/except/else/finally`, `raise`, conditional expressions, and list/dict comprehensions with their own scope.
- Functions: definitions, recursion, positional and keyword arguments, defaults, `*args`/`**kwargs`, `*`/`**` call unpacking, `global`/`nonlocal`, decorators, separate call frames, and lexical closures captured by reference.
- VMs within VMs: any layer can create child VMs, and children do not perceive their depth; a parent can preset files, feed input, set breakpoints, step at statement and instruction level, snapshot, and terminate a child.
- Host observation: `engine.observe()` reports committed creation, state, output, and disposal events across the whole VM tree; observation sessions can also read read-only snapshots by VM ID without obtaining driving permission.
- Capability granting (addons): the Python host injects functions into the root VM, and any VM can grant functions to the next layer; host boundaries use two-way deep copies and a pure-data type whitelist.
- Resource governance: see the previous section; `compile_resource_exhausted` is separate from runtime resource errors, and workspace limit refusals use `file_limit_error`.
- VFS and modules: every VM has a blank plain-text VFS by default; detached workspaces can be preset, moved exclusively into a VM, and taken back after a terminal state. Modules support VFS modules, packages, and relative imports, reusing the unified execution, debug, and quota paths.
- Python host and CLI: single-root engine, host VFS handles, IO callbacks, full CLI, REPL, multi-file project loading, and trusted addon configuration are available. The current release provides only the Python host; hosts for other languages are not yet available.

Explicit trade-off: more container methods, chained comparisons, and similar features are not supported yet—they are ergonomics or expressiveness issues that can be added incrementally without affecting the design mainline.

## 8. Known boundaries and semantic deviations

- Host callback execution time and memory are the host's responsibility, not charged by work or instruction quotas. Engine-side copying of addon arguments and return values is charged by node, and returned structures are also bounded by node, depth, and value-domain limits.
- Memory accounts describe the logical bytes of Sericite-managed objects, capacities, payloads, compile temporaries, and task continuations; they do not masquerade as host-process RSS. Live heap can decrease after collection, while cumulative allocation and work are not refunded. Workspace storage is a separate dimension.
- Rendering is bounded by `max_text_codepoints`, output bytes, and work. Even when an input string is under its own limit, the final rendering may still exceed a limit and raise an uncatchable `resource_exhausted` for the current VM; when propagated to another VM, cross-VM resource-error rules apply (invariant 10).
- Safe rendering tracks only the current ancestor chain: an object revisited on the ancestor chain uses a placeholder, and true cycles use `[...]`, `(...)`, `{...}`, or `record(...)`; acyclic shared references expand independently at each position in sibling elements or different arguments.
- `for` over a list is a live view; `for` over a dict uses a key snapshot.
- Automatic VM collection is not guaranteed to happen immediately: Python weak-reference cleanup and Rust incremental GC/disposal queues may run after the last explicit reference, and the timing is not tied to statement or scope boundaries. Observation adds a second delay: queued GC tombstones are delivered only by `poll()` or a later safe engine entry; the queue is bounded and overflow fails observation sessions.
- A single charge checks all accounts on the route before committing; a rejected new charge is never partially committed, while completed work charges remain.
- A shared ancestor is charged once in a cross-VM call; see section 5.4 for the complete accounting rules.
- Compilation sessions can be metered and aborted, but compilation is currently not an externally resumable continuation.

## 9. Explicitly unsupported

String, list, dict, and tuple methods outside the documented closed sets, keyword-only parameters, set comprehensions, generator expressions, `*`/`**` unpacking in literals, starred destructuring, chained comparisons, slice assignment, wildcard imports, `del`, class field defaults/methods/inheritance.
