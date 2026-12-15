# Sericite

Sericite 是一门脚本语言及其执行引擎，围绕廉价、可任意嵌套的 VM 隔离构建。程序默认没有环境能力；父级向子级显式授予函数、工作区和资源上限。

[English version](README.md)

## 当前状态

这个 `develop` 工作区用于实验性的自有 0.x 实现，不是稳定版本，也尚不能替代 Python 参考引擎。根目录构建 Rust 核心、WASM 和实验性 Python 包，不作为正式发布。

自有核心已经打通编译、寄存器执行、函数与异常、容器、嵌套 VM、虚拟 IO、VFS、增量 GC 和宿主持久会话。3.33 已完成公开语义证据收口：39 个主题有覆盖矩阵，354 个共享用例由新旧引擎共同执行，13 个治理目标均有真实测试映射，并加入确定性差分与逐预算对抗验证。这不等于发布就绪；具体接口和宿主缺口以[当前实现状态](spec/status.zh-CN.md)为准。

新引擎开发不修改参考目录。凡是有意改变 Python 宿主相关行为的地方，都必须写入规范，不能成为实现漂移。

## 文档

- [当前实现状态](spec/status.zh-CN.md)：已接入子系统、VM/VFS 接口矩阵和主要缺口。
- [自有实现规范](spec/README.zh-CN.md)：目标语义、资源治理和成本模型。
- [已接受语义差异](spec/differences.zh-CN.md)：新旧行为的差异决定与逐项测试证据。
- [一致性说明](conformance/README.zh-CN.md)、[覆盖视图](conformance/coverage.zh-CN.md)与[公开行为覆盖矩阵](conformance/public_coverage.zh-CN.md)：共享用例、公开行为证据和收口缺口。
- [Sericite 0.23.1 参考实现](sericite-0.23.1/README.zh-CN.md)：冻结的 Python 源码、手册、测试和历史发布配置。

## 验证

使用 Rust 和 Python 3.12 或更新版本：

```bash
python conformance/run_reference.py
python -m unittest discover -s conformance -p 'test_*.py'

cargo test --workspace --locked
python scripts/build_wasm.py
uv run --locked python tests/python/smoke.py
uv run --locked python conformance/run_next.py
uv run --locked python -m unittest discover -s conformance -p 'test_*.py'
```

Python 宿主通过 `wasmtime` 加载同一份 WASM，不使用 PyO3。核心 Rust 代码没有第三方依赖。

## 构建 Python 包

```bash
uv build
```

Hatchling 构建钩子会从当前 Rust 源码生成 WASM，并将它同时打入 wheel 和 sdist。sdist 也携带该构件，因此安装时不必具备 Rust 工具链。当前包名是 `sericite`，版本为 `0.24.0a0`，构建工具链固定为 Rust 1.100.1。

`python scripts/check_distribution.py` 会校验发布元数据，并逐字节比较 wheel/sdist 中的 WASM 与当前核心构件。CI 在 Python 3.12、3.13、3.14 上分别安装并执行测试。

已提供实验性 `SericiteEngine` 和 `VMHandle`：共享 Module、每个引擎只有一个 root，支持创建、运行、输入、stdout、状态视图和销毁。ABI 输入与输出缓冲按需增长，不再受 64 KiB 限制。宿主调试接口 `snapshot()`、`step()`、`step_instruction()` 与断点管理使用版本化 SCS1 编码，快照仅含独立安全数据。

实验性 `SericiteObservation` 已接入：宿主可用 `engine.observe(sink)` 观察整棵 VM 树，接收创建、状态、输出、显式/GC 销毁事件，并通过 `poll()` 冲刷 GC tombstone、通过 `snapshot(vm_id)` 读取任意存活后代的只读现场。事件按引擎内单调序号投递，各会话使用独立深拷贝；sink 普通异常只关闭自身，回调重入被拒绝。完整宿主 VFS 句柄、宿主 output 回调、CLI 和 JS 宿主接口尚未接入。

Rust 核心已支持版本化 `SCV1` 值编码和 HostCall continuation：宿主函数沿用普通 addon 导入与参数收集，请求可挂起，匹配的响应解码后恢复。Python `create_root(addons=...)` 已支持自动注册与执行回调、参数和返回值深拷贝、跨 exec/转授、契约错误与不可捕获 `host_error`；`BaseException` 由宿主处理，同 VM 嵌套驱动会被拒绝。
