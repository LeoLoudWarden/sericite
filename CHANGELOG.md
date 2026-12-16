# 变更记录

## [0.24.0a0] - 2026-12-16

### 新增

- 以 Rust 编写自有编译器、寄存器 VM、值系统、增量 Job 和自管堆，编译为单个 WASM 构件。
- 任意精度整数、binary64、Unicode 16.0.0 标识符、封闭容器方法、函数、闭包、record/schema、异常、f-string、模块和 addon。
- 嵌套 VM、exec、虚拟 IO、纯文本 VFS、增量 GC 和销毁队列。
- 单 root Python 宿主、宿主 addon、断点、单步、快照和有界观察会话。
- 语言与资源规范、354 个语义用例、Rust 治理测试、双语手册、架构、安全模型和迁移指南。
- 通用 wheel 与 sdist，均携带当前 WASM；提供 CI、严格文档构建和分发一致性验证。

### 与 0.23.1 的兼容差异

- 十进制解析和渲染不再依赖 CPython 阈值或错误建议，十进制输入采用封闭语法。
- 新增独立的 `compile_resource_exhausted`，与运行账户的 `resource_exhausted` 区分。
- 字符串只含合法 Unicode 标量；标识符使用固定 XID 表，不做 NFKC 归一化。
- NaN 不能作为 dict 键；无环共享引用不再被渲染为循环占位符。
- 非整数浮点幂使用 Sericite 自有确定算法，不承诺与宿主 libm 末位一致。
- 配额字段和资源口径重新设计，旧 `SericiteLimits` 不能逐字段复制。

详见 `docs/migration.zh-CN.md` 和 `spec/differences.zh-CN.md`。

### 修复

- 观察会话不再保留无界事件历史；GC 待投递队列最多 1024 条，溢出显式故障关闭观察会话。
- 有观察会话时，断点暂停后的 `run()` 能正确恢复并继续执行。
