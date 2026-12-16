# Python 宿主手册

本手册面向在 Python 应用中创建和治理 Sericite VM 的嵌入者。

| 内容 | 文档 |
|---|---|
| 安装和第一个隔离程序 | [快速开始](guides/01-quick-start.zh-CN.md) |
| `SericiteEngine`、创建 root、全部配额字段 | [引擎与配额](reference/01-engine-and-limits.zh-CN.md) |
| `VMHandle` 的状态、运行、调试和销毁 | [VM 句柄](reference/02-vm.zh-CN.md) |
| 宿主 addon 与数据、异常边界 | [Addon](reference/03-addons.zh-CN.md) |
| 观察事件、轮询、快照和有界队列 | [观察会话](reference/04-observation.zh-CN.md) |
| `SericiteError` 与错误 kind | [错误](reference/05-errors.zh-CN.md) |

当前 Python 包提供单 root 引擎。宿主 VFS 句柄、宿主 output/input 回调、CLI 和其他语言宿主不在本手册的支持范围内；脚本内 VFS 与 output writer 见[脚本手册](../scripting/README.zh-CN.md)。
