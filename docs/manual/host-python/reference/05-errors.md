# Errors

Host operations and script failures use `SericiteError`, which exposes:

- `kind`: a stable string category;
- `message`: safe diagnostic text without a passthrough host traceback.

Configuration type errors are normally Python `TypeError`, such as an invalid object passed to `SericiteLimits` or an illegal field value. Script `type_error` is a Sericite language error; the two are not interchangeable.

## Kind categories

| Category | Kinds |
|---|---|
| Resources and compilation | `resource_exhausted`, `compile_resource_exhausted` |
| Source and names | `syntax_error`, `name_error`, `type_error`, `attribute_error` |
| Calls and contracts | `arity_error`, `contract_error` |
| Operations and values | `conversion_error`, `zero_division`, `index_error`, `value_error`, `key_error` |
| Sessions and control | `runtime_error`, `raise_error` |
| IO and modules | `input_error`, `import_error` |
| Workspace | `file_not_found`, `file_exists`, `is_directory`, `not_directory`, `file_limit_error` |
| Capability boundaries | `addon_error`, `host_error` |
| Engine invariants | `internal_error` |

`resource_exhausted` reports exhaustion of the caller or an ancestor runtime account. `compile_resource_exhausted` reports only the current local compilation session.

A VM cannot catch `resource_exhausted` produced by itself or an ancestor. A living controller can handle such an error from another terminated VM. `host_error` and `internal_error` are always uncatchable by scripts.

See [Addons](03-addons.md) for host callback error mapping and the [script error reference](../../scripting/reference/05-errors.md) for exception records, static filters, and `finally`.
