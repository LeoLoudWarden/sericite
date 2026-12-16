# Observation sessions

`SericiteEngine.observe(sink)` registers an observation session. It receives facts committed after registration, with no historical replay.

```python
from sericite import SericiteEngine

engine = SericiteEngine()
events = []
with engine.observe(events.append) as observation:
    vm = engine.create_root("print('live')")
    vm.run()
    observation.poll()
```

The sink must be callable. `close()` is also available explicitly and is idempotent.

## Events

Every `SericiteEvent` is immutable data:

| Field | Meaning |
|---|---|
| `sequence` | engine-local event sequence, monotonically increasing from 1 |
| `kind` | `vm.created`, `vm.state_changed`, `vm.output`, or `vm.disposed` |
| `vm_id` | stable engine-local VM identity |
| `parent_id` | parent identity, or `None` for root |
| `depth` | nesting depth, with root at 0 |
| `data` | independent nested event data |

Creation, state, output, and explicit-disposal facts are delivered synchronously. GC tombstones are delivered by `poll()` or a later safe engine entry. `poll()` returns `None` and only flushes pending deliveries.

No event history is retained without an active observation session. At most 1024 pending GC events are retained. Overflow clears the queue and fails observations with `failure="observation event queue overflow"`. Host history cannot bypass VM memory quotas.

## Independent copies and failure

Each sink receives an independent deep copy of the event and nested data. Mutating one session's data affects neither another session nor the VM.

An ordinary `Exception` from a sink fails and closes only that session; inspect `closed`, `failed`, and `failure`. Other sessions continue. If exception rendering fails, only the exception class name is retained. `BaseException` propagates to the host.

Callbacks cannot reenter engine creation, driving, disposal, input, new subscriptions, or `poll()`. They may close the current session and take read-only snapshots.

## Snapshots by ID

```text
observation.snapshot(vm_id) -> dict
```

Returns a read-only snapshot of any live descendant without driving it. The result contains ordinary snapshot fields plus `vm_id`, `parent_id`, `depth`, and current `child_count`. Unknown, disposed, or invalid IDs are rejected. Once a disposal notification has been applied, the target can no longer be snapshotted.

Calling `snapshot()` after closing the session raises `runtime_error`. Observation sessions are context managers and close automatically on exit.
