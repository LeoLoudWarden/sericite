# Schemas, records, and contracts

This is the authoritative reference for schemas, records, contract checking, structural equality, and diagnostic labels. See [names and built-in symbols](02-symbols.md) for name roles, [operations, access, and assignment](03-operators.md) for dots and calls, and [built-in functions](05-builtins.md) for concrete conversion interfaces.

## Definition and construction

A schema is a structural value containing only field names and their contracts. Each execution of a `schema` statement creates a new schema value and binds it to the declared runtime name:

```sericite
schema Point:
    x: int
    y: int

schema Bag:
    content
```

The contract of `content` is `any`. A schema body may also be just `pass`, creating an empty schema with no fields. Schemas do not support inheritance, methods, or decorators.

There are two ways to create a record.

The first is to define an ordinary factory function alongside the schema with `via`, and then call the factory:

```sericite
schema Box via make_box:
    a: int
    b: int = 1

first = make_box(2)
second = make_box(a=2, b=3)
```

A `via` declaration creates both a schema and a factory, and the two names denote different values. Fields with defaults must follow all fields without defaults.

The second is to construct directly from a dict with `record(S, data)`, without defining a factory:

```sericite
schema Point:
    x: int
    y: int

point = record(Point, {"x": 1, "y": 2})
```

`record` requires the dict's key set to match the schema's field set exactly and checks every field against its contract. It does not apply factory defaults. Both approaches create records; a schema itself is not callable.

A field default in a declaration without `via` raises `syntax_error`, as does using the same name for the schema and factory.

A declaration with `via` performs these steps:

1. Create the schema.
2. Evaluate each default expression once, in field declaration order and in the declaration's lexical environment.
3. Create the factory and capture that schema.
4. After both values have been created successfully, bind the schema name and then the factory name.

Default expressions are evaluated before either name is bound. Calling the factory does not evaluate the defaults again.

A factory is an ordinary function value. Positional arguments bind in field declaration order, and keyword arguments bind by field name; the two forms can be combined. Calls support `*` and `**` expansion. Field names are used as the factory's keyword parameter names.

Missing arguments after applying defaults, extra arguments, unknown keywords, and repeated bindings raise `arity_error`. Expansion errors follow ordinary function calls. After binding, every field is checked against its contract; a failure raises `contract_error`.

Fields are read and written through `record.field`. The field set is fixed and cannot be added to or removed; a nonexistent field raises `attribute_error`, and a write that violates the field contract raises `contract_error`. Records cannot be iterated, subscripted, or used as dict keys.

## Contract grammar and checking

Available contracts:

- `any`: accepts any value, including `None`;
- `None`: accepts only the value `None`;
- `int`, `float`, `str`, `bool`, `list`, `dict`, `tuple`: accept the corresponding built-in value category;
- `function`: accepts only function values, including script functions, `via` factories, addons, and native/bound-native function values; records do not belong to `function`;
- `record`: accepts only record values without requiring their fields to be known in advance; schemas, dicts, and other values do not satisfy it;
- another schema name: forms a nested structural contract;
- `?T`: accepts `None` or a value satisfying `T`. `T` can be a built-in atom other than `any` or `None`, or a schema name, including `function` and `record`.

For example:

```sericite
schema A:
    i: int
    m: ?int

def f(x: int, y: ?bool):
    pass
```

The field `m` accepts `int` or `None`, and the parameter `y` accepts `bool` or `None`.

Only one nullable layer is allowed. Repeated or redundant forms such as `??int`, `?any`, and `?None` raise `syntax_error`, as do numeric annotations. `A | B` unions and recursive schemas are not supported.

`?T` only broadens the accepted values; it does not make a parameter or field optional. Function parameters follow the ordinary binding rules, and a `via` factory field can be omitted only through the existing trailing-default rule.

Omitting an annotation on a function parameter or return value performs no contract check, while omitting one on a schema field is equivalent to `any`. `None`, an omitted annotation, `any`, and Vacuum in a call-result channel are distinct concepts.

Every annotation position shares the same grammar and runtime checks:

| Position | Checked when | Responsibility position |
|---|---|---|
| `def f(x: Contract)` | at call time | argument |
| `def f(*args: Contract, **kwargs: Contract)` | at call time | collected tuple / dict |
| `def f(...) -> Contract` | at return time | return value |
| `field: Contract` in `schema S` | at record construction and field writes | field |
| `x: Contract = value` | at assignment time | annotated assignment |

A schema name in a contract is resolved and saved when the enclosing `def` or `schema` declaration executes. Rebinding that name later does not change the contract held by the already-created function or schema. A self-reference in a repeated declaration reads only the existing binding before the current commit and does not form a recursive schema.

The check is a width check: when the expected contract is a schema, the actual record must contain every expected field. Only the actual values of those same-named fields are checked; extra fields are allowed and do not participate. A dict is not implicitly converted into a record.

A return contract treats a bare return as `None` only for the check and preserves Vacuum afterward. Bare returns are therefore allowed by `-> None` and `-> ?int`, but rejected with `contract_error` by `-> int`; `return None` always produces a normal value. Ordinary calls still materialize Vacuum as `None`, while result-else and function iteration can observe it; see [Vacuum and result-else](01-language.md#vacuum-and-result-else).

Contracts inspect data at runtime, and nested schemas require their fields to be checked layer by layer, so annotations are not cost-free static markers. Sericite deliberately limits how contracts can be composed: a general `A | B` may hide several branches of structural validation behind one annotation, while a recursive schema may hide arbitrarily deep expansion, making the work difficult to see from the code. `?T` adds only a fixed `None` check rather than general branch matching, covering the common value-or-None case while leaving the checking rules for `T` unchanged. More complex validation should be written as explicit code.

## Structural equality and diagnostic labels

Schema equality looks only at field names and contracts, not declaration order; nullable markers and nested schema contracts also participate recursively. Records require both equal schemas and equal payloads. A record is not equal to a dict even when the shape is the same.

Declaration order still controls positional factory arguments and the output order of `dict.from_record`, so prefer keyword construction when passing values across definition sites.

`schema Point` binds the new schema to `Point` and lets the compiler use `Point` as a related diagnostic label wherever that name is lexically visible. An annotation receiver can also provide a local label under another name:

```sericite
schema Coord via make_coord:
    x: int

p = make_coord(1)
q: Coord = make_coord(2)
```

The receiving expression for `p` provides no label, so attribute errors use the anonymous structure. `q: Coord` is the name written by the receiver, so its related attribute errors use `Coord`. Contract checking itself never rewrites a record's schema.

Labels are used only in error text: they do not enter values or participate in equality or contract checks. Closures can continue to use lexically visible labels. Writes through global/import and similar bindings clear or propagate labels, and control flow falls back to the anonymous structure when it cannot determine a single label. Values do not carry defining-side labels across VMs; diagnostics for foreign code use structural descriptions or granted names.

## Conversion interfaces

- [`record.new(schema, data)`](05-builtins.md#recordnew): exact dict-to-record conversion, also available through the sugar form `record(schema, data)`;
- [`dict.from_record(record)`](05-builtins.md#dictfrom_record): shallow field-dict extraction;
- [`schema.from_record(record)`](05-builtins.md#schemafrom_record): retrieve the schema currently held by a record.
