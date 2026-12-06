# Sericite Design Notes

Sericite is a scripting language and its execution engine. Its design goal is to let a program create an isolated execution environment inside the language, drive and constrain its execution, and allow that environment to create the next level in turn.

This document calls such an isolated execution environment a **world**, its creator the upper level, and the created world the lower level. In Sericite's language interface, such a world is represented by a **VM (virtual machine)**. This document explains the design's rationale and boundaries; see the user manuals for syntax and public interfaces, and the [architecture notes](architecture.md) for internal structure and current implementation status.

## 1. The problem: from executing code to creating a world

Running an unfamiliar piece of code does not answer where its execution boundaries lie. We still need to know what it can see, what it can change, how much it can consume, what it is doing, and whether someone outside can stop it.

An ordinary evaluation interface only produces a result, while the code enters the evaluator's existing environment. An external sandbox can create another environment, but creative authority belongs outside; to isolate another piece of code within the sandbox, a program must ask the external environment again or implement its own interpretation, constraint, and inspection mechanisms.

Sericite is concerned with the latter ability: **can a program create a world itself, decide what to provide to it, constrain its resources, observe its execution, and terminate it when necessary?**

A world here is not just a piece of code. It includes code, persistent state, content exchanged with the outside, data that can be retained, capabilities that can be exercised, and resources available to consume. A world may lack a particular external capability while retaining the basic structure of a program world; completeness does not mean its capabilities and resources equal its upper level's.

Sericite's central proposition follows: **creating a fully isolated, arbitrarily nestable world should be a cheap, first-class operation in the language itself.** **First-class** means that a program can directly create, hold, and use the world it creates without a privileged interface outside the language. **Cheap** means that each creation need not start a new process, container, or external sandbox; concrete cost remains an implementation and measurement question. Every world can create further lower worlds, with rules that do not change across levels.

## 2. The Dumb-Sericite thought experiment

First consider whether this creative relationship is possible in principle. Imagine a hypothetical language called **Dumb-Sericite**. Its concrete form is irrelevant as long as it is Turing complete—that is, capable of expressing every computable process. Most general-purpose languages satisfy this premise.

An interpreter is a program that reads program symbols and determines their behavior. A Turing-complete language can implement an interpreter for its own kind. A Dumb-Sericite program can therefore interpret and execute another piece of source; the interpreted program can implement its own interpreter and interpret the next piece. There is no principled end to this hierarchy.

This is the basic structure required for recursive virtualization. Each level provides the mechanisms that drive, observe, constrain, and terminate the next level's execution; this document collectively calls them the **control plane**. The process requires no new hardware or operating-system mechanism to be added first.

To explain this dependency, we can compare the upper level to a narrator and execution in the lower world to a story. To the narrator, the story begins as lifeless symbols; when the symbols acquire meaning, how state changes, and whether execution continues all depend on the narrator's telling. Within the language semantics, the lower level has no separate path that advances itself around the upper level.

This analogy corresponds to two practical properties. The upper level can observe, meter, pause, or terminate the lower level step by step, making the lower level a **glass box** to its upper level; the language semantics provide no direct channel for upward observation, and the lower level can use only what the upper level explicitly provides. Indirect channels involving timing, error information, and resource contention require separate assessment and cannot be ruled out in advance by this analogy.

The worldview can be summarized in one sentence: you inhabit a universe and can create another universe within it; to the universe you create, you are its narrator, and it can narrate the next universe; your own universe may also have a narrator, but you can never establish that from within yourself. "Never establish" here means that a lower level cannot independently prove from inside whether a higher level exists; even an upper level's voluntary disclosure provides reported information, not independent proof.

The thought experiment thus shows only that an interpreter can be implemented and recursive control is therefore possible. It does not decide what content and capabilities may enter a lower world, nor automatically resolve resource governance, implementation cost, or security. Those require separate language-design decisions.

## 3. Sericite's design choices

### 3.1 Making the creative relationship a language rule

A library can also provide an interpreter, but its constraints normally cover only calls that pass through it. As long as another execution entrance remains outside its control, isolation, observation, and governance may vary by path.

Sericite places creation, interpretation, and governance in the language semantics and requires every world to follow the same rules. The ability to create and govern present at the first level exists in the same way at every lower level and does not cease as the hierarchy grows.

### 3.2 One control plane for all levels

If every Dumb-Sericite level were implemented as an interpreter interpreted by the preceding level, each new level would add interpretation cost, and resource control and inspection might need separate implementations.

Sericite's choice is to preserve the logical creative hierarchy while **one control plane schedules the same group of mutually nested worlds**. A lower world still depends on its upper level for execution, and the upper level can still observe and terminate it, but each level need not implement its own interpreter.

Creating a lower world then primarily means establishing its independent state rather than duplicating an execution system; common mechanisms provide observation, constraint, and termination at every level; and adding a level does not add another governance implementation. How the control plane schedules and accounts internally belongs to the [architecture notes](architecture.md).

### 3.3 Constraints and observation cover all descendants

The resource space an upper level gives a lower one can only be tighter than the constraints on the upper level itself, never looser. Consumption by the lower level and its descendants must remain visible to and constrained by the upper level, so creating a new world cannot reset a budget.

A lower level's internal handling mechanisms must not intercept or ignore an upper level's decision to stop. Termination and cleanup must explicitly account for descendants rather than leave worlds running outside the creative relationship.

The glass-box property provides an observational basis for these constraints. An upper level can inspect a lower world's progress, state, and output without waiting for its cooperation; inspection of descendants likewise follows the creative relationship downward. Observation and governance share the same scope: downward, never sideways or upward.

### 3.4 What may cross a boundary

Isolation does not require worlds never to communicate, but communication must be opened explicitly by a party already holding the corresponding authority. A grantor can delegate only power it holds, cannot amplify power through delegation, and must judge a grant by the effects the capability can actually reach rather than its surface name.

An upper level reading content produced by a lower level is downward governance. A lower level obtaining information about the upper environment requires explicit authorization. These directions differ and must not be conflated.

Cross-level information also requires a distinction between structure and internal names. The data shape, fields, and constraints agreed by both sides form structure; labels serving only one world's own context, such as variable and internal type names, remain local. Once a field name becomes part of the public structure, it belongs to structure rather than remaining merely an internal label.

The same structure can be renamed and interpreted after entering another world, while its original internal context acquires no cross-level meaning. Worlds can therefore exchange content without exchanging their internal naming.

## 4. Design summary and boundaries

Returning to the opening question, Sericite's answer is to make world creation part of the language semantics: every program can create, drive, observe, constrain, and terminate lower worlds; all levels share one control mechanism, so a new level does not require another execution and governance implementation; capabilities are not granted by default and enter only through explicit authorization; and an upper level can inspect a lower level, while a lower level requires explicit authorization to obtain information about the upper environment.

These statements describe design goals and constraints that must be preserved. They do not mean every implementation detail of the current prototype is fixed, and they do not constitute a security-audit conclusion. See the [architecture notes](architecture.md) for the prototype's actual capabilities and limitations.

Isolation itself also does not make an already granted capability safe. Capability grantors must still check arguments, authority, and actual effects; see the [security model](security.md) for the trust assumptions and external protection required when executing untrusted code.

Sericite is not tied to a particular code source or application scenario. User scripts, plugins, code generated dynamically by programs, and LLM-generated code can all use this mechanism, but their respective trust assumptions and deployment responsibilities still require separate assessment.

For the history and comparison of safe interpreters, configuration languages, Wasm sandboxes, and external isolation mechanisms, see the appendix, [Prior Art and Related Work](prior-art.md).
