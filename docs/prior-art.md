# Appendix: Prior Art and Related Work

This appendix provides historical facts and comparisons for the [design notes](design.md): what existing systems set out to solve, which mechanisms resemble Sericite, and which differences arise from different starting points. Chronology is not intellectual descent, and the main text's argument does not depend on this appendix.

## 1. Safe-Tcl and Tcl safe interpreters

### 1.1 Active email and capability mediation

Safe-Tcl's immediate context was active email. Borenstein and Rose implemented a prototype in 1992, and Borenstein's 1994 paper describes the goal: email could carry a program for execution in the recipient's environment, so its capabilities had to be constrained without sacrificing interaction and extensibility.

The 1998 paper "The Safe-Tcl Security Model" summarizes the mechanism as **safe interpreter + alias**. An untrusted applet runs in a restricted interpreter; a trusted master does not directly evaluate untrusted code, but offers mediated operations through aliases. Security policies, security packages, and trust maps further organize capability grants and trust configuration.

This is a design for establishing capability boundaries and mediation for delivered untrusted code. Its own problem statement already explains these mechanisms; it needs no retrospective justification from another worldview.

### 1.2 Mechanisms already present

Tcl 7.5 incorporated a generalized form of Safe-Tcl into the public Tcl release in 1996. The current `interp` manual records the following capabilities:

- `interp create -safe` creates a restricted child interpreter. A safe interpreter retains `interp` itself and can create children that are automatically safe, so untrusted code can continue creating restricted descendants.
- Interpreters have independent namespaces for commands, procedures, and global variables; dangerous capabilities involving files, the environment, and subprocess creation are restricted by default.
- An alias connects a command in a child to a command in its parent or another child, forming a protected service request.
- Through `interp` and child-interpreter commands, a parent can evaluate code in a child, delete an interpreter, manage aliases, obtain certain debugging information, and cancel evaluation.

Creating an isolated interpreter inside a language, recursive hierarchy, and explicit capability grants are therefore not historical facts unique to Sericite.

### 1.3 The resource-governance timeline

The 1998 paper explicitly states that Safe-Tcl did not then prevent most denial-of-service attacks, leaving resource controls and a kill key as future work.

TIP 143 introduced per-interpreter command-count and absolute-time limits for Tcl 8.5; memory limits were identified as a possible direction, not an already completed capability. The current manual also specifies that children created by a limited interpreter inherit limits at least as restrictive. TIP 285 introduced `interp cancel` in Tcl 8.6 to cancel evaluation in response to external events.

Tcl's inheritance of limits and Sericite's ancestor-consumption accounting are not the same mechanism; see the [architecture notes](architecture.md) for the latter's current resource categories and causal metering. The comparison must not manufacture a difference by claiming that Tcl had no hierarchical limits at all.

### 1.4 Comparing on the same axes

| Axis | Safe-Tcl / Tcl | Sericite |
|---|---|---|
| Problem | Execute delivered applets safely while a trusted party mediates their capabilities | Let any program create and govern another complete world |
| Unit created | A Tcl interpreter with a restricted command set | A program world with code, state, exchange, retention, and further creation |
| Hierarchy | Safe interpreters can create further safe children | Every lower world can become an upper world |
| Capability organization | Aliases, security policies, and trust configuration | Explicit authorization within the creative relationship; delegation cannot amplify existing power |
| Control organization | Parents manage children through `interp` and child commands | A single control plane serves nested worlds while authority remains with the creative relationship |

Safe-Tcl already has several similar components. Sericite's difference is not a claim that those components appeared here first, but that recursive worlds, a single control plane, downward governance, and intrinsic inspectability hold together as one creative relationship. The two begin with different questions and cannot be written as successive versions of the same proposition.

## 2. Starlark

Starlark is a configuration language designed for systems such as Bazel, with Python-inspired syntax. Its specification emphasizes determinism, hermetic execution, parallel evaluation, and host extensibility; user code cannot access the filesystem, network, or system clock by default. Individual implementations may offer additional controls such as execution-step limits, but those belong to the implementation and embedding interface.

Python-like syntax, a restricted default environment, and host-supplied capabilities form its superficial similarities to Sericite. The goals differ: Starlark centers deterministic, hermetic configuration evaluation, and its specification does not define a script creating another isolated world of the same kind as a core language operation; Sericite centers recursive creation, authorized exchange and retention of content, and governance of lower worlds.

Starlark's goals are more direct for reproducible configuration; Sericite's problem domain begins when a program must create and govern child programs itself.

## 3. WebAssembly

WebAssembly defines a portable binary instruction format and stack-machine execution semantics. Its security documentation describes sandbox isolation between modules and the host runtime, linear-memory bounds, and explicit imports; the core specification leaves interfaces required by a concrete embedding to the embedder.

A host can provide module instantiation, imported functions, fuel metering, or debugging interfaces, but these capabilities must be confirmed for the selected runtime rather than inferred from the Wasm core specification. Wasm begins with a portable compilation target and its host boundary, not a creative relationship recursively available to every program inside a language.

The two can occupy different implementation layers: Wasm provides module execution and host-isolation mechanisms, while Sericite specifies creation, authorization, and governance between worlds. This comparison does not imply that either replaces the other.

## 4. Processes, containers, and hardware virtualization

These mechanisms place the boundary in an operating system, virtualization platform, or host infrastructure. They can provide deployment and defense boundaries independent of a language runtime and do not require the isolated program to understand Sericite.

Sericite asks whether a running program can establish a lower boundary itself. An external mechanism does not automatically become an in-language ability, and in-language governance cannot replace external mechanisms against defects in the host process or execution implementation itself.

The two can be combined in deployment. See the [security model](security.md) for the external boundary required for adversarial code.

## 5. Primary sources

### Safe-Tcl / Tcl

- Nathaniel S. Borenstein, "Email with a Mind of Its Own: The Safe-Tcl Language for Enabled Mail," 1994. The active-email context, constraints, and twin-interpreter extension model. <http://guppylake.com/pubs/ulpaa-94.pdf>
- Jacob Y. Levy, Laurent Demailly, John K. Ousterhout, and Brent B. Welch, "The Safe-Tcl Security Model," USENIX 1998. Safe interpreters, aliases, security policies, and the denial-of-service problems then unresolved. <https://www.usenix.org/publications/library/proceedings/usenix98/full_papers/levy/levy.pdf>
- Tcl 7.5 release notes, 1996-04-21. `interp` and the generalized form of Safe-Tcl entering a public Tcl release. <https://www.tcl-lang.org/software/tcltk/7.5.html>
- Tcl `interp` manual. Interpreter hierarchy, safe interpreters, aliases, hidden commands, resource limits, debugging, and cancellation. <https://www.tcl-lang.org/man/tcl8.6/TclCmd/interp.htm>
- TIP 143, "Resource Limits for Tcl Interpreters," Tcl 8.5. Command/time limits and the memory direction left outside them. <https://core.tcl-lang.org/tips/doc/trunk/tip/143.md>
- TIP 285, "Script Cancellation with [interp cancel]," Tcl 8.6. Motivation and semantics of evaluation cancellation. <https://core.tcl-lang.org/tips/doc/trunk/tip/285.md>

### Starlark

- Starlark Language Specification. Determinism, hermetic execution, parallel evaluation, and the language contract. <https://starlark-lang.org/spec.html>
- Bazel's Starlark language overview. Configuration-language context, Python-like syntax, and evaluation contexts. <https://bazel.build/rules/language>

### WebAssembly

- WebAssembly Core Specification. Core execution semantics independent of a concrete embedding. <https://webassembly.github.io/spec/core/>
- WebAssembly Security. Module sandboxing, memory safety, control flow, and host embedding policies. <https://webassembly.org/docs/security/>
