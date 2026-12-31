# Sericite 架构说明

本文描述当前 Rust/WASM 实现（Python 宿主通过 `wasmtime` 加载）的内部结构与实现状态。设计理念见 [design](design.zh-CN.md)；语言行为见[脚本手册](manual/scripting/README.zh-CN.md)；安全边界见[安全模型](security.zh-CN.md)。

## 1. 执行管线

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

每个编译会话有自己的工作量、堆、源码大小、语法嵌套和发射指令上限，定义在 `CompileLimits` 中。root 编译不消耗未来 root 的运行 工作量；脚本触发的 VM 创建、`exec()` 和 import 编译还沿 caller/home/祖先路由计入运行工作量。局部编译耗尽使用 `compile_resource_exhausted`，与运行账户耗尽的 `resource_exhausted` 不同。

严格编译器与语法工具共用同一个无损词法分析器。分析模式额外保留 trivia，并能从局部词法错误恢复；严格编译只消费面向 parser 的投影，绝不消费容错分析结果。SCA1 将版本化分析结果传给 Python、文档和编辑器适配层。

## 2. 模块结构

Rust 核心（`crates/sericite-core/src/`）主要职责：

| 模块 | 职责 |
|---|---|
| `compiler`、`isa`、`program` | 无损词法/语法、作用域与活性分析、寄存器指令、代码身份和程序所有权 |
| `analysis_codec` | 语法 token、布局、诊断与分隔符状态的版本化 SCA1 编码 |
| `vm`、`function`、`exception` | 指令分发、帧与寄存器、函数调用和异常展开 |
| `accounting`、`metered` | Account/AccountRoute、统一 Meter、多维收费、AllocationReceipt 和计量容器 |
| `heap`、`gc`、`disposal` | 对象图、增量 GC、Home、VM 状态与增量销毁队列 |
| `native`、`conversion`、`deep` | 原生操作、值转换、深比较、渲染与深拷贝 |
| `dict`、`key`、`sequence` | 字典访问、封闭键资格、递归哈希、list/tuple 构造及 tuple 键资格标记 |
| `module`、`import` | 模块环境、加载状态、成功缓存和可续跑导入任务 |
| `vfs` | 路径、文件与目录操作、工作区变更原子性和排他移交 |
| `session`、`observation`、`snapshot` | 持久 HostSession、事件和宿主安全快照/SCS1 编码 |
| `wasm`、`host_value` | WASM ABI、HostCall、SCV1 值编码与动态缓冲 |
| `input`、`output`、`format` 等 | 虚拟输入输出、格式化和文本处理 |

Python 宿主（`src/sericite/`）主要职责：

- `_api`：单 root `SericiteEngine`、`VMHandle`、`VFSHandle` 和 `SessionView`。
- `_limits`：`SericiteLimits` 与 `CompileLimits` 定义及验证。
- `_errors`：`SericiteError` 与错误 kind 映射。
- `_observation`：`SericiteEvent`、`SericiteObservation`、独立事件副本和有界 GC 通知队列。
- `_wasm/host`、`_wasm/analysis`、`_wasm/codec`、`_wasm/snapshot`、`_wasm/events`：持久 HostSession、SCA1/SCV1/SCS1/SCE2 编解码、语法分析和调用响应。
- `cli`：源码读取、项目快照、可信 addon 配置、root argv、一次性执行、REPL 和宿主诊断。CLI 不改变编译、调度或隔离不变量（命令行契约见 [CLI 参考](manual/cli/reference/01-cli.zh-CN.md)）。

下文使用的内部编码与请求名称：

| 名称 | 含义 |
|---|---|
| `SCA1` | CLI、文档与编辑器适配层共享的无损语法分析版本化编码 |
| `SCV1` | Rust 核心与 Python 宿主之间的宿主值、addon 调用请求和响应的版本化编码 |
| `SCS1` | 宿主安全快照和断点视图的编码 |
| `SCE2` | 观察事件的编码 |
| `HostCall` | 跨越 WASM 边界的一次 addon 调用请求，不属于公开 Python API |

## 3. 设计不变量

本节按实现子系统组织不变量。编号仅用于稳定交叉引用，不表示实现顺序或优先级；子标题用于定位机制，不改变编号语义。

### 3.1 执行、编译与隔离边界

1. **单一 Kernel 执行。** 所有 VM 由同一个 WASM Kernel/引擎实例直接执行，不能为每个层级再套一层解释器。嵌套 VM 只是同一控制面里的另一个执行上下文，这是“创建子 VM 便宜”的结构基础。
2. **子 VM 默认隔离。** 子 VM 不得隐式读取父级或宿主 stdin，也不得直接向宿主 stdout 写入；子 VM 的文件系统默认全新空白，不共享父级任何文件。只有显式移交分离 VFS 才能改变工作区来源，且必须遵守不变量 19 的排他所有权。
3. **父级状态不可见。** 子 VM 默认不能取得父级局部变量、父级句柄、宿主对象或 Python 反射入口。
4. **受控能力暴露。** 脚本能力通过受控原生函数、addon 和 VM/VFS 句柄方法提供，不能暴露任意宿主属性或对象。
5. **统一执行路径。** 执行必须经由内部寄存器指令流与统一调度循环；`run()`、`exec()`、`step()`、`step_instruction()` 共享同一条执行路径，不允许旁路执行语义。长操作由有界 Job/continuation 推进；`instructions_retired` 只统计完整退休的逻辑指令，与工作量不是同一个指标。`run()` 不做逐语句快照，快照只在显式 `step()/snapshot()` 时生成。
6. **自有编译器入口与源码区间。** 新语法必须先过自有编译器校验，再编译为指令；禁止为了省事引入宿主 `exec`/`eval` 或绕过自有执行路径。
  - a. 嵌入源码使用受检区间，派生区间必须保持顺序、UTF-8 边界与根源码映射；空区间也是合法值。用户源码不得依赖宿主裸切片或 panic 来完成语法校验。
  - b. f-string 的字段边界、顶层 `:`、debug `=` 与 conversion `!` 共用同一份结构布局；注释、字符串与嵌套字段不得被后续扫描重新解释。内嵌表达式继续复用主 lexer/parser，诊断保留根源码位置。
  - c. 赋值、`for` 与推导式目标复用普通表达式的括号和逗号规则，再统一 lowering 为 `Place` 或名字 `Pattern`。不得用独立预扫描重新判断目标文法；解构叶子、增强赋值和链式赋值各自的合法集合由统一目标类型约束。
  - d. 输入完整性由 lexer/parser 产生的结构化续行标记驱动；核心输入分析负责映射这些标记，REPL 只消费分析结果，任何一层都不得匹配诊断文本来猜测输入是否可续写。

### 3.2 错误诊断与运行时治理

7. **安全诊断与故障降级。**
  - a. 错误和调试视图只能包含逻辑源码位置及安全值，不能默认透传宿主 traceback 或真实路径；脚本无法感知自己的 VM 嵌套深度。
  - b. 宿主或原生实现故障转换为不可捕获的 `host_error`/`internal_error`；原生宿主异常文本不得直接进入脚本。
  - c. 宿主 `SericiteError` 公开 `kind`、`message`、`filename`、`line`、`column` 和 `frames`；`frames` 是 `SericiteFrame(function, line)` 元组。宿主快照错误视图包含 `kind`、`message`、`line`、`column` 和 `frames`，帧项含安全的 `function`、`line`、`filename`。跨 VM 定义侧代码的行号和文件名脱敏为 `None`，名称退为授予名或结构描述。
  - d. 调用栈在异常展开前捕获；同 VM 重抛保留原栈。宿主异常保留错误最初捕获调用栈的 VM 现场，脚本异常 record 和各 VM 快照使用本层安全视图；跨 VM 不拼接或覆盖另一层现场。
  - e. 损坏的调用方 `pc` 以未知行号降级，不得抛出诊断侧异常。
  - f. 调用栈捕获、快照与脚本 record 物化均纳入计量。
  - g. 诊断构造中耗尽配额时：普通错误可转为当前 VM 的 `resource_exhausted`；已有 `resource_exhausted`、`internal_error` 或 `host_error` 时保留原错误并以空调用栈降级，不得递归替换。
  - h. 内部故障按 `CoreError` 的 Language/Internal/Host 分类。可达的非法内部状态应返回错误而非裸 panic；主错误与清理错误按统一优先级合并。WASM Trap 在 Python 边界脱敏为 `internal_error`，当前 host 标为 poisoned，不继续驱动可能损坏的会话。poisoned 后不得把旧响应投影为 `ready`；依赖核心现场的入口报告首次故障，`dispose()` 只在宿主本地幂等放弃，不再调用 WASM 或伪造 disposed 事件。没有本次响应的有效 SessionView 时必须按协议故障处理。
  - i. `sericite-core` 在 crate root 通过 `cfg_attr(not(test), deny(...))` 对全部生产模块统一拒绝 `unwrap_used`、`expect_used`、`panic`、`unreachable`、`todo` 和 `unimplemented`，生产模块不得设置局部豁免，新增或拆分模块自动继承同一约束。`cfg(test)` 单元测试构建和 integration test 自身的测试代码豁免；CI 同时检查主机与 wasm32 目标，integration test 依赖的生产库仍按非测试构建检查。
8. **新增能力的实现审查。** 新增能力时同步考虑隔离、资源记账、生命周期和调试语义，不只做语法可运行。所有脚本侧动态消耗进入统一 Meter 与 AccountRoute；子 VM 的消耗计入相关祖先。
9. **引擎定义值语义。** Sericite 值语义由引擎自身实现定义，不直接继承宿主语言的隐式行为（如 bool 不参与算术）。
10. **资源错误传播与可捕获性。**
  - a. 当前 VM 或其任一祖先产生的 `resource_exhausted` 不可被脚本 try/except 捕获——脚本不能吞掉自身或祖先的执行预算。
  - b. 来自另一台已终止 VM 的 `resource_exhausted` 可被仍存活的父级捕获。
  - c. `internal_error` 与 `host_error` 始终不可捕获。
  - d. 跨 VM 资源错误内部记录因果路由上实际超限账户所属的 VM，该标识不得进入脚本可见值。

### 3.3 原生分发与跨 VM 调用

11. **句柄方法白名单。** VM/VFS 句柄方法白名单只有一个来源（编译器/原生分发表），引擎与宿主侧引用同一列表，不得分叉。
12. **宿主与 VM 值边界。**
  - a. 宿主边界（HostCall/SCV1）必须双向深拷贝并遵守类型白名单：`None`、bool、int、float、str、list、dict、tuple；句柄、函数、record/schema、宿主原生对象一律不得越界。
  - b. 回调异常契约：addon 回调只能抛契约 kind 的 `SericiteError`；`compile_resource_exhausted`、`host_error`、`internal_error` 不作为可抛出的契约 kind。契约之外的任何 `Exception` 都视为治理失败，调用该 addon 的 VM 以不可捕获的 `host_error` 终止，消息包含 addon 名与宿主异常类型名，不包含原异常消息；`BaseException` 交还宿主。完整契约见 [addon 回调失败契约](manual/host-python/reference/04-addons.zh-CN.md#回调失败)。
  - c. VM 之间的函数授予在同一引擎信任域内按引用传递，不拷贝；定义方环境与所有权规则见不变量 13。
  - d. SCV1 的深度按包裹值的容器数计算，每个用户值最多 64 层容器，最深容器中的标量合法。固定 `args`/`kwargs` 信封不占用户深度，但计入请求共享的 100,000 节点预算；成功返回值独立使用 100,000 节点预算。
  - e. 所有响应 kind 必须先经过同一 MAGIC、截断与尾随数据校验，再进入 continuation。成功值响应从原 continuation 恢复，不重复参数收集或入口收费。
  - f. 字典键使用封闭结构论域：`None`、bool、int、str 和元素递归合法的 tuple。float 在任何递归位置都没有键资格。
  - g. Python 无法区分不同的合法键时，addon 以 `addon_error` 拒绝且不调用回调，SCS1 宿主投影使用 `<host-incompatible dict>` 占位。任何路径都不得静默合并条目。
13. **授予函数的执行环境。**
  - a. 授予的 Sericite 函数执行在**调用方 VM 的帧栈**上，指令计入调用方及祖先。
  - b. 函数同时保留**定义方环境**：定义方函数的闭包 cell、定义方 Home 的模块变量、已授予函数环境，以及 IO/文件系统/子 VM 创建等内建服务仍解析回定义 Home。
  - c. 反向或交叉的组合都不允许；再次授予时必须完整保留这些定义方环境。
  - d. 脚本 output writer 在输出计量后同步调用；其帧在触发它的 `print()` 处有异常展开边界，writer 试图暂停会被拒绝，不让原生调用半途挂起。
  - e. foreign 帧对全局名字的写入直接提交到定义方 Home 的模块环境；只有 `session_home` 与该 Home 相同的执行现场可以同步 dirty root registers 并清除标记。借用方 execution 不得把宿主变量写入自己的 root frame。
  - f. VM 管理操作以 `session_home` 对应的主程序、workspace、input、stdout 和账户为准；当前 defining Home 只决定活跃指令的定义环境。资源终止后保留 foreign 帧是合法现场，快照不得因此暴露定义方 locals 或把父子会话资源混用。
  - g. 函数与 native 的完成路径统一保留 `ReturnPayload`，由公共 continuation 决定普通值交付、`Vacuum` 物化为 `None` 或控制流分支；错误与暂停走各自独立通道。返回契约只在检查环节把裸返回的 `Vacuum` 视为 `None`，检查完成后仍交付原结果类别。
  - h. 普通函数（包括 schema 工厂）、native、addon 和 Print 的实参展开共享 `ArgumentPack`。调用目标用封闭 `Callable` 表示；rest 的消费起点和长度保存后供各阶段复用，不得分别重算。前插实参与公开 operands 进入同一收集路径。created objects、结果所有权和逻辑指令退休由公共 settlement 结算，立即完成的调用只退休一次。
  - i. **schema 声明与工厂捕获。** `via` 工厂仍为 `Callable::Script`。声明执行先创建 schema，在定义环境中从左到右求默认值，再创建工厂及其 capture，全部成功后才先提交 schema 名绑定、再提交工厂名绑定。默认表达式在两个新绑定提交前按既有词法环境解析。capture 通过 `CaptureOperand::Value` 读取定义现场寄存器并创建普通 cell；内部 capture 名不对脚本公开。之后重绑定公开 schema 名或离开定义作用域，都不能改变工厂捕获的 schema。
  - j. **共享受检 record 构造。** 工厂在普通实参绑定后构造临时 dict，并复用 `record(schema, data)` 精确转换完成最终字段检查和 record 构造。不得新增 `Callable::Factory` 或不检查字段契约的 record 构造路径。
  - k. **结构化契约编译与统一检查。** 所有注解位置共享受限的 `ContractExpr`，codegen 产生显式区分 `Omitted`、原子、schema 与单层 nullable 的 `ContractOperand`；运行时使用扁平、`Copy` 的 `Contract`，由同一个 `ContractCheckJob` 检查。`None` 契约、省略注解对应的 operand 和 `ReturnPayload::Vacuum` 是不同层次的事实。nullable 标记和内层 schema 递归参与结构相等；`Contract::schema_handle()` 把普通及 nullable schema 的子句柄统一提供给通用 Trace 和增量 GC。`function` 只接受 `Value::Function`，不等同于未来的通用 callable record；`record` 只接受 `Value::Record`。

### 3.4 资源计量、重入与跨 VM 值

14. **统一资源计量。** 一切会增长的脚本资源都必须有配额。脚本侧指令与动态操作必须经由 Meter、AccountRoute 和 AllocationReceipt，禁止事后补账、差值镜像及绕过资源许可；调试、异常、暂停和跨 VM 路径同样适用。内部 GC/销毁/图遍历费用由独立 EngineLedger 承担，不混入脚本工作量。具体契约见第 5 节。
15. **调度重入保护。** 调度入口有重入保护：同一 VM 不得被两个调度循环同时驱动（例如宿主在 `input_provider`/addon 回调里对同一 VM 再调 `run()`、`exec()` 或 `step()`）；不同引擎可以独立运行。观察回调有更严格的重入限制（不变量 21）。
16. **跨 VM 结构与名字边界。**
  - a. 跨 VM 的只有结构：record/schema 不携带名字，schema 相等按字段集与契约的结构比较；schema 声明名、注解名等标签是编译期诊断数据，只按词法可见性读取，闭包可继续使用可见标签。global/import 等写入遵守普通赋值的标签清理与传播规则，控制流不确定时退为匿名结构。
  - b. 外来代码（不同 `origin_vm`/Home 的代码）在当前 VM 的报错（属性提示、参数/返回契约、参数数量）一律退为结构描述与授予名，定义方的函数名、类型标签、参数名不得出现；外来代码的 `name_error` 使用不含具体名字的通用未定义消息，不得暴露定义方局部变量、闭包变量或模块变量名。
  - c. 新增值形式或跨层通道时，必须同样保证名字不随值越层。设计论证见[设计说明](design.zh-CN.md)第 6.4 节。

### 3.5 对象生命周期与状态所有权

17. **VM 回收与销毁。**
  - a. 引擎的账户图与永久计量结构不拥有 Python 宿主句柄；宿主通过弱引用持有 WasmHost/句柄，存活后代通过账户父子关系保留祖先配额链。
  - b. 不可达 VM 由 Python 弱引用回收和 Rust 增量 GC/销毁队列最终注销；自引用与跨 VM 环不得形成永久泄露。销毁/回收路径不得执行脚本、addon 或 output writer。
  - c. `dispose()` 可在任意状态级联注销目标子树；运行中目标在当前指令安全退出后停止，不执行目标脚本的 `finally`。已消耗的工作量、累计分配和 output 不退。
  - d. 普通被动堆值只要仍可从任一存活执行根或 pending Job 到达，就不得因创建方 VM 销毁而失效。显式销毁只撤销目标控制根，被动值由统一全图回收在根完整的安全点处理；编译期常量也遵守同一规则。VM/Home 的逻辑失效只作用于目标控制子树，不能借授予引用销毁外部定义环境；VFS 排他移交仍走独立协议。
  - e. 运行中销毁先记录停止请求，待当前逻辑指令退休、pending/foreign 帧脱离并回到驱动基准帧深后结算；输出或调试快照完成后再拆除现场，settle 与 disposed 事件恰好一次。
  - f. 通用 tracing、释放与所有权操作必须通过 `Value::as_handle()` 等统一句柄抽象覆盖所有值形态；禁止在通用清理路径维护部分类型清单。逐类型 match 只承担语义白名单或类型专属行为。
  - g. 当前 active Home 与 `session_home` 不同或 active Home 已脱离时，`session_home` 必须直接进入 GC 根集，不能依赖 caller 帧偶然保留。销毁只释放目标 session 拥有的 Home，不得释放借用的 foreign defining Home。
18. **模块加载与缓存。**
  - a. 模块导入复用调用方 VM 的帧栈与统一调度，不创建子 VM；名称解析、VFS 读取和模块缓存归属定义 Home，加载与缓存建立使用 caller/home 因果计量。
  - b. 只有模块帧成功完成后才能进入成功缓存；异常展开或 `exec()` 丢弃未完成执行时必须清理对应 Loading 状态，不得留下污染后续导入的半成品。
19. **VFS 依附、移交与操作检查。**
  - a. 一个 VFS 在任意时刻最多依附一台 VM；分离句柄只在未依附且未消费时可操作。`fs=` 只有 VM 创建全部成功后才消费句柄并提交依附，失败不得丢失工作区。
  - b. `take_fs()` 只允许 `done`、`error`、`resource_exhausted`、`terminated`；旧 VM、旧 Home 函数、旧绑定 native 与旧 VFS 句柄的所有文件访问都必须检查当前依附关系，取出后不得继续访问。原 VM 不再接受 `exec()`。失败时所有权保持不变。
  - c. VFS 不进入 VM 注册表，不持有配额或账户；模块根、模块缓存、IO、局部变量和函数 Home 不随 VFS 移交。VFS 方法像普通容器操作一样承担工作量与内存计量，但不检查 `max_workspace_*`。脚本 VM 句柄不提供文件代理，宿主可信文件管理是独立通道。
  - d. `max_workspace_*` 只是脚本文件内建对本次变更的策略检查，不是 VFS 容量或账户，由每台 VM 独立配置，不参与祖先或 caller/home 路线的继承收紧。VFS 句柄方法、宿主文件管理和 `fs=` 依附不得执行该检查；VM 可以依附已有超限工作区。文件内建拒绝变更时使用普通、可捕获的 `file_limit_error`，与执行账户耗尽无关，不终止 caller 或 target；失败与重试仍按同一路由计量。

### 3.6 调试与观察管线

20. **断点命中与暂停恢复。**
  - a. 断点检查必须位于统一指令计量与分发之前，只在 `stmt_start` 语句入口命中；命中不移动 PC、不执行脚本 `except/finally`，也不计尚未执行的指令。每条指令同时保存诊断用 `source_lines` 与独立的 `statement_lines`，后者标识其所属的真实源码语句。普通发射记录当前语句；隐式 `Return`、`Stop`、循环回跳与清理、异常/finally 控制等合成控制指令没有 statement line。`statement_starts` 是从有语句归属的指令派生的快速索引。语句结束必须取消未消费的 pending 入口，零指令语句不得把入口泄漏给后续指令。错误帧使用诊断行，断点、statement 单步、`next_line` 和 `last_line` 使用语句行；合成指令退休不更新 `last_line`。
  - b. 断点位置必须同时受目标 `origin_vm` 与源码身份约束。主源码位置按实际安装模块帧的 `source_id` 跨成功 `exec()` 重绑定，文件位置使用目标 VM 的规范化逻辑路径；外来授予代码不得误命中。
  - c. `paused` 是可恢复的非终态。恢复只豁免当前断点一次，不向祖先传播；断点表只保存位置纯数据，不得借调试配置改变 VM 的 GC 与存活配额。脚本驱动的断点表增长计入控制方的一般账户，不设目标专属数量上限，使用单一数据源的哈希索引保持命中查询与添加去重常数时间。枚举保持添加顺序，排序工作按实际条目数预先计量。
  - d. 脚本断点的 path 参数在规范化全程保持借用，包括失败与 abort 路径；只有规范化后的 Rust 字符串转移给注册表。宿主创建的临时 path 字符串仍由宿主持有并释放。对已销毁目标的添加、删除和枚举必须以普通 `runtime_error` 拒绝，且不得先修改注册表。
21. **观察事件与只读快照。**
  - a. 宿主观察只能报告已提交事实，不得报告推测中的执行：VM 创建事件只能在注册、层级计数与 VFS 依附提交后产生；状态事件跟随状态与调试现场提交；输出事件跟随 stdout 提交并先于转发。观察不得改变脚本语义或执行账户。
  - b. 普通事件按引擎同步投递、序号单调递增。每个观察会话得到独立的事件与嵌套数据副本，关闭后停止后续投递。sink 的普通 `Exception` 只关闭该会话，不得变成 addon 式 `host_error`；`BaseException` 仍是宿主进程级事件。
  - c. 观察回调只能关闭观察会话和读取只读快照，不得重入同一引擎的其他操作，包括创建、驱动、销毁、VFS 操作、新订阅或 `poll()`。
  - d. GC 销毁通知只能排队纯数据 tombstone，绝不能从回收路径调用观察 sink。投递延迟到 `poll()` 或安全引擎入口，同时保持序号顺序；待投递 GC 事件最多保留 1024 条，溢出清空队列并故障关闭观察会话。显式销毁不得再额外排队 GC tombstone。
  - e. `SericiteObservation.snapshot()` 按引擎内 ID 暴露存活 VM 的宿主安全快照，回调中也适用。不得返回或缓存 VM 句柄或上下文，不得授予驱动或修改权限，也不得保留引用阻碍 VM 回收。已销毁 VM 不能再快照。
  - f. 核心事件在提交时分配稳定单调序号；Python 使用 inbox 与每个观察会话的游标管理应用和投递。重复传输幂等，协议不一致转为受控 `internal_error`。sink 的 `BaseException` 交还宿主，其它观察者与未完成事件由 inbox 保留到后续安全入口，不重跑旧事实。观察快照使用独立的 shadow 预算，不写目标或祖先账户。
  - g. SCS1 生产端与 Python 解码端共用容器深度口径：最多展开 64 层，更深的子树生成 `<max depth>`；最深合法标量与占位符必须可解码。每个局部变量独立使用 1000 节点的详细投影预算，这不是整条 SCS1 消息的线上节点上限。核心成功生成的合法快照不得因双端边界漂移变成宿主 `internal_error`。

### 3.7 宿主实现边界

22. **显式任务栈与宿主栈解耦。**
  - a. `run()`、`exec()`、`step()` 和 `step_instruction()` 共用根 `RegisterVm` 的 trampoline。后代 `VmRunJob` 保存在根 execution 的计量任务栈中，当前任务切换为常数时间；VM 嵌套深度不得增加 Rust/WASM 调用深度。
  - b. `VmRunSlot` 是 native 与任务栈之间的唯一所有权边界。扩容预留先于任务迁移；空槽仍追踪 target；完成值在被父级收养前由 completion 追踪并提供清理路径，continuation 只提交一次。目标必须先完成 settle，才能交付 run completion。
  - c. host-call、调试让出、GC 与增量销毁都识别同一任务栈。statement 单步跨让出保存起点帧深与已执行状态；`exec()` 抽出 execution 时必须连同完整任务栈一起保留。
  - d. 程序上下文查找、调用帧追踪和循环导入诊断使用迭代遍历；调用帧、stdout 分块与 output-writer 链的自动析构不得递归。语言配额正常生效不得依赖 WASM Trap 或宿主栈溢出。
  - e. 程序只读解析统一经过 fallback、当前 `ProgramContext`、`ProgramStore` 的顺序，已 checkout 不等于身份丢失。临时 checkout 由闭包式助手持有，正常与错误返回都必须恢复；双程序解析中内层失败不得遗失外层程序。
  - f. `run()`、`exec()` 与 VFS 移交采用 prepare–commit–settle：能在移动前完成的校验、计费与容量预留必须先完成；所有权一旦移动就必须立即由 job/lease 持有，后续可失败的准备、提交与清理统一汇入结算，不得由 `?` 直接丢弃现场。`take_fs()` 必须先验证 session workspace 一致性并完成账目迁移预检，失败时双方状态与账目保持不变。
  - g. `SessionView` 始终描述会话状态，其中 stdout 是当前累计保留输出。核心 `exec()` 不把增量结果写回视图；Python `VMHandle.exec()` 根据投递前的累计长度截取本次新增输出，宿主缓存、`stdout()` 与快照因此共用同一口径。

### 3.8 数值与格式化

23. **原始数值与展示布局分离。**
  - a. 格式说明的语法解析只有一个实现来源，数值转换与展示布局分阶段处理。需要定点或有效数字舍入时，从原始精确数值构造规范十进制表示，最终只舍入一次；最短往返文本不得反向用于推定原值的十进制数量级。任意精度整数使用浮点呈现时不得收窄为 binary64。
  - b. 整数与浮点共享数值补零、分组和对齐的布局规则。数值补零进入分组数字序列，普通填充不参与；宽度、分组和指数长度使用受检计算，科学计数指数不得按固定位数截断。
  - c. 格式化各阶段遵守统一资源计量与可恢复 Job 规则，按规模的处理和临时存储必须计量。公开格式语法与输出契约由[脚本手册](manual/scripting/reference/01-language.zh-CN.md#f-string-与格式化)权威定义。

## 4. 脚本接口

脚本可见的内建函数以[内建函数](manual/scripting/reference/05-builtins.zh-CN.md)为准，值方法以[值类型接口](manual/scripting/reference/06-types.zh-CN.md)为准，文件路径与目录共同规则以[文件与目录](manual/scripting/reference/07-files.zh-CN.md)为准；VM/VFS 句柄方法与 VM 状态以 [VM](manual/scripting/reference/09-vm.zh-CN.md) 和 [VFS](manual/scripting/reference/10-vfs.zh-CN.md) 参考为准。对这份接口，这些名字的编译器/原生分发白名单有唯一来源（不变量 11）；容器与字符串方法走封闭的原生分发，不暴露任意宿主属性。全局内建、类型关键字的直接糖形式、契约原子和保留名角色由同一份静态 builtin spec 派生。`.new`、`tuple.from_float`、`dict.from_record`、`schema.from_record` 等限定内建函数的已登记路径共用一份静态描述，供语法解析和 native 查找使用；限定路径不会成为运行期值。

错误 kind 与固定的编译期过滤组由 Rust 错误注册表集中定义。编译器接受具体可捕获 kind 与固定组名，把组展开为 handler 表中的实际 kind，并拒绝未知过滤名字与始终不可捕获的 kind；组名不会成为运行期错误 kind。`compile_resource_exhausted` 表示局部编译会话耗尽；`resource_exhausted` 的运行时可捕获性由来源 VM 决定（不变量 10），`file_limit_error` 则是与执行账户耗尽无关的普通可捕获错误。完整 kind 清单与固定组成员见[脚本错误与异常参考](manual/scripting/reference/08-errors.zh-CN.md)。

## 5. 资源配额

配额由 `SericiteLimits` 定义，字段清单与默认值见 [Python 宿主 `SericiteLimits` 参考](manual/host-python/reference/01-engine-and-limits.zh-CN.md#sericitelimits)。编译配额由 `CompileLimits` 定义。本节只讲计费模型。

### 5.1 基本规则

- 子 VM 默认继承父 VM 的执行配额，`VM()` 参数只能收紧这些配额；Python 侧累计字段用 `None` 表示本层不设上限，脚本侧用 `-1`。三个 `max_workspace_*` 字段是每台 VM 独立的外存操作配置，不参与继承收紧。
- 只有累计配额字段接受无限值；`max_live_descendants`、`max_nesting_depth`、`max_frames` 与工作区等结构性字段始终有限。
- 有效 `CompileLimits` 随 Account 保存，子 VM 继承并在完整 caller/home 路由上逐项收紧；root、`exec()`、脚本 `VM()` 与 import 不得各自回退到另一套默认值。局部编译用量仍按每次编译独立计算。
- 工作量、累计分配、输出和子 VM 消耗计入所有相关祖先，祖先链上任一有限环节超限即失败；无限账户仍持续累计账本。
- 存活堆账与累计分配账分开：回收可降低存活量，但累计分配、工作量和输出不退款。内存账是 Sericite 自管对象的逻辑容量，不等同于宿主进程 RSS。
- `max_workspace_*` 只在脚本文件内建中使用工作区依附 VM 的独立配置，比较操作前后当前工作区的文件数、单文件字节和总存储量，允许收缩和不进一步扩张的操作；VFS 现有规模不阻止依附，VFS 句柄与宿主管理不执行该检查。
- O(n) 及以上的工作按规模折价计入工作量或相应资源，不能按一条指令打发。

### 5.2 时间成本：预付或增量

- 每条指令的基础成本由统一 Meter 处理。
- 原生操作与长操作必须显式声明工作量与分配；常量成本也必须明确写出，不能省略。
- 可预估的动态成本在执行前扣除。复制、渲染、比较、快照、VFS 与模块操作按节点或小片扣除，不能完成后补账。
- 长操作拆成有界调度片并保存显式进度：已完成的工作不退款，尚未执行的片不收费；外部副作用遵循准备—提交协议，恢复时不重复提交。
- 参数验证、成本估算、失败路径和结果构造也属于工作，不能成为免费通道。
- GC、图遍历与销毁的内部费用由 EngineLedger 的 work/scratch 承担，不增加脚本账户的 work。

### 5.3 空间成本：所有者与许可

- 每次已提交分配都对应账户路由与数量（AllocationReceipt）；对象释放或所有权转移时据此更新账本。
- 工作量、live 堆字节、对象数、输出、容器规模和文件内建变更各有独立口径；一般单值和结构性限制按本次操作的 caller/home/target 有效配置共同检查，`max_workspace_*` 只使用工作区依附 VM 的配置，不沿路线联合收紧。VFS 及其操作的一般内存费用仍按账户路线计入相关祖先。
- 容器的逻辑分配通过计量容器和受控原生操作处理，不要求包装宿主语言对象。
- 单次收费先检查路由上的全部账户再统一提交。被拒绝的新收费不部分入账，已经发生的工作收费保留。
- 宿主直接预置或管理资源走显式 trusted 通道；脚本不能借这条通道绕过许可。工作区变更在路径、冲突、配额和内存准备完成后才提交，失败保持原子性。

### 5.4 因果路由与结果归属

- 调用开始时由 caller、home、target 构造 AccountRoute，执行作用域中的每条指令都使用它。
- 共享祖先在一次因果收费中只计一次；跨兄弟 VM 不做特殊差值镜像。
- VM 方法的执行通常由 target 与 caller 联合约束；返回值的所有权只进入实际 caller 的路由。
- 例外：终态 target 的只读句柄操作不再执行 target 代码，只由 caller 计量；写入与驱动操作不适用这个例外。
- `dispose()` 的脚本方法调用按普通 caller-only 管理操作计量，不向待销毁 target 收费。存活子树的遍历、注销、对象图拆除和临时容器等内部销毁成本由 EngineLedger 承担，不增加 caller 或 target 的脚本 work。子树内部逐个注销时不重复更新祖先计数，而是整批注销后向子树外部祖先退还一次。
- 断点添加、删除与枚举同样是 caller-only 管理工作：路径校验、存储和结果构造只计入控制方的一般账户，不消耗目标执行账。重复添加不分配新条目；不设目标专属数量上限，命中查询保持常数时间。
- 逃逸函数或 native 的 home 已销毁时，调用以 `runtime_error` 拒绝；记账祖先解析缺失则意味着内部不变量破坏，必须显式 `internal_error`，不得把缺失节点当成路由终点。
- 授予函数创建的子 VM 是空环境，树位置按因果挂在触发方下，执行配额在 home 与 caller 之间逐项收紧；新 VM 的三项外存操作配置仍独立，不参与这项收紧。
- 模块导入在 caller、home 与祖先路由上计费；导入的 VFS 读取和模块缓存归属定义 Home。

### 5.5 新增语言功能的检查清单

新增 opcode、native、VM 方法或跨边界通道时，依次回答：

1. **工作量是什么？** 是否包含验证、排序、复制、哈希、比较、异常文本和宿主原语的隐藏复杂度？
2. **何时收费？** 能否预付？若不能，是否已拆成可中断的小片，而不是完成后补账？
3. **资源属于谁？** 新对象、队列项、目录项或临时结构由哪个所有者计量，是否需要许可或 receipt？
4. **谁触发、谁接收？** home、caller、target 和结果归属是否分别明确？
5. **异常路径怎样？** 失败、暂停、恢复、调试和跨 VM 调用是否仍走同一 Meter 与路由？
6. **测试是否隔离？** 是否用操作前后 checkpoint 覆盖小规模/大规模、紧配额、中途失败和变更前阻断，而不是只看整个 VM 的总账？

## 6. 实测性能

性能基准入口汇总在 [benchmarks/README](../benchmarks/README.zh-CN.md)，覆盖编译、root 与嵌套 VM 创建、多类执行负载以及运行/单步调试。墙钟时间、退休指令数、运行工作量和编译工作量分别报告。结果只代表当前机器、工作负载和 WASM 构件，不构成跨平台性能承诺；比较实现变化时，应在同一机器、同一 Python/Wasmtime 版本和相同配额下重复运行，并同时检查语义与预算测试。

## 7. 当前实现能力概览

- 内建类型：int、float、str、bool、None、list、dict、tuple；运算符、比较、成员判断、短路逻辑。
- record 与 schema：`schema` 定义运行期结构契约（字段 + 每字段契约），`via` 添加在定义时捕获 schema、支持尾部字段默认值的普通工厂。record 支持点号成员访问，形状固定；`record.new`（糖形式 `record(...)`）执行字典到 record 的精确转换，`dict.from_record` 执行反向浅转换，`schema.from_record` 取出 record 持有的 schema。注解作为运行期契约真实执行，支持 `None`、单层 `?T`、`function`、`record` 和 schema 引用；schema 声明名和注解名是仅用于报错文本的编译期标签。
- 控制流：`if/elif/else`、`while`、`for ... in ...`、`for ... by ...`、`break/continue`、`try/except/else/finally`、`raise`、条件表达式、result-else，以及具有独立作用域的列表/字典推导式。
- 函数：定义、递归、位置与关键字参数、默认参数、`*args`/`**kwargs`、`*`/`**` 实参展开、`global`/`nonlocal` 声明、装饰器、独立调用帧、按引用捕获的词法闭包；裸返回产生真空，普通调用物化为 `None`，result-else 与函数迭代可显式观察。
- VM 套 VM：任意层可创建子 VM，子 VM 不感知层深；父 VM 可给子 VM 预置文件、喂输入、设置断点、单步调试（语句级与指令级）、快照、终止。
- 宿主观察：`engine.observe()` 报告整棵 VM 树已提交的创建、状态、输出与销毁事件；观察会话还可按 VM ID 读取只读快照，而不取得驱动权限。
- 能力授予（addon）：Python 宿主向 root VM 注入函数，任意层 VM 向下一层授予函数；跨宿主边界双向深拷贝、纯数据类型白名单。
- 资源治理：见上节；`compile_resource_exhausted` 与运行资源错误分开，文件内建限制拒绝变更时使用 `file_limit_error`。
- VFS 与模块：每台 VM 默认自带空白纯文本 VFS；分离工作区可预置文件、排他移入 VM，并在终态后取回；模块支持 VFS 模块、包与相对导入，复用统一执行、调试与配额路径。
- Python 宿主与 CLI：单 root 引擎、宿主 VFS 句柄、输入输出回调、完整 CLI、REPL、多文件项目装载和可信 addon 配置均可用。当前发布形态只有 Python 宿主，其他语言宿主尚未提供。

明确的取舍：更多容器方法、链式比较等暂不支持——它们属于易用性或表达力问题，按需逐步加入，不影响设计主线。

## 8. 已知边界与语义偏差

- 宿主 callback 内部的执行耗时与内存由宿主自律，不按工作量或指令计费；引擎执行的 addon 参数与返回值复制按节点计入工作量，返回结构还受节点预算、深度和值域限制。
- 内存账描述 Sericite 自管对象、容量、有效载荷、编译临时对象和任务 continuation 的逻辑字节，不冒充宿主进程 RSS；存活堆可在回收后下降，累计分配与工作量不退款。工作区存储量是独立口径。
- 渲染结果受 `max_text_codepoints`、输出字节和工作量约束；即使输入字符串本身未超限，最终渲染仍可能超限并抛出当前 VM 不可捕获的 `resource_exhausted`；传播到其他 VM 后按跨 VM 资源错误规则处理（不变量 10）。
- 安全渲染只跟踪当前祖先链：祖先链上再次出现同一对象时使用占位符，真正的循环使用 `[...]`、`(...)`、`{...}` 或 `record(...)`；无环共享引用在兄弟元素或不同参数中各位置完整展开。
- `for ... in ...` 遍历 list 为活视图、遍历 dict 为键快照；`for ... by ...` 反复调用普通函数，以正常值为元素、以真空为耗尽。
- 自动 VM 回收不保证立即发生：Python 弱引用清理与 Rust 增量 GC/销毁队列可能晚于最后一次显式引用，且时机不与语句或作用域边界绑定。观察还增加第二层延迟：GC tombstone 排队后只由 `poll()` 或后续安全引擎入口投递；队列有界，溢出会使观察会话故障关闭。
- 单次收费先检查路由上的全部账户再统一提交；被拒绝的新收费不会只落入部分账户，已经完成的工作收费则保留。
- 跨 VM 调用共享祖先只计一次；完整计费规则见第 5.4 节。
- 编译会话可以计量中止，但编译过程目前不是外部可恢复 continuation。

## 9. 明确暂不支持

文档所列封闭集合之外的字符串、列表、字典与元组方法、仅关键字参数、集合推导式、生成器表达式、字面量中的 `*`/`**` 展开、带星号解构、链式比较、切片赋值、通配符 import、`del`、schema 方法/继承、不带 `via` 的 schema 字段默认值、直接调用 schema、`dict.from_schema`、`schema(data)` 和动态契约编码均不支持。
