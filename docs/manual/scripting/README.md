# Scripting Manual

This section collects the Sericite scripting manual, including task-organized guides and a reference organized by query object.

When learning the language for the first time, start with the [scripting guide](guides/01-quick-start.md). The guides organize examples and explanations by task; the reference organizes precise contracts by query object. The two do not replace each other.

## Guides

| Page | Contents |
|---|---|
| [Quick start](guides/01-quick-start.md) | Basic types, operations, assignment, functions, closures, decorators |
| [Modules and capability extension](guides/02-modules.md) | Module and relative imports, the capability-extension entry `__addon__` |
| [Custom record objects](guides/03-record.md) | Records and schemas, contracts and annotations, width checks, structural equality |
| [Error handling](guides/04-errors.md) | Catching and raising, error records, static filters |
| [File system](guides/05-files.md) | File and directory operations, path resolution, implicit and explicit directories |
| [Isolated execution spaces](guides/06-vm.md) | Run source as an independent program, provide files, grant capabilities, and control execution |
| [Safety notes](guides/07-vm-safety.md) | Environment isolation, execution limits, common bad habits |

## Reference

| Page | Contents |
|---|---|
| [Language, functions, and modules](reference/01-language.md) | Values, control flow, functions, Vacuum, f-strings, modules, `__addon__` |
| [Names and built-in symbols](reference/02-symbols.md) | Identifiers, keywords, constants, static built-in symbols, and qualified calls |
| [Operations, access, and assignment](reference/03-operators.md) | Operations, calls, dots, assignment, subscripts, slicing, and precedence |
| [Schemas, records, and contracts](reference/04-contracts.md) | Definition, construction, contracts, structural equality, diagnostic labels, and validation cost |
| [General built-ins](reference/05-builtins.md) | `input`, `print`, `len`, `repr`, `range` |
| [Value type interfaces](reference/06-types.md) | Constructors, qualified associated built-ins, and public value methods for each value category |
| [Files and directories](reference/07-files.md) | Common path and directory rules, the 11 file and directory interfaces |
| [Errors and exceptions](reference/08-errors.md) | Catching and raising, exception records, all error kinds, the fixed filter groups |
| [VM](reference/09-vm.md) | VM construction, states, driving, debugging, snapshots, quotas, and addon granting |
| [VFS](reference/10-vfs.md) | Detached workspaces, exclusive transfer, and VFS file methods |

## Signature notation

The signatures in the reference describe the script call contract, not Python type-annotation syntax:

```text
function(required, optional=default) -> ReturnType
object.method(argument) -> ReturnType
```

- The right side of `->` is the return type or return-value category.
- `any` means any script value, including `None`, not Python's `typing.Any` object.
- Optional parameters show their defaults; multiple call forms are listed on separate lines.
- In the built-ins pages, `*` means the following parameters must be passed by keyword. `*args` and `**kwargs` in user functions are variadic parameters; see [functions](reference/01-language.md#functions).
- `list`, `dict`, and `tuple` mean the corresponding built-in containers; more specific element types are described in the prose when needed.
- The documentation only promises the parameter names and call forms listed here; it does not bring other forms of a same-named Python API into Sericite.

## Contents agreement

- Common rules are expanded in full only on their authoritative page. For example, file path rules are on the files page, and the VFS page only lists the same-named methods and links over.
- Each public interface lists the parameters, returns, and main errors needed to use it; general possibilities such as resource exhaustion are covered centrally on the VM and errors pages.
- Sericite examples use the `sericite` marker and the project's own syntax analyzer for highlighting.
