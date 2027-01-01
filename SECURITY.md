# Security Policy

## Reporting a vulnerability

请优先使用 GitHub 的 **Private vulnerability reporting**（仓库页面 → Security → Report a vulnerability）私下报告安全问题。在修复发布前，请不要公开披露细节。

Sericite 是一个引擎，其设计目标是隔离不可信代码。以下情形属于安全模型的覆盖范围：

- 脚本绕过 VM 隔离，读写父级/宿主状态；
- 脚本绕过资源配额（工作量、内存、输出、工作区、VM 数量等）；
- 错误信息、调试视图泄漏宿主路径、密钥或内部实现细节。

以下情形**不属于**引擎的安全责任，见 [docs/security.zh-CN.md](docs/security.zh-CN.md)：

- 宿主通过 addon 或回调授予的函数内部的安全性（由授予方负责）；
- 宿主函数的执行耗时与内存（不按 VM 配额计费）；
- Rust 引擎编译为 WASM 后经 Wasmtime 与 Python 宿主同进程运行。项目已进行多轮内部安全审查和回归测试，尚未委托独立安全团队进行正式外部安全审计；生产环境执行对抗性代码时，不应把 Sericite 作为唯一的隔离边界。

## Supported versions

| Version | Supported |
|---|---|
| 0.24.x | 是 |
| 0.25.x | 是 |
| 0.26.x | 是 |
| 0.27.x | 是 |
| 0.28.x | 是 |
| 0.29.x | 是 |
| 0.30.x | 是 |
| 0.31.x | 是 |
| 0.32.x | 是 |
