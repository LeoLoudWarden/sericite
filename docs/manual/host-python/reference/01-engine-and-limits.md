# Engine and limits

## `SericiteEngine`

```python
SericiteEngine(
    limits: SericiteLimits | None = None,
    *,
    compile_limits: CompileLimits | None = None,
)
```

Creates a Python host engine. `limits` supplies default runtime quotas for the root and `compile_limits` supplies default compilation quotas; either can be replaced for one `create_root` call. Other types raise `TypeError`.

An engine creates only one root. A second root cannot be created after the first is disposed or collected; use another engine instead. If the first creation fails with a syntax, argument, or resource error, it can be retried after correction.

## `create_root`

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
) -> VMHandle
```

Exactly one of `source` and `entry_file` is required:

- `source` is Sericite source text compiled directly, with modules resolved from workspace root `/`.
- `entry_file` is an entry path in the workspace. Its parent directory becomes the module root without changing the workspace root used by file functions.
- `files` copies logical paths and text into the root workspace before creation. It commonly supplies the entry and its dependencies when `entry_file` is used.
- `inputs` supplies lines to script `input()` in order; every element must be a string.
- `addons` grants host functions through `__addon__`; see [Addons](03-addons.md).
- With `buffer_output=False`, output is still executed and metered but is not retained by `run()`, `stdout()`, or snapshots.

Providing `limits` or `compile_limits` replaces the entire configuration for this creation rather than merging fields with engine defaults. Argument, file, or compilation failure does not commit a usable root. After successful validation and commit, the method returns a `VMHandle`.

The current API has no host VFS handle or host output/input callback. Script VFS and output writers are script-side capabilities.

## `SericiteLimits`

| Field | Default | Resource constrained |
|---|---:|---|
| `max_work` | 1,000,000 | cumulative abstract work of the VM and descendants |
| `max_live_heap_bytes` | 67,108,864 | current live managed heap bytes |
| `max_allocation_bytes` | `None` | cumulative managed heap allocation bytes |
| `max_heap_objects` | 1,000,000 | current live managed heap objects |
| `max_integer_bits` | 4096 | bit width of one integer |
| `max_text_codepoints` | 1,048,576 | valid Unicode scalar count of one string |
| `max_sequence_length` | 1,000,000 | elements in one list, tuple, or argument sequence |
| `max_mapping_entries` | 1,000,000 | distinct keys in one dict |
| `max_output_octets` | 1,048,576 | cumulative stdout UTF-8 bytes submitted by one VM |
| `max_nesting_depth` | 64 | descendant nesting depth |
| `max_live_descendants` | 1024 | live descendants, excluding the VM itself |
| `max_frames` | 100 | active logical call frames in one VM |
| `max_workspace_files` | 1000 | current workspace file count |
| `max_workspace_file_octets` | 1,048,576 | UTF-8 bytes in one file body |
| `max_workspace_octets` | 67,108,864 | current UTF-8 workspace storage |

`max_work`, `max_allocation_bytes`, and `max_output_octets` accept `None`, meaning no cumulative upper bound at this layer. Other fields must be finite non-negative integers. `None` does not remove a finite ancestor ceiling or imply infinite physical resources. Defaults are for development; tighten them explicitly for untrusted code.

Live heap and cumulative allocation are separate: collection reduces the former without refunding the latter. Workspace limits permit shrinking or deleting an already-over-limit world. Refused growth raises `file_limit_error`, not `resource_exhausted`.

## `CompileLimits`

```python
CompileLimits(
    max_compile_work: int = 10_000_000,
    max_compile_heap_bytes: int = 67_108_864,
    max_source_octets: int = 4_194_304,
    max_syntax_nesting: int = 64,
    max_emitted_instructions: int = 100_000,
)
```

Every compilation has an independent local session. Root compilation work does not consume the future root's `max_work`; VM creation, exec, and imports triggered by scripts also charge caller/home/ancestor runtime routes. Local compilation exhaustion uses `compile_resource_exhausted`, distinct from runtime `resource_exhausted`.

These types are immutable dataclasses. Field validation rejects booleans, negative values, over-width integers, and other types. See `spec/resources.zh-CN.md` for ownership and inheritance rules.
