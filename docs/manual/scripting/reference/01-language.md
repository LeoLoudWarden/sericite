# Language, functions, and modules

This document defines the values, control flow, functions, f-strings, modules, and addon entry of Sericite scripts. See [names and built-in symbols](02-symbols.md), [operations, access, and assignment](03-operators.md), [schemas, records, and contracts](04-contracts.md), and [built-in functions](05-builtins.md) with [value type interfaces](06-types.md) for the remaining reference details.

Sericite borrows part of Python's syntax but is not Python; language behavior not documented in this manual cannot therefore be assumed to be available.

## Values and literals

| Type | Literal or source | Mutability |
|---|---|---|
| `None` | `None` | Immutable |
| `bool` | `True`, `False` | Immutable |
| `int` | `0`, `42`, `-3` | Immutable |
| `float` | `1.0`, `.5`, `1e3` | Immutable |
| `str` | `"text"`, `'text'`, triple-quoted strings, f-strings | Immutable |
| `list` | `[]`, `[1, 2]`, list comprehensions | Mutable |
| `tuple` | `()`, `(1,)`, `1, 2` | Immutable |
| `dict` | `{}`, `{"key": value}`, dict comprehensions | Mutable |
| schema | executing a `schema` statement | structural contract value |
| record | calling a schema factory or `record(schema, data)` | field values mutable, field set fixed |
| module | `import` | read-only attributes |
| function | `def`, decorators, addons, bound methods | callable value |
| VM / VFS | `VM(...)` / `VFS()` | handles with a lifecycle |

A one-element tuple must write a trailing comma: `(1,)`. `(1)` is just a parenthesized integer. Tuple parentheses can be omitted in destructuring and in expressions such as `pair = 1, 2`.

Floats cannot be used directly as dict keys, and the same applies to tuples containing floats. To key by a float's binary representation, use [`tuple.from_float`](05-builtins.md#tuplefrom_float) to convert it into a hashable tuple of integers.

Dicts preserve insertion order.

Strings contain valid Unicode scalar values; there is no separate byte type. Lone surrogates and values above `U+10FFFF` raise `syntax_error` during compilation. `max_text_codepoints` limits the scalar count of one string; file content and output quotas use UTF-8 byte counts, see [VM limits](09-vm.md#limits).

String literals accept a fixed escape set: `\\`, `\'`, `\"`, `\a`, `\b`, `\f`, `\v`, `\n`, `\r`, `\t`, `\xHH`, `\uHHHH`, `\UHHHHHHHH`, and one to three octal digits. Unknown escapes and `\N{...}` raise `syntax_error`. Triple-quoted strings may span lines; raw CR, LF, and CRLF in source are normalized to LF.

## Control flow

Supported:

```sericite
if condition:
    pass
elif other_condition:
    pass
else:
    pass

while condition:
    break
else:
    pass

for item in iterable:
    continue
else:
    pass

for item by producer:
    pass
else:
    pass
```

- The `else` of `while`/`else` and `for`/`else` runs only when the loop did not exit via `break`.
- `for ... in ...` can iterate over `list`, `tuple`, `dict`, `str`, and the list returned by `range()`.
- Either `for` form accepts a name or fixed-length name destructuring as its target.
- Iterating a list uses a live view; modifications inside the loop affect later iteration. Iterating a dict uses a snapshot of its keys from the start.
- `pass` is the empty statement.
- A suite must begin on a new indented line; one-line suites such as `if x: pass` or `while True: pass` are not supported.
- `with`, `match`, `async`, `await`, `yield`, `lambda`, `assert`, `del`, and generator syntax are not supported.

See [truthiness, short-circuiting, and precedence](03-operators.md#truthiness-short-circuiting-and-precedence) for conditional expressions.

### `for ... by ...`: function iteration

`by` means that a function produces the elements one call at a time:

```sericite
def make_counter(n):
    current = 0

    def next_value():
        nonlocal current
        if current >= n:
            return
        current += 1
        return current

    return next_value

for value by make_counter(3):
    print(value)
else:
    print("done")
```

The output is `1`, `2`, `3`, and `done`, one per line. The rules are:

- The producer expression is evaluated once on loop entry and must produce a `function`; otherwise the loop raises `type_error`.
- Each iteration calls the producer with zero explicit arguments. Defaults and ordinary argument binding still apply.
- Every normal return value is an element, including `None`; Vacuum from a bare `return` means normal exhaustion.
- Ordinary errors propagate. They are not exhaustion and do not enter `for/else`.
- Normal exhaustion enters `for/else`; `break` skips `else`, and `continue` starts the next call directly.
- `by` is a contextual separator after a `for` target, not a globally reserved name. Comprehensions still support only `for ... in ...`.
- `range()` returns a complete list. For lazy production, define a closure that returns a producer function and use `by`.

### Comprehensions

List and dict comprehensions are supported:

```sericite
squares = [x * x for x in range(6) if x % 2]
pairs = [(x, y) for x in [1, 2] for y in [3, 4]]
reverse = {value: key for key, value in mapping.items()}
```

Each comprehension has its own scope: loop targets do not leak outside and do not overwrite outer bindings of the same name, but outer variables can be read. Multiple `for`s, multiple `if`s, and name destructuring are supported.

The outermost iterable expression is evaluated once in the outer scope; later iterable expressions, conditions, and result expressions are evaluated left to right in the comprehension scope. A dict comprehension evaluates the key before the value, and repeated keys keep the later-written value. Results are subject to list, tuple, and dict size and resource quotas.

Set comprehensions and generator expressions are invalid.

## Functions

### Definition and parameters

```sericite
def func(a, b=default, *args, **kwargs):
    return a
```

Parameters are composed in this order:

1. ordinary positional/keyword parameters;
2. an optional `*args`, collecting remaining positional arguments into a tuple;
3. an optional `**kwargs`, collecting extra keyword arguments into a dict.

Ordinary parameters may have defaults, and the default value is evaluated once at function definition. Positional-only parameters `/` and keyword-only parameters (named parameters after `*`) are not supported.

Calls support positional arguments, keyword arguments, `*iterable`, and `**mapping`:

```sericite
def collect(a, *args, **kwargs):
    return [a, args, kwargs]

print(collect(1, *[2, 3], x=4))
```

```text
[1, (2, 3), {'x': 4}]
```

`*` can expand a list, tuple, string, or dict; a dict expands its keys. `**` accepts only a dict, and all keys must be strings. Argument expressions are evaluated left to right in source order.

Error rules:

- duplicate parameter names, duplicate explicit keyword labels: `syntax_error`;
- missing arguments, extra arguments, unknown keywords, the same parameter bound twice: `arity_error`;
- wrong `*`/`**` expansion value type: `type_error`;
- parameter or return contract not satisfied: `contract_error`.

A bare `return` and falling off the end of a function produce Vacuum; `return None` produces the normal value `None`. An ordinary call materializes Vacuum as `None`, preserving ordinary result-handling code. Recursion is legal, and call-frame count is limited by `max_frames`.

### Vacuum and result-else

Vacuum means that a call completed normally without a result value. It is not a value and cannot be stored, compared, or passed across VMs. An ordinary call immediately materializes it as `None`; only result-else and function iteration can observe it explicitly.

```sericite
def no_result():
    return

def none_result():
    return None

print(no_result())            # None
print(none_result())          # None
print(no_result() else 42)    # 42
print(none_result() else 42)  # None

value = "keep"
value = no_result() else:
    print("no result")
print(value)                  # keep
```

The default-value form is `call() else fallback`. Its left side must syntactically be a call; the fallback can be any expression. The fallback is evaluated only after Vacuum. Any normal value, including `None`, stops further processing immediately.

A chain is processed left to right and associates to the right:

```sericite
value = first() else second() else third() else 42
```

Once a call returns a normal value, no later call or fallback runs. If the final call also produces Vacuum and there is no further result-else, the surrounding ordinary expression ultimately materializes it as `None`.

The control-flow form belongs to an ordinary simple assignment. Its suite runs only when the entire call chain produces Vacuum; the target keeps its previous value or remains unbound. A normal value commits the assignment once and skips the suite. The target can use the names, fixed-length destructuring, subscripts, and record fields supported by simple assignment. The address portion of a subscript or field target is still evaluated once before the call chain, but only the normal-value path writes. Chained and annotated assignments do not provide this `else:` suite.

Result-else has the same low precedence as a conditional expression, and its right side is parsed recursively as a complete expression. Thus the fallback in `f() else a if condition else b` is the entire conditional expression. Parentheses can clarify complex combinations.

Errors and suspension are orthogonal to Vacuum: a call error propagates and skips the fallback/suite, while resumption continues at the same point in the call chain. A return contract treats a bare return as `None` only for the check and preserves Vacuum afterward. Bare returns are therefore allowed by `-> None` and `-> ?int`, but rejected with `contract_error` by `-> int`; `return None` always produces a normal value. Ordinary calls still materialize Vacuum as `None`, while result-else and function iteration can still observe it.

In `return f()`, the inner `f()` is an ordinary call and is materialized as `None` first; Vacuum is not implicitly forwarded to the outer call. To forward it explicitly, receive the result through result-else, use a bare `return` in the Vacuum suite, and return the received value on the normal path.

`dict.get` with no default produces Vacuum when the key is missing. `print`, `list.append`, and similar operations still return the normal value `None`, as do Python addons returning `None`.

### Lexical scope and closures

Module-level bindings belong to the defining module. Without a `global` or `nonlocal` declaration in a function, any name assigned anywhere in that function is local throughout the function; an unbound local does not fall back to a module variable of the same name.

Nested functions capture the enclosing function's local variables by reference and read the latest binding at call time. Closures produced by the same outer call share a capture cell, and environments of different calls are independent. `for` does not create a new binding per iteration; use default parameters when you need a snapshot at definition time.

```sericite
count = 0

def increment():
    global count
    count += 1


def make_counter():
    count = 0
    def next_value():
        nonlocal count
        count += 1
        return count
    return next_value
```

- `global name` reads and writes the current defining module's module-level binding.
- `nonlocal name` binds the nearest enclosing function variable and can pass through intermediate functions that do not bind the name.
- A module-level `global` is legal; a module-level `nonlocal` or a `nonlocal` with no enclosing binding raises `syntax_error`.
- A declaration that coincides with a parameter, another declaration of the same name, or a conflicting lexical use is rejected at compile time.

Ordinary assignment, augmented assignment, destructuring, loops, imports, function definitions, and exception bindings all obey these declarations.

### Decorators

```sericite
@decorator
def func():
    pass
```

This is equivalent to defining the function first, then executing `func = decorator(func)`. Decorator expressions are evaluated top to bottom, and stacked decorators are applied bottom to top. The decorator result rebinds the function name, so it should be a callable value for the function to remain callable.

## F-strings and formatting

Ordinary interpolation, multiple fragments, multiple lines, nested f-strings, escaped braces, debug forms, and dynamic format specifiers are supported:

```sericite
name = "world"
value = 12.345
print(f"hello {name}")
print(f"{value:.2f}")
print(f"{value=}")
print(f"{value:{width}.{precision}f}")
```

The last two examples require `width` and `precision` to be defined. `{expr=}` outputs the expression text, an equals sign, and the value's `repr`.

Conversion specifiers:

| Form | Meaning |
|---|---|
| `{value}` | default string rendering |
| `{value!s}` | converted through `str()` semantics first |
| `{value!r}` | rendered through safe `repr` first |
| `{value!a}` | like `!r`, and recursively escapes non-ASCII characters |

Conversion runs before the format specifier. With a non-empty format specifier and no explicit conversion, only `str`, `int`, and `float` are accepted.

The format specifier is, in order:

```text
[[fill]align][sign][z][#][0][width][grouping][.precision][type]
```

- Alignment: `<`, `>`, `^`, `=`; `=` applies only to numbers.
- Sign: `+` explicitly writes `+` for nonnegative values, a space writes a space for nonnegative values, and `-` writes a sign only for negative values, which is the default behavior. Negative values always write `-`. `z` controls floating-point negative zero; `#` is the alternate form.
- Grouping: decimal integers and the integer parts of floats accept both `,` and `_`, grouped in threes from the right; `b`, `o`, `x`, and `X` integers accept `_`, grouped in fours.
- String types: empty or `s`, which can use width and precision truncation but not number-only options.
- Integer types: empty, `b`, `c`, `d`, `o`, `x`, `X`; integers using these integer forms cannot have a precision. Integers can also use float types.
- Float types: empty, `e`, `E`, `f`, `F`, `g`, `G`, `%`.

`width` is a minimum. Numeric zeroes produced by the `0` format flag belong to the integer digit sequence and are grouped from the right together with the original digits. Ordinary fill does not participate in grouping, including nonzero `=` fill. Required separators can make the result slightly longer than `width`:

```text
{1234:08,}          -> 0,001,234
{0:05,}             -> 0,000
{1234.5:012,.2f}    -> 0,001,234.50
{1234.5:012_.2f}    -> 0_001_234.50
```

Float presentation types follow these rules:

- An empty type without a precision uses the shortest round-trip representation. With a precision, its significant digits, fixed/scientific switching, trailing-zero removal, and `#` rules are the same as `g` (`G` only uppercases letters). Thus `{1.5:.0}` and `{1.5:.0g}` both produce `2`.
- `#` forces a decimal point and preserves the zeroes required by the selected style, including for shortest representations without a precision. An existing decimal point is not duplicated; `nan` and `inf` do not gain one. For example, `{1e100:#}` produces `1.e+100`, and `{1e-7:#}` produces `1.e-07`.
- `%` applies decimal `scale + 2` to the exact original `int` or `float` value, rounds once at the requested precision, and appends `%`. It does not multiply binary64 by 100 first, so a finite float cannot become `inf` through an intermediate formatting multiplication. For example, `{0.005:.0%}` produces `1%`; `z` handles negative zero after rounding and preserves an explicit `+` or space when removing the negative sign.
- Scientific exponents have at least two digits, with no three-digit maximum. Arbitrary-precision integers are rounded directly in decimal without passing through binary64; for example, `{10 ** 1000:.2e}` produces `1.00e+1000`.

Error kinds follow these boundaries:

- Malformed specifiers and invalid option combinations raise `conversion_error`. This includes number-only options or non-string presentation types on strings (such as `f"{'x':d}"`), and precision combined with an integer presentation.
- A non-empty specifier applied directly to an unsupported value type, or a presentation type unsupported by the given `int` or `float`, raises `type_error`. Examples include `f"{[1]:>3}"`, `f"{1:q}"`, and `f"{1.5:d}"`.
- A result over the limit raises `resource_exhausted`.

## Modules and packages

### Module resolution

| Module name | File form | Package form |
|---|---|---|
| `util` | `/util.sericite` | `/util/__init__.sericite` |
| `lib.math` | `/lib/math.sericite` | `/lib/math/__init__.sericite` |

Every intermediate directory must be a package containing `__init__.sericite`; namespace packages are not supported. The same module name existing as both file and package, a parent that is not a package, a missing module, or a missing named export all raise `import_error`.

`VM(source=...)` resolves modules from the workspace root. `VM(entry_file=...)` resolves modules from the entry file's directory, and the module root is retained for the session. The module root only affects imports; it does not change the root of file functions. File paths are always based on the whole workspace root.

### Import forms and bindings

```sericite
import util
import util as u
import lib.math
import lib.math as math
from util import answer
from util import answer as value
from lib.math import double
```

- `import util` binds the module object.
- `import lib.math` binds the top-level package `lib`, and after success mounts `math` onto the package's attribute.
- `import lib.math as math` binds the target module directly.
- `from util import answer` binds only the specified export.
- `from pkg import child` first reads the package's existing export; if absent, it tries to load the submodule `pkg.child`.
- Modules support [dot reads](03-operators.md#calls-and-member-access) but not attribute writes.
- Wildcard imports are not supported.

Relative imports are based on the package of the currently defining module: `.` means the current package and `..` means the parent package.

```sericite
from . import util
from .util import answer
from ..util import answer
```

An entry module outside a package cannot use relative imports, and going above the top-level package raises `import_error`.

### Execution, caching, and failure

Import happens when execution actually reaches the statement and can appear inside functions, conditionals, and `try`. Bindings follow ordinary lexical scope. Each module has an independent global namespace; a module function's global names are always read from its own defining module.

Within the same VM, a successfully executed canonical module name enters the cache, and a repeated import returns the same module object. Modifying a file does not reload the cache; transferring the VFS does not carry the module cache.

Direct or indirect circular imports raise `import_error`. A failed import does not cache the failure, so it can be retried after a fix, but output and file side effects before the failure are not rolled back. A module's own syntax, runtime, and resource errors keep their original kind.

## `__addon__`: the capability entry point

Every VM has the preloaded built-in module `__addon__`, which can only be imported in the following forms:

```sericite
from __addon__ import name
from __addon__ import name as local_name
from __addon__ import first, second as alias
```

This module corresponds to no VFS file and cannot be overridden by a same-named file in the workspace. Every source module must import it itself; an import does not enter another module's global namespace. Import names and aliases follow ordinary lexical scope, and a successful import persists in the module scope reused by later `exec()`.

Only absolute `from __addon__ import ...` is allowed. The following forms are invalid: `import __addon__`, `import __addon__.http`, relative imports, importing `__addon__` from a package, wildcard imports, and double-underscore export names.

A missing export is an ordinary `import_error`. An addon's own call contract is defined by its provider; data-boundary violations use `addon_error`. For creating VMs and re-granting addons, see [VM](09-vm.md#addon-granting).
