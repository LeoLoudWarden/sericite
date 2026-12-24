# Value type interfaces

This document lists the constructors, associated built-ins, and all public value methods of `list`, `tuple`, `dict`, and `str`, plus the associated built-in for `schema`. The value method set is closed; unlisted attributes raise `attribute_error`. Indexing, slicing, iteration, and operations are in [language and modules](01-language.md).

Value methods take arguments positionally. A `None` in a signature means that position can be omitted or passed `None` explicitly.

Value methods can be passed as bound method values and still operate on the original object when called. Associated built-ins such as `tuple.from_float`, `dict.from_record`, and `schema.from_record` instead use registered qualified call paths; these paths are not attributes read from runtime values.

## `list`

```text
list() -> list
list(value) -> list
```

Accepts `list`, `tuple`, `str`, or `dict`. `list`/`tuple` build from elements, `str` builds from characters, and `dict` builds from keys; elements are not recursively copied. Other types raise `type_error`. `list()` returns an empty list.

### `list.append`

```text
list.append(value) -> None
```

Appends a value in place to the end of the list. Raises `resource_exhausted` when the list reaches `max_sequence_length`.

### `list.pop`

```text
list.pop() -> any
list.pop(index) -> any
```

Removes and returns the element at the specified position; `index=-1` by default. Negative indexes are supported. `index` must be strictly `int`; an empty list or out-of-bounds index raises `index_error`, and a type error raises `type_error`.

### `list.count`

```text
list.count(value) -> int
```

Returns the number of elements structurally equal to `value`, without modifying the list.

### `list.index`

```text
list.index(value, start=None, stop=None) -> int
```

Returns the position of the first element structurally equal to `value` within the search interval. Boundary rules are the same as slicing, supporting negative indexes and out-of-bounds truncation. Not found raises `value_error`; wrong boundary types raise `type_error`.

## `tuple`

```text
tuple() -> tuple
tuple(value) -> tuple
```

Tuples are not writable. Input and ordering rules are the same as `list`.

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

Decomposition preserves the NaN sign and payload presented at the call without normalizing the input again. NaNs produced by text construction and numeric operations, including unary `-`, are normalized to `(0, 2047, 2251799813685248)`; `float(n)` preserves the input bit pattern when `n` is already a float.

This conversion does not change ordinary float `==`. For example, `0.0 == -0.0`, while their decomposed tuples differ.

The argument must be strictly float. Other types and wrong argument counts raise `type_error`.

```sericite
print(tuple.from_float(0.0))
print(tuple.from_float(-0.0))
print(tuple.from_float(1.0))
print(tuple.from_float(float("inf")))
print(tuple.from_float(float("nan")))
```

```text
(0, 0, 0)
(1, 0, 0)
(0, 1023, 0)
(0, 2047, 0)
(0, 2047, 2251799813685248)
```

### `tuple.count`

```text
tuple.count(value) -> int
```

Returns the number of elements structurally equal to `value`.

### `tuple.index`

```text
tuple.index(value, start=None, stop=None) -> int
```

Returns the position of the first matching element within the search interval. The rules are the same as [`list.index`](#listindex); not found raises `value_error`.

## `dict`

```text
dict() -> dict
dict(value) -> dict
dict(**entries) -> dict
dict(value, **entries) -> dict
```

`value` must be one of the following:

- another dict;
- a list or tuple of two-element lists/tuples. A key-value pair whose length is not 2 raises `value_error`.

Otherwise `type_error` is raised.

Dict copying and key-value pair construction are both shallow copies.

Dict methods follow the dict key whitelist and insertion order; see [values and literals](01-language.md#values-and-literals).

### `dict.from_record`

```text
dict.from_record(record) -> dict
```

Returns a new dict containing the record's field names and values in schema declaration order. This is a shallow copy: modifying the returned dict does not change the record's field bindings, while nested mutable values remain shared.

Accepts a positional argument or `record=` keyword and supports `*`/`**` argument expansion. A non-record argument or wrong argument count raises `type_error`.

### `dict.keys`

```text
dict.keys() -> list
```

Returns a new list of keys in insertion order. Modifying the dict afterward does not change that list.

### `dict.values`

```text
dict.values() -> list
```

Returns a new list of values in insertion order. The list container is independent; the elements themselves are not copied.

### `dict.items`

```text
dict.items() -> list
```

Returns a new list of `(key, value)` two-tuples in insertion order. Modifying the dict afterward does not change the returned list and tuples.

### `dict.get`

```text
dict.get(key) -> any | None
dict.get(key, default) -> any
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
dict.pop(key) -> any
dict.pop(key, default) -> any
```

Removes and returns the corresponding value when the key exists. When the key does not exist, returns `default` without modifying the dict if it is given, otherwise raises `key_error`. An illegal key type raises `type_error`.

## `schema`

### `schema.from_record`

```text
schema.from_record(record) -> schema
```

Returns the same schema object currently held by the record. It does not infer contracts from field values, copy the schema, attach a declaration name, or associate a factory with the result.

Accepts a positional argument or `record=` keyword and supports `*`/`**` argument expansion. A non-record argument or wrong argument count raises `type_error`.

## `str`

All string methods return new values and do not modify the original string.

### `str.strip` / `str.lstrip` / `str.rstrip`

```text
str.strip(chars=None) -> str
str.lstrip(chars=None) -> str
str.rstrip(chars=None) -> str
```

Remove characters from both ends, the left end, or the right end respectively. When `chars` is omitted or `None`, whitespace is removed; when a string is provided, any character listed in it is removed, rather than matching the whole prefix or suffix. A wrong `chars` type raises `type_error`.

### `str.split`

```text
str.split(sep=None, maxsplit=-1) -> list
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
str.splitlines(keepends=False) -> list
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
str.find(sub, start=None, end=None) -> int
```

Returns the position of the first occurrence of substring `sub` within the specified interval, or `-1` when absent. Boundaries follow the slice normalization rules. `sub` must be a string and the boundaries must be integers or `None`, otherwise `type_error` is raised.

### `str.replace`

```text
str.replace(old, new, count=-1) -> str
```

Replaces non-overlapping `old` substrings. A negative `count` means no limit, zero means no replacement, and a positive value limits the maximum number of replacements.

`old` and `new` must be strings and `count` must be a strict integer, otherwise `type_error` is raised. An empty `old` inserts `new` between characters and at both ends, following Python semantics.

### `str.partition`

```text
str.partition(sep) -> tuple
```

Splits at the first non-empty separator into a `(before, sep, after)` three-tuple. When not found, returns `(original string, "", "")`. An empty or non-string separator raises `type_error`.

### `str.rpartition`

```text
str.rpartition(sep) -> tuple
```

Splits at the last non-empty separator into `(before, sep, after)`. When not found, returns `("", "", original string)`. Parameter errors are the same as `partition`.
