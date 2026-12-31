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

The strict compiler and syntax tools share one lossless lexer. Analysis mode additionally retains trivia and recovers from local lexical errors; strict compilation consumes only the parser projection and never consumes tolerant analysis output. SCA1 carries the versioned analysis result to Python, documentation, and editor adapters.

## 2. Module structure

Rust core (`crates/sericite-core/src/`) responsibilities:

| Module | Responsibility |
|---|---|
| `compiler`, `isa`, `program` | Lossless lexing/parsing, scope and liveness analysis, register instructions, code identity, and program ownership |
| `analysis_codec` | Versioned SCA1 encoding for syntax tokens, layout, diagnostics, and delimiter state |
| `vm`, `function`, `exception` | Instruction dispatch, frames and registers, function calls, and exception unwinding |
| `accounting`, `metered` | Account/AccountRoute, unified Meter, multi-dimensional charging, AllocationReceipt, and metered containers |
| `heap`, `gc`, `disposal` | Object graph, incremental GC, Home, VM state, and incremental disposal queue |
| `native`, `conversion`, `deep` | Native operations, value conversion, deep comparison, rendering, and deep copying |
| `dict`, `key`, `sequence` | Dict access, the closed key domain, recursive hashing, list/tuple construction, and tuple key-eligibility metadata |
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
- `_wasm/host`, `_wasm/analysis`, `_wasm/codec`, `_wasm/snapshot`, `_wasm/events`: persistent HostSession, SCA1/SCV1/SCS1/SCE2 codecs, syntax analysis, and call responses.
- `cli`: source reading, project snapshot, trusted addon configuration, root argv, one-shot execution, REPL, and host diagnostics. The CLI does not change compilation, scheduling, or isolation invariants (see the [CLI reference](manual/cli/reference/01-cli.md)).

Internal codec and request names used below:

| Name | Meaning |
|---|---|
| `SCA1` | Versioned encoding for lossless syntax analysis shared by the CLI, documentation, and editor adapters |
| `SCV1` | Versioned encoding for host values, addon call requests, and responses between the Rust core and Python host |
| `SCS1` | Encoding for host-safe snapshots and breakpoint views |
| `SCE2` | Encoding for observation events |
| `HostCall` | An addon call request crossing the WASM boundary; it is not part of the public Python API |

## 3. Design invariants

This section organizes invariants by implementation subsystem. Numbers provide stable cross-references, not implementation order or priority; subsection headings locate mechanisms without changing their meaning.

### 3.1 Execution, compilation, and isolation boundaries

1. **Single-Kernel execution.** All VMs are executed directly by the same WASM Kernel/engine instance; do not add another interpreter layer per level. A nested VM is only another execution context in the same control plane, which is the structural basis for cheap child VM creation.
2. **Default child-VM isolation.** A child VM must not implicitly read parent or host stdin, nor write directly to host stdout; a child's file system is a fresh blank workspace that shares no parent files. Only an explicitly transferred detached VFS can change the workspace source, and it must obey the exclusive ownership in invariant 19.
3. **Parent-state invisibility.** A child VM cannot obtain parent locals, parent handles, host objects, or Python reflection entry points by default.
4. **Controlled capability exposure.** Script capabilities are provided through controlled native functions, addons, and VM/VFS handle methods; arbitrary host attributes or objects must not be exposed.
5. **Unified execution path.** Execution must go through the internal register instruction stream and unified scheduler; `run()`, `exec()`, `step()`, and `step_instruction()` share the same execution path with no semantic bypass. Long operations advance through bounded Jobs/continuations; `instructions_retired` counts only fully retired logical instructions and is distinct from work. `run()` does not take per-statement snapshots; snapshots are produced only on explicit `step()/snapshot()`.
6. **Owned compiler entry and source regions.** New syntax must pass the owned compiler first and compile to instructions; never introduce host `exec`/`eval` or bypass the owned execution path to save work.
  - a. Embedded source uses checked regions. Derived regions must preserve ordering, UTF-8 boundaries, and root-source mapping; empty regions are valid. User source must never depend on raw host slicing or panics for syntax validation.
  - b. F-string field boundaries, top-level `:`, debug `=`, and conversion `!` share one structural layout. Comments, strings, and nested fields must not be reinterpreted by a later scanner. Embedded expressions continue to use the main lexer/parser, and diagnostics retain root-source positions.
  - c. Assignment, `for`, and comprehension targets reuse the ordinary expression grammar for parentheses and commas, then lower uniformly to a `Place` or a name `Pattern`. Independent pre-scans must not reinterpret target syntax. The valid leaf sets for unpacking, augmented assignment, and chained assignment are constrained by the unified target types.
  - d. Input completeness is driven by structured continuation markers from the lexer and parser. Core input analysis maps those markers, while the REPL only consumes the analysis result; neither layer may match diagnostic text to guess whether input can continue.

### 3.2 Error diagnostics and runtime governance

7. **Safe diagnostics and failure degradation.**
  - a. Error and debug views contain only logical source positions and safe values, and must not pass through host tracebacks or real paths by default; scripts cannot observe their VM nesting depth.
  - b. Host or native implementation failures are converted to uncatchable `host_error`/`internal_error`; raw host exception text must not enter scripts.
  - c. Host `SericiteError` exposes `kind`, `message`, `filename`, `line`, `column`, and `frames`; `frames` is a tuple of `SericiteFrame(function, line)`. Host snapshot error views contain `kind`, `message`, `line`, `column`, and `frames`, with each frame containing safe `function`, `line`, and `filename`. Defining-side line numbers and filenames from another VM are redacted to `None`, and names fall back to granted names or structural descriptions.
  - d. Call stacks are captured before exception unwinding, and same-VM rethrow keeps the original stack. A host exception retains the context of the VM where the error's stack was first captured; script exception records and each VM's snapshots use that VM's safe view. Cross-VM propagation does not splice or overwrite another layer's context.
  - e. A damaged caller `pc` degrades to an unknown line and must not raise diagnostic-side exceptions.
  - f. Stack capture, snapshots, and script record materialization are metered.
  - g. When quota runs out during diagnostic construction: an ordinary error may become the current VM's `resource_exhausted`; an existing `resource_exhausted`, `internal_error`, or `host_error` is preserved with an empty call stack, never recursively replaced.
  - h. Internal failures are schemaified as `CoreError` Language/Internal/Host. Reachable invalid internal states return errors instead of using raw panics; primary and cleanup failures use one precedence rule. A WASM trap is sanitized to `internal_error` at the Python boundary, and the current host is poisoned rather than resuming a potentially damaged session. A poisoned host must not project an old response as `ready`: operations that need a trustworthy core scene report the initial failure, while `dispose()` abandons handles locally and idempotently without calling WASM or fabricating disposed events. A response without a valid current SessionView is a protocol failure.
  - i. At the `sericite-core` crate root, `cfg_attr(not(test), deny(...))` uniformly rejects `unwrap_used`, `expect_used`, `panic`, `unreachable`, `todo`, and `unimplemented` across every production module. Production modules must not add local allowances; new and split modules inherit the rule automatically. `cfg(test)` unit-test builds and integration tests' own test code are exempt, while CI checks both host and wasm32 targets and the production library used by integration tests remains subject to the non-test build.
8. **Implementation review for new capabilities.** New capabilities must consider isolation, resource accounting, lifecycle, and debug semantics together, not merely runnable syntax. All script-side dynamic consumption goes through the unified Meter and AccountRoute; child VM consumption is charged to relevant ancestors.
9. **Engine-owned value semantics.** Sericite value semantics are defined by the engine itself and do not directly inherit host-language implicit behavior (for example, bool does not participate in arithmetic).
10. **Resource-error propagation and catchability.**
  - a. `resource_exhausted` produced by the current VM or any ancestor cannot be caught by script try/except—scripts cannot swallow their own or ancestor execution budgets.
  - b. `resource_exhausted` coming from another terminated VM can be caught by a still-live parent.
  - c. `internal_error` and `host_error` are always uncatchable.
  - d. Cross-VM resource errors internally record which VM owns the actually exhausted account on the causal route; that identity must not enter script-visible values.

### 3.3 Native dispatch and cross-VM calls

11. **Handle-method whitelist.** VM/VFS handle method whitelists have a single source (compiler/native dispatch table); engine and host sides must not fork it.
12. **Host–VM value boundary.**
  - a. The host boundary (HostCall/SCV1) must deep-copy in both directions and obey the type whitelist: `None`, bool, int, float, str, list, dict, tuple; handles, functions, records/schemas, and host native objects must never cross.
  - b. Callback exception contract: addon callbacks may raise only contract-kind `SericiteError`; `compile_resource_exhausted`, `host_error`, and `internal_error` are not accepted contract kinds. Any `Exception` outside the contract is a governance failure; the VM that invoked the addon terminates with uncatchable `host_error` whose message contains the addon name and host exception type name, not the original exception message. `BaseException` is returned to the host. For the complete contract see [addon callback failure contract](manual/host-python/reference/04-addons.md#callback-failure).
  - c. Sericite functions granted across VMs pass by reference within the same engine trust domain without copying; defining-side environment and ownership follow invariant 13.
  - d. SCV1 depth counts the containers enclosing a value. Each user value may contain at most 64 container levels, and scalar leaves in the deepest container are valid. Fixed `args`/`kwargs` envelopes do not consume user depth but count toward the request's shared 100,000-node budget; a successful return value has an independent 100,000-node budget.
  - e. Every response kind must pass the same MAGIC, truncation, and trailing-data validation before reaching its continuation. A successful value response resumes that continuation without repeating argument collection or entry charges.
  - f. Dict keys use a closed structural domain: `None`, bool, int, str, and tuples whose elements recursively satisfy the same rule. Floats have no key eligibility at any recursive position.
  - g. When Python cannot distinguish valid distinct keys, addon data exchange raises `addon_error` without invoking the callback, while the SCS1 host projection uses `<host-incompatible dict>`. Entries must never be merged silently.
13. **Granted-function execution environment.**
  - a. A granted Sericite function executes on the **caller VM's frame stack**, and its instructions are charged to the caller and its ancestors.
  - b. The function also retains the **definer's environment**: closure cells, module variables in the defining Home, previously granted function environments, and built-in services such as IO/file system/child VM creation still resolve to the defining Home.
  - c. Reverse or cross combinations are not allowed; re-granting must fully preserve these defining-side environments.
  - d. A script output writer is called synchronously after output metering; its frame has an exception-unwinding boundary at the triggering `print()`, and a writer attempting to pause is rejected so a native call cannot hang halfway.
  - e. A foreign frame commits global-name writes directly to the defining Home's module environment. Only the execution whose `session_home` is that Home may synchronize dirty root registers and clear the flag; a borrowing execution must never write definer variables into its own root frame.
  - f. VM management operations use the main program, workspace, input, stdout, and account associated with `session_home`; the current defining Home determines only the environment of active instructions. Retaining a foreign frame after resource termination is a valid state. Snapshots must not expose definer locals or mix parent and child session resources because of it.
  - g. Function and native completion paths preserve `ReturnPayload` through the common continuation, which selects ordinary value delivery, `Vacuum` materialization as `None`, or a control-flow branch. Errors and suspension use their own independent channels. A return contract treats Vacuum from a bare return as `None` only for checking and still delivers the original result category afterward.
  - h. Ordinary functions (including schema factories), natives, addons, and Print share `ArgumentPack` for argument expansion. A closed `Callable` identifies each call target. The rest start and length are stored for all later phases rather than recomputed. Leading positionals and explicit operands use the same collection path. Created objects, result ownership, and logical-instruction retirement settle through one path; an immediately completed call retires exactly once.
  - i. **Schema declaration and factory capture.** A `via` factory remains `Callable::Script`. Declaration execution creates the schema, evaluates defaults from left to right in the defining environment, creates the factory and its capture, and only then commits the schema-name binding followed by the factory-name binding. Default expressions resolve in the existing lexical environment before either new binding is committed. The capture reads the definition-site register through `CaptureOperand::Value` and initializes an ordinary cell; its internal capture name is not script-visible. Later rebinding of the public schema name or exit from the defining scope cannot change the factory's captured schema.
  - j. **Shared checked record construction.** Factory bodies build a temporary dict after ordinary argument binding and reuse the exact `record(schema, data)` conversion for final field checks and record construction. They must not add `Callable::Factory` or an unchecked record-construction path.
  - k. **Structured contract compilation and unified checking.** Every annotation position shares the restricted `ContractExpr`. Codegen emits a `ContractOperand` that explicitly distinguishes omitted, atom, schema, and single-layer nullable forms; the runtime uses a flat, `Copy` `Contract` and one shared `ContractCheckJob`. A `None` contract, the operand for an omitted annotation, and `ReturnPayload::Vacuum` are facts at different layers. Nullable markers and nested schemas participate recursively in structural equality. `Contract::schema_handle()` exposes ordinary and nullable schema child handles to both generic tracing and incremental GC. `function` accepts only `Value::Function`, not a future generally callable record; `record` accepts only `Value::Record`.

### 3.4 Resource metering, reentry, and cross-VM values

14. **Unified resource metering.** Every growing script resource must have a quota. Script-side instructions and dynamic operations must use Meter, AccountRoute, and AllocationReceipt; no retroactive accounting, delta mirroring, or bypassing resource permission is allowed. The same applies to debugging, exceptions, pauses, and cross-VM paths. Internal GC/disposal/graph-traversal costs are carried by a separate EngineLedger and not mixed into script work. See section 5 for the complete contract.
15. **Scheduler reentry protection.** Scheduler entry points have reentry protection: the same VM cannot be driven by two scheduling loops at once (for example, a host re-entering `run()`, `exec()`, or `step()` on the same VM from an `input_provider`/addon callback); different engines can run independently. Observation callbacks have stricter reentry restrictions (invariant 21).
16. **Cross-VM structure and name boundary.**
  - a. Only structure crosses VMs: records/schemas carry no names, and schema equality compares field sets and contracts structurally. Schema declaration and annotation labels are compile-time diagnostic data read according to lexical visibility; closures can continue to use visible labels. Global/import and similar writes follow ordinary assignment label clearing and propagation, while uncertain control flow falls back to an anonymous structure.
  - b. Errors involving foreign code (code from a different `origin_vm`/Home) in the current VM (attribute hints, parameter/return contracts, argument counts) fall back to structural descriptions and granted names; defining-side function names, type labels, and parameter names must not appear. Foreign-code `name_error` uses a generic undefined-name message without exposing definer locals, closure variables, or module variable names.
  - c. New value forms or cross-layer channels must likewise ensure names do not cross layers with values. The design argument is in section 6.4 of the [design notes](design.md).

### 3.5 Object lifetimes and state ownership

17. **VM collection and disposal.**
  - a. The engine's account graph and permanent accounting structures do not own Python host handles; the host holds WasmHost/handles through weak references, and live descendants retain the ancestor quota chain through account parent-child links.
  - b. Unreachable VMs are eventually deregistered by Python weak-reference collection and Rust incremental GC/disposal queues; self-references and cross-VM cycles must not cause permanent leaks. Disposal/collection paths must not run scripts, addons, or output writers.
  - c. `dispose()` can cascade-deregister a target subtree from any state; a running target stops after the current instruction exits safely without running its `finally`. Consumed work, cumulative allocation, and output are not refunded.
  - d. A passive heap value remains valid while reachable from any live execution root or pending Job, including after its creating VM is disposed. Explicit disposal removes the target's control roots, and passive values are reclaimed only by unified whole-graph collection at a safe point with complete roots; compile-time constants follow the same rule. VM/Home invalidation applies only to the target control subtree and never destroys a foreign defining environment merely referenced through a grant. VFS exclusive transfer remains a separate protocol.
  - e. Disposal of a running target first records a stop request. Settlement waits until the current logical instruction retires, pending/foreign frames detach, and execution returns to the driver's base frame depth. Output or a debug snapshot is completed before dismantling; settlement and the disposed event each occur exactly once.
  - f. Generic tracing, release, and ownership operations must cover every value form through the shared handle abstraction, such as `Value::as_handle()`; generic cleanup paths must not maintain partial type lists. Per-type matches belong to semantic whitelists and type-specific behavior.
  - g. When the active Home differs from `session_home` or has been detached, `session_home` must be a direct GC root rather than depending on incidental retention by caller frames. Disposal releases only the Home owned by the target session and must not release a borrowed foreign defining Home.
18. **Module loading and caching.**
  - a. Module imports reuse the caller VM frame stack and unified scheduling without creating a child VM; name resolution, VFS reads, and module cache belong to the defining Home, and loading/cache establishment use caller/home causal metering.
  - b. Only after a module frame succeeds may it enter the success cache; exception unwinding or `exec()` discarding unfinished execution must clean up Loading state and leave no half-built state that pollutes later imports.
19. **VFS attachment, transfer, and operation checks.**
  - a. A VFS attaches to at most one VM at a time; a detached handle can operate only while detached and unconsumed. `fs=` consumes the handle and commits attachment only after the whole VM creation succeeds; failure must not lose the workspace.
  - b. `take_fs()` is allowed only in `done`, `error`, `resource_exhausted`, or `terminated`. All file access through old VM, old Home functions, old bound natives, and old VFS handles must check current attachment; after taking, no old access may remain. The original VM no longer accepts `exec()`. Ownership is unchanged on failure.
  - c. VFS does not enter the VM registry and owns no quota or account; module roots, module cache, IO, locals, and function Home do not move with the VFS. Like ordinary container operations, VFS methods incur work and memory accounting but do not check `max_workspace_*`. Script VM handles provide no file proxy; trusted host file management is a separate channel.
  - d. `max_workspace_*` is a per-change policy check for script file built-ins, not a VFS capacity or account. Each VM configures it independently, outside inherited tightening across ancestors or caller/home routes. VFS handle methods, host file management, and `fs=` attachment must not perform this check; a VM can attach an already-over-limit workspace. A file built-in refuses a change with ordinary catchable `file_limit_error`, unrelated to execution-account exhaustion, without terminating caller or target; failures and retries are metered along the same route.

### 3.6 Debugging and observation pipelines

20. **Breakpoint hits and pause recovery.**
  - a. Breakpoint checks run before unified instruction metering and dispatch, and hit only at `stmt_start` statement entries; a hit does not move the PC, run script `except/finally`, or charge instructions not yet executed. Each instruction has a diagnostic `source_lines` entry and a separate `statement_lines` entry identifying its owning real source statement. Ordinary emission records the active statement; synthetic control instructions, including implicit `Return`, `Stop`, loop back edges and cleanup, and exception/finally control, have no statement line. `statement_starts` is a fast index derived from statement-bearing instructions. Ending a statement cancels any unconsumed pending entry, so a zero-instruction statement cannot leak an entry to later instructions. Error frames use diagnostic lines, while breakpoints, statement stepping, `next_line`, and `last_line` use statement lines; retiring a synthetic instruction does not update `last_line`.
  - b. Breakpoint positions are constrained by both target `origin_vm` and source identity. Main-source locations rebind across successful `exec()` by the installed module frame's `source_id`; file locations use the target VM's normalized logical paths; foreign granted code must not hit them.
  - c. `paused` is a resumable non-terminal state. Resuming exempts the current breakpoint once and is not propagated to ancestors; the breakpoint table holds only pure location data and must not change VM GC or liveness quotas through debug configuration. Script-driven breakpoint table growth is charged to the controller's general account, has no target-specific count limit, and uses one-source hash indexing for constant-time hit lookup and add deduplication. Enumeration preserves addition order, and sorting work is precharged from the actual entry count.
  - d. Script breakpoint path arguments are borrowed throughout normalization, including failure and abort paths; only the normalized Rust string moves into the registry. Host-created temporary path strings remain host-owned and are released by the host. Add, remove, and list operations on a disposed target fail with ordinary `runtime_error` before changing the registry.
21. **Observation events and read-only snapshots.**
  - a. Host observation may report only committed facts, never speculative execution: VM creation events are produced only after registration, hierarchy accounting, and VFS attachment commit; state events follow state and debug context commits; output events follow stdout commit and precede forwarding. Observation must not change script semantics or execution accounts.
  - b. Ordinary events are delivered synchronously by sequence number. Each observation session receives independent event and nested-data copies and stops receiving after close. An ordinary `Exception` from a sink closes only that session and must not become an addon-style `host_error`; `BaseException` remains a process-level event.
  - c. An observation callback may only close observation sessions and read read-only snapshots; it must not re-enter other operations of the same engine, including creation, driving, disposal, VFS operations, new subscriptions, or `poll()`.
  - d. GC disposal notifications may only queue plain-data tombstones; collection paths must never call observation sinks. Delivery is delayed to `poll()` or a safe engine entry while preserving sequence order. At most 1024 pending GC events are retained; overflow clears the queue and fails observation sessions. Explicit disposal must not queue an extra GC tombstone.
  - e. `SericiteObservation.snapshot()` exposes host-safe snapshots of live VMs by in-engine ID, including inside callbacks. It must not return or cache VM handles or context, grant driving or modification permission, or retain references that block VM collection. Disposed VMs cannot be snapshotted.
  - f. Core events receive stable monotonic sequence numbers on commit. Python uses an inbox and per-observation cursors for application and delivery. Duplicate transmission is idempotent, and protocol inconsistency becomes a controlled `internal_error`. A sink `BaseException` is returned to the host; other observers and unfinished events remain in the inbox for a later safe entry without replaying old facts. Observation snapshots use an independent shadow budget and never write target or ancestor accounts.
  - g. The SCS1 producer and Python decoder share one container-depth rule: expand at most 64 levels and replace deeper subtrees with `<max depth>`; scalar leaves and placeholders at the deepest valid level must decode. The 1,000-node budget applies independently to each local and limits detailed projection; it is not a wire-node cap for the whole SCS1 message. A valid core-produced snapshot must not become a host `internal_error` through cross-end boundary drift.

### 3.7 Host implementation boundaries

22. **Explicit task stacks, decoupled from host stacks.**
  - a. `run()`, `exec()`, `step()`, and `step_instruction()` share the root `RegisterVm` trampoline. Descendant `VmRunJob`s live in the root execution's metered task stack, and switching the current task is constant-time. VM nesting must not increase Rust/WASM call depth.
  - b. `VmRunSlot` is the sole ownership boundary between native calls and the task stack. Capacity reservation precedes task migration; a vacant slot still traces its target; a completion is traced and cleanable before the parent adopts its value, and its continuation commits exactly once. The target must settle before its run completion is delivered.
  - c. Host calls, debug yields, GC, and incremental disposal all recognize the same task stack. Statement stepping preserves its starting frame depth and executed state across delegation; `exec()` extracting an execution must preserve the complete task stack with it.
  - d. Program-context lookup, call-frame tracing, and circular-import diagnostics are iterative. Automatic destruction of call frames, stdout chunks, and output-writer chains must not recurse. Normal language-limit enforcement must not depend on a WASM Trap or host stack overflow.
  - e. Read-only program resolution uniformly tries the fallback, current `ProgramContext`, then `ProgramStore`; being checked out does not mean the identity is lost. Scoped helpers own temporary checkouts and restore them on both success and error. An inner failure during two-program resolution must not lose the outer program.
  - f. `run()`, `exec()`, and VFS transfer use prepare–commit–settle: validation, accounting, and capacity reservation that can complete before moving state must finish first. Once ownership moves, a job/lease must immediately hold it; later fallible preparation, commit, and cleanup all feed into common settlement rather than discarding the scene through `?`. `take_fs()` must verify session workspace consistency and preflight account migration before commit, leaving both sides' states and accounts unchanged on failure.
  - g. `SessionView` always describes session state, with stdout containing the currently retained cumulative output. Core `exec()` does not write an incremental result back into the view; Python `VMHandle.exec()` slices the new output using the cumulative length before delivery, so the host cache, `stdout()`, and snapshots share one convention.

### 3.8 Numbers and formatting

23. **Separate original values from presentation layout.**
  - a. Format-specifier syntax has one parser implementation, while numeric conversion and presentation layout are separate stages. Fixed-point or significant-digit rounding constructs a canonical decimal representation from the exact original value and rounds it once; shortest round-trip text must not be used to infer the original value's decimal magnitude. Arbitrary-precision integers must not be narrowed to binary64 when used with float presentations.
  - b. Integers and floats share the layout rules for numeric zeroing, grouping, and alignment. Numeric zeroes join the grouped digit sequence, while ordinary fill does not. Width, grouping, and exponent lengths use checked arithmetic, and scientific exponents must not be truncated to a fixed digit count.
  - c. Every formatting stage follows unified resource metering and resumable Job rules; scale-dependent processing and temporary storage must be metered. The [scripting manual](manual/scripting/reference/01-language.md#f-strings-and-formatting) is the authority for public format syntax and output contracts.

## 4. Script interface

Script-visible built-in functions are defined by the [built-in functions](manual/scripting/reference/05-builtins.md) reference, value methods by [value type interfaces](manual/scripting/reference/06-types.md), and common file path and directory rules by [files and directories](manual/scripting/reference/07-files.md); VM/VFS handle methods and VM state are defined by the [VM](manual/scripting/reference/09-vm.md) and [VFS](manual/scripting/reference/10-vfs.md) references. For this interface, the compiler/native dispatch whitelist for these names has one source (invariant 11); container and string methods use closed native dispatch and expose no arbitrary host attributes. The direct sugar forms of global built-ins and type keywords, contract atoms, and reserved-name roles derive from one static builtin spec. Registered paths for qualified built-in functions, including `.new`, `tuple.from_float`, `dict.from_record`, and `schema.from_record`, share one static description for parsing and native lookup; a qualified path never becomes a runtime value.

Error kinds and fixed compile-time filter groups are defined centrally by the Rust error registry. The compiler accepts concrete catchable kinds and fixed group names, expands groups to actual kinds in the handler table, and rejects unknown filter names and always-uncatchable kinds; group names never become runtime error kinds. `compile_resource_exhausted` reports local compilation-session exhaustion; runtime catchability of `resource_exhausted` depends on the source VM (invariant 10), while `file_limit_error` is an ordinary catchable error unrelated to execution-account exhaustion. For the complete kind list and fixed groups see the [script errors and exceptions reference](manual/scripting/reference/08-errors.md).

## 5. Resource quotas

Quotas are defined by `SericiteLimits`; field lists and defaults are in the [Python host `SericiteLimits` reference](manual/host-python/reference/01-engine-and-limits.md#sericitelimits). Compilation quotas are defined by `CompileLimits`. This section describes only the accounting model.

### 5.1 Basic rules

- A child VM inherits its parent's execution quotas by default, and `VM()` arguments can only tighten these quotas; on the Python side cumulative fields use `None` for no local upper bound, while the script side uses `-1`. The three `max_workspace_*` fields are independent per-VM external-storage operation settings and do not participate in inherited tightening.
- Only cumulative quota fields accept unbounded values; structural fields such as `max_live_descendants`, `max_nesting_depth`, `max_frames`, and workspace limits are always finite.
- Effective `CompileLimits` are stored with each Account and inherited by child VMs with field-by-field tightening over the complete caller/home route. Root compilation, `exec()`, script `VM()`, and import must not fall back to another default set. Local compilation usage remains independent per compilation session.
- Work, cumulative allocation, output, and child VM consumption are charged to all relevant ancestors; any finite ancestor is a hard ceiling. Unlimited accounts still accumulate ledgers.
- Live heap and cumulative allocation are separate: collection may reduce live bytes, but cumulative allocation, work, and output are never refunded. Memory accounting describes the logical capacity of Sericite-managed objects, not host-process RSS.
- `max_workspace_*` uses only the attached VM's independent configuration in script file built-ins, comparing the current workspace's file count, per-file body bytes, and total storage before and after an operation to allow shrinkage and non-expanding operations; existing VFS size does not block attachment, and VFS handles and host management skip this check.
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
- Work, live heap bytes, object count, output, container size, and file-built-in changes have separate dimensions; general per-value and structural limits are checked jointly against the effective caller/home/target configuration of the operation, while `max_workspace_*` uses only the attached VM's configuration rather than tightening jointly along the route. General memory costs of a VFS and its operations are still charged to relevant ancestors through the account route.
- Logical container allocations are handled through metered containers and controlled native operations, without wrapping host-language objects.
- A charge checks all accounts on the route before committing atomically. A rejected new charge is not partially committed; completed work charges remain.
- Host-preset or host-managed resources use an explicit trusted channel; scripts cannot bypass permission through that channel. Workspace changes commit only after path, conflict, quota, and memory preparation all succeed, keeping failures atomic.

### 5.4 Causal routes and result ownership

- At call start, caller, home, and target form an AccountRoute; every instruction in the execution scope uses it.
- A shared ancestor is charged once in a causal operation; no special delta mirroring between sibling VMs.
- VM method execution is normally constrained jointly by target and caller; ownership of the result enters only the actual caller's route.
- Exception: a read-only handle operation on a terminal target runs no target code and is charged only to caller; write and driving operations do not use this exception.
- The script method call to `dispose()` is metered as an ordinary caller-only management operation and is not charged to the target being disposed. Internal destruction costs for traversing and deregistering the live subtree, dismantling the object graph, and temporary containers are carried by EngineLedger and add no script work to caller or target. Internal per-node deregistration does not repeatedly update ancestor counts; after whole-subtree deregistration, the count is returned once to ancestors outside the subtree.
- Breakpoint add, remove, and enumeration are likewise caller-only management: path validation, storage, and result construction count only against the controller's general account, not the target execution account. Duplicate adds allocate no new entry; there is no target-specific count limit, and hit lookup stays constant-time.
- Calling an escaped function or native whose home has been disposed is rejected with `runtime_error`; a missing accounting ancestor indicates a broken internal invariant and must explicitly raise `internal_error`, never treat the missing node as the route endpoint.
- A child VM created by a granted function has an empty environment, is attached under the triggering side by causality, and has execution quotas tightened item by item between home and caller; the new VM's three external-storage operation settings remain independent and outside this tightening.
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

The benchmark entry points are collected in [benchmarks/README](../benchmarks/README.md), covering compilation, root and nested VM creation, several execution workloads, and run/step debugging. Wall-clock time is reported separately from retired instruction counts, runtime work, and compilation work. Results describe only the current machine, workload, and WASM artifact and are not a cross-platform performance promise. When comparing implementation changes, repeat runs on the same machine, Python/Wasmtime version, and quotas, and check semantics and budget tests as well.

## 7. Current implementation capabilities

- Built-in types: int, float, str, bool, None, list, dict, tuple; operators, comparisons, membership tests, short-circuit logic.
- Records and schemas: `schema` defines a runtime structural contract (fields plus per-field contracts); `via` adds an ordinary factory with definition-time schema capture and trailing field defaults. Records support dot member access and a fixed shape. `record.new` (with the sugar form `record(...)`) performs exact dict-to-record conversion, and `dict.from_record` performs the shallow reverse conversion, and `schema.from_record` retrieves the record's schema. Annotations execute as runtime contracts, with support for `None`, single-layer `?T`, `function`, `record`, and schema references; schema declaration and annotation names are compile-time labels only for error text.
- Control flow: `if/elif/else`, `while`, `for ... in ...`, `for ... by ...`, `break/continue`, `try/except/else/finally`, `raise`, conditional expressions, result-else, and list/dict comprehensions with their own scope.
- Functions: definitions, recursion, positional and keyword arguments, defaults, `*args`/`**kwargs`, `*`/`**` call unpacking, `global`/`nonlocal`, decorators, separate call frames, and lexical closures captured by reference. Bare returns produce Vacuum; ordinary calls materialize it as `None`, while result-else and function iteration observe it explicitly.
- VMs within VMs: any layer can create child VMs, and children do not perceive their depth; a parent can preset files, feed input, set breakpoints, step at statement and instruction level, snapshot, and terminate a child.
- Host observation: `engine.observe()` reports committed creation, state, output, and disposal events across the whole VM tree; observation sessions can also read read-only snapshots by VM ID without obtaining driving permission.
- Capability granting (addons): the Python host injects functions into the root VM, and any VM can grant functions to the next layer; host boundaries use two-way deep copies and a pure-data type whitelist.
- Resource governance: see the previous section; `compile_resource_exhausted` is separate from runtime resource errors, and file-built-in limit refusals use `file_limit_error`.
- VFS and modules: every VM has a blank plain-text VFS by default; detached workspaces can be preset, moved exclusively into a VM, and taken back after a terminal state. Modules support VFS modules, packages, and relative imports, reusing the unified execution, debug, and quota paths.
- Python host and CLI: single-root engine, host VFS handles, IO callbacks, full CLI, REPL, multi-file project loading, and trusted addon configuration are available. The current release provides only the Python host; hosts for other languages are not yet available.

Explicit trade-off: more container methods, chained comparisons, and similar features are not supported yet—they are ergonomics or expressiveness issues that can be added incrementally without affecting the design mainline.

## 8. Known boundaries and semantic deviations

- Host callback execution time and memory are the host's responsibility, not charged by work or instruction quotas. Engine-side copying of addon arguments and return values is charged by node, and returned structures are also bounded by node, depth, and value-domain limits.
- Memory accounts describe the logical bytes of Sericite-managed objects, capacities, payloads, compile temporaries, and task continuations; they do not masquerade as host-process RSS. Live heap can decrease after collection, while cumulative allocation and work are not refunded. Workspace storage is a separate dimension.
- Rendering is bounded by `max_text_codepoints`, output bytes, and work. Even when an input string is under its own limit, the final rendering may still exceed a limit and raise an uncatchable `resource_exhausted` for the current VM; when propagated to another VM, cross-VM resource-error rules apply (invariant 10).
- Safe rendering tracks only the current ancestor chain: an object revisited on the ancestor chain uses a placeholder, and true cycles use `[...]`, `(...)`, `{...}`, or `record(...)`; acyclic shared references expand independently at each position in sibling elements or different arguments.
- `for ... in ...` over a list is a live view, and over a dict uses a key snapshot. `for ... by ...` repeatedly calls an ordinary function, treating normal values as elements and Vacuum as exhaustion.
- Automatic VM collection is not guaranteed to happen immediately: Python weak-reference cleanup and Rust incremental GC/disposal queues may run after the last explicit reference, and the timing is not tied to statement or scope boundaries. Observation adds a second delay: queued GC tombstones are delivered only by `poll()` or a later safe engine entry; the queue is bounded and overflow fails observation sessions.
- A single charge checks all accounts on the route before committing; a rejected new charge is never partially committed, while completed work charges remain.
- A shared ancestor is charged once in a cross-VM call; see section 5.4 for the complete accounting rules.
- Compilation sessions can be metered and aborted, but compilation is currently not an externally resumable continuation.

## 9. Explicitly unsupported

String, list, dict, and tuple methods outside the documented closed sets, keyword-only parameters, set comprehensions, generator expressions, `*`/`**` unpacking in literals, starred destructuring, chained comparisons, slice assignment, wildcard imports, `del`, schema methods/inheritance, schema field defaults without `via`, direct schema calls, `dict.from_schema`, `schema(data)`, and dynamic contract encoding are unsupported.
