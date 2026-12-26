# addon

An addon is a capability that Python code explicitly grants to a root VM. The Python caller provides functions through `create_root(addons=...)`, and the script imports them explicitly through the preloaded module `__addon__`.

This document defines only the boundary between Python and the VM. For the definer's environment, closures, and cross-VM reference rules when a script grants Sericite functions to a lower layer, see the [script VM reference](../../scripting/reference/09-vm.md#addon-granting).

## Granting functions

```python
engine.create_root(
    source,
    addons={"public_name": callback},
)
```

`addons` must be `None` or a dictionary. Each key is an import name and each value must be callable; the whole table is validated together when the root is created, and an invalid dictionary shape, name, or value raises `type_error`.

An import name must be a valid string identifier that does not start with `__`. It may collide with a built-in or with `argv`, but a built-in rebinding caused by a direct import is rejected by the compiler, so the receiver should use an alias:

```python
from __addon__ import len as python_len
```

`__addon__` is not a VFS file and provides no arbitrary Python module search. Every source module that needs an addon writes:

```python
from __addon__ import public_name
```

Import aliases, retention across `exec()`, and further re-granting by the script to a child program are supported. A name that was not granted is reported with `import_error`. Addons must be imported through `from __addon__ import ...`; they cannot be used as global names while omitting the import.

A Python callback can receive positional arguments, keyword arguments, and variadic arguments expanded by the script; the actual call forms it accepts are up to that Python callable. The engine copies and validates the arguments first and only then calls the callback; an argument boundary failure does not call it.

The current addon protocol cannot express Vacuum. When a Python callback returns `None`, the script receives the normal value `None`; this does not take the Vacuum branch of [result-else](../../scripting/reference/01-language.md#vacuum-and-result-else).

## Data boundary

Arguments and return values are deep-copied in both directions. Only the following built-in types themselves and their recursive combinations are allowed; same-named subclasses or arbitrary Python objects are not automatically whitelisted:

| Category | Allowed types |
|---|---|
| Null and scalars | `None`, `bool`, `int`, `float`, `str` |
| Containers | `list`, `dict`, `tuple` |

- list/tuple types are preserved in both directions.
- dict keys follow the script rules: floats and tuples containing floats cannot be keys.
- Sericite treats `True` and `1` as distinct keys, while Python merges them; the same applies to `(True,)` and `(1,)`.
- When the addon boundary encounters a dict that cannot be converted without losing this distinction, it raises `addon_error` without invoking the callback. Entries are never silently overwritten.
- Nested containers are copied item by item; the script and Python code do not share mutable containers.
- records/schemas, modules, VM/VFS handles, functions, and other objects cannot cross the Python boundary.
- To hand a record to Python code, first convert it with `dict.from_record()` inside the script.
- Python callback return values enter the VM that initiated the call and are subject to that VM's limits on string characters, integer bits, list/tuple size, and dict size.
- Each individual argument or return value may contain at most 64 container levels, counted from the outermost container. Scalar values directly inside the 64th-level container are valid, but further containers are not.
- All positional and keyword arguments in one call share a 100,000-node budget. Containers, scalars, and dict keys and values each count as one node; the two outer structures organizing the arguments also count. A successful return value has its own 100,000-node budget.
- Argument and return-value copying is charged to the engine per node. Returned structures are also subject to the memory quota.

Violating the data or copy contract uses the catchable `addon_error`.

## Exceptions and reentrancy

### Callback failure

| Callback behavior | Engine behavior |
|---|---|
| Returns normally | Validates and deep-copies the return value |
| Raises `SericiteError` with a specific contract kind | Propagates with the original kind; script catchability follows the language rules |
| Raises `SericiteError(kind="resource_exhausted")` | Treated as the current VM's own quota exhaustion, entering the corresponding terminal state; not script-catchable |
| Raises an ordinary `Exception` outside the contract | The current VM terminates with an uncatchable `host_error`; the Python caller receives `SericiteError` |
| Raises other `BaseException` such as `KeyboardInterrupt` or `SystemExit` | Passes through the driving call unchanged, handed back to the Python caller |

A contract kind should come from an actual error name in the [script error registry](../../scripting/reference/08-errors.md#catchable-kinds). `file_error` and `lookup_error` are compile-time filter groups, not actual kinds an addon callback should raise. `compile_resource_exhausted`, `host_error`, and `internal_error` are not accepted as contract kinds a callback may raise; raising them or any other invalid kind is handled as `host_error`. `host_error` and `internal_error` describe governance or implementation failures and should not be used as normal business return values.

An ordinary contract error can be caught by the script, so its `message` is the Python caller's own responsibility to keep free of secrets. If the failure should let the script recover, do not use `resource_exhausted`; use `runtime_error`, `addon_error`, or another ordinary kind that matches the actual semantics.

A Python exception outside the contract does not pass the original exception text or traceback to the script. The safe `host_error` message contains the addon name and the Python exception type name, but not the original exception message. The script cannot catch it through a specific filter, `except ...`, or a bare `except`.

### Suspension and resumption

While a Python callback is running, the VM is in `waiting_host_call`. After the callback returns, the VM resumes execution. A `BaseException` raised by the callback passes through the driving call back to the Python caller; the VM may remain in `waiting_host_call`, and the Python caller can explicitly `dispose()` the session.

### Reentrancy

Calling `run()`, `exec()`, `step()`, or `step_instruction()` again on the same VM from inside a callback is rejected; the same scheduling loop cannot be nested. When later execution is needed, return from the current callback and let the outer Python caller drive it.

Observation callbacks use stricter, independent reentrancy rules; see the [observation reference](05-observation.md#delivery-failure-and-reentrancy).

### Virtual IO callbacks

A root's `input_provider` and `output_writer` are also trusted Python code, but they are not functions imported through `__addon__`.

- An input provider uses `None`, `EOFError`, or `StopIteration` to report a temporary wait for input. Once the input source has closed permanently, you can raise `SericiteError(kind="input_error")` so the script handles the error at the triggering `input()`.
- A provider must return a string or `None`, and a writer must synchronously accept one string.
- Unexpected failures such as a provider returning another type or a writer raising an untranslated ordinary `Exception` become uncatchable `internal_error` on the unified execution path; they are not addon-callback `host_error` failures.
- A `SericiteError` raised by a provider or writer enters the script exception path of the triggering `input()` or `print()`, preserving its kind and message.
- The Python caller should catch and translate expected errors itself rather than relying on unexpected exceptions to convey diagnostics to the script.
- Callbacks must not re-enter the same VM's driving methods.
- A writer failure happens on the `print()` path that triggered it; output and output events already committed are not retracted.

For creation parameters, see the [engine reference](01-engine-and-limits.md#input-and-output); for usage, see [execution sessions and virtual IO](../guides/02-sessions-and-io.md).

## Cost and trust responsibility

The CPU, memory, blocking, and external side effects inside a Python callback are not governed by VM quotas. The engine is responsible for the cost of call dispatch, argument and return-value copying, and engine-side result construction.

Granting an addon is therefore an explicit promise of trust. The capability implementer should, on their own:

- validate arguments and permissions and limit input size, call frequency, and external resources;
- avoid unnecessary file, network, device, or secret access;
- prevent untrusted input from triggering process-level behavior such as `sys.exit()`;
- add operating-system-level isolation such as a separate process or container for genuinely adversarial code.

The engine guarantees that ungranted capabilities are unreachable, but it does not judge for the capability implementer whether a granted operation is safe.
