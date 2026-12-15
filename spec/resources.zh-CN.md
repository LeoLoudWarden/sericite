# 资源与编译契约

本文定义新实现的资源治理与编译归属。它继承 0.23.1 的隔离和因果责任原则，但重新制定资源维度、配额分类和字段名称。旧版 [`SericiteLimits`](../sericite-0.23.1/docs/manual/host-python/reference/01-engine-and-limits.zh-CN.md#sericitelimits) 只作历史参考，其字段和默认值不属于本契约。

本文定义目标不变量与已选定的治理结构；具体接口是否接入见[实现状态](status.zh-CN.md)，work 和字节公式见[成本模型](cost-v0.zh-CN.md)。

## 基本对象

- **Account**：一台 VM 的持久资源账，并沿 VM 祖先链承担后代消耗。
- **AccountRoute**：一次因果操作涉及的 caller、home、target 及其全部祖先，按账户身份去重。
- **Meter**：可信内部操作收费的唯一入口，不负责执行操作本身。
- **AllocationReceipt**：一次已提交分配的账户路由与数量；对象释放或所有权转移时据此更新账本。
- **CompileSession**：一次源码编译的局部预算、用量和临时对象，不等同于任何 VM 的执行会话。
- **Job**：编译、执行、回收或长原生操作的可续跑任务。一次内部调度片只完成有界工作。
- **EngineLedger**：引擎自身图遍历、GC 和销毁的独立 work/scratch 账，不属于任何脚本 VM。
- **Home**：一个 VM 会话持续拥有的执行世界，是有明确 AllocationReceipt 的共享堆对象。它保存 Account、当前 CodeIdentity、主 ModuleEnvironment、导入模块注册表、module_root、addon 表、output writer、input、stdout 和 VFS；执行器及调用帧通过同一句柄访问它。授予函数保留定义 Home，跨 Home 调用建立 caller/home/祖先联合路由，返回、异常和销毁恢复或释放对应现场。
- **ModuleMetadata / ModuleObject / ModuleLoadState**：程序与模块的来源元数据，包括逻辑路径、规范全名和 package；模块对象持有独立环境、代码身份、可选 ProgramId 和父包引用，并区分 Loading 与 Loaded。`Value::Module` 保持句柄身份，注册表只进入当前 Home，不复制会话 IO、stdout 或 VFS。entry_file 主程序保存规范化逻辑路径，Home 创建时从其父目录派生 module_root，并在 exec 更换程序时保留该根。
- **ModuleEnvironment**：Home 持续拥有的命名模块绑定及其收据；root 停止后接管这些绑定，不与某次 root frame 的临时寄存器混同。addon VM 在首次授予时启用命名环境，root 写入同步到该环境，外来函数按名字读写定义 Home。主模块及其 exec 历史使用 Home 的主环境，注册模块按 CodeIdentity 使用各自环境；带模块名但未注册的环境解析必须失败。
- **ModuleImportJob**：绝对或相对文件/包导入的可续跑加载任务，复用当前 RegisterVm 的帧栈。
  - 名称与缓存：相对名按当前定义程序的 package 和层级解析为规范全名；`from . import ...` 可以复用正在初始化的当前包，其他 Loading 重入仍按循环导入拒绝。
  - 执行与提交：首次加载依次探测文件与包候选、读取选中文件、编译、注册 Loading 并准备根帧。根帧持有自己的导入 Job，模块内部的 print、函数调用和异常不会覆盖它。正常 Stop 采用模块环境、挂接父包属性后才提交 Loaded，再经 FrameReturn 返回模块值。
  - 失败与跨 VM：错误离开根帧前注销 Loading，父包引用不作为失败子模块的销毁所有权。循环错误按实际模块帧栈生成完整规范名链；foreign 帧中的 `ImportError` 统一为 `module import failed`，不暴露 Home 内部名称。失败父包解除其子模块父引用，后续缓存命中时重新挂接，避免过期句柄进入对象图。
  - 资源释放：模块根帧安装前检查 frame 限额，被拒绝的准备帧立即 abort。模块 ProgramId 在展开或销毁清理完成后经 retired 清单释放，宿主直接销毁与增量销毁都消费该清单。
- **CodeIdentity**：编译产物在一个 Engine 内的稳定身份。函数值和逻辑帧用它解析定义方代码，禁止把旧 definition 下标静默解释到其他 CompiledProgram。
- **ProgramStore / ProgramContext**：Kernel 集中保存编译程序，持久结构只保存 ProgramId。单次执行的 ProgramContext 提供当前程序及调用祖先的只读重入视图；不在上下文中的程序才从 Store 独占借出，使用后立即归还，不以共享 `Rc` 管理代码生命周期。

`work` 是确定性的抽象工作量，是预算单位；`instructions_retired` 是完整执行完毕的逻辑指令数，只用于统计与调试。二者不得共用一个字段。

## 配额分类

下表定义 v0 的限额族、字段和开发默认值。默认值不是运行不可信代码的安全建议；调用方应按任务显式收紧。

| 类别 | 字段 | 默认本层上限 | 限制对象与用量性质 |
|---|---|---:|---|
| 执行 | `max_work` | 1,000,000 | VM 及后代累计抽象工作；累计，可设 `None` |
| 调用 | `max_frames` | 100 | 单 VM 活跃逻辑帧，包含根帧；当前结构量 |
| 堆内存 | `max_live_heap_bytes` | 64 MiB | 当前存活自管堆字节；回收后可下降 |
| 分配 | `max_allocation_bytes` | `None` | 累计分配的自管堆字节；累计，可设 `None` |
| 对象 | `max_heap_objects` | 1,000,000 | 当前存活自管堆对象数 |
| 整数 | `max_integer_bits` | 4096 | 单个整数的值域位宽 |
| 文本 | `max_text_codepoints` | 1 Mi 码点 | 单个字符串的合法 Unicode 标量数；代理转义在编译期拒绝 |
| 序列 | `max_sequence_length` | 1,000,000 | 单个 list、tuple 或参数序列的元素数 |
| 映射 | `max_mapping_entries` | 1,000,000 | 单个 dict 的实际不同键数量 |
| VM 树 | `max_nesting_depth` | 64 | 当前 VM 可创建的后代嵌套深度 |
| VM 树 | `max_live_descendants` | 1024 | 当前 VM 的整棵存活后代数，不含自身 |
| 输出 | `max_output_octets` | 1 MiB | 单 VM 累计提交的 stdout UTF-8 字节；累计，可设 `None` |
| 工作区 | `max_workspace_files` | 1000 | 一次操作后工作区的文件数 |
| 工作区 | `max_workspace_file_octets` | 1 MiB | 单文件正文 UTF-8 字节数 |
| 工作区 | `max_workspace_octets` | 64 MiB | 一次操作后工作区的当前 UTF-8 存储量，允许收缩 |

只有表中明确允许的累计字段接受 `None`，表示本层不另设上限；其他字段必须是有限非负整数。`None` 不能覆盖有限祖先，也不表示宿主物理资源无限。结构性资源始终有限。

这组字段取代旧版 `max_instructions`、`max_total_bytes`、`max_string_bytes` 等混合或近似口径，不因兼容而逐字段复制旧核心。

## 继承与因果路由

子 VM 的每项上限由相关 caller、home 和祖先配置共同收紧。数值上限取最小值；`None` 只有在没有有限祖先约束时才保持无本层上限。

`VM()` 接受上表全部 15 个限额字段作为同名选项。省略的选项继承有效父配置；显式值只能是精确整数，不能用 bool 或 float 代替。`max_work`、`max_allocation_bytes` 和 `max_output_octets` 还接受 `-1`，表示本层不另设上限，但有限祖先上限仍然生效；其他字段拒绝一切负值。正的任意精度整数先参与收紧，超过实现计数位宽不会变成负数、环绕值或绕过父限制。未知选项和非法值产生 `type_error`，在创建子账户前失败；已经完成的选项检查工作由调用方承担。

- 后代的 work、累计分配、输出和 VM 创建消耗计入所有相关祖先。
- 共享祖先在一次路由中只计一次；兄弟 VM 之间不做差值镜像。
- 导入使用定义 Home 的文件、缓存和模块根，编译、执行与分配沿 caller/home/祖先联合路由计费并检查所有相关限额，sibling caller 不能绕过 Home 配额。执行器长期持有的调用轨迹容量归执行会话账户，不归某个临时 caller/home 帧，避免账户先于该收据退休。
- 单值和结构性限制按本次操作的 caller/home/target 有效配置共同检查。
- 调试、销毁、快照和控制操作由相应控制方及目标的因果规则收费，不能形成免费管理通道。
- 缺失记账祖先或无法确定资源所有者属于 `internal_error`，不能默认为免费。

VM 树创建先检查全部祖先的相对嵌套深度和当前后代数量，再统一提交计数。每个 Account 保存绝对 nesting level 和整棵 live descendants；拒绝不得产生部分增量。

## 收费与提交

一次收费可以包含多个资源维度。Meter 必须先检查路由上的全部相关账户，再统一提交；被拒绝的新收费不得只落入部分账户。

长操作分为有界调度片：

1. 根据下一片的实际工作预留 work 和必要临时内存；
2. 预留成功后执行该片并保存显式进度；
3. 已完成的工作不退款，尚未执行的片不收费；
4. 纯计算在临时结果上推进，成功后写回；
5. 外部副作用采用准备—提交协议，提交状态保证恢复时不重复执行。

可以在执行前拒绝必然超过单值或结构上限的操作，但预检本身也计费，且不能用总成本估算代替实际增量收费。

内存账记录 Sericite 自管对象、容量、有效载荷、编译临时对象和任务 continuation 的逻辑字节，不冒充 Rust allocator、WASM 运行时或宿主进程 RSS。平台内存仍需独立硬上限。

## 所有权与临时空间

- 对象、Vec 容量和 scratch 必须与实际 AllocationReceipt 对应；预留失败回退本次收费，实际容量补账失败恢复原容量和账本。
- `MeteredVec<T>` 将 Vec 与收据一起移交，不能只丢弃缓冲而保留孤立收据。
- 原生 Job 创建的一批对象通过 `CreatedObjects`/`CreatedBatch` 原样移交 VM，不额外复制 Handle 清单。接管失败释放整批新对象和收据。
- 原生绑定方法不增加独立值或对象通道。函数对象保存原生实现 ID，receiver 保存在普通 Cell/captures；函数和 Cell 均进入所有权批次，Trace、授予、跨 exec 与销毁复用普通函数规则。调用时不固化旧 Meter；按当前 caller 与本次操作实际需要的 Home/target 重建 AccountRoute。
- VM 的显式分配清单只负责清理，不冒充 GC root。批次逆序销毁；空批次的自身容量收据保留到最终释放。
- `Trace` 只表达 GC 可达性，不表达销毁所有权。Job 的 abort 只释放自身创建的输出、快照、临时容器和收据；操作数、程序常量、定义 Home 等借用引用不得因此进入释放队列。deferred Meter 将 abort 明确请求的 release 逐对象排入 DisposalQueue，与直接释放使用同一所有权语义。
- FrameReturn 清理寄存器、迭代器和收据时，先收取下一片 work，再执行弹出/释放；尤其不得在收费失败后丢失已 pop 的收据。帧 abort 迭代清理 caller 链，不依赖宿主递归。

## 编译配额

每次编译创建独立 CompileSession，至少具有以下局部限制：

| 字段 | 限制对象 |
|---|---|
| `max_compile_work` | 本次编译的局部工作量 |
| `max_compile_heap_bytes` | 编译过程的当前临时堆与保留产物 |
| `max_source_octets` | 单份 UTF-8 源码大小 |
| `max_syntax_nesting` | 词法、语法和分析结构的嵌套深度 |
| `max_emitted_instructions` | 整个 CompileSession 实际生成的逻辑指令总数，包含全部函数 CodeUnit |

### 宿主 root 编译

宿主创建 root 时，编译消耗独立 CompileSession，不消耗尚未存在的 root 的 `max_work`。VM 创建提交时，保留的 CodeUnit 和初始对象必须转入 root 的内存与对象账；转移不能重复分配或留下无主产物。

宿主显式执行的管理性编译也使用独立 CompileSession。持久产物在投递提交时进入目标 VM 的资源账。宿主预置文件产生的实际工作仍按宿主请求所属 root 路由计量，不与编译账相抵或退款。

### 脚本运行期编译

脚本 `VM()`、`vm.exec()` 和 import 触发的编译同时受到两层约束：

- 本次 CompileSession 的局部编译上限；
- 按 caller/home/target 规则建立的运行期 AccountRoute。

编译 work 计入调用方及全部相关祖先，不计入尚不存在的新子 VM。编译临时内存进入同一因果路由；成功创建或投递时，保留产物通过 AllocationReceipt 归目标账户，临时对象随后释放。

局部编译上限耗尽产生 `compile_resource_exhausted`，创建或投递失败，控制方可处理。若耗尽的是调用方或祖先运行资源，则为 `resource_exhausted`，不得通过捕获绕过祖先预算。

## VM 生命周期、输入与输出

- VM 句柄源码、程序和执行器有明确所有者；输入、stdout 和工作区归该会话的 Home 持有。它们都进入 Trace/abort/disposal，不在 RegisterVm 与 Home 中保留双份状态。
- 子执行和输出沿子 AccountRoute 计入全部祖先。新子 Account 的初始 runtime work 为 0，不承担自身已经完成的构造编译 work。
- root 停止后，命名模块绑定及其原帧收据移交 ModuleEnvironment；临时寄存器不再作为环境保留。后续 GC、宿主读取和销毁都从该持久环境处理。
- `exec` 先复制并编译新源码，再准备新执行器和按名合并的模块环境；这些步骤失败不改变旧执行现场。当前变量名排在环境前部，历史名字即使在中间某次投递中未出现也不丢失。Ready、WaitingInput、Done、Error 和 ResourceExhausted 都可提交新投递；等待或失败现场以当前 root 帧覆盖同名旧环境值，历史尾部继续保留。
- 投递提交保留旧 CompiledProgram 及其常量，作为单前驱历史挂入新当前程序，统一进入 Trace、增量 GC 和销毁。旧执行现场被丢弃而不执行脚本 finally；Home 句柄跨投递保持同一身份，只更新当前 CodeIdentity 和 ModuleEnvironment，输入、stdout、VFS 和 Account 留在原 Home。被替换的旧 ModuleEnvironment 必须逐张释放收据，不能直接 drop。
- 函数与帧按 home 在当前程序历史中找代码。新旧函数可以交替调用；旧函数的全局访问按名字解析到当前 root 或持久尾槽，不使用旧寄存器编号误读新布局。参数、返回契约和诊断标签分别使用定义方或调用方 home 的元数据。
- Running、Terminated、Disposed、Allocated 和没有附加 VFS 的 VM 在编译前拒绝 exec；普通 run 的可驱动状态不因 exec 扩展而放宽。
- `exec` 只返回本次新增 stdout，后续 `run()` 仍返回完整保留输出。偏移读取按输出块跳过旧前缀，不复制或重收旧输出字节。
- 子 Account 只有在 live heap、堆对象数和存活后代都归零后才能注销；注销沿祖先各减一个后代。VM 句柄销毁时若共享 Home、函数、模块或其他资源仍存活，账户先进入待退休队列，在销毁队列和整次 GC 完成后重试，不把共享引用当作销毁所有权，也不因提前退休失败而误删对象。已经消耗的 work、累计分配和 output 不退款。子 Account 创建后，无论 CompileSession 初始化、语法分析还是后续创建提交在哪一步失败，都必须在错误离开创建路径前释放临时资源并注销该 Account，不能遗留后代槽位。
- Terminated 只是状态，不释放程序、账户或后代槽位。dispose 不执行目标脚本 finalizer。
- 每个 VM 的输入独立。无可用行时保留 NativeCall continuation 并进入 waiting_input，不退休调用、不重复入口收费，也不触发异常或 finally。
- 喂输入只更新队列和状态，不隐式驱动 VM。输入行在完整消费后释放 live 字节，队列容量和未消费行由终止后的销毁或 GC 释放。
- stdout 的 work 与 output octets 在同一 AccountRoute 原子收费；被拒绝的字节不写入，已提交前缀和费用保留。累计输出不因 VM 或临时缓冲销毁而退款。
- 每台 VM 的 `buffer_output` 默认 true。false 只禁止保留输出文本，仍按相同路由累计 work 和 output octets；run/exec/stdout 因此返回空串，配置在投递后保持不变。
- `output_writer` 缺省或显式 `None` 表示不转发，否则只接受可授予的函数。writer 不被后代隐式继承，安装后归目标 Home 持有并跨 exec 保留；其定义环境、闭包和 caller/home/祖先联合路由与 addon 一致。
- 配置 writer 的 `print` 先完整生成包含分隔符和 end 的本段文本，再逐字节提交 stdout，最后同步调用 writer 并忽略返回值。输出被拒绝时不调用 writer；writer 失败不回滚已提交输出，错误在目标 print 处传播并可以由目标捕获。writer 试图等待 input 时产生 `runtime_error`，不得把原 print 留成可重复执行的等待现场。
- writer 可以保存收到的文本，也可以经定义 Home 的 print 继续向上转发。嵌套调用保存独立的文本、continuation、调用深度和临时收据；返回、异常越过 writer 帧和销毁都恢复或清理对应层级。
- `stdout()` 不执行目标。它按调用方 AccountRoute 分配并逐块复制当前保留输出，不增加 output octets，也不向目标账户收 work；完成、失败和 abort 都恢复原输出块。Terminated 的 run 同样返回保留输出。
- `run(inputs)` 只接受 list/tuple。元素类型先由调用方逐项检查；各行复制和临时存储沿输入路由完成后，整批一次入队。失败不留下已入队前缀，已消耗 work 不退款。空批合法；随后仍按普通 run 的可驱动状态和输出规则执行。
- 通用 `print` 先增量收集并校验全部实参，再开始输出，后续非法实参不得留下半个输出。

HostSession 是同一执行会话的持久宿主封装。完成后的重复恢复不增加 work；失败现场保留到关闭；销毁仍先清理执行器，再清理程序。

## 对象图、GC 与销毁

`Trace` 枚举逻辑引用边。root 包括宿主值、程序常量、Home、addon/output writer、命名变量、活性临时寄存器、pending continuation 和嵌套 VM 现场；`RegisterVm::owned` 不是可达性依据。Home 独立枚举模块绑定和工作区，循环和共享引用按 Handle 身份去重，失效 root 是 `InvalidGraph`。

编译器通过向后数据流活性分析确定临时寄存器在各 pc 的存活集合。命名变量始终保留，正在执行的 continuation 另行追踪；超过 64 个寄存器时使用多 word 位图。

CollectionJob 的 root 发现、标记和清扫均分片推进，费用只进入 EngineLedger：

- 不修改任何 VM 的 `work_used` 或可捕获错误状态；
- 宿主在指令片之间释放 Meter 后驱动收集；
- Engine 预算耗尽保留现场，提高预算后可恢复；
- 标记阶段尚未清扫，清扫阶段已经释放的对象不回滚；
- 每个未标记对象按原 AllocationReceipt 回退 live 字节和对象数，累计分配、VM work 和 output 不退款。

不可达 VM 复用显式 dispose 的级联语义，不执行脚本 finalizer。可达后代通过 Account 父子关系反向保留 VM 祖先；整体不可达的相互引用 VM 不因此获得额外保留。

CollectionPolicy 的 `min_allocation_bytes` 默认关闭。有限阈值下，只有出现新的累计分配且达到阈值才请求收集；阈值 0 也要求新增分配。宿主通过安全点的 `should_collect`/`maybe_collect` 驱动。

DisposalJob 将对象、Home、program、execution、模块环境、addon/output writer、writer 调用层、stdout 块、scratch、输入和账户注销拆成显式单元。正在运行的子 VM 先归还暂时移出的现场再拆解；pending Job 的释放进入同一增量队列，不在一个宿主调用中递归销毁整棵子树。Home 的导入注册表逐项移交模块对象，模块对象再移交独立环境、可选 ProgramId 和父包引用，Loading 与 Loaded 不得走不同的泄漏路径。Program 由 VM 句柄或运行任务统一释放，执行器不另持第二份所有权；Program 常量与对象图重复相遇时按存活状态去重。账户退休进入独立待处理队列，在对象处理完成后尝试，不能在尚有共享资源时提前注销。

Engine scratch 与 work 分开计量。收据绑定实际预留容量并在 drop 时归还；图遍历、CollectionJob 和 DisposalQueue 的临时数组均受此上限约束。预算或 scratch 拒绝必须发生在相应动作前，已完成动作保留。

## 工作区与 VFS 所有权

每台 root 和子 VM 拥有独立工作区。运行、等待输入、普通文件错误和运行失败不会重置它；文件调用只能使用当前执行上下文的工作区，不能回退到 root 或父级。

### 工作区存储口径

- 文件数是当前文件项数，单文件量是正文 UTF-8 字节数。
- 每个文件的存储量为 `64 + normalized_path_utf8_octets + text_utf8_octets`。
- 每个显式目录的存储量为 `64 + normalized_path_utf8_octets`；隐式目录不额外持久化元数据。
- 三项工作区限制只拒绝超过限额的增长，允许已有超限状态收缩或删除。
- 拒绝增长产生可恢复的 `file_limit_error`，不伪造成 work 或 heap 耗尽，也不影响已有文件读取。
- 工作区存储量与堆对象实际容量账是两个独立口径，不得合并。

### 变更与原子性

路径、冲突、配额和内存准备全部完成后才提交变更。覆盖失败保留旧文件；提交前 abort 释放准备收据并收缩未提交容量。删除可以保留已分配表容量，但必须立即回退文件载荷和存储量。

显式目录创建按批次一次提交。目录列举先合成并去重直接子项，再构造、排序和移交结果；不能使用未计费的整批宿主排序。

递归目录操作在提交前保持原工作区不变。当前实现以明确计量的完整结果表换取原子性，因此成本覆盖最终工作区表，而不只是源子树；目标文件数、单文件和总存储按最终形态检查。

### 分离与移交

`VFS()` 创建 Detached 对象。成功移入 VM 时，文件表、目录表和正文缓冲原样移动，旧 Handle 保留为 Consumed tombstone；不得复制正文或让旧别名继续访问。

入口读取和嵌套编译先于消费旧句柄。目标结构限额、账户净迁移和堆槽准备全部成功后才提交；任一失败保持原 Detached 对象、文件树和账户不变。

账户迁移按每个账户的净变化原子执行：

- 共享祖先只承担新对象固定开销和对象数；
- 目标子账户承担整份迁入 live 收据；
- 累计分配只增加真实的新分配，不把迁移的既有正文算作新分配；
- `take_fs` 不创建新对象，回调用方时共享祖先净 live/object 不变，旧子账户减少，累计分配不变。

`take_fs` 只允许 Done、Error、ResourceExhausted 和 Terminated。VM 对象与保存执行器必须同时解除工作区 Handle；调用方先为返回结果预留所有权槽，避免成功取回后因写回扩容失败破坏原子性。

VFS 文件方法复用相同 Workspace Job。只有当前 Attached 或显式 Detached 工作区可访问；Consumed 和其他 VM 的 Attached 工作区不可访问。

## 失败与恢复

- 语法错误、局部编译资源耗尽和调用方运行资源耗尽必须可区分。
- 编译失败不得消费待移交 VFS、提交 VM 创建事件或留下可导入的半成品模块。
- 被拒绝的资源变更在变更前失败；已提交副作用不回滚。
- 错误捕获、调用栈、快照与诊断构造本身也产生工作和分配；预算不足时使用规范化降级诊断，不得递归替换不可捕获错误。
- dispose、GC 和自动回收不得成为执行脚本或宿主回调的隐式入口。

具体工作量单位与对象容量公式见 [v0 成本模型](cost-v0.zh-CN.md)。
