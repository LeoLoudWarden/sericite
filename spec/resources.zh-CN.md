# 资源与编译契约

本文是新实现资源治理的权威入口。它继承 0.23.1 的隔离与因果责任原则，但重新制定资源维度、配额分类和字段名称。旧版 [`SericiteLimits`](../sericite-0.23.1/docs/manual/host-python/reference/01-engine-and-limits.zh-CN.md#sericitelimits) 只作历史参考，其字段和默认值不属于本契约。

## 基本对象

- **Account**：一台 VM 的持久资源账，并沿 VM 祖先链承担后代消耗。
- **AccountRoute**：一次因果操作涉及的 caller、home、target 及其全部祖先，按账户身份去重。
- **Meter**：可信内部操作收费的唯一入口，不负责执行操作本身。
- **AllocationReceipt**：一次已提交分配的账户路由与数量；对象释放或所有权转移时据此更新账本。
- **CompileSession**：一次源码编译的局部预算、用量和临时对象，不等同于任何 VM 的执行会话。
- **Job**：编译、执行、回收或长原生操作的可续跑任务。一次内部调度片只完成有界工作。

`work` 是确定性的抽象工作量，是预算单位；`instructions_retired` 是完整执行完毕的逻辑指令数，只用于统计与调试。二者不得再共用一个字段。

## 新配额分类

下表定义 v0 的限额族和建议字段名。默认值不在阶段 0 承诺，但任何实现都必须提供有限且适合不可信代码的默认配置。

| 类别 | 字段 | 限制对象 | 用量性质 |
|---|---|---|---|
| 执行 | `max_work` | VM 及其后代的累计抽象工作 | 累计，可不设本层上限 |
| 调用 | `max_frames` | 单 VM 的活跃逻辑调用帧，包含根帧 | 当前结构量 |
| 堆内存 | `max_live_heap_bytes` | 归本账户约束的当前存活自管堆字节 | 当前量，回收后可下降 |
| 分配 | `max_allocation_bytes` | 累计分配的自管堆字节 | 累计，可不设本层上限 |
| 对象 | `max_heap_objects` | 当前存活的自管堆对象数 | 当前结构量 |
| 整数 | `max_integer_bits` | 单个整数的值域位宽 | 单值结构限制 |
| 文本 | `max_text_codepoints` | 单个字符串的 Unicode 码点数，包括语言允许存在的孤立代理 | 单值结构限制 |
| 序列 | `max_sequence_length` | 单个 list、tuple 或参数序列的元素数 | 单值结构限制 |
| 映射 | `max_mapping_entries` | 单个 dict 的键值对数 | 单值结构限制 |
| VM 树 | `max_nesting_depth` | 当前 VM 可创建的后代嵌套深度 | 结构限制 |
| VM 树 | `max_live_descendants` | 当前 VM 的整棵存活后代数，不含自身 | 当前结构量 |
| 输出 | `max_output_octets` | 单 VM 累计提交的 stdout UTF-8 字节 | 累计，可不设本层上限 |
| 工作区 | `max_workspace_files` | 一次操作后工作区的文件数 | 当前结构量 |
| 工作区 | `max_workspace_file_octets` | 单文件 UTF-8 字节数 | 单值结构限制 |
| 工作区 | `max_workspace_octets` | 一次操作后工作区的当前 UTF-8 存储量 | 当前量，允许收缩 |

只有表中标记“可不设本层上限”的累计字段接受 `None`，表示本层不另设上限；其他字段必须是有限非负整数。`None` 不能覆盖有限祖先，也不表示宿主物理资源无限。结构性资源始终有限。

这组字段取代旧版 `max_instructions`、`max_total_bytes`、`max_string_bytes` 等混合或近似口径。实现不得以兼容为由把旧字段逐个复制到新核心。

当前纵切面实现 `max_work`、`max_live_heap_bytes`、`max_allocation_bytes`、`max_heap_objects`、`max_integer_bits`、`max_text_codepoints`、`max_sequence_length`、`max_mapping_entries`、`max_output_octets`、`max_nesting_depth`、`max_live_descendants`、`max_frames`、`max_workspace_files`、`max_workspace_file_octets` 和 `max_workspace_octets`。工作区字段已进入核心配置；当前只有读取接口，变更配额检查已建立，写接口仍属后续步骤。

阶段 2 已加入 root `CompileSession` 的五项局部限制和独立 work 账；编译产物使用目标账户的内存账，root 编译不消耗运行 work。脚本 `VM()` 的最小 caller→child 编译路由已接入；`exec`、import 和完整 caller/home/target 规则尚未接入。

阶段 3.2 的 `max_output_octets` 是 `Option<u64>`，默认本层上限为 1 MiB，用量通过 `output_octets_used` 观察。每个 stdout 字节与对应 work 在同一 AccountRoute 上原子收费；累计输出不因 VM 或临时缓冲销毁而退款。当前只实现单个 `None`、bool、整数或字符串表达式的 `print`，完整输出内建与跨 VM 输出路由仍属后续阶段。

阶段 3.6 的 `max_text_codepoints` 是有限 `u64`，默认本层上限为 1 Mi 码点，限制单个字符串而非账户累计文本量。字面量逐码点构造并在超限时产生编译期资源错误；拼接在入口预检结果大小，超限产生运行期资源错误。字符串 UTF-8 字节容量仍同时受 live heap 和累计分配账约束。

阶段 3.7 的 VM 句柄和源码缓冲进入父 VM 的堆对象与 live 账；显式 dispose 释放载荷并保留固定 tombstone，累计资源不退款。阶段 3.8 已创建子 Account：嵌套编译 work 计入父及祖先，持久编译产物使用子 AccountRoute，新子初始 runtime work 为 0。子执行和输出沿祖先路由累计，销毁先释放子执行器再释放程序。

当前子限额直接继承父账户配置，尚不支持脚本自定义限额选项。阶段 3.9 已实现 `max_nesting_depth` 和 `max_live_descendants`；caller/home/target 的最小 caller→child 编译与执行路径已建立，更完整的 home/target、`exec` 和 addon 路由仍属后续阶段。

`max_nesting_depth` 为有限 `u32`，默认 64；每个 Account 保存绝对 nesting level，候选子节点按其对每个祖先的相对深度检查。`max_live_descendants` 为有限 `u64`，默认 1024；每个 Account 的 `live_descendants` 统计整棵当前存活后代，不含自身。创建先检查全部祖先再统一提交，拒绝不产生部分计数。

子 Account 只有在 live heap、堆对象数和存活后代都归零后才能注销。构造失败注销空账户；显式 dispose 和父级递归清理先销毁后代，再回退祖先计数，因此释放的槽位可由后续兄弟 VM 复用。Terminated 只是状态，不释放账户、程序或后代槽位。

阶段 3.22a 的 HostSession 持久持有 Kernel、CompiledProgram 和 RegisterVm，支持单片推进、连续恢复与显式关闭。它不改变脚本语法或配额字段：编译 work 仍独立于运行 work，完成后的重复恢复不增加 work，失败现场保留到关闭，销毁仍先清理执行器再清理程序。当前 WASM 实例接受一个活动宿主会话；原有一次性入口严格复用打开、恢复、关闭路径。

阶段 3.22b 加入每 VM 独立的 VirtualInput 和基础 `input()`。宿主预置与喂入 root 输入走 trusted 通道，不直接产生脚本 work；输入结果按实际字节增量构造，文本上限、分配和逐字节 work 仍沿当前 AccountRoute。无可用行时保留 NativeCall continuation 并进入 `waiting_input`，不退休调用、不重复入口收费，也不触发异常或 finally。重复恢复但尚无输入时 work 不变；喂输入只更新队列和状态，不隐式驱动 VM。等待现场支持 GC 与销毁。子 VM 等待时返回当前 stdout 并保存执行器，不允许父引擎自旋；脚本侧 `feed_input` 和 caller/target 联合计量留待 3.22c。

阶段 3.22c 接入脚本 `vm.feed_input(value)`，要求一个字符串参数并返回 `None`。子 VM 输入不继承父 VM；构造后首次运行前和等待恢复前都可喂入，喂入只排队并把 `waiting_input` 目标恢复为可运行状态，不隐式执行目标。每个输入行拥有独立缓冲区收据，队列扩容另持收据；复制按单字节收费，入口、复制、文本检查和存储分配同时约束 caller、target 及共同祖先。输入行被完整消费后释放其 live 字节，累计分配不退款；队列容量和未消费行在 terminate 后的 dispose、显式销毁或 GC 时增量释放。恢复是否可运行只取决于实际待消费行，长期保留的队列容量不得清除等待状态。

阶段 3.22d 将语句和表达式位置的 `print` 统一为带 continuation 的通用调用，完成后返回 `None`。支持零个或多个位置参数、`sep`/`end`、`*` 序列展开和 `**` 映射展开；直接重复关键字是编译期语法错误，展开造成的重复绑定是 `arity_error`，未知关键字及非字符串分隔符、结束符或映射键按参考语义报错。调用先增量收集并校验全部实参，再开始写 stdout，因此后续非法实参不会留下半个输出。参数列表、迭代快照和展开产生的字符串均归当前 AccountRoute 所有并可中止清理；渲染、分隔符和结束符逐字节输出，work 与 output octets 在实际推进时收取，临时对象在正常完成时也逐个释放。output writer 不属于本阶段。

阶段 3.23.1 为 root 和每个脚本子 VM 分配独立的空白 `Object::Vfs`。工作区对象按所属 VM 的 AccountRoute 持有固定及文件存储收据；VM/执行现场只保存可追踪 Handle，attachment 仅保存无 GC 边的所有者标识。运行子 VM 时工作区随 program、execution 和 input 一起取出并恢复，文件调用只接收当前执行上下文的工作区，不能回退到 root 或父级。解除依附与销毁是不同操作；本步尚未公开可移交的 VFS Value 或 `take_fs`。

`max_workspace_files` 默认 1000，`max_workspace_file_octets` 默认 1 MiB，`max_workspace_octets` 默认 64 MiB。文件数是当前文件项数，单文件量是正文 UTF-8 字节数；总存储量按每个文件 `64 + 规范化路径 UTF-8 字节 + 正文 UTF-8 字节` 累计。三项限制只拒绝超过限制的增长，错误为 `file_limit_error`，不伪造成账户 work 或 heap 耗尽，也不影响已存在文件的读取。堆收据另按实际 `WorkspaceFile`、路径及正文缓冲容量计费，不与工作区存储口径混用。

阶段 3.23.1 的目录仅由文件路径前缀隐式存在，根目录始终存在；公开 `path_exists` 和 `read_file`，路径类型及 `file_not_found`/`is_directory` 错误继承参考语义。

阶段 3.23.2 加入 `write_file` 和 `delete_file`。写入先增量规范化路径并检查文件/目录冲突，再按覆盖前后文件数、单文件量和总存储投影检查全部相关账户；只有超过当前量的增长才被文件限额拒绝，因此已有超限状态仍可收缩或删除。新路径、正文和新增文件表容量先沿当前 AccountRoute 计入临时收据，正文逐字节复制并计 work，全部准备完成后一次提交。覆盖提交保留旧文件到最后一步，提交时释放旧载荷 live 字节；失败或 abort 释放准备收据并将预留文件表容量收缩到原值。

删除命中与提交分为不同调度片，使用常数时间 `swap_remove`，不在单次宿主调用中移动整段文件表。文件项、路径和正文的实际堆字节按收据回退，文件表已分配容量可保留；文件数和 UTF-8 存储量立即下降，失去全部文件前缀的隐式目录随之消失。子 VM 销毁先拆除执行器及挂起写入，再释放工作区和程序，避免清理访问失效 Handle。

阶段 3.23.3 加入显式目录创建批次、目录列举和单文件移动/复制。显式目录按 `64 + normalized_path_utf8_octets` 进入工作区存储量；隐式目录仍只由文件前缀表示，不额外持久化元数据。`make_dir` 逐路径段分类，原本不存在的段才进入准备批次，路径、目录数组和批次槽全部预留后一次 `push` 提交，失败不会产生半个父目录链。批次及路径的堆容量并入 VFS receipt，abort 收缩未提交的批次槽。

`list_dir` 先从文件路径合成隐式目录并合并显式目录，再逐字节去重，按唯一名称数检查 `max_sequence_length` 并分配列表。名称逐个增量构造，随后以显式下标和逐字节比较完成插入排序，不调用未计费的整批宿主排序。唯一项 scratch、名称 Handle、列表 Handle 和创建句柄容量都有独立收据，完成时名称与列表及其所有权收据移交 VM，中止全部释放。

`rename_file` 只替换规范化路径，保留正文和文件项；旧路径容量从 live 账回退，新路径收据并入 VFS。存储投影同时计入旧文件项释放和新文件项增长，文件数与单文件大小不变。`copy_file` 沿用写入的独立正文和文件槽准备—提交协议，源保持不变。

阶段 3.23.4 的递归目录操作先逐文件、逐显式目录扫描源子树，计算最终文件数、单文件最大值和 UTF-8 存储投影，再沿当前 AccountRoute 增量构造完整的新文件表和目录批次表。路径、正文、结果 Vec 容量全部进入 PreparedWorkspaceTree 收据；旧工作区在构造期间保持可读且不变。最后以常数时间交换两张表提交，旧表的 live 字节按原收据回退，累计分配与 work 不退款。失败或 abort 只丢弃准备表，不产生半棵目录树。

这种实现选择用明确计量的全结果复制换取原子性，递归操作成本包含整个最终工作区表，而不只是被移动或复制的子树。文件数和存储配额按最终形态检查，临时结果表另受 live/累计堆配额约束。显式目录项随路径映射保留，隐式目录由结果文件路径自然形成，空显式目录也包含在结果中。

阶段 3.23.4a 统一所有权与临时容器计量。`MeteredVec<T>` 用同一 AllocationReceipt 绑定实际 Vec 容量和预留失败回滚，供 ListDir 的发现/创建清单、Sequence 转换和 VM 的 scratch receipt 列表使用。原生 Job 以 `CreatedObjects { handles, receipt }` 移交创建结果，VM 不再把清单复制进 `owned`，而是以 `CreatedBatch` 链接整批接管。批次固定开销与实际 Handle 容量共同入账，因此缓冲身份和收据在接管前后保持一致；`owned.push` 也按实际新增容量收费。接管失败释放本批全部新对象及收据。

VM 的增量销毁按新批次到旧批次逆序弹出 Handle；当前批次为空时先释放该批收据再链接上一批。`receipts` 计量 Vec 即使在元素全部弹出后仍保留自身容量收据，直到最后释放，避免空 Vec 漏账。直接 dispose、嵌套子账户注销与 Engine 驱动 DisposalJob 共用同一所有权和清理规则。

阶段 3.23.5 增加 root 宿主文件预置和 `entry_file`。`HostSession::new_with_files` 在编译前建立 root 工作区，按请求顺序复用同一 WorkspaceMutationJob 写入文件；路径规范化、覆盖、冲突、三项工作区限制及临时收据规则与脚本 `write_file` 相同。路径和正文先逐字节构造普通 String，再逐字节写入文件，相关 work 和分配都进入 root AccountRoute；准备失败直接终止创建，不执行入口或内联程序。

`entry_file` 复用 WorkspaceQueryJob 从已经准备的 root 工作区读取 UTF-8 源码，然后进入独立 root CompileSession；入口缺失、目录冲突和读取失败的错误与 `read_file` 相同，入口编译错误仍只计编译账。预置文件不隐式复制到任何子 VM。各子 VM 的默认空白工作区彼此独立，并在输入等待、重复 `run` 和销毁之间保持既有归属与生命周期。

WASM 使用定长前缀的 UTF-8 二进制请求传递一个源码或入口路径及文件表，拒绝未知程序种类、截断、尾随数据和超过 64 KiB 的宿主请求；Python 宿主不自行规范化路径。`files` 与 `entry_file` 已进入共享一致性运行器。模块导入仍留到 3.27。

阶段 3.24 将 VFS 纳入统一 Value/Object/Trace/销毁体系。`VFS()` 沿当前 AccountRoute 分配固定 64 字节的 Detached 对象。成功移入子 VM 时，原 Handle 保留为 Consumed tombstone，文件表、目录表和正文缓冲原样移动到新的 Attached 对象；不复制文件正文，也不让旧别名继续访问文件。入口读取和嵌套编译先完成，目标工作区结构限额、账户净迁移和堆槽准备全部成功后才消费旧句柄。

账户迁移按每个账户的净变化原子执行，而不是先向共享祖先收取整棵文件树再退款。移入时共享祖先只增加新对象的 64 字节和一个对象，目标子账户增加整份 live 收据；累计分配只增加真实的新对象固定开销，不把迁移的既有正文算作新分配。目标拒绝或堆槽失败时，原 Detached 对象、文件树和账户均不变。

`take_fs` 只允许 Done、Error、ResourceExhausted 和 Terminated。迁移回调用方时共享祖先的 live/object 净变化为零，仅旧子账户减少；没有新对象或累计分配。VM 对象与已保存执行器必须同时清空工作区 Handle，防止之后 dispose 误释放已返回的 VFS。实际取回前，调用方 VM 先为返回结果预留一个 owned Handle 槽，保证取回后的写回不会因扩容失败而破坏原子性。

VFS 文件方法复用现有 Workspace Job，Meter 允许当前 Attached 工作区或显式 Detached 工作区，Consumed 及其他 VM 的 Attached 工作区不可访问。Pending 入口读取、创建、文件操作和返回值全部进入 Trace/abort/disposal。宿主侧 VFS 句柄及取回 API 不在本步范围。

阶段 3.10 的减法、乘法、整除、取模和非负幂全部使用显式 continuation。乘法和幂可以在分配或迭代前拒绝必然超过 `max_integer_bits` 的结果，但不能以此预付整段 work；每个实际 limb、位扫描和 floor 修正仍逐片收费。运算临时对象沿当前 AccountRoute 分配，嵌套执行同时收紧子账户与祖先的整数位宽和 work，中止后 live 账归零而累计用量保留。

阶段 3.11 的浮点值本身不占堆，但十进制解析和最短渲染使用的大整数、shift、商余及文本 continuation 仍进入当前 AccountRoute。解析使用的临时 BigInt 同样受 `max_integer_bits` 与内存配额约束，因此超长十进制输入可以因自有资源策略被拒绝，而不是触发宿主整数字符串阈值。所有长操作逐片收费并可清理；Float 的立即值表示不会成为绕过内存账的临时大对象通道。

阶段 3.12 的 `max_sequence_length` 是有限 `u64`，默认 1,000,000，限制单个 list/tuple 的元素数；字符串重复也用它约束重复后的码点数，并同时检查 `max_text_codepoints`。序列对象按 `64 + size_of::<Value>() * actual_element_capacity` 计入 live 和累计分配账。构造、拼接、重复和切片逐元素收费，重复计数不先转换为宿主整数。字符串转序列产生的每个单字符对象连同 Handle 缓冲收据显式移交当前 VM，失败或销毁不遗漏新建元素。

阶段 3.13a 将可达 root 与 VM 的显式分配清单分离。`Trace` 统一枚举对象引用边；root 可以包含宿主值以及程序常量与执行现场。寄存器、pending 算术/转换/输出 Job、嵌套 VM 的程序和执行器都递归可见，但 `RegisterVm::owned` 仅用于当前显式清理，不冒充可达性 root。循环和共享引用按 Handle 身份去重，失效 root 产生宿主侧 `InvalidGraph`。

EngineLedger 是独立于所有 VM Account 的真实账本。图遍历每访问一条引用边和一个对象各增加 Engine work；`max_work` 可无本层上限，也可由宿主设置硬上限，耗尽产生 `EngineError::WorkLimitExceeded`。该工作不进入任何 VM 的 `work_used`，不修改 VM 状态，也不能被脚本捕获。宿主在指令片之间释放 Meter 后调用图检查，避免执行中途借用或收集对象。

3.13a 只提供对象图检查、root 和计量基座，不自动回收对象。显式 dispose 和全图销毁仍沿用原路径；增量标记/清扫及回收后的 receipt 回退属于 3.13b。

阶段 3.13b 实现 CollectionJob。root 发现逐个宿主值、常量、命名变量、活性临时寄存器、pending continuation 和 VM 账户索引槽推进；标记按对象和序列元素推进，清扫按堆槽推进。编译器为每个逻辑指令计算临时寄存器活性位图：命名变量始终保留，临时寄存器只在当前 pc 的后续读取集合中保留，正在执行的 continuation 另行追踪。这同时覆盖跨指令临时结果和已被后续语句淘汰的旧临时值。

清扫回收 BigInt、String、Sequence、Dict 和彻底不可达的 VM。VM 不执行脚本 finalizer；不可达 VM 在清扫中复用显式 dispose 的级联语义，释放其仍然存活的后代、程序和账户槽位。若后代 VM 仍由外部 root 或活跃对象图引用，则通过 Account 父子关系反向标记其 VM 祖先，避免父级回收误杀可达后代。相互引用但整体不可达的 VM 不因此获得额外保留。回收按对象原 AllocationReceipt 回退对应 AccountRoute 的 live 与对象数，累计分配、VM work 和 output 不退款。旧分配清单可以保留已回收代际 Handle，VM 最终销毁通过存活检查跳过，不能重复释放。

CollectionPolicy 的 `min_allocation_bytes` 默认关闭；设置后，宿主在安全点通过 `should_collect`/`maybe_collect` 驱动收集。阈值 0 也要求出现新的累计分配才触发。Engine 预算耗尽保留 CollectionJob 现场，提高预算后可以继续；标记阶段尚未清扫，清扫阶段已经释放的对象不回滚。所有收集费用只进入 EngineLedger，不改变 VM 的可捕获错误状态。

阶段 3.14 的 `max_mapping_entries` 是有限 `u64`，默认 1,000,000，按 dict 中实际不同键的数量检查。dict 的 entry、活动哈希表和扩容中的新表都进入同一 AllocationReceipt；扩容期双表同时占用 live 和累计分配账。迁移按 entry 与真实探针逐片收费，key/value 始终可被 GC 追踪；中止扩容只释放新表，销毁对象则释放全部容量。覆盖已有键不增加条目用量，自引用 dict 可以按普通对象图回收。

阶段 3.15 的深比较与序列成员判断使用按 64 帧块增长的 VM scratch，实际容量进入当前 AccountRoute 的 live/累计分配账，完成或 abort 归还。活跃对象对、dict 查找和渲染帧都纳入 pending Trace；work 或 scratch 拒绝不丢失游标。容器 print 使用固定 64 帧栈，循环和深度降级不产生宿主递归。

`str`/`repr` 的结果字符串按实际 UTF-8 容量增长，逐字节计 work、维护码点数并检查 `max_text_codepoints`，但不计 `output_octets`。只有 print 提交结果时才进入 stdout 账。部分渲染结果与比较/渲染 scratch 在失败和销毁路径释放，累计账不退款。

## 调用帧资源

阶段 3.18 的 `max_frames` 是有限 `u32`，默认 100，根帧计入深度 1。每次脚本函数调用在安装新帧前沿 AccountRoute 检查全部相关账户，拒绝时不修改当前帧。函数对象按 `64 + size_of::<Value>() * actual_default_capacity` 入账；每个活跃帧另有固定 64 字节及其实际寄存器、内部迭代器容量。调用者帧链式保存，根帧单独保存，挂起与返回清理中的帧都进入对象图 root 和销毁路径。

## 继承与路由

子 VM 的每项上限由相关 caller、home 和祖先配置共同收紧。数值上限取最小值；`None` 只有在没有有限祖先约束时才保持无本层上限。

- 后代的 work、累计分配、输出和 VM 创建消耗计入所有相关祖先。
- 共享祖先在一次路由中只计一次；兄弟 VM 之间不做差值镜像。
- 单值和结构性限制按本次操作的 caller/home/target 有效配置共同检查。
- 控制方的调试、销毁和快照工作由现有因果规则收费，不能形成免费的管理通道。
- 缺失记账祖先或无法确定资源所有者属于 `internal_error`，不能默认为免费。

## 收费与提交

一次收费可以包含多个资源维度。Meter 必须先检查路由上的全部相关账户，再统一提交；被拒绝的新收费不得只落入部分账户。

长操作分为有界调度片：

1. 根据下一片的实际工作预留 work 和必要的临时内存；
2. 预留成功后执行该片并保存显式进度；
3. 已经完成的工作不退款，尚未执行的片不收费；
4. 纯计算在临时结果上推进，成功后写回；
5. 外部副作用采用准备—提交协议，提交状态必须保证恢复时不重复执行。

可以在执行前拒绝必然超过单值或结构上限的操作，但这类预检本身也计费，且不能用总成本估算代替实际增量收费。

内存账记录 Sericite 自管对象、容量、有效载荷、编译临时对象和任务 continuation 的逻辑字节，不冒充 Rust allocator、WASM 运行时或宿主进程 RSS。平台内存仍需独立硬上限。

## 编译配额

每次编译创建独立 `CompileSession`，至少具有以下局部限制：

| 字段 | 限制对象 |
|---|---|
| `max_compile_work` | 本次编译的局部工作量 |
| `max_compile_heap_bytes` | 编译过程的当前临时堆与保留产物 |
| `max_source_octets` | 单份 UTF-8 源码大小 |
| `max_syntax_nesting` | 词法、语法和分析结构的嵌套深度 |
| `max_emitted_instructions` | 本次编译生成的逻辑指令数 |

### 宿主 root 编译

宿主创建 root 时，编译消耗独立 CompileSession，不消耗尚未存在的 root 的 `max_work`。VM 创建提交时，保留的 CodeUnit 和初始对象必须转入 root 的内存与对象账；转移不能重复分配或留下无主的编译产物。

宿主显式执行的管理性编译也使用独立 CompileSession。其持久产物在投递提交时进入目标 VM 的资源账。

### 脚本运行期编译

脚本 `VM()`、`vm.exec()` 和 import 触发的编译同时受到两层约束：

- 本次 CompileSession 的局部编译上限；
- 按既有 caller/home/target 规则建立的运行期 AccountRoute。

编译 work 计入调用方及全部相关祖先，不计入尚不存在的新子 VM。编译临时内存进入同一因果路由；成功创建或投递时，通过 AllocationReceipt 将保留产物的所有权转给目标账户，临时对象随后释放。

本次局部编译上限耗尽产生可识别的 `compile_resource_exhausted`，创建或投递失败，调用方仍可处理。若耗尽的是调用方或祖先的运行资源，则仍为原有 `resource_exhausted`，不得通过捕获它绕过祖先预算。

## 失败与恢复

- 语法错误、局部编译资源耗尽和调用方运行资源耗尽必须可区分。
- 编译失败不得消费待移交 VFS、提交 VM 创建事件或留下可导入的半成品模块。
- 被拒绝的资源变更在变更前失败；已提交副作用不回滚。
- 错误捕获、调用栈、快照与诊断构造本身也产生工作和分配；预算不足时使用规范化的降级诊断，不得递归替换不可捕获错误。
- `dispose` 不执行目标脚本 finalizer。GC 和自动回收不得成为执行脚本或宿主回调的隐式入口。

具体工作量单位见 [v0 成本模型](cost-v0.zh-CN.md)。
