# Built-in functions

This document lists every global and qualified built-in function. Global built-in functions occupy reserved global names; qualified built-in functions occupy no global names and can only be called directly through complete registered paths. Neither kind provides a function value that can be extracted. See [names and built-in symbols](02-symbols.md) for name roles and [value type interfaces](06-types.md) for value methods.

In signatures, `*` means the following parameters can only be passed by keyword. Parameters without a stated default must be provided. Unless otherwise noted, built-ins do not modify their arguments.

## Global built-in functions

### `input`

```text
input() -> str
```

Reads one line from stdin and returns the string, without the trailing newline.

- Returns immediately when input is available.
- When the program temporarily has no input but it may arrive later, it enters `waiting_input` rather than an exception; the controller can keep feeding input.
- Raises `input_error` when the input source is clearly closed and there will be no more input.

`input()` does not read the parent program's implicit standard input. A child program's input is provided explicitly through `run(inputs)` or `feed_input()`.

### `print`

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

### `len`

```text
len(value) -> int
```

Returns the character count of a string, the element count of a list or tuple, or the key count of a dict. Other types raise `type_error`.

### `repr`

```text
repr(value) -> str
```

Returns a representation suitable for a single-line diagnostic. Top-level strings are also quoted, and newlines, tabs, quotes, and backslashes are escaped; containers recursively use the same rules.

`str("a\n")` contains an actual newline, while `repr("a\n")` returns a single-line text like `'a\\n'`. Rendering work and results are both subject to resource quotas.

### `type`

```text
type(value) -> str
```

Returns the name of the argument's runtime value category. The result is always one of the following strings.

| Value category | Returned string |
|---|---|
| `None` | `"None"` |
| `bool` | `"bool"` |
| `int` | `"int"` |
| `float` | `"float"` |
| `str` | `"str"` |
| `list` | `"list"` |
| `tuple` | `"tuple"` |
| `dict` | `"dict"` |
| `function` | `"function"` |
| `schema` | `"schema"` |
| `record` | `"record"` |
| `module` | `"module"` |
| `VM` | `"VM"` |
| `VFS` | `"VFS"` |

`function` covers ordinary functions, schema factories, addons, and native/bound native function values. `schema` and `record` identify only runtime value categories; they do not return local diagnostic labels such as `Point`. Use `schema.from_record` and structural equality to inspect a record's structure.

Type keywords such as `int` and `list` are not values, so `type(int)` raises `syntax_error` at compile time. Like other global built-ins, `type` itself cannot be extracted as a function value. A parameter count other than one raises `type_error`.

### `range`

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

The following 11 file and directory functions operate on the current program's workspace. See [files and directories](07-files.md) for the common rules for paths, implicit and explicit directories, file limits, and error recovery.

### `read_file`

```text
read_file(path) -> str
```

Reads all text of the specified file.

| Situation | Error |
|---|---|
| File does not exist | `file_not_found` |
| Path is a directory | `is_directory` |
| Path is not a string | `type_error` |

### `write_file`

```text
write_file(path, text) -> None
```

Writes `text` to the file. If the file exists, its whole content is replaced; if not, the file is created, and missing parent directories are created implicitly. `text` must be `str`.

| Situation | Error |
|---|---|
| Target path is a directory | `is_directory` |
| An intermediate path segment is a file | `not_directory` |
| `text` is not a string | `type_error` |
| `text` contains content that cannot be encoded as UTF-8 | `conversion_error` |
| File-count, per-file, or total-storage limit refuses the change | `file_limit_error` |

### `delete_file`

```text
delete_file(path) -> None
```

Deletes a file. A missing source raises `file_not_found`, and a directory source raises `is_directory`. Implicit parent directories that become empty are removed automatically as a result.

### `rename_file`

```text
rename_file(old_path, new_path) -> None
```

Renames or moves a file and implicitly creates missing target parent directories.

- Source does not exist: `file_not_found`.
- Source is a directory: `is_directory`.
- Target already exists as a file: `file_exists`, no overwrite.
- Target is a directory: `is_directory`.
- A target intermediate path segment is a file: `not_directory`.
- After normalization the source and target are the same: the target already exists, so `file_exists` is raised.

Renaming does not increase the file count, but growth in path and directory metadata may still fail the file built-in's total-storage check.

### `copy_file`

```text
copy_file(source_path, destination_path) -> None
```

Copies the file text and implicitly creates missing target parent directories. Source and target error rules are the same as `rename_file`. Copying adds a file, so it is subject to the file-count, per-file-size, and total-storage limits; the source file stays unchanged.

### `make_dir`

```text
make_dir(path) -> None
```

Explicitly creates the directory and missing parent directories. A target that is already a file or directory raises `file_exists`, including when the target is already a directory created by this function; an intermediate path segment that is a file raises `not_directory`.

The root always exists, so calling it on the root also raises `file_exists`.

### `delete_dir`

```text
delete_dir(path) -> None
```

Recursively deletes the whole directory tree, including explicit empty directories. A missing source raises `file_not_found`, and a file source raises `not_directory`. The root cannot be a deletion source and raises `runtime_error`.

### `rename_dir`

```text
rename_dir(old_path, new_path) -> None
```

Recursively renames or moves a directory tree without overwriting an existing target.

| Situation | Error |
|---|---|
| Source does not exist | `file_not_found` |
| Source is a file | `not_directory` |
| Target already exists | `file_exists` |
| Root as source or target | `runtime_error` |
| Target is inside the source directory | `runtime_error` |
| A target intermediate path segment is a file | `not_directory` |

Target parent directories are created as needed. After the move, the directory keeps its explicit/implicit property and its whole subtree.

### `copy_dir`

```text
copy_dir(source_path, destination_path) -> None
```

Recursively copies the whole directory tree. Path and error rules are the same as `rename_dir`, but the source stays unchanged. Copying adds all files and directories and is subject to the file-count, per-file-size, total-storage, and general resource quotas.

### `list_dir`

```text
list_dir(path) -> list
```

Returns a sorted list of the direct children's names, including both files and directories, without recursing. An empty directory returns `[]`.

A missing directory raises `file_not_found`, and a file path raises `not_directory`.

### `path_exists`

```text
path_exists(path) -> bool
```

Returns `True` when the file or directory exists, otherwise `False`. The root always returns `True`. This function does not distinguish files from directories; a non-string path raises `type_error`.

## Qualified built-in functions

Qualified built-in functions use registered keywords as qualifiers and are not limited to type interfaces. A complete path is valid only in a direct-call position and cannot be extracted as a value. The `keyword(...)` sugar below shares every argument rule with its corresponding `keyword.new(...)`; the existing `from_xxx` functions are independent interfaces and are not routed through `.new`.

### `bool.new`

```text
bool.new() -> bool
bool.new(value) -> bool
```

`bool(...)` is syntactic sugar for `bool.new(...)`. Uses the same truthiness rules as `if`, `while`, and short-circuit logic. `bool.new()` returns `False`.

### `int.new`

```text
int.new() -> int
int.new(value) -> int
```

`int(...)` is syntactic sugar for `int.new(...)`. Converts an `int`, `float`, `bool`, or `str` to an integer. `int.new()` returns `0`.

- Integers pass through unchanged, still subject to the integer bit-width quota.
- Booleans become `1` or `0`.
- Floats truncate toward zero; NaN and infinities cannot be converted and raise `conversion_error`.
- Strings parse as signed decimal integers, ignoring surrounding whitespace under the same Unicode whitespace rules as `str.strip`/`str.split`. Underscores and other extra forms are rejected with `conversion_error`, like other invalid text.
- Other types raise `type_error`.

Decimal parsing and rendering use Sericite's own implementation and do not read Python integer-conversion thresholds; the result is bounded by the current `max_integer_bits`. Allowing booleans to be converted here does not mean booleans can take part in ordinary arithmetic.

### `float.new`

```text
float.new() -> float
float.new(value) -> float
```

`float(...)` is syntactic sugar for `float.new(...)`. Converts an `int`, `float`, `bool`, or `str` to a float. `float.new()` returns `0.0`.

Strings ignore surrounding whitespace, following the same Unicode whitespace rules as `str.strip`/`str.split`, and accept ordinary decimal float spellings as well as the special float texts defined by the language, including `nan` and `inf`. Invalid text raises `conversion_error`; other types raise `type_error`.

An input that is already a float is returned unchanged, including its NaN sign and payload. Textual NaNs, including signed forms, consistently produce the canonical NaN.

### `str.new`

```text
str.new() -> str
str.new(value) -> str
```

`str(...)` is syntactic sugar for `str.new(...)`. Returns the value's string representation. Strings return themselves; other scalars, containers, records, schemas, functions, modules, and handles use Sericite's safe rendering rules. `str.new()` with no arguments returns the empty string.

Containers are rendered recursively, and string elements are quoted inside containers. The rendered result is subject to `max_text_codepoints`, and exceeding it may raise `resource_exhausted`. See [value type interfaces](06-types.md#str) for string methods.

### `list.new`

```text
list.new() -> list
list.new(value) -> list
```

`list(...)` is syntactic sugar for `list.new(...)`. Accepts `list`, `tuple`, `str`, or `dict`. `list`/`tuple` build from elements, `str` builds from characters, and `dict` builds from keys; elements are not recursively copied. Other types raise `type_error`. `list.new()` returns an empty list.

### `tuple.new`

```text
tuple.new() -> tuple
tuple.new(value) -> tuple
```

`tuple(...)` is syntactic sugar for `tuple.new(...)`. Input and ordering rules are the same as `list.new`, and `tuple.new()` returns an empty tuple. Tuples are not writable. `tuple.from_float` is an independent bit-field conversion, not part of this input routing; `tuple.new(float)` raises `type_error`.

### `tuple.from_float`

```text
tuple.from_float(value) -> tuple
```

Accepts a positional argument or `value=` keyword and also supports `*`/`**` argument expansion.

Use this built-in to key by a float's binary representation. It converts the float into a tuple of three integers that can be used directly as a dict key.

The result has this shape:

```text
(sign, exponent, fraction)
```

| Position | Meaning | Range |
|---|---|---|
| `sign` | Sign bit | `0` or `1` |
| `exponent` | Raw 11-bit biased exponent field | `0..2047` |
| `fraction` | Raw 52-bit fraction field, excluding the implicit leading 1 | `0..4503599627370495` |

Infinity has `exponent=2047` and `fraction=0`. NaN has `exponent=2047` and a nonzero `fraction`.

Decomposition preserves the NaN sign and payload presented at the call without normalizing the input again. NaNs produced by text construction and numeric operations, including unary `-`, are normalized to `(0, 2047, 2251799813685248)`; `float.new(n)` preserves the input bit pattern when `n` is already a float.

This conversion does not change ordinary float `==`. For example, `0.0 == -0.0`, while their decomposed tuples differ.

The argument must be strictly float. Other types and wrong argument counts raise `type_error`.

```sericite
print(tuple.from_float(0.0))
print(tuple.from_float(-0.0))
print(tuple.from_float(1.0))
print(tuple.from_float(float.new("inf")))
print(tuple.from_float(float.new("nan")))
```

```text
(0, 0, 0)
(1, 0, 0)
(0, 1023, 0)
(0, 2047, 0)
(0, 2047, 2251799813685248)
```

### `dict.new`

```text
dict.new() -> dict
dict.new(value) -> dict
dict.new(**entries) -> dict
dict.new(value, **entries) -> dict
```

`dict(...)` is syntactic sugar for `dict.new(...)`. `value` must be one of the following:

- another dict;
- a list or tuple of two-element lists/tuples. A key-value pair whose length is not 2 raises `value_error`.

Otherwise `type_error` is raised. Dict copying and key-value pair construction are both shallow copies.

See [values and literals](01-language.md#values-and-literals) for the dict key whitelist and insertion order, and [value type interfaces](06-types.md#dict) for dict methods.

### `dict.from_record`

```text
dict.from_record(record) -> dict
```

Returns a new dict containing the record's field names and values in schema declaration order with shallow copy.

Accepts a positional argument or `record=` keyword and supports `*`/`**` argument expansion. A non-record argument or wrong argument count raises `type_error`.

### `record.new`

```text
record.new(schema, data) -> record
```

`record(schema, data)` is syntactic sugar for `record.new(schema, data)`. Constructs a record from a dict through exact conversion.

| Parameter | Requirement |
|---|---|
| `schema` | a schema value created by a `schema` declaration |
| `data` | a dict whose key set exactly matches the schema's field set |

The conversion checks every field against its contract. A missing or extra key, or a field value that violates its contract, raises `contract_error`. A wrong parameter type or argument count raises `type_error`.

Arguments can be positional or use the `schema=` and `data=` keywords; `*`/`**` argument expansion is supported. The result is a new record whose field container follows the schema's declaration order. Field values are copied shallowly; nested mutable values remain shared.

```sericite
schema Point:
    x: int
    y: int

point = record.new(Point, {"x": 1, "y": 2})
data = dict.from_record(point)
data["x"] = 10
print(point.x, data["x"])
print(record.new(Point, data))
```

```text
1 10
record(x=10, y=2)
```

### `VM.new`

```text
VM.new(source, ...) -> VM
VM.new(source=source, ...) -> VM
VM.new(entry_file=path, fs=workspace, ...) -> VM
```

`VM(...)` is syntactic sugar for `VM.new(...)`. Creates an independent Sericite execution environment. `source` and `entry_file` must be provided exactly one at a time:

- `source` is the source string; modules resolve from the workspace root.
- `entry_file` is the path of an entry file in the workspace and must be provided together with `fs`. The entry is read and compiled at creation, and modules resolve from the entry's directory.

Missing both sources, providing both, or a wrong type raises `type_error`. An entry file must explicitly go with a detached VFS; entry reading or compilation failure does not consume that VFS.

`fs` accepts a detached VFS (virtual file system): a plain-text workspace that is not yet attached to a VM and can be populated in advance. When no `fs` is provided, an empty VFS is created. When provided, a successful creation moves the detached workspace exclusively into the new VM and invalidates the old handle; see [VFS](10-vfs.md).

| Non-quota option | Default | Contract |
|---|---|---|
| `fs` | `None` | a detached VFS; on successful creation, the workspace moves exclusively into this VM |
| `addons` | `None` | a dict from strings to functions, granted through `__addon__` |
| `output_writer` | `None` | a function called after each VM `print()` |
| `buffer_output` | `True` | whether to retain stdout; must be strictly `bool` |

Unknown options, an invalid addon table, writer, or option type raise `type_error`. See [VM quotas](09-vm.md#limits) for quota options and tightening rules, and [VM](09-vm.md) for handle states and driving methods.

### `VFS.new`

```text
VFS.new() -> VFS
```

`VFS()` is syntactic sugar for `VFS.new()`. Creates an empty detached workspace. The root directory `/` always exists. The constructor takes no arguments. See [VFS](10-vfs.md) for handle ownership, transfer, and file methods.

### `schema.from_record`

```text
schema.from_record(record) -> schema
```

Returns the same schema object currently held by the record.

Accepts a positional argument or `record=` keyword and supports `*`/`**` argument expansion. A non-record argument or wrong argument count raises `type_error`.
