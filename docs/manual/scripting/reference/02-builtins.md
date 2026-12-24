# General built-ins

This document lists the script built-ins that are not tied to a specific container, file system, or VM handle. File functions are in [files and directories](04-files.md); the constructors `VM` and `VFS` are in [VM](06-vm.md) and [VFS](07-vfs.md) respectively.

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

Renders each value to text and writes them to the current program's stdout in order. `print(...)` is an expression that returns `None`; it can appear inside other expressions and follows their evaluation and short-circuit order. It remains a closed built-in and cannot be rebound or saved as an ordinary variable for indirect calls.

| Parameter | Type | Meaning |
|---|---|---|
| `*values` | any value | zero or more values to output |
| `sep` | `str` | the separator between adjacent values, a single space by default |
| `end` | `str` | the trailing text, a newline by default |

With no values, only `end` is output. `sep=""` or `end=""` means no separator or no trailing text respectively. A non-string `sep` or `end` raises `type_error`.

Every call produces one complete chunk of output, including the separator and trailing text; it all counts toward the output quota. Output may first be forwarded through the VM's configured writer; see [VM output](06-vm.md#output-forwarding-and-buffering).

A finite output quota is measured in UTF-8 bytes. Any content that cannot be UTF-8 encoded raises `conversion_error`, and that output chunk is not committed. Invalid scalar values are rejected earlier during compilation or conversion.

Containers use safe recursive rendering. Only cycles along the current ancestor chain use placeholders; acyclic shared values are expanded independently at each position.

## `len`

```text
len(value) -> int
```

Returns the character count of a string, the element count of a list or tuple, or the key count of a dict. Other types raise `type_error`.

## `int`

```text
int() -> int
int(value) -> int
```

Converts an `int`, `float`, `bool`, or `str` to an integer. `int()` returns `0`.

- Integers pass through unchanged, still subject to the integer bit-width quota.
- Booleans become `1` or `0`.
- Floats truncate toward zero; NaN and infinities cannot be converted and raise `conversion_error`.
- Strings parse as signed decimal integers, ignoring surrounding whitespace under the same Unicode whitespace rules as `str.strip`/`str.split`. Underscores and other extra forms are rejected with `conversion_error`, like other invalid text.
- Other types raise `type_error`.

Decimal parsing and rendering use Sericite's own implementation and do not read host integer-conversion thresholds; the result is bounded by the current `max_integer_bits`.

Allowing booleans to be converted here does not mean booleans can take part in ordinary arithmetic.

## `float`

```text
float() -> float
float(value) -> float
```

Converts an `int`, `float`, `bool`, or `str` to a float. `float()` returns `0.0`.

Strings ignore surrounding whitespace, following the same Unicode whitespace rules as `str.strip`/`str.split`, and accept ordinary decimal float spellings as well as the special float texts defined by the language, including `nan` and `inf`. Invalid text raises `conversion_error`; other types raise `type_error`.

An input that is already a float is returned unchanged, including its NaN sign and payload. Textual NaNs, including signed forms, consistently produce the canonical NaN.

## `str`

```text
str() -> str
str(value) -> str
```

Returns the value's string representation. Strings return themselves; other scalars, containers, records, schemas, functions, modules, and handles use Sericite's safe rendering rules. `str()` with no arguments returns the empty string.

Containers are rendered recursively, and string elements are quoted inside containers. The rendered result is subject to `max_text_codepoints`, and exceeding it may raise `resource_exhausted`.

## `bool`

```text
bool() -> bool
bool(value) -> bool
```

Uses the same truthiness rules as `if`, `while`, and short-circuit logic. `bool()` returns `False`.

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

## `record`

```text
record(schema, data) -> record
```

Constructs a record from a dict through exact conversion.

| Parameter | Requirement |
|---|---|
| `schema` | a schema value created by a `schema` declaration |
| `data` | a dict whose key set exactly matches the schema's field set |

The conversion checks every field against its contract. A missing or extra key, or a field value that violates its contract, raises `contract_error`. A wrong parameter type or argument count raises `type_error`.

Arguments can be positional or use the `schema=` and `data=` keywords; `*`/`**` argument expansion is supported. The result is a new record whose field container follows the schema's declaration order. Field values are copied shallowly; nested mutable values remain shared. The conversion does not apply factory defaults, call a factory, or require one to exist.

```sericite
schema Point:
    x: int
    y: int

point = record(Point, {"x": 1, "y": 2})
data = dict.from_record(point)
data["x"] = 10
print(point.x, data["x"])
print(record(Point, data))
```

```text
1 10
record(x=10, y=2)
```

The former `wrap` and `unwrap` built-ins are removed, and both names are released for ordinary use. Migrate them as follows:

| Before | Current |
|---|---|
| `wrap(Point, data)` | `record(Point, data)` |
| `unwrap(point)` | `dict.from_record(point)` |
