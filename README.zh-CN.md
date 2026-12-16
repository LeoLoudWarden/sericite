# Sericite

Sericite 是一门脚本语言及其执行引擎：**在语言内部创建廉价、可任意嵌套的隔离 VM，并由创建方观察、限制和销毁它们。**

源码由自有 Rust 编译器生成寄存器指令，经 WASM 执行；Python 宿主通过 `wasmtime` 加载，不使用 PyO3，也不需要宿主 `exec`/`eval`。

当前版本为 **0.24.0a0（Pre-Alpha）**，API 和 ABI 仍可能变化。

## 安装

支持 Python 3.12 及更新版本：

```bash
pip install sericite
```

wheel 自带平台无关的 WASM 构件，运行时不需要 Rust 工具链。

## 第一个隔离程序

```python
from sericite import SericiteEngine

engine = SericiteEngine()
vm = engine.create_root("""
write_file('/before.txt', 'already here')
child = VM('''
print(path_exists('/before.txt'))
print('42')
''')
print(child.run(), end='')
print(read_file('/before.txt'))
""")

print(vm.run(), end="")
vm.dispose()
```

输出：

```text
False
42
already here
```

root 可以访问自己的文件，子 VM 默认得到空白工作区，不继承父级变量、文件或输入。需要另一个独立 root 时，创建另一个 `SericiteEngine`。

## 当前支持范围

- 自有编译器、寄存器 VM、任意精度整数、binary64、Unicode 文本和封闭容器方法；
- 函数、闭包、record/schema、异常、f-string、模块和 addon；
- 嵌套 VM、exec、虚拟输入输出、VFS 和增量 GC；
- 单 root Python 引擎、宿主 addon、断点、单步、快照和有界观察会话。

当前不提供 CLI、宿主 VFS 句柄、宿主 output/input 回调或其他语言宿主。不要把 Sericite 当作不可信代码的唯一 OS 隔离边界。

## 文档

- [文档索引](docs/README.zh-CN.md)
- [脚本手册](docs/manual/scripting/README.zh-CN.md)
- [Python 宿主手册](docs/manual/host-python/README.zh-CN.md)
- [语言与资源规范](spec/README.zh-CN.md)
- [架构说明](docs/architecture.zh-CN.md)与[安全模型](docs/security.zh-CN.md)
- [从 0.23.1 迁移](docs/migration.zh-CN.md)

## 构建与验证

```bash
cargo test --workspace --locked
python scripts/build_wasm.py
uv run --locked python tests/python/smoke.py
uv run --locked python -m unittest discover -s tests/python -p 'test_*.py'
uv run --locked python conformance/run_conformance.py
uv run --locked python -m unittest discover -s conformance -p 'test_*.py'
uv run --project docs/site --locked mkdocs build -f docs/site/mkdocs.yml --strict
uv build --clear
python scripts/check_distribution.py
```

详细开发、文档和发布纪律见 `CONTRIBUTING.md`。
