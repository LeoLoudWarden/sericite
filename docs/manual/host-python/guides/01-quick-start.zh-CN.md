# 快速开始

## 安装

Sericite 支持 Python 3.12 及更新版本：

```bash
pip install sericite
```

wheel 自带平台无关的 WASM 构件，运行时通过 `wasmtime` 加载，不需要 Rust 工具链，也不使用 PyO3。

从源码构建时：

```bash
uv build
uv pip install dist/*.whl
```

## 创建并驱动一个隔离程序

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

输出：

```text
False
42
already here
```

root 可以访问自己的文件，但子 VM 的文件世界默认是空白。子 VM 的输出通过父程序显式调用 `run()` 取得；它不会隐式继承父级变量、文件或输入。

## 预置文件和输入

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

`files` 只在创建时把文本复制进 root 工作区，不是共享可变字典。`inputs` 逐行提供给脚本 `input()`。

## 使用另一个独立 root

一个 `SericiteEngine` 只创建一个 root。需要另一段完全独立的 root 会话时，创建另一个引擎：

```python
first_engine = SericiteEngine()
second_engine = SericiteEngine()
```

引擎参数和默认值由[引擎与配额](../reference/01-engine-and-limits.zh-CN.md)说明；运行、单步和销毁由 [VM 句柄](../reference/02-vm.zh-CN.md)说明。
