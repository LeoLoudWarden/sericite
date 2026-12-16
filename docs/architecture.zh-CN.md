# 架构说明

本文面向修改或评审 Sericite 引擎的维护者，描述当前 Rust/WASM 实现。公开行为由 [`spec/`](../spec/README.zh-CN.md) 定义，使用方式见[脚本手册](manual/scripting/README.zh-CN.md)和 [Python 宿主手册](manual/host-python/README.zh-CN.md)。

## 执行管线

```text
源码
  → 自有 lexer/parser
  → AST、作用域与活性分析
  → 寄存器 CodeUnit
  → ProgramStore
  → HostSession / RegisterVm
  → 有界 Job 调度片
  → WASM ABI / Python wasmtime
```

源码不经过 CPython AST、`exec` 或 `eval`。编译产物包含指令、常量、变量布局、源码位置、语句入口和调用元数据；`ProgramStore` 集中持有代码身份，`exec` 历史用单前驱关系保留旧程序。

每个 `CompileSession` 有独立的 work、堆、源码大小、语法嵌套和发射指令上限。root 编译不消耗未来 root 的运行 work；脚本触发的创建、exec 和 import 编译还沿 caller/home/祖先路由计费。局部编译耗尽与运行账户耗尽是不同错误。

## 单一控制面与嵌套 VM

一个 Kernel 承载整棵 VM 树，不为每层再启动解释器。每个 VM 有独立执行器、程序历史和状态，但共享同一套指令分发、Job、堆、GC 和销毁机制。

`Home` 持有会话世界：Account、当前代码身份、主模块环境、导入注册表、module root、addon、output writer、输入、stdout 和 VFS。被授予函数保留定义 Home，调用时以 caller/home/target 和全部相关祖先构造去重 `AccountRoute`。这同时保持隔离与跨层因果记账。

`Meter` 在任何可信内部操作前检查并提交多维费用。`AllocationReceipt` 记录分配对应的账户路由和数量；live 账随释放下降，累计分配、work 和输出不退款。拒绝的新收费不在路由上部分提交。

## 寄存器执行与增量 Job

`isa` 定义寄存器指令，`vm` 管理 PC、帧、寄存器和退休指令数。简单指令在一个调度片完成；长操作由显式 continuation 执行：

1. 下一片执行前收取 work 和必要空间；
2. 保存显式进度，不依赖宿主递归；
3. 纯计算先写临时结果，完成后提交；
4. 外部副作用经过准备—提交协议，恢复不重复提交；
5. 已完成工作不退款，未执行片不收费。

十进制解析与渲染、大整数算术、深比较、容器、格式化、VFS、模块导入、输入输出、GC 和销毁均使用这套约束。`instructions_retired` 只在逻辑指令完整结束后增加，与 work 不是同一个指标。

编译器内部可以按单位计量并中止，但完整编译过程目前不是外部可恢复 continuation。

## 对象图、GC 与销毁

Rust 堆保存 Sericite 值及其容量和收据。`Trace` 枚举逻辑可达性，而不是销毁所有权；VM 临时分配清单也不能冒充 GC root。root 包括宿主值、程序常量、Home、addon/writer、命名环境、活性寄存器、pending continuation 和嵌套 VM 现场。

`CollectionJob` 的标记和清扫分片推进，费用由独立 `EngineLedger` 的 work/scratch 承担，不增加脚本 work。宿主在安全点驱动收集；`CollectionPolicy` 默认不请求按分配阈值自动收集。

显式 dispose 和不可达 VM 回收共用增量 `DisposalJob`，按对象、Home、程序、执行器、模块环境、stdout、输入和账户拆分单元。销毁不执行脚本 finalizer 或宿主回调。共享资源仍存活时，账户进入待退休队列，不能把共享引用误当作销毁所有权。

## 模块与工作区

模块使用独立 `ModuleEnvironment` 和成功缓存，根帧复用当前 VM 的帧栈。加载先注册 Loading，正常完成后才提交 Loaded；失败移除 Loading，修复后可重试。授予函数始终使用定义 Home 的文件、缓存和模块根。

每台 VM 的 VFS 独立，纯文本、逻辑路径，不接触宿主真实磁盘。分离 VFS 可以排他移入 VM，并在允许的终态取回；文件和递归目录操作按准备—提交保持失败原子性。工作区存储限制与堆容量账是不同口径。

## 调试与观察

断点只在目标 VM 自己的显式语句入口命中，不移动 PC，不执行 `finally`。`step()` 按语句边界推进，`step_instruction()` 推进到一条逻辑指令退休；快照只包含独立安全数据。

观察事件在注册表应用事实后投递。普通事件同步发送，GC tombstone 延迟到 `poll()` 或后续安全入口。无观察会话时不保存历史；GC 队列最多 1024 条，溢出显式故障关闭观察会话。每个 sink 获得独立深拷贝，回调不能重入引擎。

## Rust 与 Python 边界

主要 Rust 模块职责：

| 模块 | 职责 |
|---|---|
| `compiler`、`isa`、`program` | 编译、寄存器代码身份和程序所有权 |
| `accounting`、`metered` | 账户路由、多维收费和计量容器 |
| `vm`、`function`、`exception` | 指令、帧、函数和异常展开 |
| `heap`、`gc`、`disposal` | 对象图、增量回收与销毁 |
| `native`、`conversion`、`deep` | 原生操作、值转换与深语义 |
| `module`、`import` | 模块环境、缓存和导入 continuation |
| `vfs` | 路径、文件、目录和排他移交 |
| `session`、`observation`、`snapshot` | 持久会话、事件和安全快照 |
| `wasm`、`host_value` | ABI、HostCall 和值编码 |

Python `_api` 提供单 root 引擎与 VM 句柄；`_wasm/host` 管理持久 HostSession；`_wasm/codec` 负责 SCV1 值编码、HostCall 和响应；`_observation` 管理事件副本和观察生命周期。

当前发布形态只有 Python 宿主。宿主 VFS 句柄、宿主 output/input 回调、CLI 和其他语言宿主未提供。

## WASM 与分发

同一个 `wasm32-unknown-unknown` 构件嵌入通用 Python wheel，不使用 PyO3。构建钩子从当前 Rust 源码生成构件，wheel 和 sdist 都携带它，因此安装时不需要 Rust。

动态 ABI 使用按需增长的宿主缓冲。SCV1 编码纯数据值，SCS1 编码快照，SCE1 编码观察事实；HostCall 通过调用 ID 等待宿主响应并恢复 continuation。WASM 的线性内存和 Wasmtime 是额外边界，不代替 Sericite 自己的配额、错误和成本模型。

[安全模型](security.zh-CN.md)进一步说明这些实现边界能够和不能够保证什么。
