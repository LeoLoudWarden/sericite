# Sericite Design Notes

Sericite is a scripting language and its execution engine. This document explains the problem it solves, its core ideas, and how those ideas shape its concrete design.

## 1. The cost spectrum of virtualization

Establishing an isolated execution space inside an already-running system is nothing new. Existing approaches spread across a cost spectrum: hardware virtualization emulates a complete machine and hosts a guest operating system; containers partition resources and permissions inside the operating system; process isolation places each program in a minimal execution unit managed by the kernel. They offer different isolation strengths, but the costs of creation, scheduling, and data exchange are always present.

| Approach | Where isolation comes from | Main costs |
|---|---|---|
| Hardware virtualization | Emulates a complete machine and runs a full operating system in the guest | Large disk, memory, and startup overhead; heavy to create and destroy |
| Containers | Namespaces, resource controls, and security policies provided by the OS kernel | Still must initialize a runtime environment; creation authority belongs to an external facility; cross-boundary data must be copied or serialized |
| Processes | The OS's management of address spaces and system calls | Creation and switching cost more than user-space execution units; inter-process communication must cross a boundary; permission checks have difficulty understanding application-level semantics |

From processes to threads and then to coroutines, execution systems have kept pushing finer-grained scheduling and more data movement into user space. Along this thread, the approaches in the table expose three kinds of cost:

- **Creation cost**: an isolated environment depends on an external execution facility, so every creation may pay initialization and scheduling overhead again.
- **Communication cost**: when data crosses a process, container, or hardware boundary, it usually must be serialized, copied, and reassembled.
- **Governance cost**: the kernel can see system calls but does not know what those calls mean in an application protocol, so permission control struggles to follow application-level semantics.

Several languages and runtimes have already tried to provide isolated execution environments in user space; the problems each solves and the mechanisms each uses are covered in [Prior Art and Related Work](prior-art.md).

## 2. Turing completeness and transparent control

Ideal virtualization is less complicated than it seems. It needs no special mechanism: a Turing-complete language environment alone can do it. Examples are everywhere: write a Lisp interpreter in some language, and the outer program gains full control over the inner execution; a real-world debugger works by the same principle — one program observes another's execution, reads its state, and decides its next step.

The executed program is nothing more than a string of lifeless symbols, and the symbols do nothing on their own; how they are interpreted is entirely the narrator's business. It is like how the characters in a story cannot kill the author, while the author can rewrite the story at will, kill a character, write surreal plots, and make whatever is said simply true. Turing completeness realizes exactly this structure: the narrator holds unlimited power over the symbols, and the symbols hold not a shred of power over it. Everything about the virtualized lies within such narration; the virtualization itself is complete.

Note that this structure says nothing about acquiring information from the real world. To see why, consider anti-debugging: a program being debugged actively searches for evidence that it is running inside a virtual environment, for example:

1. reading the clock and finding that execution has stalled;
2. initiating a network interaction and aborting when the secret handshake does not match;
3. trying to virtualize one more level and finding that the infrastructure forbids it.

These channels lie outside the model; in reality they are exactly how anomalies are detected. And the simulation itself need not be complete: network interaction can be intercepted, but faithfully imitating the entire internet is impossible — that involves cryptography and other non-computational problems, which is exactly the path legitimate-copy checks usually rely on.

Take virus analysis as an example: ideal virtualization provides a glass-box / petri-dish facility:

1. the experiment runs inside the dish, and every reaction can be observed, driven, and terminated;
2. the information exchange between the sample in the dish and the outside of the petri dish can be intercepted and simulated — whether the simulation is correct is not guaranteed by this structure.

We call a process satisfying these two points **transparent control**.

## 3. Making transparent control recursive

Imagine a language and call it **Dumb-Sericite**. Its concrete form does not matter, as long as it is Turing complete. In Dumb-Sericite we can write an interpreter A that executes and debugs Dumb-Sericite code B. B itself can also be an interpreter whose job is to execute and debug another piece of Dumb-Sericite code, C. This chain can nest further, level after level.

The chain resembles the recursive tale "once there was a mountain, and on the mountain there was a temple." Every level can open the next level and become its all-powerful narrator, and every level believes it is alive — yet it too is only a story interpreted from lifeless symbols by a higher level.

One sentence captures this structure: you inhabit a universe and can create another universe inside the current one; to the universe you create, you are its god, and it can become the god of the next universe; your own universe may also have a god, who holds unlimited power over you — you are virtual, and you live inside its execution.

What is the practical significance of all this? Inside an isolated environment, where does the means to isolate further come from? Most languages answer: nowhere. To get one more level of isolation, you must go back outside the environment and ask again.

But this is not inevitable. "An isolated environment cannot grow another isolated environment" was never a conclusion derived from theory — it is merely common sense accumulated from engineering habit. Because isolation has always been provided by external facilities, people have defaulted to assuming the inside of a language environment should work the same way: transparent control can only be sought from outside, never produced from within. Few have ever examined this default as a proposition.

Sericite asks: **can providing an isolated execution environment be realized within the language?** Dumb-Sericite answers affirmatively: with Turing completeness alone, intrinsic transparent control holds mathematically — no new hardware, kernel, or runtime facility is required; the whole tower of isolation is just programs interpreting programs.

Yet although the structure holds, in Dumb-Sericite every level is an interpreter interpreted by the level above, so the overhead multiplies level by level with depth. Stopping here yields only the familiar conclusion "theoretically possible, but not practical engineering." To push one step further requires another observation.

## 4. The control plane

As noted, a Turing-complete system can realize many Turing-complete subsystems. We call these subsystems **virtual environments**. When one system runs multiple virtual environments, it does two kinds of work. One is executing the instructions inside an environment; the other is managing those execution activities: creating and registering environments, accepting requests to run, pause, inspect, and terminate, saving each environment's state, and accounting for resource consumption. The mechanism that performs the latter kind of work is called the **control plane**.

Operating systems already exhibit this two-level distinction. Every process has an independent address space and execution context, and can run as if it owned a whole machine; yet the operating system does not duplicate a set of hardware for each process but carries them all with one set of scheduling and management mechanisms. A process's independence comes from its own context, not from exclusively owning a set of execution facilities. The same distinction is common at finer scales: every function call has its own stack frame, and user-space coroutines save the context needed for their own suspension and resumption, yet they all reuse the same execution mechanism. Execution contexts are independent; the execution facility that advances those contexts can be shared.

Sericite observes: **recursive transparent control based on Turing completeness** can be realized through **the scheduling of a single control plane**. Dumb-Sericite collapses two things that should have been kept apart; the creative relationship between worlds can be recursive, while the execution facility carrying those worlds need not be.

## 5. Core propositions

Sericite's design rests on two propositions:

- **Proposition one: satisfy the mathematical properties of recursive transparent control, ensuring that it is no weaker than Dumb-Sericite in capability.**
- **Proposition two: take a single control plane as the implementation approach, ensuring that it is stronger than Dumb-Sericite in efficiency.**

Proposition one sets the capability floor. A general-purpose language that provides recursive transparent control within itself must at least be able to express the structure Dumb-Sericite demonstrates: a program can create and transparently control a next-level environment of the same kind, and that next level holds exactly the same abilities. Sericite may change how this structure is implemented, but it must not weaken the creative relationship, the arbitrary nesting, or the downward control within it. This is the baseline every later design must preserve.

Proposition two sets the cost structure. What it eliminates is the interpretation overhead that Dumb-Sericite multiplies level by level with nesting depth: suppose an operation at the innermost level must pass through d levels of interpretation to reach the actual execution mechanism, and the i-th level interpreter, for each step of interpretation it completes, requires the level above to execute $c_i > 1$ steps; then the work this operation corresponds to at the outermost level contains the factor $c_1 c_2 ... c_d$. Adding one level amplifies the existing overhead once more; when the interpretation factors of the levels are close, the overhead grows exponentially with depth.

The creative relationship is recursive; the execution facility is not. Two corollaries follow:

- **Corollary one: recursive transparent control can be realized in user space.** A single control plane can be part of the language runtime and carry all levels inside an ordinary user process. When a program creates and governs a next-level environment, it need not request a process, container, or other external execution facility level by level.
- **Corollary two: cross-level communication can use pass-by-reference.** Since all levels live in one execution system, crossing a level no longer automatically means crossing an address space or a serialization boundary. For values whose sharing the semantics allow, levels can pass references directly, with the language rules constraining their visibility, capabilities, and ownership.

## 6. Design choices

The two propositions are not yet a language. A usable language also needs concrete capabilities such as user-defined objects, closures, and modules. Sericite's main design work is to fix the semantics and implementation of these capabilities under the core propositions' constraints, so that they fit into one structure of creation and control: language features may keep growing, but must not thereby violate the propositions' requirements.

The following are the basic design choices formed so far. They turn the propositions above into language rules and serve as the criteria for judging later extensions. These choices describe the relationships the language should maintain, not the implementation status of any particular engine. Implementations can be replaced and concrete mechanisms adjusted; for the current prototype's capabilities and limits, see the [architecture notes](architecture.md).

### 6.1 Making creation and control a language rule

A library can also provide an interpreter, but a library's constraints usually cover only calls that pass through it. As long as an execution entry point outside its management remains in the language, isolation, observation, and control will vary with the execution path: effective when entered through this path, possibly ineffective through another.

Sericite places the creation, execution, and control of a next-level environment in the language semantics. Whatever level an environment sits at, it follows the same set of rules and holds the same ability to create the next level. Levels can keep increasing, and the rules do not change with depth; the creative and controlling abilities present at the first level still hold at any lower level.

### 6.2 Carrying all levels with a single control plane

Sericite preserves the recursion of the creative relationship without duplicating the execution facility along with it. Every environment has its own code, state, and execution context, while all environments are scheduled by one control plane. To the program, the next level is still an independent and controllable environment; to the execution engine, it is another execution context to carry.

Creating a next level is therefore primarily a matter of establishing its independent state, not of implementing or starting another interpreter. Operations such as running, pausing, inspecting, and terminating are likewise applied by the same mechanism at every level. Adding a level increases the execution contexts to be managed, not the number of execution systems.

The same distinction applies to the implementation itself: logical descent through levels should be represented by state that can be saved, inspected, and resumed, rather than by an ever-growing chain of calls in the implementation language. How many levels a program can construct should follow consistent language rules; the capacity or failures of the implementation platform must not silently become a separate set of rules. Processing code, advancing computation, observing state, and cleaning up should all preserve this separation.

How the control plane schedules internally and how it records resource consumption are implementation matters; see the [architecture notes](architecture.md).

### 6.3 Making constraints and observation cover all descendants

The execution-resource constraints a next level receives can only be tightened, never loosened. The consumption of the next level and its descendants must remain visible to and constrained by every level on the creation chain; otherwise creating one more level would reset the budget, and the existing constraints would lose their meaning.

Observation and constraints cover the same range. An upper level can inspect a lower level's progress, state, and output without waiting for the lower level to report or cooperate; inspection of descendants likewise extends downward along the creative relationship. Governance always points downward; holding a lower-level environment does not grant the power to observe sibling or upper-level environments.

Termination and cleanup must also explicitly account for descendants and must not leave environments that have left the creative relationship yet are still running.

### 6.4 Specifying what may cross a boundary

Isolation does not require environments never to communicate, but what crosses a boundary and what power it carries must be explicit. External capabilities do not enter the next level by default; when needed, the party already holding the capability grants it explicitly. A grantor can only re-grant power it holds and cannot amplify power through granting. When judging the scope of a grant, one must also consider the states and effects the capability can actually reach, not just its surface name.

An upper level reading a lower level's state and output is downward governance. A lower level obtaining information about the upper environment requires explicit authorization. The two directions differ, and the former must not be taken as implicitly opening the latter.

When data crosses a level, one must also distinguish structure from internal names. The data shape, fields, and constraints agreed by both sides form structure; labels that serve only one environment's own context, such as variable names and internal type names, stay local. Once a field name becomes part of a public structure, it belongs to structure rather than remaining merely an internal label. The same structure can be renamed and reinterpreted after entering another level; its original internal context gains no cross-level meaning along with it.

For values whose sharing the semantics allow, levels can pass references directly rather than turning every exchange into a copy. Pass-by-reference reduces data movement; which states thereby become visible and which capabilities are thereby granted are still decided by the language rules and explicit authorization.
