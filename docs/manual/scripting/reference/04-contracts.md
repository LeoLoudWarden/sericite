# Schemas, records, and contracts

This is the authoritative reference for schemas, records, contract checking, structural equality, and diagnostic labels. See [names and built-in symbols](02-symbols.md) for name roles, [operations, access, and assignment](03-operators.md) for dots and calls, and [value type interfaces](06-types.md) for concrete conversion interfaces.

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

Only one nullable layer is allowed. Repeated or redundant forms such as `??int`, `?any`, and `?None` raise `syntax_error`, as do numeric annotations. There are no `|` unions, arbitrary predicates, or recursive schemas.

`?T` does not provide a factory default; a field can be omitted only through the existing trailing-default rule of a `via` factory.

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

## Validation cost and explicit boundaries

Contracts are explicit, restricted runtime validators with real accounting, not theorem provers or general-purpose computation. Nested validation expands the data actually required and incurs corresponding costs. Parameters, return values, fields, and annotated assignments each perform their own checks.

Passing once is not a permanent static guarantee. Later writes to a record still obey the field contracts of its original schema. Arbitrarily deep or complex business validation belongs in ordinary functions, where loops, branches, and costs are explicit in code.

Sericite doesn't provide branch matching for a general `A | B`. `?T` covers only the common None-or-T case: its extra None branch has constant cost, while `T` itself can still incur nested checking costs.

This function explicitly checks the current node on each iteration and uses `max_nodes` to bound the work. Even a cyclic record chain returns `False` normally at the limit:

```sericite
schema Node via make_node:
    value: int
    next: ?record

def validate_chain(node, max_nodes):
    current = node
    count = 0
    while current != None:
        if count >= max_nodes:
            return False
        checked: Node = current
        current = checked.next
        count += 1
    return True
```

`next: ?record` requires only that the next item is a record or `None`; it does not claim that the whole linked list satisfies `Node`.

`checked: Node = current` checks the current node's `value: int` and `next: ?record`. The loop explicitly decides whether to inspect the next item, so chain depth and validation cost are not hidden inside contract syntax.

## Conversion interfaces

- [`record(schema, data)`](06-types.md#record): exact dict-to-record conversion;
- [`dict.from_record(record)`](06-types.md#dictfrom_record): shallow field-dict extraction;
- [`schema.from_record(record)`](06-types.md#schemafrom_record): retrieve the schema currently held by a record.
