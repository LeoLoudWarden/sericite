# Quick start

## Installation

Sericite supports Python 3.12 and newer:

```bash
pip install sericite
```

The wheel includes a platform-independent WASM artifact. It is loaded through `wasmtime`, requires no Rust toolchain at runtime, and does not use PyO3.

To build from source:

```bash
uv build
uv pip install dist/*.whl
```

## Create and drive an isolated program

```python
from sericite import SericiteEngine

engine = SericiteEngine()
vm = engine.create_root(
    """
write_file('/before.txt', 'already here')
child = VM('''
print(path_exists('/before.txt'))
print('42')
''')
print(child.run(), end='')
print(read_file('/before.txt'))
"""
)

print(vm.run(), end="")
vm.dispose()
```

Output:

```text
False
42
already here
```

The root can read its own files, but the child starts with an empty workspace. Its output is obtained through the parent's explicit `run()` call; it does not implicitly inherit parent variables, files, or input.

## Provide files and input

```python
from sericite import SericiteEngine

engine = SericiteEngine()
vm = engine.create_root(
    "print(input())\nprint(read_file('/message.txt'))\n",
    files={"/message.txt": "from the workspace\n"},
    inputs=["hello"],
)
print(vm.run(), end="")
```

`files` copies text into the root workspace during creation; it is not a shared mutable dictionary. `inputs` supplies lines to script `input()` calls.

## Use another independent root

A `SericiteEngine` creates only one root. Create another engine when another independent root session is needed:

```python
first_engine = SericiteEngine()
second_engine = SericiteEngine()
```

See [engine and limits](../reference/01-engine-and-limits.md) for configuration and [VM handles](../reference/02-vm.md) for execution, stepping, and disposal.
