# Files and directories

All file contents are `str`; reads and writes are Unicode text, with no binary interface. File and directory functions operate on the current program's workspace. See [built-in functions](05-builtins.md#read_file) for their parameters, returns, and specific errors.

## Paths

All `path` parameters must be `str`, otherwise `type_error` is raised. Paths resolve from the whole workspace root, not from the current module's directory.

Normalization rules:

- `/` is the root directory; both absolute and relative spellings resolve from this root.
- Repeated `/` and empty path segments are ignored.
- `.` segments are ignored.
- `..` removes the previous segment; going up at the root still stays at the root.
- `list_dir` lists only direct children and returns a sorted list of names without the path prefix.

```text
notes/./draft.txt       -> /notes/draft.txt
/notes/../today.txt     -> /today.txt
../../outside.txt       -> /outside.txt
```

The leading dot of a relative import belongs to module syntax and must not be confused with the path segments here.

## Implicit and explicit directories

`write_file`, `rename_file`, `copy_file`, and directory moves/copies implicitly create missing target parent directories. An implicit directory is removed automatically once it becomes empty.

`make_dir` explicitly creates the target and missing parent directories. An explicit directory is kept even when empty. The root always exists.

All mutating operations complete path and resource checks before committing. A failure leaves no partial file or directory changes; failures and retries still consume execution resources normally.

## File limits and error recovery

File changes may be constrained by file count, per-file size, and total storage. A refused change raises `file_limit_error`.

`file_limit_error` is an ordinary catchable error; the program can shrink its files and retry.

If several kinds of file failures are handled the same way, use the fixed filter `except file_error`; its members are in the [errors reference](08-errors.md#fixed-filter-groups).
