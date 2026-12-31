# Value type interfaces

This document groups every public value method by value category: `str`, `list`, `tuple`, and `dict`. See [built-in functions](05-builtins.md) for constructors, qualified built-ins, and other built-in functions, [names and built-in symbols](02-symbols.md) for name roles, [operations, access, and assignment](03-operators.md) for dots and calls, and [schemas, records, and contracts](04-contracts.md) for record/schema structure and contracts. See [VM](09-vm.md) and [VFS](10-vfs.md) for those respective interfaces.

The value method set is closed, and unlisted attributes raise `attribute_error`. Indexing, slicing, iteration, and operations are covered by [operations, access, and assignment](03-operators.md).

Value methods take arguments positionally. A `None` in a signature means that position can be omitted or passed `None` explicitly. Method titles identify interfaces as `value category.member`; `text`, `items`, and `mapping` in signatures are placeholders for the actual receiver. Value methods can be passed as bound method values and still operate on the original object when called.

## `str`

All string methods return new values and do not modify the original string.

### `str.strip` / `str.lstrip` / `str.rstrip`

```text
text.strip(chars=None) -> str
text.lstrip(chars=None) -> str
text.rstrip(chars=None) -> str
```

Remove characters from both ends, the left end, or the right end respectively. When `chars` is omitted or `None`, whitespace is removed; when a string is provided, any character listed in it is removed, rather than matching the whole prefix or suffix. A wrong `chars` type raises `type_error`.

### `str.split`

```text
text.split(sep=None, maxsplit=-1) -> list
```

Splits the string into a list.

- `sep=None`: splits on runs of whitespace, ignoring leading and trailing whitespace.
- `sep` a non-empty string: splits on that separator, keeping empty fields.
- `maxsplit < 0`: no limit on the number of splits.
- `maxsplit >= 0`: splits at most that many times, with the remaining text in the last item.

An empty separator, a wrong `sep` type, or a non-strict-integer `maxsplit` all raise `type_error`.

```sericite
print("  a  b ".split())
print("a,,b".split(","))
print("a,b,c".split(",", 1))
```

```text
['a', 'b']
['a', '', 'b']
['a', 'b,c']
```

### `str.splitlines`

```text
text.splitlines(keepends=False) -> list
```

Splits on universal newline boundaries. `keepends` must be strictly `bool`; when `True`, the trailing newline characters are kept. A trailing newline does not produce an extra empty string. A type error raises `type_error`.

### `str.join`

```text
separator.join(values) -> str
```

Joins the strings in `values` with the calling string `separator` as the separator. `values` can be a string, list, tuple, or dict; a dict is iterated over its keys.

All elements must be strictly `str`, otherwise `type_error` is raised. An empty iterable returns an empty string, and a one-element result contains no separator.

### `str.find`

```text
text.find(sub, start=None, end=None) -> int
```

Returns the position of the first occurrence of substring `sub` within the specified interval, or `-1` when absent. Boundaries follow the slice normalization rules. `sub` must be a string and the boundaries must be integers or `None`, otherwise `type_error` is raised.

### `str.replace`

```text
text.replace(old, new, count=-1) -> str
```

Replaces non-overlapping `old` substrings. A negative `count` means no limit, zero means no replacement, and a positive value limits the maximum number of replacements.

`old` and `new` must be strings and `count` must be a strict integer, otherwise `type_error` is raised. An empty `old` inserts `new` between characters and at both ends, following Python semantics.

### `str.partition`

```text
text.partition(sep) -> tuple
```

Splits at the first non-empty separator into `(before, sep, after)` three-tuple. When not found, returns `(original string, "", "")`. An empty or non-string separator raises `type_error`.

### `str.rpartition`

```text
text.rpartition(sep) -> tuple
```

Splits at the last non-empty separator into `(before, sep, after)`. When not found, returns `("", "", original string)`. Parameter errors are the same as `partition`.

## `list`

### `list.append`

```text
items.append(value) -> None
```

Appends a value in place to the end of the list. Raises `resource_exhausted` when the list reaches `max_sequence_length`.

### `list.pop`

```text
items.pop() -> any
items.pop(index) -> any
```

Removes and returns the element at the specified position; `index=-1` by default. Negative indexes are supported. `index` must be strictly `int`; an empty list or out-of-bounds index raises `index_error`, and a type error raises `type_error`.

### `list.count`

```text
items.count(value) -> int
```

Returns the number of elements structurally equal to `value`, without modifying the list.

### `list.index`

```text
items.index(value, start=None, stop=None) -> int
```

Returns the position of the first element structurally equal to `value` within the search interval. Boundary rules are the same as slicing, supporting negative indexes and out-of-bounds truncation. Not found raises `value_error`; wrong boundary types raise `type_error`.

## `tuple`

Tuples are not writable.
### `tuple.count`

```text
items.count(value) -> int
```

Returns the number of elements structurally equal to `value`.

### `tuple.index`

```text
items.index(value, start=None, stop=None) -> int
```

Returns the position of the first matching element within the search interval. The rules are the same as [`list.index`](#listindex); not found raises `value_error`.

## `dict`

Dict methods follow the dict key whitelist and insertion order; see [values and literals](01-language.md#values-and-literals).

### `dict.keys`

```text
mapping.keys() -> list
```

Returns a new list of keys in insertion order. Modifying the dict afterward does not change that list.

### `dict.values`

```text
mapping.values() -> list
```

Returns a new list of values in insertion order. The list container is independent; the elements themselves are not copied.

### `dict.items`

```text
mapping.items() -> list
```

Returns a new list of `(key, value)` two-tuples in insertion order. Modifying the dict afterward does not change the returned list and tuples.

### `dict.get`

```text
mapping.get(key) -> any
mapping.get(key, default) -> any
```

Returns the corresponding value when the key exists, or the supplied `default` when it does not. A miss with no default internally produces Vacuum. An ordinary call still materializes it as `None`, while [result-else](01-language.md#vacuum-and-result-else) distinguishes the miss from a present key whose value is `None`. The dict is not modified. An illegal key type raises `type_error`.

| Call situation | Result at call completion |
|---|---|
| Hit, with a stored value of `None` | Normal value `None` |
| Miss, with no default | Vacuum |
| Miss, with a non-`None` default | Normal value `default` |
| Miss, with an explicit `None` default | Normal value `None` |

```sericite
value = data.get(key) else:
    print("missing")
```

### `dict.pop`

```text
mapping.pop(key) -> any
mapping.pop(key, default) -> any
```

Removes and returns the corresponding value when the key exists. When the key does not exist, returns `default` without modifying the dict if it is given, otherwise raises `key_error`. An illegal key type raises `type_error`.
