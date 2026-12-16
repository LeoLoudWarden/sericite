# Engine and limits

This document defines `SericiteEngine`, `SericiteLimits`, and `CompileLimits`. They and the other public types touched here can all be imported directly from the top-level `sericite` package.

## SericiteEngine

```python
SericiteEngine(
    limits: SericiteLimits | None = None,
    *,
    compile_limits: CompileLimits | None = None,
)
```

Create a Python host engine. An engine executes the root VM created through it, as well as all script descendants of that VM.

`limits` is the complete default runtime quota set for the root VM, and `compile_limits` is the default compilation quota set; `None` uses the defaults of `SericiteLimits()` and `CompileLimits()` respectively. Passing any other type makes Python raise `TypeError`. These configuration objects are immutable; a later `create_root()` call can select a different complete configuration through its `limits` and `compile_limits` parameters.

An engine creates only one root VM; after the root is disposed or collected, the same engine cannot create a second root. Create another engine when you need another independent root. If the first creation fails because of arguments, syntax, or resource errors, you can fix the input and retry on the same engine.

The engine core is written in Rust and compiled to WASM, loaded by the Python host through `wasmtime`. The host never uses Python `exec()` or `eval()` to execute Sericite source. The internal structure of compilation and execution is not part of the host API.

## SericiteEngine.create_root

```python
engine.create_root(
    source: str | None = None,
    *,
    entry_file: str | None = None,
    files: dict[str, str] | None = None,
    inputs: list[str] | tuple[str, ...] | None = None,
    addons: dict[str, Callable[..., object]] | None = None,
    limits: SericiteLimits | None = None,
    compile_limits: CompileLimits | None = None,
    buffer_output: bool = True,
    fs: VFSHandle | None = None,
    argv: Iterable[str] | None = None,
    input_provider: Callable[[], str | None] | None = None,
    output_writer: Callable[[str], object] | None = None,
) -> VMHandle
```

Compile and create a root VM, returning the `VMHandle` bound to it. Do not instantiate `VMHandle` directly. `source` and `entry_file` must be provided exactly one at a time.

### Program source

| Parameter | Contract |
|---|---|
| `source` | A Sericite source string. Modules resolve from the workspace root `/`. Source size is bounded by the effective `CompileLimits.max_source_octets`; exceeding it raises `compile_resource_exhausted` |
| `entry_file` | The path of an entry file in the workspace. The entry must exist in the workspace; its directory is the module resolution root. The entry can be preset via `files` or supplied via `fs` |
| `files` | An optional `dict[str, str]` copied into the root workspace as virtual paths and text before creation; presetting does not check `max_workspace_*` |
| `fs` | An optional `VFSHandle`. After a successful creation, the detached workspace is moved exclusively into the root and the old handle becomes invalid; when omitted, an empty VFS is created |

File functions are always rooted at the workspace root; the module resolution root only affects imports. Reading `entry_file`, its path, and file errors follow the [VFS and files rules](03-vfs-and-files.md).

When using `entry_file`, you may provide only `files`, only `fs`, or both; the entry file must exist in the final workspace. `source` can likewise be combined with `files` and `fs`.

A failed creation does not invalidate `fs`. `fs` must belong to the current engine, be a valid handle, and have its file tree detached; cross-engine or otherwise invalid handles are rejected. Entry reading and compilation failures also preserve workspace ownership.

### Input and output

| Parameter | Default | Contract |
|---|---|---|
| `inputs` | `None` | A `list` or `tuple` of preset input strings; copied at creation and queued in order |
| `input_provider` | `None` | A zero-argument host function called after the queue is exhausted, returning the next line string or `None` |
| `output_writer` | `None` | A host function called with this chunk of text after each root virtual-stdout commit |
| `buffer_output` | `True` | Whether to retain root stdout in memory; must be strictly `bool` |

`inputs` accepts only `list[str]` or `tuple[str, ...]`; passing a string directly or another iterable is rejected. All elements must be strings, and the container is copied at creation. `argv` also accepts an iterable of strings but explicitly rejects a single string. All elements of both must be strings, and later changes to the original container do not affect the VM.

When the provider returns a string, that string becomes one line of input. If the provider returns `None` or raises `EOFError` or `StopIteration`, the current implementation closes the input source: the VM keeps running, and later script `input()` calls receive a catchable `input_error`. If the provider returns any other type, the driving call fails with `SericiteError(kind="type_error")`; if it raises any other exception (including `SericiteError`), it becomes `SericiteError(kind="host_error")` whose message contains only the exception type name. An input callback must not re-enter the same VM's driving methods.

The string the writer receives includes this `print()` call's separator and `end`. Output metering, the limit check, and optional buffering happen before forwarding; the writer's return value is ignored. If the writer raises `SericiteError`, it propagates unchanged to the driving call; any other ordinary exception becomes `SericiteError(kind="host_error")` whose message contains only the exception type name. With `buffer_output=False`, the buffered views of `run()`, `stdout()`, and snapshots are empty, but the writer and observation events still see committed output, and the output limit continues to apply.

A root's input provider and output writer are not automatically inherited by script descendants. They are trusted host callbacks, and their internal resource consumption and external side effects are the host's responsibility.

### Capabilities, arguments, and limits

| Parameter | Default | Contract |
|---|---|---|
| `addons` | `None` | A dictionary from string import names to Python callables, granted through `__addon__` |
| `argv` | `None` | An iterable of strings for the root's initial `argv`; an empty list when omitted; a single string is rejected |
| `limits` | `None` | The complete `SericiteLimits` used by this root; `None` uses the engine's default configuration |
| `compile_limits` | `None` | The complete `CompileLimits` used by this root; `None` uses the engine's default configuration |

`create_root(limits=...)` and `create_root(compile_limits=...)` replace the whole configuration rather than merging field by field with the engine defaults. A root's descendants follow the script VM rules for inheriting and only tightening execution quotas; each VM configures the three `max_workspace_*` fields independently.

`argv` is the root's initial module variable and does not automatically appear in child VMs. It may share a name with an addon import; if an import would rebind a local built-in, the receiver needs an import alias.

For the complete validation, data, and exception contract of addons, see the [addon reference](04-addons.md).

### Creation failure

Wrong parameter shapes are usually reported as `SericiteError(kind="type_error")`; unknown Python keyword arguments and invalid dataclass field values are raised as Python `TypeError`.

The VM creation and observation events are committed only after parameter validation, entry reading, and compilation all succeed. A failed creation produces no `vm.created` and should not leave a usable new root handle. Source or entry compilation errors use `syntax_error` or `compile_resource_exhausted`; file reads use the corresponding file errors.

## SericiteEngine.create_vfs

```python
engine.create_vfs() -> VFSHandle
```

Create an empty detached workspace. The root directory `/` always exists. The returned handle can only be used in the current engine; you can preset content through its file methods and then hand it to `create_root(fs=...)`.

Do not instantiate `VFSHandle` directly. File writes on a detached handle do not check `max_workspace_*`, and neither does host management through `VMHandle` after attachment. These three limits apply only to individual changes made through script file built-ins. See [VFS and files](03-vfs-and-files.md) for details.

## SericiteEngine.observe

```python
engine.observe(
    sink: Callable[[SericiteEvent], object],
) -> SericiteObservation
```

Register an observation session that receives root and descendant events committed by this engine afterward. A non-callable sink raises `SericiteError(kind="type_error")`. For the complete interface, see the [observation reference](05-observation.md).

## SericiteLimits

```python
SericiteLimits(
    max_work: int | None = 1_000_000,
    max_live_heap_bytes: int = 67_108_864,
    max_allocation_bytes: int | None = None,
    max_heap_objects: int = 1_000_000,
    max_integer_bits: int = 4096,
    max_text_codepoints: int = 1_048_576,
    max_sequence_length: int = 1_000_000,
    max_mapping_entries: int = 1_000_000,
    max_output_octets: int | None = 1_048_576,
    max_nesting_depth: int = 64,
    max_live_descendants: int = 1024,
    max_frames: int = 100,
    max_workspace_files: int = 1000,
    max_workspace_file_octets: int = 1_048_576,
    max_workspace_octets: int = 67_108_864,
)
```

This is an immutable dataclass. All fields have defaults; evaluate whether these values fit the task before using them. The defaults are intended for development and debugging, not a safety recommendation for running untrusted code.

| Field | Default | What it limits |
|---|---:|---|
| `max_work` | 1,000,000 | Cumulative work of the VM and its descendants; cumulative, may be `None` |
| `max_live_heap_bytes` | 67,108,864 | Current live managed heap bytes; may decrease after collection |
| `max_allocation_bytes` | `None` | Cumulative managed heap allocation bytes; cumulative, may be `None` |
| `max_heap_objects` | 1,000,000 | Current live managed heap objects |
| `max_integer_bits` | 4096 | Value bit width of one integer |
| `max_text_codepoints` | 1,048,576 | Valid Unicode scalar count of one string |
| `max_sequence_length` | 1,000,000 | Elements in one list, tuple, or argument sequence |
| `max_mapping_entries` | 1,000,000 | Distinct keys in one dict |
| `max_output_octets` | 1,048,576 | Cumulative committed stdout UTF-8 bytes per VM; cumulative, may be `None` |
| `max_nesting_depth` | 64 | Descendant nesting depth below one VM |
| `max_live_descendants` | 1024 | Live descendants of one VM, excluding itself |
| `max_frames` | 100 | Active logical call frames in one VM |
| `max_workspace_files` | 1000 | Workspace file count after one file-built-in operation |
| `max_workspace_file_octets` | 1,048,576 | UTF-8 bytes in one file body written by a file built-in |
| `max_workspace_octets` | 67,108,864 | Current UTF-8 workspace storage after one file-built-in operation |

Fields accept only strict integers (cumulative fields also accept `None`); `bool` is not treated as an integer. Only `max_work`, `max_allocation_bytes`, and `max_output_octets` accept `None`, meaning no upper bound for that layer's corresponding cumulative quota; the other fields must be non-negative finite integers. Invalid field values make Python raise `TypeError`, and unknown fields are likewise rejected by Python with `TypeError`.

### Inheritance and cross-layer constraints

When a script creates a child VM, each execution quota takes the stricter value across the relevant layers:

- Requesting `None` on the Python side does not remove a finite ancestor limit; the script-side spelling is `-1`;
- a cumulative use is unbounded only when every relevant layer is unbounded;
- a child VM's work, cumulative allocation, output, and creation consumption is also charged to its relevant ancestors, and a finite ancestor is always a hard limit;
- `max_live_descendants=0` forbids that VM from creating any descendant, without affecting its parent creating it;
- unlimited quotas only disable the limit check; they do not stop accounting, and they do not mean physical resources are infinite;
- live heap and cumulative allocation are separate dimensions: collection can reduce the former but never refunds the latter.

The three `max_workspace_*` fields constrain only one change made through a script's direct file-built-in call. They are not VFS capacity limits and do not check host file management, VFS handle methods, or `fs=` attachment. Each VM configures them independently, outside the inherited tightening above; a parent uses these options to configure a child's external-storage growth policy, while VFS memory remains charged to the relevant execution accounts. A VM can take over an already-over-limit workspace; file built-ins still allow shrinkage and non-expanding operations, while other over-limit changes use the ordinary, catchable `file_limit_error`, unlike the `resource_exhausted` of an exhausted execution quota.

## CompileLimits

```python
CompileLimits(
    max_compile_work: int = 10_000_000,
    max_compile_heap_bytes: int = 67_108_864,
    max_source_octets: int = 4_194_304,
    max_syntax_nesting: int = 64,
    max_emitted_instructions: int = 100_000,
)
```

Every compilation uses an independent local compilation session. Root compilation work does not consume the future root's `max_work`; compilation triggered during script execution by VM creation, `exec()`, or imports is also charged along the caller/home/ancestor route to runtime work. Exhausting local compilation quotas uses `compile_resource_exhausted`, distinct from the runtime account's `resource_exhausted`.

| Field | Default | What it limits |
|---|---:|---|
| `max_compile_work` | 10,000,000 | Local work of this compilation |
| `max_compile_heap_bytes` | 67,108,864 | Current temporary heap and retained artifacts during compilation |
| `max_source_octets` | 4,194,304 | UTF-8 source size of one source unit |
| `max_syntax_nesting` | 64 | Nesting depth of lexical, syntactic, and analysis structures |
| `max_emitted_instructions` | 100,000 | Total logical instructions emitted by the whole compilation session |

`CompileLimits` is likewise an immutable dataclass; field validation rejects `bool`, negative values, over-width integers, and other types, and invalid values make Python raise `TypeError`.
