# Addons

A host addon is a Python function explicitly granted to a VM. It is not a shared host-object channel and grants no ambient reflection capability.

## Registration and import

```python
from sericite import SericiteEngine

def double(value):
    return value * 2

engine = SericiteEngine()
vm = engine.create_root(
    "from __addon__ import double\nprint(double(21))\n",
    addons={"double": double},
)
print(vm.run(), end="")
```

The output is `42`. Every source module that needs the capability explicitly runs `from __addon__ import double`, optionally with an alias. A child VM receives a host addon only when its parent grants it again; host addons are not inherited implicitly.

## Data boundary

Arguments and return values are deep-copied in both directions. Only these pure data forms are accepted:

- `None`, bool, int, float, and str;
- list, tuple, and dict recursively composed of those values.

Dictionary keys must satisfy the script key whitelist. Records/schemas, host objects, VM/VFS handles, functions, and arbitrary host containers cannot cross. Use `unwrap()` in script when record data is needed. Integer width, text size, container size, nesting, and structure budgets are checked against effective quotas; copying and validation are metered by Sericite.

Mutable objects are not shared in either direction. Mutating the original host container does not mutate the VM copy, and vice versa.

## Suspension and resumption

A VM may enter `waiting_host_call` before the Python callback runs. After Python returns an encoded response, execution resumes from the original continuation without repeating argument collection or entry charging. The returned value is deep-copied and validated before becoming a script value.

The callback's own CPU, memory, blocking, and external side effects are the host's responsibility and are not governed by VM quotas. Implement any cancellation or timeout in the host. Explicitly disposing the waiting target cleans up its suspended state.

## Exception contract

A callback may raise `SericiteError(kind=..., message=...)` to report a contract failure. `compile_resource_exhausted`, `host_error`, and `internal_error` are not accepted contract kinds.

- A contract `SericiteError` is returned to script with its original kind.
- Any other ordinary `Exception` becomes an uncatchable `host_error`; script sees only a restricted host exception type name.
- `BaseException` forms such as `KeyboardInterrupt` and `SystemExit` propagate to the host rather than becoming script errors.
- Nested driving of the same VM or engine and callback reentry are rejected.

Invalid argument or result data raises `addon_error`. Do not place host tracebacks, real paths, credentials, or other ungranted information in callback messages: host diagnostics and script-visible errors are separate information boundaries.
