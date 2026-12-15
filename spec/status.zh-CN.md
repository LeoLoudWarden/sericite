# 当前实现状态

本文记录自有 0.x 引擎**当前实际具备的能力和接口**，服务需要修改或评审实现的读者。目标行为由[语义基线](semantics.zh-CN.md)和[资源契约](resources.zh-CN.md)定义，新旧差异的接受决定见[已接受语义差异](differences.zh-CN.md)，具体成本公式见[成本模型](cost-v0.zh-CN.md)，测试证据按主题见[覆盖视图](../conformance/coverage.zh-CN.md)。

当前接口全部是实验性开发接口，不构成正式版或稳定 ABI 承诺。

## 子系统状态

| 子系统 | 当前状态 | 主要边界 |
|---|---|---|
| 编译与寄存器执行 | 自有 lexer/parser、Unicode 16.0.0 XID 标识符、三引号/续行/完整基础转义、条件表达式、f-string 与动态 spec、CodeUnit、显式 continuation、函数帧和异常展开已接入；逐指令行号与语句入口 bitset 已接入 | 嵌套编译可计费中止，但尚未提升为外部可恢复 continuation |
| 数值与文本 | 任意精度整数、binary64、自有解析/渲染、严格 Unicode 标量字符串及十个封闭 str 方法已接入；f-string 支持嵌套、转换、调试、动态 spec、字符串格式、整数 b/c/d/o/x/X，以及浮点 e/E/f/F/g/G/%、精确舍入、符号、分组、对齐和零填充；整数可直接使用浮点 presentation | `c` 按新规则拒绝孤立代理和越界标量 |
| 容器与深语义 | list/tuple/dict、任意精度 `range`、迭代、解构、推导式、深比较和安全渲染已接入；list/tuple 方法与 dict keys/values/items/get/pop 已接入 | NaN dict 键当前明确拒绝，不模拟参考实现的键身份特例 |
| 函数与契约 | 闭包、完整参数、装饰器、record/schema、注解和诊断标签已接入 | 跨投递函数 home、混合代码帧、addon 授予函数及 caller/home 联合路由已接入；文件/包绝对与相对导入、完整循环链、独立环境、成功缓存及跨 VM 脱敏与配额治理已接入 |
| 嵌套 VM | 构造时编译、运行、完整 `exec` 状态替换、`stdout`、`run(inputs)`、输入、终止、销毁和祖先配额已接入；VM/VFS 原生方法以普通函数值绑定 receiver，直接调用、保存、授予和销毁共用 CALL；执行器保留暂停现场与目标终态错误，脚本安全快照、语句/指令单步和断点管理已接入；宿主 SCS1 快照编码与 Python 调试 API 已接入 | Home 与 output writer 跨 exec 保持；显式/GC 销毁事实、纯数据 tombstone、poll 与按 ID 只读快照已接入 |
| IO 与工作区 | 虚拟输入/输出、脚本 output writer、可选非缓冲输出、每 VM 独立 VFS、全部脚本文件/目录方法和排他移交已接入；渲染仅压缩祖先链循环，无环共享逐位置展开 | input/stdout/writer/VFS 已归共享 Home 持有；宿主 output 回调和完整宿主 VFS 句柄 API 尚未接入 |
| 对象图与回收 | 统一 Value/Object/Trace、共享 Home、增量 GC、增量销毁、Engine work/scratch 已接入 | 收集由宿主在安全点驱动，策略仍是实验接口 |
| 宿主与 WASM | HostSession 支持持久现场、逐片推进、恢复、喂输入、显式关闭与 GC collect；动态 ABI v2 使用按需增长的缓冲和完整配置段；`SericiteEngine` 为单 root 运行时，只弱引用 root `VMHandle`；`SCV1` 值编码和 HostCall 挂起/恢复已接入；Python addon 自动注册、调用、错误映射与生命周期已接入；wheel/sdist 内容、构件一致性和多 Python 版本安装均有 CI 验证；SCS1 快照编码及宿主 snapshot/step/断点接口已接入；SCE1 全类事实事件、账户 ID 注册、GC tombstone、公开观察会话与 poll 已接入；按 ID 的后代只读快照已接入 | 完整宿主 VFS 句柄、宿主 output 回调、CLI 和 JS 宿主接口尚未接入 |

精确到 JSON 用例的支持状态由 `conformance/next_support.json` 声明；只有新引擎通过 WASM 实际执行的用例才计为 supported。

## 脚本 VM 接口矩阵

| 接口或选项 | 状态 | 当前行为或限制 |
|---|---|---|
| `VM(source)` | 已接入 | 构造时复制并编译源码，使用独立空工作区 |
| `VM(entry_file=path, fs=workspace)` | 已接入 | 逐片规范化并读取入口，成功创建后排他移入；以入口父目录为模块根，不改变文件访问根，exec 保留该根 |
| `run()` | 已接入 | 驱动目标并返回当前保留 stdout；等待输入时保留现场 |
| `run(inputs)` | 已接入 | 接受 list/tuple；整批校验、复制和计量完成后一次入队，再按普通 `run` 驱动 |
| `feed_input(value)` | 已接入 | 排队输入并唤醒等待目标，不隐式执行目标 |
| `exec(source)` | 已接入 | Ready/WaitingInput/Done/Error/ResourceExhausted 可投递；编译与准备失败保留旧现场；Home 身份不变，更新模块绑定和代码历史，保留 input/stdout/VFS/账户，支持旧函数与闭包，返回本次新增 stdout |
| `stdout()` | 已接入 | 不驱动目标，按调用方账户复制当前保留输出；Disposed/Running 拒绝 |
| 宿主 `waiting_host_call` 状态 | 已接入 | Python `VMHandle.state` 可识别等待宿主回调的现场；错误响应或 dispose 可继续处理 |
| `terminate()` | 已接入 | 可终止 Ready/WaitingInput；终态调用按既有规则处理 |
| `dispose()` | 已接入 | 增量递归销毁并保留失效句柄语义 |
| `take_fs()` | 已接入 | 仅从允许的终态排他取回工作区 |
| `step()` | 已接入 | 按语句入口和起始帧深度推进，返回安全快照；终态不推进 |
| `step_instruction()` | 已接入 | 推进到恰好一条逻辑指令退休，长 continuation 不跳过 |
| `snapshot()` | 已接入 | 返回当前状态、last/next line、安全 locals、stdout、目标终态错误、断点位置和 work 的纯数据副本；拒绝 Running/Disposed 目标 |
| 断点接口 | 已接入 | `add_breakpoint`/`remove_breakpoint`/`breakpoints` 支持去重、顺序、显式路径、暂停恢复和 exec 主源码重绑定；foreign 代码不误命中 |
| `buffer_output` | 已接入 | 默认 true；false 时仍计 output octets，但不保留文本，run/exec/stdout 返回空串，配置跨 exec 保留 |
| 自定义子限额选项 | 已接入 | 15 个资源字段均可按名覆盖；只能收紧，三个累计字段接受 `-1`；内联源码与 `entry_file` 共用同一配置 |
| `addons` | 已接入 | 支持 `from __addon__ import`、别名、闭包与定义环境共享、重复授予、caller/home 联合限额、跨 exec 保留及诊断脱敏 |
| `output_writer` | 已接入 | 接受函数或 None；每次 print 提交完整文本后同步调用，支持闭包、addon、嵌套转发、异常传播和跨 exec 保留，不被后代隐式继承；宿主回调接口尚未提供 |

## 宿主观察接口

`SericiteEngine.observe(sink)` 返回 `SericiteObservation`，顶层同时导出 `SericiteEvent`。事件序号从 1 开始单调递增，包含 `kind`、`vm_id`、`parent_id`、`depth` 和独立 `data`。会话只收注册后事实，支持幂等 `close()`、`closed/failed/failure`、`poll()`、上下文管理器与 `snapshot(vm_id)`。

创建、状态、输出和显式销毁事实同步投递；GC tombstone 由 `poll()` 或后续安全入口冲刷。每个 sink 接收独立深拷贝，普通异常只故障关闭当前会话，`BaseException` 向宿主传播。回调禁止同引擎重入，只允许关闭和只读快照。活动观察器使用逐片驱动，无观察器使用快速恢复，脚本 work 不变。

## 模块底座

已接入 `ModuleMetadata`、`ModuleObject`、`ModuleReference` 和 `Value::Module`。`CompiledProgram` 可携带逻辑路径、规范模块全名和 package；普通主源码使用不分配模块身份的 `<sericite>` 回退元数据，entry_file 主源码保存规范化逻辑路径。`Home` 保存导入模块注册表，默认 module_root 为 `/`，入口会话则从该逻辑路径的父目录派生根。

注册模块区分 `Loading` 与 `Loaded`，持有独立 ModuleEnvironment、可选 ProgramId 和父包引用。主模块及其 exec 历史继续使用主环境，注册模块按 CodeIdentity 使用各自环境；账户、IO、stdout、addon 和 VFS 仍由同一会话 Home 共享。重复代码名或模块名注册会被拒绝。

已接入单文件与包绝对导入、点号导入和 `from ... import ...`。模块名按前缀逐级加载：`import lib.math` 绑定顶层包 `lib`，`import lib.math as m` 绑定目标模块。包必须具有 `__init__.sericite`；同一全名同时命中 `.sericite` 文件和包初始化文件时以 `import_error` 拒绝，不把普通目录当作 namespace package。父级不是包时同样拒绝加载子模块。

首次导入分别探测文件与包候选，读取选中路径，经独立 CompileSession 编译并注册 Loading，随后在当前执行器的帧栈上运行模块根帧。只有正常返回模块值才提交 Loaded；子模块成功后才挂入父包的命名环境。后续同名导入直接返回同一 ModuleObject，不重复读取或执行。`from` 优先读取模块已有导出；只有包中不存在该导出时才尝试加载同名子模块。多导出按源码顺序使用独立 continuation，导入结果再经普通名字绑定写入根变量或函数 Cell。

相对导入按当前定义程序的 package 和点号层级解析，支持 `from .util import value`、`from . import child` 以及父级形式；主模块没有 package 或相对层级越过根时以 `import_error` 拒绝。`from . import ...` 可以复用正在初始化的当前包，因而包初始化可加载并挂接子模块，其他 Loading 重入仍是循环导入。授予函数使用定义 Home 的 package、VFS 和模块缓存，不使用 caller 的同名文件。嵌套模块根帧使用普通调用链逐级返回，不覆盖已保存的主根帧。

模块拥有独立 globals，函数按定义代码身份读取自己的环境；账户、IO、stdout、addon 和 VFS 继续共享。属性按名称只读查找，写入被拒绝。读取、编译或执行失败不会留下 Loaded 缓存；Loading 在错误离开当前导入前移除，修复文件后可以重试。ProgramStore 借出的程序在展开清理帧完成后才释放，失败子模块的清理不会销毁借用的父包。父包在子模块成功后失败时会解除其子模块父引用，后续缓存命中重新挂接，避免过期句柄进入 GC。

循环导入按实际模块帧栈报告完整规范名链，例如 `a -> b -> a` 和 `pkg.a -> pkg.b -> pkg.a`，并可由 `import_error` 捕获。成功缓存跨 exec 保留且不重新读取已变化源码；模块内 input 在同一现场恢复，等待模块被 exec 替换时注销 Loading 并可重试，writer 异常和嵌套销毁也清理对应导入。模块根帧遵守 frame 限额；准备帧、模块程序及常量的延迟释放在正常展开、宿主销毁和增量销毁路径上统一处理。

跨 VM 行为按以下矩阵收口：

| 场景 | 当前规则与证据 |
|---|---|
| 子 VM 的独立世界 | 不继承父级文件或模块缓存；使用自己的 VFS、模块根和注册表 |
| 授予函数与模块值 | 函数保留定义 Home 的文件、package、缓存和入口根；模块值可显式传递，不复制会话 IO 或 VFS |
| foreign 导入错误 | 统一为 `module import failed`，不泄漏 Home 模块名、导出名或循环链 |
| 资源与生命周期 | 导入计入 caller/home/祖先联合路由，sibling 不能绕过 Home 配额；调用轨迹容量归会话账户；共享资源仍存活时账户进入待退休队列，跨 Home 帧、缓存和收据均覆盖逐片 GC 与销毁 |

模块与包主题已收口；后续工作转向通用内建和其他语言子系统。

## 脚本 VFS 接口矩阵

| 接口 | 依附工作区 | 分离 `VFS()` 句柄 |
|---|---|---|
| `read_file` / `write_file` / `delete_file` | 已接入 | 已接入 |
| `path_exists` / `list_dir` | 已接入 | 已接入 |
| `make_dir` | 已接入 | 已接入 |
| `rename_file` / `copy_file` | 已接入 | 已接入 |
| `delete_dir` / `rename_dir` / `copy_dir` | 已接入 | 已接入 |
| 作为 `fs=` 移入 VM | 不适用 | 已接入，成功后旧别名为 Consumed |
| 从终态 VM `take_fs()` 取回 | 已接入 | 取回后可继续操作或再次移交 |

宿主可以通过 `HostSession::new_with_files` 预置 root 文件并选择内联源码或 `entry_file`。这不等于旧版完整的宿主 VFS 句柄 API；后者当前未提供。

## 3.33 语义证据状态与剩余缺口

3.33.2–3.33.5 已完成语义证据收口：39 个公开主题具有覆盖矩阵，354 个共享用例由新旧引擎实际执行，13 个治理目标映射到真实测试，固定种子的 140 个有效/无效程序通过差分，复合程序通过逐预算拒绝与精确预算成功扫描。该结论只表示当前公开行为有明确证据和差异决定，不表示旧测试逐行迁移、形式化证明或发布就绪。

后续发布前工作按主题分开处理：

1. 宿主 output 回调、完整宿主 VFS 句柄、CLI 和 JS 等嵌入接口。
2. 公开宿主的运行中 GC 驱动策略，以及观察事件历史/队列的长期内存契约。
3. root/嵌套编译的外部可恢复 continuation；当前可计量中止但不对外续跑编译。
4. 当前 Python 引擎单 root 限制及多 root 模型决策。
5. 新手册、架构、安全模型、示例、性能基准和正式发布配置。

这份列表描述发布前的独立工作，不改变[语义基线](semantics.zh-CN.md)已经确定的目标行为，也不把这些运行层问题混算成 3.33 的共享语义用例缺口。
