# Names and built-in symbols

This document distinguishes ordinary runtime bindings, syntax keywords, constants, static built-in symbols, and contextual connectors. One spelling can have several restricted roles, but a shared spelling implies neither a Python-style type object nor a function value in its own right.

## Identifiers and ordinary bindings

Identifiers use the Unicode 16.0.0 XID_Start/XID_Continue rules, allow a leading underscore, and are compared by original code points without NFKC or other implicit normalization. Names and attributes starting with double underscores are unavailable; the dedicated module name `__addon__` may appear only in the prescribed import syntax.

Ordinary variables, parameters, functions, schemas, module bindings, and fields share these identifier rules. An ordinary binding can hold a value unrelated to its name: `Point`, for example, can hold a schema value without becoming a built-in type or a fixed category.

## Keywords, constants, and built-in reserved names

### Syntax keywords and contextual names

The current syntax keywords are:

```text
not and or in
if elif else while for break continue
def return global nonlocal class schema pass
try except finally raise as import from
```

`class` is not valid declaration syntax; using it produces a syntax diagnostic that points to `schema`. `via` connects a factory in a schema declaration, and `by` separates a function producer after a `for` target. They are contextual names, not global built-in values.

The constants are `None`, `True`, and `False`. Constants cannot be rebound.

### Built-in reserved names

In addition to the constants above, the following built-in reserved names cannot be rebound or directly overridden by imports:

| Group | Names |
|---|---|
| Contract-only | `any`, `function` |
| General direct calls | `input`, `print`, `len`, `repr`, `range` |
| Scalars and containers | `int`, `float`, `str`, `bool`, `list`, `tuple`, `dict` |
| Records / handles | `record`, `VM`, `VFS` |
| Files and directories | `read_file`, `write_file`, `delete_file`, `rename_file`, `copy_file`, `make_dir`, `delete_dir`, `rename_dir`, `copy_dir`, `list_dir`, `path_exists` |

`any` and `function` have contract roles only in annotation positions; `function` has no direct-call form.

Names such as `int`, `list`, and `dict` are built-in reserved names and static built-in symbols, not type objects or function values. `int()` is a direct built-in call form recognized by the language; it does not make `int` itself a `function`. Built-in symbols cannot be saved into ordinary variables for indirect calls. When a passable function value is needed, write an ordinary function explicitly:

```sericite
def to_int(value):
    return int(value)
```

Here `to_int` is an ordinary function value, while `int` still acts only in the direct-call position.

## Restricted roles of one spelling

- `None` is both a constant value and the contract accepting only that value.
- `record` is both the direct conversion call `record(schema, data)` and the contract accepting any record.
- `function` is only a contract, with no corresponding built-in function value.
- `schema` is a declaration keyword and a qualifier for qualified built-in calls; an ordinary variable can hold the value produced by a `schema` declaration.
- Ordinary bindings such as `Point` have no fixed role; their actual values are determined by the program.

See [value type interfaces](06-types.md) for the interfaces and exact call rules.

## Qualified built-in calls

`tuple.from_float(...)`, `dict.from_record(...)`, and `schema.from_record(...)` are complete, registered qualified built-in calls. They do not evaluate the left operand and then perform an ordinary dot member read. A path is not a value and cannot be extracted for an indirect call.

See [calls and member access](03-operators.md#calls-and-member-access) for the difference from ordinary dot access, and [value type interfaces](06-types.md) for the concrete interfaces.

## `__addon__`

`__addon__` is only the prescribed absolute-import entry, not an ordinary value or an overridable workspace module. See [`__addon__`](01-language.md#__addon__-the-capability-entry-point) for its import forms and granting rules.
