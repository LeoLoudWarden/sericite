# Operations, access, and assignment

This document defines operations, calls, member access, assignment, subscripting, and slicing. See [names and built-in symbols](02-symbols.md) for names and static symbols, [schemas, records, and contracts](04-contracts.md) for record/schema structure, and [value type interfaces](06-types.md) for methods on each value.

## Arithmetic

| Operation | Supported operands and result |
|---|---|
| `a + b` | numeric addition; concatenation of strings, lists, or tuples of the same type |
| `a - b` | numeric subtraction |
| `a * b` | numeric multiplication; repetition of a string, list, or tuple by an integer in either direction |
| `a / b` | numeric division, result is `float` |
| `a // b` | floor division |
| `a % b` | modulo |
| `a ** b` | power, right-associative |
| `-a` | numeric negation |
| `not a` | truthiness negation, result is `bool` |

`bool` is not an integer in arithmetic: `True + 1` raises `type_error`. Sequences of different types cannot be concatenated. Repetition by zero or a negative number produces an empty sequence of the same type. Concatenation, repetition, and slicing all create new sequences; new sequences from lists and tuples copy their elements only shallowly.

Two integers raised to a non-negative integer power yield an `int`; involving a `float` or using a negative integer exponent yields a `float`. Power binds before unary minus: `-2 ** 2` equals `-(2 ** 2)`. Non-integer floating-point powers use Sericite's own deterministic algorithm and do not promise last-digit agreement with platform libm.

Main errors:

- zero divisor or modulus: `zero_division`;
- zero to a negative power: `zero_division`;
- an operation that would produce complex numbers: `type_error`;
- floating-point power overflow: `conversion_error`;
- a type that does not support the operation: `type_error`;
- integer bit width or string/sequence size exceeded: `resource_exhausted`.

Binary `@`, bit shifts, bitwise operations, and unary `+` are not supported.

## Comparison and membership

`==`, `!=`, `<`, `<=`, `>`, `>=`, `in`, and `not in` are supported. `is`, `is not`, and chained comparisons are not.

- `==` and `!=` can compare across types; different types are usually `False` and `True` respectively.
- Containers and records are compared recursively by structure. Comparing a container with itself takes an identity fast path.
- NaN is not equal to itself, including NaN in record fields and container elements; the same container object is still equal to itself.
- Cyclic containers are compared by coinductive structure and do not expand through infinite recursion.
- Ordering comparisons are only supported between numbers or between strings; other combinations raise `type_error`.
- Membership on `list`, `tuple`, and `str` checks elements or substrings; membership on `dict` checks keys.
- Schemas are compared by field names and field contracts, ignoring field declaration order; records additionally require both the schema and the payload to be equal. A record is not equal to a dict even when the shape is the same.

```sericite
nan = float("nan")
print(nan == nan)

items = [nan]
print(items == items)
print([nan] == [nan])
print(items.count(nan))
print(nan in items)
```

```text
False
True
False
0
False
```

Element lookup does not use the identity fast path for the whole container; `count` and membership still compare each element structurally. See [structural equality and diagnostic labels](04-contracts.md#structural-equality-and-diagnostic-labels) for the complete record/schema rules.

## Truthiness, short-circuiting, and precedence

`None`, `False`, numeric zero, the empty string, the empty list, the empty tuple, and the empty dict are false; other values are true. A record is always true.

`not` returns a boolean. `and` and `or` short-circuit and return the operand that decided the result, without coercing to `bool`. A conditional expression is written `yes_value if condition else no_value` and executes only the selected branch.

Precedence from low to high:

1. `or`
2. `and`
3. `not`
4. comparison and membership
5. `+`, `-`
6. `*`, `/`, `//`, `%`
7. unary `-`
8. `**`
9. postfix calls `()`, dot `.`, and subscripts `[]`

Power allows a unary minus in the exponent position, for example `2 ** -2`. Use parentheses to make complex expressions clear.

## Calls and member access

Postfix calls, dots, and subscripts combine from left to right. A call evaluates its target and then its arguments from left to right; a subscript evaluates the container and then the index. An ordinary call target must be a function value, otherwise it raises `type_error`; a schema is not callable.

See [function definition and parameters](01-language.md#definition-and-parameters) for argument forms, expansion, and binding.

Dot access consistently means reading a public member by name:

- A record reads the original value of a real field. An ordinary `r.f()` calls that function value without implicitly passing `r`.
- A module reads an export; module attributes are read-only.
- List, tuple, dict, str, and VM/VFS values obtain function values bound to that object from closed native member descriptions; calls still operate on the original object.
- Other values without the corresponding public member raise `attribute_error`.

Only records allow field writes, subject to field contracts; module and native members are not writable. Generic `__getattr__` and arbitrary attribute interception are not supported.

Qualified built-in functions such as `int.new(...)`, `tuple.from_float(...)`, `dict.from_record(...)`, and `schema.from_record(...)` use complete registered qualified paths and are not ordinary dot member evaluation; see [qualified built-in functions](02-symbols.md#qualified-built-in-functions). The `keyword(...)` construction sugar is likewise equivalent to the corresponding `keyword.new(...)` and does not evaluate an ordinary call target. See [built-in functions](05-builtins.md) for function interfaces and [value type interfaces](06-types.md) for value methods.

## Assignment and destructuring

```sericite
name = value
first = second = value
items[0] = value
mapping["key"] = value
point.x = value
```

Chained assignment evaluates the right side only once. Multi-target forms do not allow mixing in subscript or attribute targets.

Fixed-length name destructuring supports lists, tuples, strings, and dicts; a dict is iterated over its keys. Destructuring can nest, but leaves can only be names:

```sericite
a, b = (1, 2)
x, (y, z) = [3, (4, 5)]
```

A length mismatch raises `value_error`, and a non-iterable value raises `type_error`. Starred destructuring, list targets, and subscript/attribute destructuring leaves are not supported.

An annotated assignment is written `name: Contract = value` and checks the contract at assignment time; see [contract grammar and checking](04-contracts.md#contract-grammar-and-checking). A bare statement-level annotation `name: Contract` is invalid; the field declaration in a `schema` body is the only exception.

Augmented assignment supports `+=`, `-=`, `*=`, `**=`, `/=`, `//=`, and `%=`. The target can be a name, a list/dict subscript, or a record field. The target address is evaluated once, then handled by the ordinary binary-operation and write rules. A list's `+=` and `*=` also create a new list rather than extending in place.

## Subscripting

Strings, lists, and tuples accept integer subscripts, including negative indexes; out of bounds raises `index_error`. Only lists support subscript writes. Dicts are read by key, a missing key raises `key_error`, and writes can add or replace keys.

The subscript position must be strictly `int`; `bool` is not accepted as a subscript integer. Records cannot be subscripted; access fields via dot.

## Slicing

Strings, lists, and tuples support read-only slicing:

```sericite
value[start:stop]
value[start:stop:step]
```

All three positions can be omitted; each position can only be `int` or `None`. The default step is 1, and the step cannot be zero. Negative indexes, out-of-bounds truncation, and negative steps follow Python's slicing rules; the result is always a new sequence. Slice assignment is invalid.
