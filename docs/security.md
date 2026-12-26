# Sericite security model

This document describes Sericite's threat model: what the engine guarantees, what it does not guarantee, the currently known limitations, and how to report security issues. **Read this document first if you intend to run untrusted code with Sericite.**

## 1. Threat model

Sericite targets the scenario where a host program receives **not fully trusted script** (for example, LLM-generated code or user-submitted scripts), must execute it, but must not allow it to read or write host state, consume unbounded resources, or detect what kind of environment it runs in.

Defense has two layers, with responsibility split accordingly:

- **The engine is responsible for isolation itself** (section 2).
- **Capability implementers are responsible for the security of the capabilities themselves**: any function you grant to a VM through an addon, host callback, or script grant is yours to keep safe. The engine keeps its kernel minimal to reduce exploitable weaknesses inside the language.

Sericite does not know about networks, model services, or operating-system devices. When these capabilities are needed, the host must grant them explicitly and assess the risk after granting.

## 2. What the engine guarantees

By design promise (covered by regression tests), a script inside a VM:

- **Cannot see** ungranted parent variables, parent files, parent input, host objects, or Python reflection entry points;
- **Cannot perceive** which nesting level it is on; error and debug views contain only logical source positions and safe values, never host tracebacks or real paths;
- **Cannot bypass** configured execution resource quotas: work, live heap, cumulative allocation, object count, output, call frames, and VM-tree limits apply together; child VM consumption is charged to all relevant ancestors, and requesting unlimited quotas cannot remove finite ancestor limits—structural resources remain bounded. `max_workspace_*` is an independently configured per-VM policy for one file-built-in change, not a VFS capacity boundary, and is not tightened level by level; VFS methods remain subject to general work and memory quotas;
- **Cannot swallow its own quota**—`resource_exhausted` produced by the current VM or an ancestor cannot be caught by script try/except; a parent can only catch resource errors from another terminated VM and cannot use that to lift its own or an ancestor's limits;
- **Cannot catch internal errors**—`internal_error` is always uncatchable by scripts;
- **Cannot obtain raw host exception text**: a host exception outside the contract terminates the current VM with an uncatchable `host_error` whose message contains only the addon name and host exception type name, never the exception text; the script cannot catch it or use it to probe host internals. Addon arguments and return values are deep-copied in both directions through versioned encoding and restricted to pure data types. For the complete contract see [addon callback failure contract](manual/host-python/reference/04-addons.md#callback-failure);
- **Cannot see other layers' names**: records/schemas carry no names; class and annotation names are compile-time labels visible only in errors of the VM that defined them. When a granted function errors in your VM, it uses granted names and structural descriptions; defining-side function names and type labels do not appear.

Isolation rests on a single execution path: all VMs are driven by the same WASM Kernel/engine instance through the same register-instruction scheduling loop, so scripts cannot bypass the owned compiler to reach the host.

## 3. What the engine does not guarantee

Each item is equally important; evaluate them before use:

1. **The current engine runs in the same process as the Python host through WASM/Wasmtime.** The Rust core is compiled to WASM and loaded by `wasmtime` without PyO3; WASM linear memory and the runtime provide an additional boundary, but implementation flaws in the Rust core, Wasmtime, or the Python host could still theoretically break isolation. See section 4 for security review and testing status. **For genuinely adversarial code, do not use Sericite as the only isolation boundary**: production deployment should add OS-level isolation (separate process, container, etc.) and enforce CPU, memory, file, and network limits outside. Wasmtime fuel is not Sericite's cost model; normal execution is governed by owned work and slice metering, with platform limits as an outer safety net.
2. **Host callback execution time and memory are not charged by instruction or work quotas.** Addons, `input_provider`, `output_writer`, and observation sinks are trusted code; their CPU, memory, blocking, and external side effects are the host's responsibility. Pending GC tombstones likewise do not belong to script execution accounts. Malicious or runaway host callbacks are outside quota coverage; observation sinks should stay bounded, non-blocking, and closed when done, and hosts should call `poll()` when they need delayed GC notifications. Observation keeps no unbounded history: events are dropped when there are no active observation sessions, and at most 1024 pending GC events are retained; overflow fails observation sessions. Hosts should still treat the ABI/value codec decoder as an attack surface requiring ongoing review, and must not leak real paths, credentials, or host tracebacks to scripts through callback messages, logs, or sinks. See the [Python host observation reference](manual/host-python/reference/05-observation.md).
3. **The cost model is an accounting model.** Work is a deterministic unit of account, not wall time; memory accounts record logical bytes of managed objects, not host-process RSS; O(n) operations are charged into work by scale. It guards against unbounded growth, not exact resource measurement; platform memory still needs independent hard limits.
4. **Default limits are not security values.** Defaults target development and debugging; set limits explicitly for untrusted code.
5. **Granting a function grants its definer's state.** A granted Sericite function retains its definer's world by reference—module variables, closure cells, IO/VFS and child-VM capabilities, and control permission of captured VM handles. Records passed through granted calls are also shared by reference and expose their mutable payload. Grant only the functions and state you allow a child VM to observe or affect. For complete grant semantics see the [script VM addon grant reference](manual/scripting/reference/09-vm.md#addon-granting); for the accounting model see section 5.4 of the [architecture](architecture.md).
6. **CLI Python addon configuration is entirely outside the sandbox.** Automatically discovered `__addon__.py`, `--addons` files, and their third-party dependencies have full host privileges. Running a file entry trusts its adjacent configuration by default; `-c`, stdin, and the REPL trust the current working directory configuration by default. Inspect unfamiliar projects first and use `--no-addon` when configuration must not execute. A model or script cannot choose the configuration; an external path must be explicitly selected by the operator through `--addons`. For the behavioral contract see the [CLI addon configuration reference](manual/cli/reference/01-cli.md#addon-configuration).
7. **Unlimited quotas do not mean unlimited physical resources.** On the Python host, cumulative fields set to `None`; on script child VMs, options set to `-1`; they only mean that layer has no additional cumulative upper bound. They cannot remove finite ancestor limits and do not remove CPU, memory, or output responsibility. Never grant unlimited quotas to untrusted code; add OS-level resource boundaries when needed.
8. **Automatic VM collection only guarantees eventual cleanup.** An unreachable reference island containing cycles waits for Python weak-reference cleanup and Rust incremental GC/disposal queues, not guaranteed immediately on variable overwrite or scope exit; waiting contexts still count toward each relevant ancestor's `max_live_descendants`. Use `dispose()` when a definite release point is needed, and the engine will not trigger a full-heap GC just to bypass limits. Disposal and collection never run script finalizers, addons, or output writers.

## 4. Security review and testing

The project has conducted multiple rounds of internal security review, adversarial analysis, and regression/conformance testing across releases; the current implementation also has corresponding resource-governance and conformance coverage. To date, no formal external security audit has been commissioned from an independent security team. The following are historical review records for the old Python reference implementation:

- Before 0.1.0, the prototype underwent an adversarial security review (internal independent review plus independent third-party perspective), set in the scenario “LLM generates arbitrary malicious code executed through `sericite_exec`”. It covered isolation escape, denial of service, information leaks, and compile-time attacks; findings were fixed and frozen into regression tests.
- After the 0.4.0 release (records and annotation contracts), a differential re-review of the same standard covered attribute-dispatch closure, cross-VM label leaks, contract-check metering, and host internal information leaks; issues were fixed in 0.4.1 and turned into regression tests (see CHANGELOG).

For responsible disclosure reasons, specific attack payloads are not listed in public documentation. If you need to evaluate whether a class of attack is covered, open an issue or ask privately (see the next section).

## 5. Known semantic deviations

As a prototype trade-off, the engine has some known semantic deviations from intuition or Python; they are not security vulnerabilities, but code relying on exact semantics should know them. See the “Known boundaries and semantic deviations” section of the [architecture](architecture.md) and the [scripting manual](manual/scripting/README.md) for the complete list.

## 6. Reporting security issues

Please use GitHub's Private vulnerability reporting (repository page → Security → Report a vulnerability) and do not disclose details publicly before a fix is released. Examples of issues within engine responsibility are in the root [SECURITY.md](../SECURITY.md).

## 7. Usage recommendations

- When executing untrusted code, set quotas explicitly for each VM instead of relying on defaults.
- Grant only the capabilities a script actually needs; validate input and limit resources inside granted functions yourself.
- Treat Sericite as the language layer in defense in depth, not the only boundary; run untrusted code inside a process, container, or other OS-level isolation.
