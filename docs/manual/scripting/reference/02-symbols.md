# Names and built-in symbols

This document distinguishes ordinary runtime bindings, syntax keywords, type keywords, constants, built-in reserved names, and contextual connectors. One spelling can have several restricted roles, but a shared spelling implies neither a Python-style type object nor a function value in its own right.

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

### Type keywords

```text
bool int float str list tuple dict record VM VFS
```

Type keywords cannot be rebound or directly overridden by imports. They are neither type objects nor function values. `bool`, `int`, `float`, `str`, `list`, `tuple`, `dict`, and `record` can be used in contract annotations; every type keyword supports `.new` construction and can form other registered qualified built-in function paths.

`keyword(...)` is syntactic sugar for `keyword.new(...)`. For example, `int("42")` is equivalent to `int.new("42")`, `record(Point, data)` is equivalent to `record.new(Point, data)`, and `VM(source)` is equivalent to `VM.new(source)`. The sugar does not make the type keyword itself a callable value.

When a passable function value is needed, write an ordinary function explicitly:

```sericite
def to_int(value):
    return int.new(value)
```

Here `to_int` is an ordinary function value, while `int` still acts only in the prescribed syntactic positions.

### Global built-in reserved names

The following global built-in function names cannot be rebound or directly overridden by imports:

| Group | Names |
|---|---|
| General | `input`, `print`, `len`, `repr`, `type`, `range` |
| Files and directories | `read_file`, `write_file`, `delete_file`, `rename_file`, `copy_file`, `make_dir`, `delete_dir`, `rename_dir`, `copy_dir`, `list_dir`, `path_exists` |

Global built-in functions occupy the global names listed above. They can only be called through the prescribed direct forms and cannot be saved into ordinary variables for indirect calls. See [built-in functions](05-builtins.md#global-built-in-functions) for the concrete interfaces.

`any` and `function` are also reserved names that cannot be rebound. They have contract roles only in annotation positions; `function` has no direct-call form.

## Restricted roles of one spelling

- `None` is both a constant value and the contract accepting only that value.
- `record` is both the contract accepting any record and the keyword used by `record.new(...)` and its sugar form `record(...)`.
- `function` is only a contract, with no corresponding built-in function value.
- `schema` is a declaration keyword and a qualifier for qualified built-in functions; an ordinary variable can hold the value produced by a `schema` declaration.
- Ordinary bindings such as `Point` have no fixed role; their actual values are determined by the program.

## Qualified built-in functions

Qualified built-in functions occupy no global names and can only be called directly through complete registered paths, such as `int.new(...)`, `tuple.from_float(...)`, `dict.from_record(...)`, and `schema.from_record(...)`. The qualifier is a registered keyword and need not denote a type; other keywords can register their own qualified built-in functions in the future.

These paths do not evaluate the left operand and then perform an ordinary dot member read. A path is not a value and cannot be extracted for an indirect call. See [calls and member access](03-operators.md#calls-and-member-access) for the difference from ordinary dot access, and [built-in functions](05-builtins.md#qualified-built-in-functions) for the concrete interfaces.

## `__addon__`

`__addon__` is only the prescribed absolute-import entry, not an ordinary value or an overridable workspace module. See [`__addon__`](01-language.md#__addon__-the-capability-entry-point) for its import forms and granting rules.
