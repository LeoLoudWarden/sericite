# General built-ins

This document lists only general direct built-ins shared across value categories. See [names and built-in symbols](02-symbols.md) for their direct-call identity, [value type interfaces](06-types.md) for constructors and value methods, [files and directories](07-files.md) for file functions, and [VM](09-vm.md) with [VFS](10-vfs.md) for those handles.

In signatures, `*` means the following parameters can only be passed by keyword. Parameters without a stated default must be provided. Unless otherwise noted, built-ins do not modify their arguments.

## `input`

```text
input() -> str
```

Reads one line from stdin and returns the string, without the trailing newline.

- Returns immediately when input is available.
- When the program temporarily has no input but it may arrive later, it enters `waiting_input` rather than an exception; the controller can keep feeding input.
- Raises `input_error` when the input source is clearly closed and there will be no more input.

`input()` does not read the parent program's implicit standard input. A child program's input is provided explicitly through `run(inputs)` or `feed_input()`.

## `print`

```text
print(*values, sep=" ", end="\n") -> None
```

Renders each value to text and writes them to the current program's stdout in order. `print(...)` is an expression that returns `None`; it can appear inside other expressions and follows their evaluation and short-circuit order. It is a closed built-in and cannot be rebound or saved as an ordinary variable for indirect calls.

| Parameter | Type | Meaning |
|---|---|---|
| `*values` | any value | zero or more values to output |
| `sep` | `str` | the separator between adjacent values, a single space by default |
| `end` | `str` | the trailing text, a newline by default |

With no values, only `end` is output. `sep=""` or `end=""` means no separator or no trailing text respectively. A non-string `sep` or `end` raises `type_error`.

Every call produces one complete chunk of output, including the separator and trailing text; it all counts toward the output quota. Output may first be forwarded through the VM's configured writer; see [VM output](09-vm.md#output-forwarding-and-buffering).

A finite output quota is measured in UTF-8 bytes. Any content that cannot be UTF-8 encoded raises `conversion_error`, and that output chunk is not committed. Invalid scalar values are rejected earlier during compilation or conversion.

Containers use safe recursive rendering. Only cycles along the current ancestor chain use placeholders; acyclic shared values are expanded independently at each position.

## `len`

```text
len(value) -> int
```

Returns the character count of a string, the element count of a list or tuple, or the key count of a dict. Other types raise `type_error`.

## `repr`

```text
repr(value) -> str
```

Returns a representation suitable for a single-line diagnostic. Top-level strings are also quoted, and newlines, tabs, quotes, and backslashes are escaped; containers recursively use the same rules.

`str("a\n")` contains an actual newline, while `repr("a\n")` returns a single-line text like `'a\\n'`. Rendering work and results are both subject to resource quotas.

## `range`

```text
range(stop) -> list
range(start, stop) -> list
range(start, stop, step) -> list
```

Generates values by Python `range`'s integer-interval rules, but returns a list directly rather than a lazy range object.

| Parameter | Default | Meaning |
|---|---:|---|
| `start` | `0` | the starting value, included in the result |
| `stop` | none | the ending value, excluded from the result |
| `step` | `1` | the step, which can be negative |

All three parameters must be strictly `int`; booleans are not accepted. A parameter count other than 1 to 3 raises `arity_error`; a type error raises `type_error`; a zero step also raises `type_error`. The result length is subject to `max_sequence_length`.

```sericite
print(range(4))
print(range(3, 0, -1))
```

```text
[0, 1, 2, 3]
[3, 2, 1]
```
