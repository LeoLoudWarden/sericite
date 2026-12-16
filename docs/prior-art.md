# Prior Art and Related Work

This document compares Safe-Tcl / Tcl, Starlark, and WebAssembly, explaining the problems each set out to solve and how their design boundaries differ from Sericite's. Sericite's own design argument is in the [design notes](design.md).

## 1. Safe-Tcl and Tcl

Among existing general-purpose languages, Tcl is closest to Sericite. Safe-Tcl was originally aimed at active email: a program carried by email needed to execute in the recipient's environment without freely obtaining local capabilities. Tcl 7.5 later generalized this mechanism into the language's built-in safe interpreters. A safe interpreter can keep creating safe child interpreters, and the parent provides mediated operations to its children through aliases. In-language isolation, recursive creation, and explicit capability grants therefore all already have public Tcl implementations.

But recursively creating interpreters is not the same as **recursive transparent control**. What Sericite requires is not merely isolation and restricted permissions, but that every level can drive, observe, meter, and terminate the next level, and that this control relationship holds in the same way at any lower level. Tcl's `interp` interface provides evaluation, deletion, cancellation, and some debugging information, but it does not treat lower-level execution as a uniformly inspectable object, nor does it aggregate descendant consumption into the accounts of the ancestors on the creation chain. It has recursive isolation, but has not yet formed complete recursive transparent control.

Sericite's starting point is exactly this difference: making recursive transparent control a property the language must preserve, and further specifying its cost structure. For Safe-Tcl's history, see the [security model paper](https://www.usenix.org/publications/library/proceedings/usenix98/full_papers/levy/levy.pdf); for the current mechanism, see the [Tcl interp manual](https://www.tcl-lang.org/man/tcl8.6/TclCmd/interp.htm).

## 2. Starlark

Starlark likewise uses Python-style syntax and also emphasizes hermetic evaluation and host-injected capabilities, so it bears an obvious superficial resemblance to Sericite. Its specification requires no access to the filesystem, network, or system clock by default, and aims for determinism, hermetic evaluation, and parallel evaluation.

These choices serve reproducible configuration evaluation. Starlark cares about whether the host can evaluate a piece of configuration reliably, not whether that code can continue creating and governing another level of execution environment inside the language. Recursive creation, downward transparent control, and cross-level authorization are therefore not the core of its language; capabilities such as resource control are provided separately by concrete implementations and embedding interfaces.

Sericite's similarity to Starlark comes mainly from syntax and the host boundary; the design problems are not the same. For the relevant goals, see the [Starlark language specification](https://starlark-lang.org/spec.html).

## 3. WebAssembly

WebAssembly defines a portable binary instruction format and stack-based execution semantics. Modules obtain host capabilities through explicit imports, and linear memory plus control-flow rules form its sandbox boundary. These mechanisms, like Sericite's, involve isolated execution and controlled authorization.

The two operate at different levels. WebAssembly's starting point is a portable compilation target and its host boundary; Sericite's starting point is the recursive creative relationship inside the language. Module instantiation, fuel metering, and debugging interfaces can be provided by the host or runtime, but the concrete capabilities depend on the chosen environment and cannot be directly inferred from the WebAssembly core specification. The specification itself also does not require that every program possess the ability to create and transparently control a next-level environment of the same kind.

Thus WebAssembly can provide portable execution and host-isolation mechanisms, while Sericite specifies the creation, authorization, and governance relationships between nested environments. For the relevant definitions, see the [WebAssembly core specification](https://webassembly.github.io/spec/core/) and the [security notes](https://webassembly.org/docs/security/).

## 4. Comparison

| System | Mechanisms similar to Sericite | Difference in design focus |
|---|---|---|
| Safe-Tcl / Tcl | In-language isolation, recursive child interpreters, explicit capability mediation | Provides recursive isolation and interpreter management, but has not formed recursive transparent control covering execution observation, resource aggregation, and lifecycle governance |
| Starlark | Python-style syntax, hermetic evaluation, host injection | Aims at deterministic, reproducible configuration evaluation; recursive creation and downward governance are not the core of its language |
| WebAssembly | Sandbox isolation, explicit imports, host control | Aims at a portable execution format and its host boundary; does not specify the recursive creative relationship inside a language |
| Sericite | Creates, drives, and governs isolated environments inside the language | Takes recursive transparent control as the capability baseline, carries all levels with a single control plane, and designs resource governance, execution inspection, and cross-level authorization accordingly |
