# Sericite 架构说明

本文描述 Sericite-PY（Python 参考实现）的内部结构与当前实现状态。设计理念见 [design](design.zh-CN.md)；语言行为见[脚本手册](manual/scripting/README.zh-CN.md)；安全边界见[安全模型](security.zh-CN.md)。

## 1. 执行管线

```text
源码 → ast.parse → 节点白名单校验 → 编译为内部指令流 → 引擎调度循环逐指令执行
```

全程不使用 `exec`/`eval`。源码执行天然经过统一的计量、IO 与调试控制面，而不是"禁用了几个危险名字"。

## 2. 模块结构

| 模块 | 职责 |
|---|---|
| `isa` | 指令、代码单元与异常 handler 表定义（栈式虚拟机） |
| `compiler` | AST 白名单与 except kind 校验 + 编译为指令流（唯一源码入口）；含静态栈深度分析，保证异常捕获时栈可安全截断 |
| `engine` | 调度循环、帧/求值栈、运算语义、异常展开（跨帧/跨 VM）、内建函数、VM 生命周期与 exec 投递、资源配额、调试快照与观察事件分发 |
| `accounting` | 因果记账路由、统一 Meter、原子收费与一次性资源变更许可 |
| `vfs` | 可移交工作区的纯内存、纯文本文件系统（平坦文件字典 + 直接子项目录树、名称元数据与子树聚合统计，供递归目录操作预付成本）；VFS 不持有配额或账户，依附关系由引擎排他管理 |
| `io` | 每个 VM 独立的虚拟输入与输出（输出字节上限与可选缓冲；脚本输入变更需许可，宿主预置走显式 trusted 通道）。stdout 提交与转发分离：观察事件跟随前者、先于后者。输出可经显式配置的 writer 转发：脚本侧见 [VM 输出参考](manual/scripting/reference/06-vm.zh-CN.md#输出转发与缓冲)，宿主侧 root 回调见[引擎输入与输出参考](manual/host-python/reference/01-engine-and-limits.zh-CN.md#输入与输出) |
| `errors` | `SericiteError`、集中管理的错误 kind 注册表与固定的编译期 except 过滤组 |
| `events` | 公开的 `SericiteEvent` 数据与 `SericiteObservation` 会话生命周期、关闭、故障状态、轮询及只读快照入口 |
| `cli` / `__main__` | 命令行入口：源码读取、静态可达项目模块与显式包含文本的过滤 VFS 快照及来源行号映射、同目录或当前目录的默认可信 addon 发现、显式 addon 覆盖与禁用、root argv 初始化、一次性执行与基于持久 `exec()` 的 REPL、宿主侧诊断。不改变编译、调度或隔离不变量（命令行契约见 [CLI 参考](manual/cli/reference/01-cli.zh-CN.md)） |

`compiler` 包按内聚职责拆分为：

- `_rules`：白名单表、运算符映射、保留名与 VM/VFS 方法名
- `_validate`：AST 白名单与 except kind 校验
- `_scopes`：词法作用域与 cell 分析
- `_stack`：静态栈深度分析，保证异常捕获时栈可安全截断
- `_compiler`：产出指令流的 `_Compiler`
- `__init__`：持有 `compile_source`，编排整个编译流水线

`engine` 包按内聚职责拆分为：

- `_model`：limits、帧、函数、schema/record、模块对象、原生包装、VMContext 与 VM/VFS 句柄
- `_values`：值语义、渲染、契约 helper、FFI 深拷贝
- `_core`：生命周期、入口文件读取、调度循环、异常展开、调用机制、VFS 依附/取出、状态提交与观察分发
- `_builtins`：内建函数、子 VM 与分离 VFS 创建
- `_operators`：运算/索引/属性语义，容器、record 与句柄原生方法
- `_modules`：模块名、VM 模块根与 VFS 路径解析、包与模块帧、导入续跑、loading/成功缓存及 home 路由计量
- `_hostdbg`：VM 句柄方法计费、调试快照
- `_vfs`：分离 VFS 句柄的校验、调用方计量与文件操作分发
- `__init__`：组装 `SericiteEngine` 并 re-export 公开 API

## 3. 设计不变量

修改引擎时必须保持以下不变量（编号仅为引用方便）：

1. 所有 VM 必须由同一个 `SericiteEngine` 直接执行，不能为每个层级再套一层解释器。嵌套 VM 只是同一引擎里的另一个执行上下文，这是"创建子 VM 便宜"的结构基础（实测见 [benchmarks/vm_creation.py](https://github.com/LeoLoudWarden/sericite/blob/main/benchmarks/vm_creation.py)）。
2. 子 VM 不得隐式读取父级或宿主 stdin，也不得直接向宿主 stdout 写入；子 VM 的文件系统默认全新空白，不共享父级任何文件。只有显式移交分离 VFS 才能改变工作区来源，且必须遵守不变量 19 的排他所有权。
3. 子 VM 默认不能取得父级局部变量、父级句柄、宿主对象或 Python 反射入口。
4. 脚本能力通过受控原生函数和 VM 句柄方法提供，不能暴露任意 Python 属性。
5. 执行必须经由内部指令流与统一调度循环；`run()`、`exec()`、`step()`、`step_instruction()` 共享同一条执行路径，不允许旁路执行语义。`run()` 不做逐语句快照，快照只在显式 `step()/snapshot()` 时生成。
6. 新语法必须先过编译器白名单，再编译为指令；禁止为了省事引入 `exec`/`eval`。
7.
  - a. 错误和调试视图只能包含逻辑源码位置及安全值，不能默认透传宿主 traceback 或真实路径；脚本无法感知自己的 VM 嵌套深度。
  - b. 宿主 `RecursionError` 转换为 `resource_exhausted`，`OverflowError` 转换为 `conversion_error`，原生宿主异常不得直接进入脚本。
  - c. `SericiteError.filename` 内嵌引擎级 `vm_id`，仅宿主可见。面向脚本的错误面 `except kind as e` 的绑定值、快照 `error` 视图、消息文本中不得包含泄漏通道。
  - d. 调用栈在异常展开前捕获，并按 VM 分别保存；同 VM 重抛保留原栈，跨 VM 不拼接或覆盖另一层现场。
  - e. 帧名遵守不变量 16 的净化规则；其他 VM 定义侧代码的行号脱敏为 `None`，错误点的 `error.line` 取脱敏后的错误点帧。
  - f. 损坏的调用方 `pc` 以未知行号降级，不得抛出诊断侧异常。
  - g. 调用栈捕获、快照与脚本 record 物化均纳入计量。
  - h. 诊断构造中耗尽配额时：普通错误可转为当前 VM 的 `resource_exhausted`；原错误已是 `resource_exhausted`、`internal_error` 或 `host_error` 时，保留原错误并以空调用栈降级，不得递归替换。
8. 新增能力时同步考虑隔离、资源记账、生命周期和调试语义，不只做语法可运行。所有动态消耗必须进入统一 Meter 与 AccountRoute；子 VM 的消耗必须计入祖先。
9. Sericite 值语义由引擎助手函数定义，不直接继承 Python 运算符的隐式行为（如 bool 不参与算术）。
10.
  - a. 当前 VM 或其任一祖先产生的 `resource_exhausted` 不可被脚本 try/except 捕获——脚本不能吞掉自身或祖先的执行预算。
  - b. 来自另一台已终止 VM 的 `resource_exhausted` 可被仍存活的父级捕获。
  - c. `internal_error` 始终不可捕获。
  - d. 跨 VM 资源错误内部记录因果路由上实际超限账户所属的 VM，该标识不得进入脚本可见值。
  - e. 文件数、单文件大小与文件存储约束是 VM 对本次 VFS 操作的限制，不是 VFS 账户。拒绝变更时使用普通、可捕获的 `file_limit_error`，与执行账户耗尽无关，不终止 caller 或 target；失败与重试仍按同一路由计量。
11. VM/VFS 句柄方法白名单都只有一个来源（编译器侧定义），引擎侧引用它们，两边不得分叉。
12.
  - a. 宿主边界（FFI）必须双向深拷贝 + 类型白名单（None/bool/int/float/str/list/dict/tuple 递归）：句柄、函数、record/schema、宿主原生对象一律不得越界。
  - b. FFI 异常契约：宿主回调只能通过抛契约 kind 的 `SericiteError` 报告失败；契约之外的任何 `Exception` 都视为治理失败，当前 VM 以不可捕获的 `host_error` 终止。完整契约见 [addon 回调失败契约](manual/host-python/reference/04-addons.zh-CN.md#回调失败)。
  - c. VM 之间的函数授予在同一引擎信任域内按引用传递，不拷贝。
13.
  - a. 授予的 sericite 函数执行在**调用方 VM 的帧栈**上，指令计入调用方及祖先。
  - b. 函数同时保留**定义方环境**：定义方函数的闭包 cell、定义方 VM 的模块变量、定义方已持有的授予函数环境，以及定义方 VM 的内建服务（IO/文件系统/子 VM 创建均解析回定义 VM，即函数的 home）。
  - c. 反向或交叉的组合都不允许；再次授予时必须完整保留这些定义方环境。
  - d. 脚本 output writer 在输出计量后同步调用；其帧在触发它的 `print()` 处有异常展开边界，writer 试图暂停会被拒绝，不让原生调用半途挂起。
14. 一切会增长的资源都必须有配额。所有指令与动态操作必须经由 Meter 和 AccountRoute，禁止事后补账、差值镜像及绕过资源许可；调试、异常、暂停和跨 VM 路径同样适用。具体契约见第 5 节。
15. 调度入口有重入保护：同一 VM 不得被两个调度循环同时驱动（例如宿主在 `input_provider`/FFI 回调里对同一 VM 再调 `run()`、`exec()` 或 `step()`）。
16.
  - a. 跨 VM 的只有结构：record/schema 不携带名字，schema 相等按字段集与契约的结构比较；类名、注解名等标签是编译期、作用域本地的诊断数据，出作用域即失效。
  - b. 外来代码（`origin_vm` 不同的 CodeUnit）在当前 VM 的报错（属性 hint、参数/返回契约、参数数量）一律退为结构描述与授予名，定义方的函数名、类型标签、参数名（以位置序号替代）不得出现；外来代码的 `name_error` 使用不含具体名字的通用未定义消息，不得暴露定义方局部变量、闭包变量或模块变量名；
  - c. 新增值形式或跨层通道时，必须同样保证名字不随值越层。设计论证见[设计说明](design.zh-CN.md)第 6.4 节，脚本可见语义见[脚本参考：record 与 schema](manual/scripting/reference/01-language.zh-CN.md#record-与-schema)。
17.
  - a. 引擎的 VM 索引与永久计量结构不得拥有 `VMContext`；句柄与执行环境持有它，存活后代通过记账路由保留祖先配额链。
  - b. 不可达上下文由 Python GC 经 finalizer 最终注销，自引用与跨 VM 环不得形成永久泄露；finalizer 不得执行脚本、FFI 或 output writer。
  - c. `dispose()` 可在任意状态级联注销目标子树；运行中目标在当前指令安全退出后停止，不执行目标脚本的 `finally`。
18.
  - a. 模块导入复用调用方 VM 的帧栈与统一调度，不创建子 VM；名称解析、VFS 读取和模块缓存归属定义方 home，加载与缓存建立使用 caller/home 因果计量。
  - b. 只有模块帧成功完成后才能进入成功缓存；异常展开或 `exec()` 丢弃未完成执行时必须清理对应 loading 状态，不得留下会污染后续导入的半成品。
19.
  - a. 一个 VFS 在任意时刻最多依附一台 VM；分离句柄只在未依附且未消费时可操作。`fs=` 只有 VM 创建全部成功后才消费句柄并提交依附，失败不得丢失工作区。
  - b. `take_fs()` 只允许终态；旧 VM、旧 home 函数、旧绑定 native 与旧 VFS 句柄的所有文件访问都必须检查当前依附关系，取出后不得继续访问。原 VM 不再接受 `exec()`。失败时所有权保持不变。
  - c. VFS 不进入 VM 注册表，不持有配额或账户；模块根、模块缓存、IO、局部变量和函数 home 不随 VFS 移交。脚本 VM 句柄不提供文件代理，宿主可信文件管理是独立通道。
20.
  - a. 断点检查必须位于统一 `_execute_one()` 的指令计量与分发之前，只在 `stmt_start` 语句入口命中；命中不移动 PC、不执行脚本 `except/finally`，也不计尚未执行的指令。
  - b. 断点位置必须同时受目标 `origin_vm` 与源码身份约束。主源码位置按实际安装模块帧的 `source_id` 跨成功 `exec()` 重绑定，文件位置使用目标 VM 的规范化逻辑路径；外来授予代码不得误命中。
  - c. `paused` 是可恢复的非终态。恢复只豁免当前断点一次，不向祖先传播；断点表只保存位置纯数据，不得借调试配置改变 VM 的 GC 与存活配额。脚本驱动的断点表增长计入控制方的一般账户，不设目标专属数量上限，命中查询保持常数时间。
21.
  - a. 宿主观察只能报告已提交事实，不得报告推测中的执行：VM 创建事件只能在注册、层级计数与 VFS 依附提交后产生；状态事件跟随状态与调试现场提交；输出事件跟随 stdout 提交并先于转发。观察不得改变脚本语义或执行账户。
  - b. 普通事件按引擎同步投递、序号单调递增。每个观察会话得到独立的事件与嵌套数据副本，关闭后停止后续投递。sink 的普通 `Exception` 只关闭该会话，不得变成 FFI 式 `host_error`；`BaseException` 仍是宿主进程级事件。
  - c. 观察回调只能关闭观察会话和读取只读快照，不得重入同一引擎的其他操作，包括创建、驱动、销毁、VFS 操作、新订阅或 `poll()`。
  - d. GC finalizer 只能注销上下文并排队纯数据 tombstone，绝不能调用观察 sink。投递延迟到 `poll()` 或安全引擎入口，同时保持序号顺序。显式销毁不得再额外排队 GC tombstone。
  - e. `SericiteObservation.snapshot()` 按引擎内 ID 暴露存活 VM 的宿主安全快照，回调中也适用。不得返回或缓存 VM 句柄或上下文，不得授予驱动或修改权限，也不得保留引用阻碍 VM 回收。已销毁 VM 不能再快照。

## 4. 脚本接口

脚本可见的内建函数与容器方法以[通用内建](manual/scripting/reference/02-builtins.zh-CN.md)、[值类型方法](manual/scripting/reference/03-types.zh-CN.md)和[文件与目录](manual/scripting/reference/04-files.zh-CN.md)参考为准；VM/VFS 句柄方法与 VM 状态以 [VM](manual/scripting/reference/06-vm.zh-CN.md) 和 [VFS](manual/scripting/reference/07-vfs.zh-CN.md) 参考为准。引擎侧对这份接口只承担两条内部职责：这些名字的编译器白名单有唯一来源（不变量 11）；容器与字符串方法走封闭的原生分发，不暴露任意 Python 属性。方法调用的计费规则见第 5 节。

错误 kind 与固定的编译期过滤组由 `errors` 模块集中注册。编译器接受具体可捕获 kind 与固定组名，把组展开为 handler 表中的实际 kind，并拒绝未知过滤名字与始终不可捕获的 kind；组名不会成为运行期错误 kind。`resource_exhausted` 的运行时可捕获性由来源 VM 决定（不变量 10），`file_limit_error` 则是与执行账户耗尽无关的普通可捕获错误。完整 kind 清单与固定组成员见[脚本错误与异常参考](manual/scripting/reference/05-errors.zh-CN.md)。

## 5. 资源配额

配额由 `SericiteLimits` 定义，字段清单与默认值见 [Python 宿主 `SericiteLimits` 参考](manual/host-python/reference/01-engine-and-limits.zh-CN.md#sericitelimits)。本节只讲计费模型。

### 5.1 基本规则

- 子 VM 默认继承父 VM 配额，`VM()` 参数只能收紧。
- 只有累计配额字段接受用 `-1` 表示不设上限；存活数量字段 `max_descendant_vms` 与其他结构性字段始终有限。
- 指令、内存和子 VM 消耗计入所有祖先，祖先链上任一有限环节超限即失败；无限账户仍持续累计账本。
- 内存总账是近似高水位，只增不减；闭包 cell 与捕获环境也计入。`max_fs_storage_bytes` 则比较操作前后当前文件世界的近似规模，允许收缩和不进一步扩张的操作，不把这个当前规模误记成 VFS 自己的累计账。
- O(n) 及以上的工作按规模折价计入 `instruction_count`，不能按一条指令打发。

### 5.2 时间成本：预付或增量

- 每条指令的基础成本由统一 Meter 处理。
- native 必须显式声明 `home`、`work`、`allocation`；常量成本也必须明确写出，不能省略。
- native 的 `work`、`allocation`、`execute` 回调统一接收每次调用创建的 `_NativeCall` 作为内部首参数，参数绑定使用移除该首参数后的公开签名。caller、caller/home/target Meter 与 `AllocationPermit` 只经该上下文传递，不注入脚本 `kwargs`，也不占用公开参数名。
- 可预估的动态成本在执行前扣除。复制、渲染、比较、快照等复合过程按节点或小片扣除，不能完成后补账。
- 参数验证、成本估算、失败路径和结果构造也属于工作，不能成为免费通道。

### 5.3 空间成本：所有者与许可

- IO/VFS 的脚本资源变更必须消费一次性 `AllocationPermit`；许可绑定所有者、资源类别和数量，不能复用或挪作他用。
- VFS 只提供文件树与当前规模元数据；文件操作上限来自本次因果路由上的 VM limits，并在 caller/home/target 及祖先间共同收紧。
- 容器等逻辑分配由可信原语通过 Meter 处理，不要求包装每个 Python 容器。
- 单次收费先检查路由上的全部账户再统一提交。被拒绝的新收费不部分入账，已经发生的工作收费保留。
- 宿主直接预置或管理资源走显式 trusted 通道；脚本不能借这条通道绕过许可。

### 5.4 因果路由与结果归属

- 调用开始时由 caller、home、target 构造 AccountRoute，执行作用域中的每条指令都使用它。
- 共享祖先在一次因果收费中只计一次；跨兄弟 VM 不做特殊差值镜像。
- VM 方法的执行通常由 target 与 caller 联合约束；返回值的所有权只进入实际 caller 的路由。
- 例外：终态 target 的只读句柄操作不再执行 target 代码，只由 caller 计量；写入与驱动操作不适用这个例外。
- `dispose()` 是另一种 caller-only 管理操作：按存活子树规模预付遍历、注销与临时容器成本，不向待销毁 target 收费。子树内部逐个注销时不重复更新祖先计数，而是整批注销后向子树外部祖先退还一次。
- 断点添加、删除与枚举同样是 caller-only 管理工作：路径校验、存储和结果构造只计入控制方的一般账户，不消耗目标执行账。重复添加不分配新条目；不设目标专属数量上限，断点表增长仍受控制方普通资源预算约束，命中查询保持常数时间。
- 逃逸函数或 native 的 home 已销毁时，调用以 `runtime_error` 拒绝；记账祖先解析缺失则意味着内部不变量破坏，必须显式 `internal_error`，不得把缺失节点当成路由终点。
- 授予函数创建的子 VM 是空环境，树位置按因果挂在触发方下，配额在 home 与 caller 之间逐项收紧。

### 5.5 新增语言功能的检查清单

新增 opcode、native、VM 方法或跨边界通道时，依次回答：

1. **工作量是什么？** 是否包含验证、排序、复制、哈希、比较、异常文本和宿主原语的隐藏复杂度？
2. **何时收费？** 能否预付？若不能，是否已拆成可中断的小片，而不是完成后补账？
3. **资源属于谁？** 新对象、队列项、目录项或临时结构由哪个所有者计量，是否需要许可？
4. **谁触发、谁接收？** home、caller、target 和结果归属是否分别明确？
5. **异常路径怎样？** 失败、暂停、恢复、调试和跨 VM 调用是否仍走同一 Meter 与许可？
6. **测试是否隔离？** 是否用操作前后 checkpoint 覆盖小规模/大规模、紧配额、中途失败和变更前阻断，而不是只看整个 VM 的总账？

## 6. 实测性能

以下最近一次实测均使用 Intel i3-9100、Linux x86_64、CPython 3.13.13（2026-11-08）。所有数值均为多轮测试的中位数。

| 操作 | 实测成本 | 复现脚本 |
|---|---:|---|
| 脚本内创建子 VM | ~105 µs/VM | [vm_creation.py](../benchmarks/vm_creation.py) |
| 宿主侧创建并运行 root VM | ~73 µs/VM | [vm_creation.py](../benchmarks/vm_creation.py) |
| 用 `run()` 执行代表性计数循环 | ~0.93 µs/指令 | [instruction.py](../benchmarks/instruction.py) |
| 用 `step_instruction()` 执行同一循环 | ~3.67 µs/指令（`run()` 的 3.89 倍） | [debugging.py](../benchmarks/debugging.py) |
| 用 `step()` 执行同一循环 | ~7.84 µs/次调用（约 1.74 µs/指令） | [debugging.py](../benchmarks/debugging.py) |

补充限定：

- 指令成本是该工作负载的加权平均值，不代表每种 opcode 都有相同成本。
- 表中数字不含 VM 创建与编译的成本。
- 单步数据包含逐步控制以及每步生成安全快照的成本。
- 测试工作负载只有一个简单局部变量。
- 这些数字是 Python 原型的实测结果，不是性能承诺；引擎变更后需要重新测量。

## 7. 当前原型能力概览

- 内建类型：int、float、str、bool、None、list、dict、tuple；运算符、比较、成员判断、短路逻辑。
- record 与 schema：`class` 定义运行期结构契约（字段 + 每字段契约），点号成员访问，形状固定，`wrap`/`unwrap` 与 dict 互转；注解（参数/返回值/带注解赋值）作为运行期契约真实执行，含 blame 式报错；类名/注解名是仅用于报错文本的编译期标签。
- 控制流：`if/elif/else`、`while`、`for`、`break/continue`、`try/except/else/finally`、`raise`、三元表达式，以及具有独立作用域的列表/字典推导式。
- 函数：定义、递归、位置与关键字参数、默认参数、`*args`/`**kwargs`、`*`/`**` 实参展开、`global`/`nonlocal` 声明、装饰器、独立调用帧、按引用捕获的词法闭包。
- VM 套 VM：任意层可创建子 VM，子 VM 不感知层深；父 VM 可给子 VM 预置文件、喂输入、设置断点、单步调试（语句级与指令级）、快照、终止。
- 宿主观察：`engine.observe()` 报告整棵 VM 树已提交的创建、状态、输出与销毁事件；观察会话还可按 VM ID 读取只读快照，而不取得驱动权限。
- 能力授予（FFI）：宿主向 root VM 注入函数，任意层 VM 向下一层授予函数；跨宿主边界双向深拷贝、纯数据类型白名单。
- 资源治理：见上节。原型经过一轮对抗性安全审查（含独立第三方视角），审查发现的拒绝服务与信息泄漏路径均已修复并固化回归测试。
- 每个 VM 默认自带空白 VFS；分离工作区可预置文件、排他移入 VM，并在终态后取回，所有权移交不携带模块缓存或 IO。
- 模块系统：支持 VFS 模块、包与相对导入，复用统一执行、调试与配额路径。

明确的取舍：更多容器方法、链式比较等暂不支持——它们属于易用性或表达力问题，按需逐步加入，不影响设计主线。

## 8. 已知边界与语义偏差

- 宿主 callback 内部的执行耗时与内存由宿主自律，不按指令计费；引擎执行的 FFI 参数与返回值复制按节点计入工作量，返回结构还受节点预算与深度限制。
- 内存总账是近似值（字符串按字符数 ×4、list/tuple 槽 ×8、dict 项 ×16），只增不减（高水位），不模拟实际释放——保守但安全。
- `repr` 按包含引号与转义的最终渲染结果应用 `max_string_bytes`。输入字符串本身未超限时，渲染结果仍可能超限并抛出当前 VM 不可捕获的 `resource_exhausted`；传播到其他 VM 后按跨 VM 资源错误规则处理（不变量 10）。
- 递归安全渲染对循环与重复引用使用占位符，因此共享但无环的容器也可能显示为 `[...]`、`(...)`、`{...}` 或 `record(...)`，而不会重复展开。
- for 遍历 list 为活视图、遍历 dict 为键快照。
- 自动 VM 回收不保证立即发生：上下文可能晚于最后一次显式引用之后才被回收，且时机不与语句或作用域边界绑定（契约见 [`VM.dispose`](manual/scripting/reference/06-vm.zh-CN.md#vmdispose)）。观察还增加第二层延迟：GC tombstone 由 finalizer 排队，只由 `poll()` 或后续安全引擎入口投递，因此通知时点不等于回收时点。
- 单次收费先检查路由上的全部账户再统一提交；被拒绝的新收费不会只落入部分账户，已经完成的工作收费则保留。
- 跨 VM 调用共享祖先只计一次；完整计费规则见第 5.4 节。

## 9. 明确暂不支持

文档所列封闭集合之外的字符串、列表、字典与元组方法、仅关键字参数、集合推导式、生成器表达式、字面量中的 `*`/`**` 展开、带星号解构、链式比较、切片赋值、通配符 import、`del`、class 字段默认值/方法/继承。
