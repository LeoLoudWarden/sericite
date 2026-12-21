# Errors and diagnostics

A Python host handles Sericite compile, runtime, resource, and public-API failures through `SericiteError`. For the static `except` filters and the complete kind list inside scripts, see [script errors and exceptions](../../scripting/reference/05-errors.md).

## Catching host errors

```python
from sericite import SericiteEngine, SericiteError

engine = SericiteEngine()
vm = engine.create_root("raise 'failed'")
try:
    vm.run()
except SericiteError as error:
    print(error.kind, error.message, error.filename, error.line, error.column)
    for frame in error.frames:
        print(frame.function, frame.line)
finally:
    vm.dispose()
```

## SericiteError

```python
SericiteError(
    message: str,
    *,
    kind: str = "runtime_error",
    filename: str | None = None,
    line: int | None = None,
    column: int | None = None,
)
```

Errors from `run()`, `exec()`, stepping, creation, and public management APIs are all expressed through this exception type or its `kind`; purely Python call errors such as unknown keywords or invalid dataclass fields are still raised by Python itself as `TypeError`. `BaseException` such as `KeyboardInterrupt` and `SystemExit` should not be swallowed as ordinary script errors.

It inherits Python's `Exception`. An addon can construct and raise it with a specific contract kind; the host normally does not need to construct it just to catch errors.

| Attribute | Type | Meaning |
|---|---|---|
| `message` | `str` | The safe, readable error message |
| `kind` | `str` | The actual error kind, not a filter-group name such as `file_error` |
| `filename` | `str \| None` | The logical source identity visible to the host |
| `line` | `int \| None` | The error line, or `None` when unavailable or redacted |
| `column` | `int \| None` | The error column, or `None` when unavailable or redacted |
| `frames` | `tuple[SericiteFrame, ...]` | The safe call stack of the VM where the error's call stack was first captured |

`str(error)` combines the available location, kind, and message. Do not write the host traceback, real paths, or secrets into the message an addon raises; an ordinary contract kind may be caught and read by the script.

## SericiteFrame

`SericiteFrame` is a frozen dataclass imported from the top-level `sericite` package:

```python
SericiteFrame(function: str, line: int | None)
```

- `function` is the safe function name; foreign code across VMs uses a safe display name such as the granted name.
- `line` is the source line number; defining-side code from another VM is redacted to `None`.
- `error.frames` runs from the outermost call to the actual error point, with the last frame being the error point; caller frames point to the line that made the call.
- A compile-time error that never entered VM execution has no runtime call stack, so `frames` is an empty tuple.

Frame lines and names follow the same cross-VM redaction rules as script exception records. Host error locations and frames are not added as fields to script exception records.

## Errors in snapshots

`VMHandle.snapshot()["error"]` and `observation.snapshot()["error"]` return `None` or a dictionary:

```python
{
    "kind": "raise_error",
    "message": "failed",
    "line": 1,
    "column": None,
    "frames": [
        {"function": "<module>", "line": 1, "filename": "<sericite>"},
    ],
}
```

`frames` is a list of dicts ordered from the outermost call to the actual error point, with the last entry being the error point. Each entry contains:

| Field | Type | Meaning |
|---|---|---|
| `function` | `str` | The safe function name; foreign code across VMs uses a safe display name such as the granted name |
| `line` | `int \| None` | The source line number; defining-side code from another VM is redacted to `None` |
| `filename` | `str \| None` | The logical source path; `None` when unavailable or redacted |

Here `frames` is a list of dicts, not a `SericiteFrame` tuple. It is the safe view of the VM owning the snapshot, while `SericiteError.frames` belongs to the VM where the error's call stack was first captured. Cross-VM propagation does not splice another layer's complete execution state into the current view. A compile-time error that never entered VM execution has no runtime call stack, and `frames` is an empty list.

## Catchability and terminal states

Script error kinds fall into three categories the host needs to distinguish:

| Category | Script-side behavior | Host-side handling |
|---|---|---|
| Ordinary catchable kind | Catchable by a matching static `except` | The driving method raises `SericiteError` when uncaught |
| `resource_exhausted` | Exhaustion of the current VM or an ancestor cannot be caught by that VM itself; coming from another terminated VM, it can be caught by a still-live parent | Can and should be caught; inspect the state and stop or dispose the target |
| `host_error`, `internal_error` | Always uncatchable by the script, including a bare `except` | Can and should be caught; treat as addon governance failure or engine implementation failure |

`compile_resource_exhausted` reports local compilation-session exhaustion and is an ordinary error a controller can handle, distinct from the runtime account's `resource_exhausted`.

An uncaught ordinary error usually puts the target into `error`; quota exhaustion puts it into `resource_exhausted`. `host_error` and `internal_error` also appear as error terminal states in the state view, with the specific kind read from the exception or from event/snapshot diagnostics.

A Rust/WASM trap is sanitized to `internal_error` at the Python boundary and poisons the current host. The host must not resume a potentially damaged session or read an old response. Once poisoned, `state` and every operation that needs a trustworthy core scene report the initial `internal_error` instead of presenting a stale snapshot as `ready`. `dispose()` remains safe: it only abandons the handle locally and idempotently, without entering WASM or fabricating disposed events. This failure is isolated from independent engines.

A script file built-in whose constraint refuses a change uses the ordinary, catchable `file_limit_error`, unlike the `resource_exhausted` of an exhausted execution quota. The script can retry after shrinking the file world, and the host should not mistake it for the whole VM's execution budget being exhausted. Host handles and VFS handle methods do not perform these three file-limit checks.

`waiting_input`, `waiting_host_call`, and `paused` are not exceptions: the driving method returns normally and the target's execution state is still recoverable. `dispose()` destroying a running target does not run the target script's `finally`, so a script cleanup block cannot be the only guarantee of host resource safety.

## Addons and process-level exceptions

An addon's contract errors, non-contract exceptions, and `BaseException` each follow different propagation and safe-message rules; for the complete contract, see [addon exceptions and reentrancy](04-addons.md#exceptions-and-reentrancy). An observation sink's ordinary `Exception` only closes the failed observation session and does not terminate the VM; see [observation failure](05-observation.md#delivery-failure-and-reentrancy).

After catching `resource_exhausted`, `host_error`, and `internal_error`, handle them according to a failure policy rather than blindly driving on as ordinary business branches.
