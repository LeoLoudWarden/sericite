# Sericite

Sericite 是一门脚本语言及其执行引擎，围绕廉价、可任意嵌套的 VM 隔离构建。程序默认没有环境能力；父级向子级显式授予函数、工作区和资源上限。

[English version](README.md)

## 当前状态

这个 `develop` 工作区用于实验性的自有 0.x 实现，不是稳定版本，也尚不能替代 Python 参考引擎。根目录构建 Rust 核心与 WASM 开发构件，不构建正式安装包。

自有核心已经打通编译、寄存器执行、函数与异常、容器、嵌套 VM、虚拟 IO、VFS、增量 GC 和宿主持久会话。完整语言语义仍未完成，具体接口和缺口以[当前实现状态](spec/status.zh-CN.md)为准。

新引擎开发不修改参考目录。凡是有意改变 Python 宿主相关行为的地方，都必须写入规范，不能成为实现漂移。

## 文档

- [当前实现状态](spec/status.zh-CN.md)：已接入子系统、VM/VFS 接口矩阵和主要缺口。
- [自有实现规范](spec/README.zh-CN.md)：目标语义、资源治理和成本模型。
- [一致性说明](conformance/README.zh-CN.md)与[覆盖视图](conformance/coverage.zh-CN.md)：共享用例、实际执行方式和覆盖边界。
- [Sericite 0.23.1 参考实现](sericite-0.23.1/README.zh-CN.md)：冻结的 Python 源码、手册、测试和历史发布配置。

## 验证

使用 Rust 和 Python 3.12 或更新版本：

```bash
python conformance/run_reference.py
python -m unittest discover -s conformance -p 'test_*.py'

cargo test --workspace --locked
cargo build --release --target wasm32-unknown-unknown -p sericite-core --locked
uv run --project embedding/python --locked python embedding/python/smoke.py
uv run --project embedding/python --locked python conformance/run_next.py
uv run --project embedding/python --locked python -m unittest discover -s conformance -p 'test_*.py'
```

Python 宿主通过 `wasmtime` 加载同一份 WASM，不使用 PyO3。核心 Rust 代码没有第三方依赖。
