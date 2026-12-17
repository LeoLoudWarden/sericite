# Changelog

本项目的所有重要变更都会记录在此文件中。

格式基于 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)，
版本号遵循 [语义化版本](https://semver.org/lang/zh-CN/)。

## [Unreleased]

### Fixed
- 恢复 0.23 的公开宿主错误契约：`SericiteFrame` 重新从顶层导出，`SericiteError` 恢复 `filename`、`line`、`column`、`frames` 及带位置的字符串格式；WASM ABI 传回错误调用栈，宿主异常保留最初错误现场，脚本异常 record 与各 VM 快照继续使用本层安全视图。
- 恢复 0.23 的虚拟 IO 契约：provider 以 `None`、`EOFError`、`StopIteration` 表示可恢复等待，以可捕获的 `input_error` 表示永久关闭；provider/writer 的预期 `SericiteError` 进入脚本异常路径，意外失败恢复为不可捕获的 `internal_error`，writer 失败停留在触发它的 `print()`。

### Changed
- `max_workspace_*` 收窄为脚本文件内建的单次变更检查；VFS 句柄方法、Python 宿主文件管理、`files=` 预置和 `fs=` 依附不再受这三项限制，VM 可以接管已有超限工作区，一般工作量与内存计量保持生效。三项配置由每台 VM 独立决定，不参与父子层级或调用链的继承收紧。

## [0.24.0] - 2026-12-16

### Added
- Rust 编写的自有编译器、寄存器 VM、值系统、增量 Job 和自管堆，编译为单个 WASM 构件，由 Python 宿主通过 `wasmtime` 加载。
- 独立的编译配额 `CompileLimits` 与 `compile_resource_exhausted` 错误。
- 单 root Python 宿主、宿主 VFS 句柄、输入输出回调、宿主 addon、断点、单步、快照和有界观察会话。
- 宿主快照的错误帧在 `function`、`line` 外新增逻辑源码字段 `filename`，用于区分入口与 import 模块；脚本异常 record 和脚本内快照的帧仍只含 `function`、`line`。
- 完整 CLI、交互式 REPL、多文件项目装载和可信 addon 配置。
- 通用 wheel 与 sdist 均携带 WASM 构件，运行时不需要 Rust 工具链。

### Changed
- 执行引擎由 Python 参考实现改为 Rust/WASM 实现；源码仍编译为 Sericite 自有指令流执行，不经过宿主 `exec`/`eval`。
- 资源配额改为工作量、存活堆、累计分配、对象数、工作区和编译配额等独立口径，旧 `SericiteLimits` 字段不逐字段兼容。
- 语言语义调整：十进制解析与渲染不读取宿主整数转换阈值，整数输入采用封闭十进制语法；字符串限定为合法 Unicode 标量并封闭转义集合；标识符使用固定 Unicode 16.0.0 XID 规则且不做 NFKC 归一化；NaN 不能作为 dict 键；渲染只压缩祖先链循环；非整数浮点幂使用 Sericite 自有确定算法。
- Python 宿主改为一个引擎只创建一个 root；`VMHandle` 补充 `waiting_host_call` 状态、`disposed`、`view()` 和上下文管理器。

### Fixed
- 观察会话不再保留无界事件历史；GC 待投递队列最多 1024 条，溢出显式故障关闭观察会话。
- 有观察会话时，断点暂停后的 `run()` 能正确恢复并继续执行。

## [0.23.1] - 2026-12-02

### Fixed
- 孤立代理字符串在文件、输出和源码的 UTF-8 检查中分别产生可捕获的 `conversion_error` 或 `syntax_error`，宿主入口不再漏出原生编码异常；CLI 无法解码的 stdin 数据转为可捕获的 `input_error`，不再误报不可捕获的 `internal_error`。

## [0.23.0] - 2026-11-30

### Added
- CLI 默认自动发现可信 `__addon__.py`：文件入口查找入口目录，`-c`、stdin 与 REPL 查找当前工作目录；`--addons FILE` 显式替代默认发现，新增 `--no-addon` 完全禁用 Python 配置，两者互斥。自动配置仍拥有完整宿主权限，运行陌生项目时应先检查或禁用。
- 文件入口新增可重复的 `--include-files PATTERN` 与 `--exclude-files PATTERN`，按项目相对路径把显式选择的 UTF-8 文本加入 root VFS 或从快照排除；默认仍只加载入口及静态可达源码，配置 `files` 继续最后覆盖同名路径。

### Changed
- sorting-arena 与 root-agent 示例改用相邻 `__addon__.py` 自动配置，运行命令不再需要显式 `--addons` 路径。

## [0.22.1] - 2026-11-27

### Fixed
- 深层 list、tuple、dict 与 record 的结构相等及成员判断改用迭代遍历，不再因 CPython 递归上限而意外终止 VM；环、共享子结构缓存与逐节点资源计量保持原有语义。

## [0.22.0] - 2026-11-26

### Added
- `int()`、`float()`、`str()` 新增空构造，分别返回 `0`、`0.0` 和 `""`；新增 `bool()`、`list()`、`tuple()`、`dict()`，七种基础类型名现均可直接调用并继续作为注解契约，`any` 仍仅用于注解。
- `list(value)` 与 `tuple(value)` 支持从 list、tuple、字符串或字典键构造序列；`dict()` 支持字典复制、二元 list/tuple 序列及关键字项，重复键后写覆盖先写。容器转换采用浅拷贝，键校验、大小限制与转换工作量均纳入统一资源计量。

### Fixed
- `str()` 与 `repr()` 的多余位置实参不再误绑内部 caller 参数并触发 `internal_error`，现按普通 native 参数错误以 `type_error` 拒绝。native 调用统一通过独立内部上下文传递 caller、计量器与 `AllocationPermit`，公开参数绑定不再暴露内部关键字参数。
- `list(str)` 与 `tuple(str)` 现在除容器槽位外，也计入新建单字符字符串的内存；浅拷贝其他容器仍只计槽位。
- `dict()` 按最终实际键数执行 `max_dict_size` 与槽位计量，重复键及关键字覆盖不再被误算为新增字典项；真正超出最终项数时仍按原规则拒绝。

## [0.21.1] - 2026-11-25

### Security
- 修复普通 Sericite 函数跨 VM 后，`print`/`str`/`repr`、f-string、嵌套容器和快照仍显示定义方函数名的问题；外来函数现匿名显示为 `<function>`，同 VM 定义名与显式 addon 授予名保持不变。

## [0.21.0] - 2026-11-25

### Added
- 每台 VM 新增预加载内建模块 `__addon__`，默认没有导出；宿主与父 VM 授予的函数现在经 `from __addon__ import name` 显式导入，支持别名、跨 `exec()` 保留与逐层转授，不对应 VFS 文件。

### Changed
- **破坏性变更**：能力授予统一命名为 addon。Python 宿主改用 `create_root(addons=...)`，脚本改用 `VM(addons=...)`；addon 不再注入全局命名空间，各源码模块必须自行 import，定义方 home、闭包、IO/VFS 与资源计量语义保持不变。
- CLI 改用 `--addons FILE`，可信 `configure()` 的函数表键改为 `addons`；`vm.created` 观察事件的授予名字段改为 `addons`。
- addon 名只要求是合法且不以 `__` 开头的标识符，可与内建或 `argv` 同名；直接导入造成的本地内建重绑定仍被拒绝，可改用 import 别名。
- 宿主数据边界错误 kind `ffi_error` 更名为 `addon_error`，旧 kind 不再被接受。

### Removed
- **破坏性变更**：移除 `functions=` 参数、CLI `--capabilities`、观察事件的 `functions` 字段及授予函数的全局名字回退；迁移时需改用 `addons` 并为原直接调用补上 `from __addon__ import ...`。
- **破坏性变更**：移除 `max_total_vms` 及引擎全局存活 VM 数检查；存活后代数量统一由各 VM 的 `max_descendant_vms` 按子树约束，无关 root 不再相互干扰，脚本也不能再通过全局限额探测其他 root 的存在。

### Fixed
- 跨 VM 执行授予函数时，普通模块或 `__addon__` 缺失导出的 `import_error` 不再向调用方泄露定义方导出名；同 VM 诊断仍保留具体名称。
- 双下划线名称禁令现在覆盖普通参数、`*args`/`**kwargs` 参数与异常绑定别名，补齐此前只在函数体内读写时才拒绝的校验缺口；显式关键字实参标签、字符串和字典键仍作为数据允许。

## [0.20.0] - 2026-11-23

### Added
- 新增 `global` 与 `nonlocal` 声明：前者读写定义方模块级绑定，后者绑定最近的外层函数变量并共享闭包单元；普通赋值、增强赋值、解构、循环、导入、函数定义及异常绑定均服从声明，跨 VM 授予函数继续保持定义方 home 与闭包环境。
- 作用域声明纳入编译期校验，拒绝模块级或找不到外层绑定的 `nonlocal`，以及与参数、既有使用或另一声明冲突的声明。
- 函数新增 `*args` 与 `**kwargs` 参数，分别收集剩余位置实参和额外关键字实参；调用处支持 `*` 可迭代对象展开与 `**` 字典展开，可用于透明装饰器的参数转发，并覆盖用户函数、授予函数、native/FFI 与 record 构造。
- 可变参数支持闭包捕获和容器注解；动态展开、参数收集及重复参数校验沿用现有错误契约与统一资源计量。

## [0.19.0] - 2026-11-11

### Added
- 新增固定编译期异常过滤器别名：`file_error` 涵盖 `file_not_found`、`file_exists`、`is_directory`、`not_directory`、`file_limit_error`，`lookup_error` 涵盖 `index_error`、`key_error`；别名可单独使用或与具体 kind 静态混用，不是运行期错误类型，`e.kind` 仍保留实际 kind，动态过滤规则不变。

### Removed
- **破坏性变更**：移除目标 VM 的 `max_breakpoints` 断点数量配额及 `breakpoint_limit_error`；断点添加、删除、枚举与命中语义不变，脚本控制方的一般指令与内存配额仍然约束断点管理，不再存在目标专属数量上限。

## [0.18.0] - 2026-11-11

### Added
- 引擎新增宿主侧同步观察订阅，按单调序号报告真实 VM 创建、状态迁移、输出和显式销毁事件；事件只暴露引擎内 ID、宿主配置值与安全数据副本，不携带可操作的 VM 句柄或内部上下文；观察器故障和回调重入不会改变脚本执行语义。
- 自动回收的 VM 现在以纯数据 tombstone 延迟产生 `vm.disposed(reason="gc")`；finalizer 不调用观察回调，观察会话可在后续安全引擎入口或显式 `poll()` 时按序接收通知。
- 观察会话新增 `snapshot(vm_id)`，可按引擎内 ID 读取任意存活后代的宿主安全快照，包括回调中的只读现场；不返回或缓存 VM 句柄，也不获得跨级驱动与修改权限。

### Fixed
- 观察器异常文本再次抛错时现在退化为异常类名并始终关闭故障观察器，不再影响 VM 创建、执行或 GC 通知投递。
- 观察器关闭后立即停止后续及当前队列中的事件投递；不同观察器接收独立的事件与嵌套数据副本，单方修改不会篡改其他消费者看到的事实。
- 断点暂停前先提交命中位置，再发送状态事件；观察回调中的只读快照现在与事件载荷一致，不再暂时缺失 `breakpoint`。

### Changed
- 内部统一 VM 状态提交入口，并将虚拟 stdout 提交与输出转发拆分为独立阶段；VM 创建提交现在同时完成直接子级计数更新，公开执行语义不变。

## [0.17.0] - 2026-11-11

### Added
- VM 句柄新增语句入口行断点：宿主与脚本直接控制方可按当前主源码或逻辑文件路径添加、幂等删除和枚举位置；目标在指令执行前进入可恢复的 `paused`，快照保留命中位置与局部现场。
- 断点支持函数、import、循环与 `exec()` 重绑定，不会误命中其他 VM 授予的外来代码；新增 `max_breakpoints` 结构配额，脚本侧管理按直接控制方计量，试图超过数量上限时以普通可捕获的 `breakpoint_limit_error` 原子拒绝。
- `sericite-debugger` 新增原生断点命令，并与既有单步、watchpoint、输入等待和递归自调试共存。

## [0.16.1] - 2026-11-10

### Fixed
- native 调用现在先校验参数绑定，绑定及其失败路径按参数规模纳入因果计量；work、allocation 或具体实现内部意外抛出的 `TypeError` 不再被误报为可捕获的 `type_error`，而是按不可捕获的 `internal_error` 失败。普通内建及 VM/VFS 方法的参数错误契约不变。

## [0.16.0] - 2026-11-10

### Added
- VM 创建支持区分字符串源码与工作区入口文件：`VM(source=...)` 保持从工作区根解析模块，`VM(entry_file=..., fs=...)` 从入口文件所在目录解析模块；宿主 `create_root()` 提供同样的来源选择。文件操作仍以工作区根为基准。
- 新增 VM 文件操作约束 `max_fs_storage_bytes`：按文本、路径与目录元数据的近似总量，限制当前 VM 可扩张到的 VFS 存储规模。
- 新增可移交的 VFS 工作区：`VFS()` 创建分离句柄，`VM(..., fs=...)` 以移动语义排他挂载，终态 `take_fs()` 原子取回；宿主提供对应的 `create_vfs()` 与 `create_root(fs=...)`。

### Removed
- **破坏性变更**：脚本侧 VM 句柄不再提供文件与目录代理；脚本通过当前会话的文件内建或分离 VFS 句柄操作文件，宿主 `VMHandle` 文件方法保留为可信管理通道。

### Changed
- **语义破坏变更**：文件数、单文件大小与文件存储约束拒绝变更时，现在抛出普通、可捕获的 `file_limit_error`，不再与执行账户耗尽的 `resource_exhausted` 混用，也不终止调用方或目标 VM；失败操作保持原子性，程序可收缩后重试，失败与重试仍纳入计量。
- 文件操作约束属于当前 VM 及实际调用链，不再附着于 VFS 工作区。每项约束分别比较操作前后的当前用量；接管已超限的既有世界时，允许收缩和不使该项用量进一步扩张的操作。
- 完整 demo 改用 import 按职责拆分；root-agent 的 AgentKit 负责外层会话与持久工作区，模型通过 `run(path)` 运行脚本并使用 `llm_chat`、`http_get` 自行构建内层 Agent，最内层执行不继承宿主能力。

## [0.15.0] - 2026-11-10

### Added
- 新增基于每 VM 私有 VFS 的模块系统：支持 `import`、`from ... import ...`、别名、点号模块、包与相对导入，模块拥有独立全局命名空间、成功缓存和循环检测，不创建子 VM。
- 新增可捕获的 `import_error`；模块加载保留定义方 home、统一执行/调试路径与资源治理，失败导入可修复后重试。
- CLI 文件入口现在以入口目录为项目根，把静态可达的 `.sericite` 依赖复制到 root VFS，直接支持多文件项目；`-c`、stdin 与 REPL 继续使用既有 VFS。

### Removed
- **破坏性变更**：移除 `--include` 及同作用域源码拼接；代码复用改用具有独立命名空间和缓存的 import。

### Fixed
- 修复首次经 `from package import child` 加载子模块后求值栈与续跑状态残留，导致后续导入错绑的问题。
- 模块加载和缓存建立现在按 caller/home 联合路由计量，逃逸到非后代 VM 的函数也不能绕过 home 配额。
- import 的绝对及相对模块路径逐段拒绝双下划线名称，与既有名称边界保持一致。
- 模块加载不再消耗 REPL `exec()` 的来源编号，导入模块后的调用方错误仍能映射回正确的 `<stdin>` 输入。
- CLI 项目依赖扫描改为迭代工作队列，深静态链不再触发宿主递归；深实际导入链由 VM 帧配额受控终止。
- 项目 VFS 快照现在先于 `configure()` 建立，与公开启动顺序一致；能力文件对 VFS 的显式覆盖仍在项目快照之后应用。

## [0.14.0] - 2026-11-09

### Added
- 新增不可变 `tuple` 与固定长度嵌套解构：支持 `for` 多目标、常用序列操作、结构相等和 `tuple` 注解契约；解构长度不匹配使用可捕获的 `value_error`。
- 元组纳入安全渲染与快照。
- 新增 `dict.items()` 及列表/元组共用的 `count()`、`index()` 方法。
- `join()` 接受元组；新增 `str.partition()`/`rpartition()`。
- 新增列表与字典推导式，支持多重 `for`/`if`、名字解构和独立作用域。
- 列表新增与整数的双向重复及 `*=`。
- 新增数值幂运算 `**` 与 `**=`；`**` 右结合、支持负指数，并明确零负次幂、复数结果与溢出的错误契约。
- 新增语法、方法及跨边界复制均纳入统一资源治理。

### Changed
- **语义破坏变更**：宿主与 VM 之间的 FFI 现在双向保留 tuple 类型并递归深拷贝；宿主返回的 tuple 不再自动转成 list。

## [0.13.0] - 2026-11-08

### Added
- 新增 `delete_file`、`rename_file` 与 `copy_file` 内建及同名 VM 句柄方法：支持删除、移动和复制纯文本文件；重命名与复制不可覆盖已有文件。
- 新增 `make_dir`、`delete_dir`、`rename_dir` 与 `copy_dir` 内建及同名 VM 句柄方法：支持创建持久空目录，以及递归删除、移动和复制目录树；相关操作拒绝覆盖已有目标，禁止删除、移动或复制根目录，或移入/复制到源目录内部。
- 文件与目录变更纳入统一资源治理：复制计入源文本工作量和目标分配，重命名不占用额外文件数槽位；目录操作按整棵子树预付成本，配额或校验失败不留下部分文件树变更。

### Fixed
- 修复中间路径段已是文件时仍能创建其子路径的问题；写入、创建目录及文件/目录移动和复制现在统一以 `not_directory` 失败，不再产生文件与目录同名并存、目录枚举重复及视图矛盾，且失败前不改变文件树。

## [0.12.0] - 2026-11-08

### Added
- VM 上下文现在由 Python GC 在引用图彻底不可达后自动回收，支持普通临时 VM、自引用及经授予函数形成的跨 VM 循环；自动与显式销毁均不执行目标脚本的 `finally`。
- 新增 `max_descendant_vms`：按每台 VM 的整棵子树限制当前存活后代数，创建时检查全部祖先，销毁或 GC 后退还；不可信子 VM 超限后进入 `resource_exhausted`，仍存活的父级可以捕获，不必触及引擎全局上限。

### Changed
- **语义破坏变更**：`dispose()` 现在可在任意状态强制终止并注销目标及其全部存活后代，不再要求终态或子先父后；运行中目标在当前指令安全退出后停止，重复销毁及失效句柄契约不变。
- **语义破坏变更**：`max_total_vms` 改为引擎当前存活且尚未销毁的 VM 数上限，显式或自动销毁都会释放槽位；VM ID 仍永不复用，累计指令、内存账本及宿主诊断 `child_count` 不退还。
- **语义破坏变更**：`max_total_vms` 与 `max_descendant_vms` 作为结构性存活数量配额，不再接受 `-1`；只有累计指令、输出与内存配额支持无限值。

### Removed
- **破坏性变更**：移除只限制累计直接子级数量的 `max_child_vms`；改用覆盖整棵子树的 `max_descendant_vms`，设为 `0` 可禁止一台 VM 创建任何后代。

### Fixed
- 经授予调用逃逸到其他子树的函数或绑定 native，在 home 已销毁后现在以可捕获的 `runtime_error` 拒绝调用，不再因记账祖先缺失退化为 `internal_error`；真正的内部解析损坏仍显式 fail-closed。
- 脚本内级联 `dispose()` 现在按存活子树规模预付工作与临时分配，费用只计入 caller；批量注销避免逐节点重复沿祖先链退还计数。

## [0.11.1] - 2026-11-01

### Fixed
- Windows 下游 stdout 以 `OSError(EINVAL)` 报告关闭时，CLI 现在与 `BrokenPipeError` 一样停止执行并安静退出 0；其他宿主 IO 异常处理不变。
- CLI 测试的子进程统一使用 UTF-8，普通子进程调用增加超时；修正非 UTF-8 环境下的 BOM 输入及 Windows 路径 argv 断言。

### Docs
- 说明非 UTF-8 终端可通过 `PYTHONUTF8=1` 使用相同的 CLI 命令与标准流合同；嵌入式虚拟 IO 与回调接口不变，CI 继续只在 Ubuntu 上运行。

## [0.11.0] - 2026-10-31

### Added
- 新增 f-string：支持普通插值、多片段、多行与嵌套、转义花括号、`!s`/`!r`/`!a` 转换、`{x=}` 调试形式，以及静态和动态 `format_spec`。字符串、整数和浮点数支持常用对齐、填充、宽度、精度、进制、分组及数值格式；渲染、动态 spec 构造和最终结果均纳入指令与内存配额。
- 字符串新增与整数的双向乘法，支持 `text * count`、`count * text` 和 `*=`；零次及负数重复返回空串，结果长度、复制工作和内存分配均受配额约束。
- `print()` 新增关键字专用 `sep` 参数，支持与 `end` 组合、自定义及空分隔符，分隔符计入输出配额。

## [0.10.5] - 2026-10-31

### Added
- 新增 `sericite-debugger` 与 `sorting-arena` 两个完整演示：前者展示语句/指令级单步、watchpoint 与递归自调试，后者展示不可信排序代码的隔离裁判、正确性校验与指令数排名。

### Changed
- 完善 `root-agent` 演示的实时输出折叠、工具结果截断反馈、verbose 展示与 LLM 日志，并补齐离线全链路测试。

### Fixed
- 修复列表/字典下标增强赋值在 `if`/`elif`/`else`、`while` 等控制流路径中因求值栈残留触发 `internal_error` 的问题；目标地址仍只求值一次，名称与 record 字段增强赋值语义不变。
- 修复跨 VM 异常传播后，祖先 VM 快照的 `error.line` 错用子 VM 行号的问题；各 VM 快照现在使用本层脱敏调用栈的错误点行号，跨 VM 不再混用原始列号。外来代码脱敏及宿主异常保留原始错误点的契约不变。

## [0.10.4] - 2026-10-30

### Changed
- CLI 按宿主 IO、源码映射、启动加载、诊断、参数解析和 REPL 拆分为子包，保持 `main()`、`python -m sericite` 与既有私有测试导入兼容。

### Fixed
- 下游 stdout 关闭现在表示外部消费者结束：CLI 通过统一停止信号立即终止当前 root 或嵌套 VM 执行并返回 0，不再继续跑满配额或在无限配额下永久运行；argparse 与 REPL 的 stdout 入口遵守同一规则。该终止不进入脚本错误体系，且不保证执行 Sericite `finally`。
- 不支持的运算符和语法现在以准确文件名、行列位置及面向语言用户的消息报 `syntax_error`，不再丢失位置或暴露 Python AST 类名；语法白名单不变。
- record 构造错误现在显示本层调用点的 schema 标签，字段构造与写入可显示注解标签；标签仅存在于编译期指令元数据，保守降级、结构相等和跨 VM 脱敏规则不变。

### Docs
- 简要澄清异常绑定生命周期、授予函数参数名的公开签名、字符串配额单位及链式赋值单次求值；修正 README 嵌入示例的额外空行并补充链式赋值回归测试。

## [0.10.3] - 2026-10-30

### Fixed
- 引擎与 root 创建入口现在统一校验宿主参数类型：错误的源码、配额、授予函数表、输入及 IO 回调会以指明参数的 `type_error` 失败，不再泄漏偶然的 Python 异常或延迟到首次 IO；`inputs`/`argv` 继续接受任意字符串可迭代对象，root 校验失败不会留下已注册 VM。
- 修复命令入口后的首个 `--` 被误删的问题；文件、命令和 stdin 模式现在都将入口后的分隔符保留在脚本 `argv` 中，入口前用于结束 CLI 选项的分隔符仍由解析器消费。
- 主源文件、include 和 stdin 源码现在接受文本开头的一个 UTF-8 BOM，去除后不改变诊断行列号；额外 BOM 和非法 UTF-8 仍按原有错误路径报告。
- 下游 stdout 管道关闭时，CLI 改为丢弃后续输出并安静退出 0，不再产生脚本 `internal_error`、退出码 120 或解释器退出阶段的 BrokenPipe 诊断；正常实时 flush 行为不变。
- CLI stdin EOF 现在抛出真实、可捕获的 `input_error`，支持"读到 EOF 为止"的循环；未捕获时使用真实调用栈，REPL 打印后继续。嵌入 provider 的 `None`/`EOFError`/`StopIteration` 暂停契约及子 VM 的 `feed_input()` 恢复行为不变，并移除原先仅用于显示的合成输入错误双轨。

## [0.10.2] - 2026-10-30

### Fixed
- 修复用户函数发生错误时，调用方帧指向 CALL 后一条指令的问题；多行表达式和嵌套调用现在显示真实调用行，错误点自身的行号保持不变。
- 修复 REPL 将当前表达式 wrapper 的行偏移套用到旧函数、并将 include 函数帧误标为 `<stdin>` 的问题；每次投递独立保留来源映射，无法映射时显示未知位置，公开错误帧结构不变。来源表只保留启动与当前投递的源码文本，等待输入的诊断按实际等待帧定位。
- 重复函数参数名及函数/record 调用中的重复关键字实参现在在编译期以准确位置报 `syntax_error`；位置值与关键字值冲突仍按原有 `arity_error` 处理。
- 显式 `None` 注解在参数、返回、字段和带值注解赋值中统一于编译期拒绝；`None` 值、默认参数及省略注解的行为不变。

## [0.10.1] - 2026-10-30

### Fixed
- 修复脚本对子 VM 执行 `write_file`、`exec`、带输入的 `run` 等操作时，目标配额失败因缺少来源标记而误杀父 VM 的问题；计费路由现在记录实际超限账户，非终态目标会进入 `resource_exhausted`，当前 VM 或共同祖先的配额失败仍不可捕获。终态目标的只读单步与快照行为保持不变。
- 修复同一 NaN 对象被 identity 快路径判为等于自身的问题；标量、嵌套容器和 record 字段中的 NaN 现在遵循 IEEE 比较语义，同时保留容器自身比较和 dict key 查找的既有身份规则。

### Security
- 外来代码触发 `name_error` 时不再暴露定义方的局部变量、闭包变量或模块变量名；同 VM 诊断仍保留具体名字，授予名和安全调用栈行为不变。

## [0.10.0] - 2026-10-29

### Added
- `except (kind1, kind2, ...)` 支持在一个分支中静态捕获多种错误；`except ... as e` 支持捕获所有可捕获错误并绑定异常值，未知 kind 与不可捕获 kind 仍在编译期拒绝。
- 异常 record、VM 快照、宿主错误与 CLI 新增结构化调用栈：逐帧记录安全函数名和行号，展开前捕获，同 VM 重抛保留原栈，跨 VM 按各自上下文隔离诊断。

### Changed
- **语义破坏变更**：`except` 的 `as e` 绑定值由消息字符串改为固定含 `kind`、`message` 与 `frames` 字段的 record；原字符串用法需迁移为 `e.message`，root-agent 的错误分发同步改为单个通用捕获分支。
- 子 VM 配额耗尽并终止后，仍存活的父 VM 现在可以捕获其 `resource_exhausted` 并恢复执行；当前 VM 自身的资源错误仍不可捕获，父级或祖先配额耗尽时也不能借 handler 绕过限额。

### Fixed
- 修复父 VM 捕获子 VM 资源错误后，读取终态子 VM 的快照或 VFS 会再次触发资源错误并连带终止父 VM 的问题；终态 target 的只读句柄操作现在只计入 caller 配额，提前绑定的方法同样适用。
- 调用栈及单点 `error.line` 不再向其他 VM 披露定义侧源码行号，未捕获传播也不会再用祖先行号覆盖脱敏位点；诊断采集保留原 `internal_error`/`host_error`，损坏的调用方 `pc` 以未知行号降级。`SericiteFrame` 同步开放为顶层宿主 API。

## [0.9.1] - 2026-10-29

### Changed
- REPL 单表达式回显不再输出值为 `None` 的结果（对齐 Python REPL 的 `sys.displayhook` 习惯）；回显改为先绑定到 `_` 再按需输出，`_` 成为最近一次表达式的值。注：Python 的 `sys.displayhook` 在结果为 `None` 时不更新 `_`，本实现仍会绑定 `_`。

### Fixed
- 修复 REPL 对多行缩进块（def/if/while/for/class/try）在首行结束即被当作完整语句执行的问题：输入缓存改为按行去除行尾换行后重组，缩进块在空行或去缩进前保持 `...` 续行提示。

## [0.9.0] - 2026-10-29

### Added
- CLI 新增脚本参数 `argv`：文件、`-c` 与 stdin 入口后的参数原样传给 root 模块的字符串列表；`create_root(argv=...)` 支持嵌入侧初始化，值跨 `exec()` 保留且不隐式进入子 VM。
- CLI 新增最小 REPL：无源码参数时启动，支持多行输入、单表达式 `repr` 回显、错误后继续和 EOF 退出；变量、函数、schema 与 VFS 在同一持久 root 中保留，兼容 include、capabilities 与初始 VFS。
- 新增 `repr(value)` 内建函数：字符串以带引号的单行转义形式显示，容器沿用递归安全渲染；输入渲染工作与结果字符串均纳入配额。root-agent 的实时输出和工具日志改用 `repr` 单行展示，不改变传给模型的原始工具结果。
- 每层 VM 新增独立 `output_writer` 与 `buffer_output` 配置：子 VM 可经授予函数把输出沿父级链实时转发，回调保留定义侧环境并纳入因果计费；关闭缓冲后输出仍计量与转发，但不再保留历史 stdout。CLI root 默认不保留冗余缓冲，root-agent demo 第一层支持实时输出且保留 `exec` 工具结果。
- 五项累计配额 `max_instructions`/`max_output_bytes`/`max_total_bytes`/`max_child_vms`/`max_total_vms` 支持在宿主与脚本侧用 `-1` 表示本层不设上限；有限祖先仍然优先，结构性配额保持有限，无限账户继续累计诊断账本。
- 宿主与脚本 VM 句柄新增 `dispose()`：按子先父后显式释放终态 VM 上下文，保留释放前的快照与 `exec` 能力；释放不退还累计配额、不复用 `vm_id`，重复释放幂等，其他失效句柄操作以 `runtime_error` 失败。
- 宿主侧驱动 VM 时，`snapshot()`/`step()`/`step_instruction()` 返回的快照新增宿主专属诊断字段 `vm_id`/`parent_id`/`depth`/`child_count`（字段含义见虚拟机参考第 4 节）。

### Changed
- 脚本内 `snapshot()`/`step()`/`step_instruction()` 返回的快照移除 `vm_id` 字段，脚本可见快照固定为安全视图字段集合（见虚拟机参考第 4 节）。
- VM 句柄的显示文本由 `<VM id=N state=...>` 改为 `<VM state=...>`，不再暴露引擎全局 VM 计数。
- **语义破坏变更**：源码解析、语言规则校验、编译护栏与源码大小预检统一抛出 `syntax_error`，移除 `validation_error` kind；root 创建、子 VM 与 `exec()` 投递遵守同一契约。原 `except validation_error` 需改为 `except syntax_error`，旧 kind 名现按未知 kind 拒绝。

### Fixed
- 直接子 VM 计数与 `max_child_vms` 配额改为只统计创建成功的子 VM：源码超限、编译失败或总 VM 数超限导致的创建失败不再虚增 `child_count`、也不再消耗子 VM 配额（此前失败尝试会被计入，宿主诊断字段因此虚高）。
- `_create_vm` 内部调整为"先计费常量内存、成功后才注册 context"：常量计费触顶（`max_total_bytes`）时不再留下孤儿 context（此前孤儿会占用 `max_total_vms` 槽位、消耗一个 `vm_id`，且不计入 `child_count`）。
- 脚本 `output_writer` 异常退出（包括不可捕获的配额耗尽）后无条件清理回调帧，宿主终态快照不再错误显示回调参数、局部变量或闭包捕获值，而是保留目标 VM 的真实模块状态。
- `return`/`break`/`continue` 的提前退出 `finally` 副本再抛异常时，不再被同一 `try` 的 `except` 或 `finally` 兜底 handler 错误捕获并重复执行；外层异常处理与清理仍按原顺序传播。
- 多条提前退出路径共享嵌套 `finally` 时，编译器现在按原顺序保存并恢复作用域栈，后续 `return`/`break`/`continue` 不再遗漏内层清理或重复执行外层清理。
- 嵌套 `except` 后裸 `raise` 现在按 handler 作用域保存并恢复异常上下文，正常离开、异常转移及提前退出后均重抛正确的外层异常，不再沿用内层或后续 handler 的旧对象。

### Security
- 关闭两条向脚本泄漏引擎全局 VM 计数的通道：脚本侧快照的 `vm_id` 字段与 VM 句柄显示文本的 `id=`（原安全模型"引擎不保证什么"第 6 条已知边界，现已修复并从文档移除）。固化配套约束：`SericiteError.filename`（内嵌 `vm_id`）仅宿主可见，面向脚本的错误面不得将其拼入消息文本或暴露为字段（见架构说明不变式 7）。

## [0.8.0] - 2026-10-27

### Added
- 引擎新增 `exec`：向既有 VM 投递新源码并在其持久模块作用域中执行（宿主级 `VMHandle.exec(source)` 与脚本级 `sub.exec(code)`）。模块变量、定义、VFS 与授予的函数跨投递保留；只返回本次投递产生的输出；编译失败不改变 VM 状态，普通执行错误后可继续投递；`terminated` 的 VM 拒绝投递，未执行完的程序会被丢弃。配额仍按 VM 生命周期累计。
- CLI 新增 `-c/--command`、stdin 源码入口和可重复的 `--include`；include 在同一 root 编译单元与全局作用域中按序组合，错误位置映射回原始文件。
- CLI 新增 `--capabilities`：通过可信 Python `configure()` 配置 root 的 FFI、配额与初始 VFS，使应用主体可以直接运行在 root Sericite 中。
- CLI 实时转发并 flush root stdout，包括无换行输出；`create_root()` 新增可选 `output_writer`，保留累计输出且不被子 VM 继承。
- 新增双语 CLI 参考，收录命令契约、include 语义、信任边界与退出码。
- root-agent demo 新增可开关的 `llm_chat` 实时 stderr 日志：默认单行摘要，可选完整请求/响应 JSON，且不记录认证头。

### Changed
- root-agent demo 改为会话级持久执行 VM：`sericite_exec` 复用同一个第一层 VM（`exec` 投递新代码），file 工具直接对接该 VM 的文件系统，删除每次执行的播种/收种同步；外层提示词同步改为指导模型为内层会话维护持久 VM。
- 原厚宿主 LLM demo 原位转换为 `demos/root-agent`：Python 仅保留能力适配，会话循环、工具分发、子 VM 与文件收种迁移到 Sericite；新增离线全链回归测试。
- 文档索引按入门、使用参考、设计边界、实现与历史分层，并更新目录迁移指针。
- 原《宿主参考》拆分为《虚拟机参考》（VM 状态、驱动方法、exec 投递、配额与授予语义）与《Sericite-PY 参考》（Python 库 API 与 FFI）；语言参考的 VM 章节收窄为入口与指针，其余文档的引用同步更新。

### Fixed
- root-agent demo 按旧厚宿主逻辑划分 root 控制区与模型工作区：root 自己运行外层会话，第一层 VM 只接收工作区和必要能力，外层提示词等控制资产不暴露给模型。
- sdist 改用公开内容白名单，只从明确公开的目录与文件构建，避免本地未跟踪内容意外进入发布包。

## [0.7.1] - 2026-10-27

### Fixed
- 修复 `str.replace(old, new, count)` 的 `count` 超出宿主 C `ssize_t` 范围时错误抛出 `conversion_error` 的问题；负数和超过可能替换次数的正数现按文档语义执行全部替换，包括 `old` 为空串的情况。

## [0.7.0] - 2026-10-27

### Added
- 新增增强赋值 `+=`、`-=`、`*=`、`/=`、`//=`、`%=`，支持名字、列表/字典下标与 record 字段目标；目标地址只求值一次，运算、错误与资源记账复用普通二元运算及写入路径。
- 字符串和列表新增只读切片 `value[start:stop]` 与 `value[start:stop:step]`，支持缺省位置、负索引、越界截断和负步长；结果复制按长度计入指令与内存配额，切片赋值在编译期拒绝。
- 字符串新增 `strip`/`lstrip`/`rstrip`、`split`/`splitlines`、`join`、`find`/`replace` 方法；采用封闭原生分发，扫描与匹配按规模计费，字符串结果及拆分列表槽位在创建前计入分配，绑定方法跨 VM 调用仍受调用方配额约束。

## [0.6.2] - 2026-10-26

### Security
- 契约/属性错误消息中的 record 与 schema 文本渲染纳入统一计量：`_contract_violation`、`_load_attr`、`_store_attr` 等抛错路径构建错误消息时按渲染节点数与文本长度计入指令配额，闭合"可捕获错误循环触发大 schema 渲染"造成的宿主 CPU 放大通道。
- `wrap()` 键集不匹配的错误路径把字典键拼入消息，其成本模型补充按字符串键的字节长度计费（同时覆盖键的哈希查找成本）；`schema()` 缺字段与函数缺参数的错误消息在拼接前按缺失名字节数计费；`_fit_detail` 的二次 schema 适配遍历按期望 schema 规模计费。
- **语义破坏变更**：FFI 异常契约明确化——宿主回调报告失败的唯一方式是抛契约 kind 的 `SericiteError`（按原样传播、脚本可按 kind 捕获）；契约之外的任何 `Exception` 视为宿主治理失败，当前 VM 以新增不可捕获 kind `host_error` 立即终止（消息只含异常类型名），控制权交还宿主，脚本不再能捕获宿主异常、也无法借异常类型名探测宿主内部；`SystemExit`、`KeyboardInterrupt` 等 `BaseException` 作为进程级事件原样上抛给宿主，不再被净化。`ffi_error` 保留给引擎侧的 FFI 边界违规。
- 安全模型文档补充已知边界：VM 句柄显示文本中的 `id=` 暴露引擎全局 VM 计数。

### Changed
- 内部重构：`engine`（2801 行）与 `compiler`（1081 行）分别拆分为子包，按内聚职责组织模块（engine 拆为 `_model`/`_values`/`_core`/`_builtins`/`_operators`/`_hostdbg`，compiler 拆为 `_rules`/`_validate`/`_scopes`/`_stack`/`_compiler`）；公开 API 与执行语义完全不变，行为无变化。

## [0.6.1] - 2026-10-26

### Security
- 跨 VM 方法返回值的结果估算移除 10,000 节点截断预算：每个节点都完整计入工作量与分配，调用方配额不足时以 `resource_exhausted` 失败且结果不交付，不再在预算耗尽后免费放行剩余节点。
- 普通字典下标读写（`d[key]`、`d[key] = value`）与字典字面量构造（`BUILD_DICT`）在实际哈希前按字符串键长度计入指令配额，闭合新鲜长字符串键的未计费哈希成本。

## [0.6.0] - 2026-10-26

### Security
- 重新设计安全记账体系：新增 `AccountRoute`、`Meter` 与一次性 `AllocationPermit`，所有指令和动态操作统一经过计量入口；native 必须显式声明 home、work、allocation，未知 VM 方法的成本模型直接失败。
- 跨 VM 调用在开始时建立 caller/home/target 联合因果路由，目标执行的每条指令即时受调用方配额约束，不再事后差值镜像；共享祖先只计一次，收费先检查全部账户再统一提交，返回值只进入实际 caller 的路由。
- FFI 双向复制、渲染、快照、结果估算和结构比较改为执行中逐节点计费；IO/VFS 脚本变更必须消费资源许可，宿主预置显式使用 trusted 通道。
- VFS 改用直接子项目录树和名称元数据，深路径写入恢复近似线性，新增目录逐项记账，目录枚举成本覆盖条目数与名称长度。

### Changed
- 单次收费被拒绝时不再只增加部分账户的计数；指令配额在边界处立即停止，不再为事后镜像超额冲账。
- 新增静态架构约束，禁止旧收费入口复活及在 `accounting` 之外直接修改指令与内存账；当前架构、安全模型和宿主文档同步为新契约。

## [0.5.2] - 2026-10-26

### Security
- 补全 VM 句柄方法的资源计费与因果镜像：`feed_input`/`step`/`step_instruction`/`terminate`/`read_file`/`write_file`/`path_exists` 不再绕过统一计费包装；读取结果按大小计费，`write_file`/`feed_input`/`run(inputs)` 的输入字符串按长度计费，绑定方法逃逸到其他 VM 后也会计入实际触发方配额。
- 跨 VM 原生调用的镜像计费改为在 `finally` 路径执行：目标 VM 运行或子 VM 编译抛出可捕获异常、参数校验失败前已发生预计费时，调用方仍需承担相应指令与分配成本；镜像超额以不可捕获的 `resource_exhausted` 终止，`InputRequired` 的暂停与恢复语义保持不变。
- `list.pop(i)` 按索引之后的元素搬移量计入指令配额，负索引先规范化；`pop()`/`pop(-1)` 保持 O(1) 路径，不再能以固定指令账在大列表上反复执行线性搬移。

## [0.5.1] - 2026-10-26

### Security
- 闭合绑定方法的跨 VM 计费逃逸：`list.append`/`list.pop`/`dict.keys`/`dict.values`/`dict.get`/`dict.pop` 与计费型 VM 句柄方法（`snapshot`/`stdout`/`list_dir`/`run`）的绑定方法此前未登记 `home`，经授予函数泄漏到其他 VM 后，调用时跳过因果镜像计费，调用方可借定义方 VM 的账本放大自身消耗；现在这些绑定方法一律登记定义方 VM，跨 VM 调用时其资源增量按设计镜像进触发方配额。同 VM 调用的行为与账本数值不变。
- `except` 过滤条件在编译期拒绝 `resource_exhausted`/`internal_error` 两个不可捕获 kind：此前它们能编译通过但运行时永不命中，造成可以捕获的假象。报错消息同时区分了"不可捕获"与"未知 kind"两种情况。

## [0.5.0] - 2026-10-25

### Added
- `print` 新增仅关键字参数 `end`，默认仍为换行；支持 `end=""` 及自定义末尾文本，非字符串值报 `type_error`，末尾文本计入输出配额。
- 列表新增 `append`/`pop` 成员方法，字典新增 `keys`/`values`/`get`/`pop` 成员方法；采用封闭的原生方法分发，支持绑定方法，未支持的方法报 `attribute_error`。
- 成员方法补齐资源治理：`append` 检查列表上限并计入新槽分配，`keys`/`values` 检查结果列表上限，并按字典规模计入指令与列表分配。

### Removed
- **Breaking**：移除全局内建 `keys(d)`，改用 `d.keys()`；`keys` 不再是保留名，可作为普通变量或授予函数名。

### Changed
- `except` 过滤条件现在必须是已定义的错误 kind；未知名字及拼写错误在编译期以 `validation_error` 拒绝，错误消息提示按 kind 绑定消息与裸 `except:` 兜底的正确写法，不再让无效 handler 留到运行期静默失配。

## [0.4.4] - 2026-10-25

### Security
- 嵌套 schema 契约检查补齐深度计费：`_contract_cost` 现按 schema 的全部嵌套字段数计费（`size` 在创建 schema 时一次性预计算），修复此前 D 层嵌套 schema 链构造与单次检查分别只按 O(D)/O(1) 计费、却做 O(D²)/O(D) 实际工作的欠计费放大。
- schema 文本渲染（`_contract_text`/`SericiteSchema.__repr__`）加 64 层深度上限：快照/单步调试不再因局部变量里的深层嵌套 schema 向宿主抛出原始 `RecursionError`。

## [0.4.3] - 2026-10-25

### Fixed
- 修复分支、循环和异常路径中 record 报错标签与运行时值脱节的问题：标签按控制流保守传播，无法确定同一标签时退回匿名结构显示，不再沿用顺序编译产生的误导性名字。

## [0.4.2] - 2026-10-24

### Security
- 不变量 16 补全两条遗漏通道：外来代码在子 VM 的报错中，参数名替换为位置序号（`argument 1`、`missing argument(s): 2`），带注解赋值（`CHECK_ANNOT`）的注解标签同样按 `origin_vm` 擦除。
- 契约检查补齐计费：record 构造、字段写入、`wrap()` 的逐字段契约检查按 schema 规模计入指令配额（此前大 schema 契约可放大宿主 CPU 60–70×）。
- 字符串 `==`/`in` 恢复按长度计费（0.4.1 比较重写时的计费回归）。
- 快照视图中的原生函数显示为 `<function VM.run>`，不再出现 `<_NativeFunction>` 内部类名；`_type_name` 对授予函数同样归一为 `function`。

### Changed
- **内建归属改为定义 VM**：函数值现在自带其定义 VM 的完整世界——除模块变量、闭包、授予环境外，`print`/`read_file` 等内建与 `VM()` 创建也解析回定义方（home）。调用从其他 VM 获得的函数，其文件读写作用于它自己的 VM，不再作用于调用方。这取代了 0.4.1 文档化的"内建属于执行 VM"的临时语义（语义割裂）。**注意**：授予一个会做 IO 的函数等于把自己的文件系统与输出通道一并授予；转授子 VM 交来的函数等于把该子 VM 的世界转授他人——security 文档已写明。
- 世界服务的资源消耗归属定义 VM，同时按因果镜像计入触发它的调用方配额（镜像止于 home，不重复计费）；授予函数创建的子 VM 按因果挂在调用方树下（父级/深度/子计数），配额取 home 与调用方的逐项最小值——调用方的预算完整约束其因果消耗总量（含孙 VM 的运行期指令）。

### Fixed
- `in`/`not in` 对含共享子结构的 list 不再产生假阳性（0.4.1 比较记忆化引入的语义回归）："比较中"与"已完成"拆为两张表，命中已完成的对返回缓存的真实结果。
- 镜像计费扣除回调期间已沿调用方祖先链走账的部分：孙 VM 的初始分配不再被调用方重复计入。
- 回归测试增至 312 个用例。

## [0.4.1] - 2026-10-24

### Security
- 修复跨 VM 编译期标签泄漏：授予函数体内嵌套调用的 helper 在子 VM 报错时，此前会带出父层的类名/函数名（属性 hint、参数契约、返回契约、参数数量四条通道）。现在标签与定义方名字的可见性以"代码单元的定义 VM == 当前执行 VM"为准（`CodeUnit.origin_vm`），外来代码的报错一律退为结构描述与授予名——架构不变量 16 规定。
- 修复 record/schema 相等与成员判断的配额欠计费：比较按实际访问节点数计费，并以 (id, id) 记忆化消除共享子结构（DAG）的指数放大；此前 10 万元素的 record 比较只计 1 条指令，可被用作宿主 CPU DoS。
- 修复原生函数作为一等值后的宿主信息泄漏：`sub.run` 赋给变量再打印不再暴露宿主类名与 Python 堆地址（显示为 `<function VM.run>`），错误消息中的类型名统一为 `function`。
- 收紧注解位保留名规则：保留名必须就是注解表达式本身，不得藏在子表达式中（`x: stash(print)` 之类走私内建函数对象的写法现在编译期拒绝）。

### Added
- 契约名 `bool`/`list/dict` 落地：0.4.0 文档已承诺但未实现，现可在 class 字段与注解位使用。三者与 `any` 同为仅注解位的契约名（不可调用、不可赋值）。

### Changed
- **Breaking**：`bool`/`list`/`dict` 成为保留名（不可作为变量/函数名）；0.4.0 已保留的 `any`/`wrap`/`unwrap` 同属此列，此前未显式声明，在此一并声明。
- class 体的裸字段声明豁免保留名检查：`class C: int` 现在是合法字段（字段名不是名字引用），不再误报"内建只能直接调用"。
- `wrap()` 的键集校验按 dict 实际大小计入指令配额。
- 环状结构的相等比较从"递归耗尽报 resource_exhausted"变为按余归纳语义收敛（`a = [a]` 与 `b = [b]` 相等）。
- 安全文档补充：record 跨 VM 按引用传递的共享状态说明；"内建属于执行它的 VM"（调用外来函数等于借出自己的世界）的预期语义；SECURITY.md 支持版本表补 0.4.x。
- 回归测试增至 298 个用例。

## [0.4.0] - 2026-10-24

### Design

本次更新是类型系统的路线决断：Sericite 不引入名义类型，而是把"类型"拆成两半——**运行期的结构 schema**（一等值，可传递、可授予、按字段与契约比较）与**编译期的词法标签**（只服务报错文本，出作用域即擦除）。

**为什么不引入名义类型。** 名义身份由创建事件决定，在层层嵌套、逐层授予的世界里跨层必撞身份墙：父层的 `Point` 与子层同形状同名的 `Point` 算同一类型吗？结构语义下 schema 按字段集与契约比较，天然跨层可比，这个问题整体不存在。同时沙箱的输出必须是可枚举的纯数据，名字不污染值。

**为什么标签必须随作用域擦除。** Sericite 的宇宙观是层层封闭：你无法知道自己是否嵌套在更大的宇宙里，布景上也不该留着外层世界的厂商标签。一个值若烙着父层起的名字跨层旅行，在子层出错时就会报出一个子层全部源码中从未出现过的符号；而子层的错误消息是可被 `except` 捕获的数据——这个名字就是一条谁都没有显式打开的信息信道，楚门的世界就此破洞。名字是层本地命名空间里的指针，跨层运输一个名字等于运输一个悬垂指针。所以类名与注解名只活在编译期；每一层在自己的入口显式命名（`r2: T2 = make()`），命名是接收方的本地行为，不是随货附赠的遗产。

完整论述见 `docs/design` §3.4「结构跨层，名字层本地」（中英双语），执行纪律固化为架构不变量 16。

### Added
- 语言新增 record 与 schema：`class` 定义运行期结构契约（字段声明 `x` 或 `y: int`），schema 是一等运行期值、每次执行 `class` 语句即创建；record = 载荷 + schema 引用，支持点号成员读写，形状固定（字段不可增删、写入受字段契约约束）。
- schema/record 相等为结构相等（字段名 + 字段契约；record 另要求载荷相等）；record 与 dict 永不相等。新增内建 `wrap(schema, dict)`（严格键集套皮）与 `unwrap(record)`（浅拷贝扒皮）；新增契约标记 `any`。
- 注解从静默忽略变为真实执行的运行期契约：`def f(p: T)`、`x: T = value`、`def f(...) -> T` 分别在调用/赋值/返回时检查（宽度子类型：实参 record 包含期望字段即可），dict 不自动套皮；报错带 blame 方向（argument / return value / annotated assignment）。新增错误 kind：`attribute_error`、`contract_error`。
- 报错标签：类名与注解文本是编译期、作用域本地的诊断标签（如 `record Point {x: int} has no field 'y'`），不进入值、出作用域失效，无标签时按结构显示。
- record/schema 不能跨宿主 FFI 边界（报 `ffi_error` 并提示 unwrap）；经授予函数跨 VM 按引用传递，契约检查跨 VM 成立；授予函数在子 VM 的报错（参数契约、返回契约、参数数量）一律使用授予名与结构描述，定义方的函数名与类型标签不越界。新值创建纳入内存配额，契约检查按字段数折算指令。
- 属性访问的 VM 白名单校验从编译期移到运行期（`sub.evil()` 现在编译通过、运行期报 `attribute_error`）；`def f(p: int)` 等注解位不再误报保留名错误。
- design 文档新增 §3.4"结构跨层，名字层本地"，架构文档新增不变量 16（标签只烘焙进本层 CodeUnit、授予函数报错用授予名与结构描述），固化 record/schema 设计的纪律。
- 回归测试增至 285 个用例。

## [0.3.1] - 2026-10-23

### Security
- 修复授予函数的名字解析：函数体未命中定义方模块变量时，不再回退到调用方 VM 的同名 `granted` 函数，而是保留定义方已持有的授予函数环境，避免调用方伪造同名能力。
- 提高子 VM 源码编译的指令折算系数，防止大源码以过低的指令预算消耗宿主 CPU。
- 闭包 cell 与捕获环境改用更保守的内存记账系数。
- 安全文档明确：被授予的 sericite 函数会共享定义方可达的可变状态，授予函数即授予这部分能力；未被授予的父级变量仍不可见。
- 回归测试增至 224 个用例。

## [0.3.0] - 2026-10-23

### Added
- 语言新增词法闭包：嵌套函数按引用捕获外层局部变量，跨 VM 授予与再次授予时保留定义方闭包环境和模块全局；闭包 cell 与捕获环境纳入内存配额。
- 语言新增函数装饰器：装饰器表达式从上到下求值，堆叠装饰器从下到上应用，结果重新绑定到函数名。
- 新增 `benchmarks/vm_creation.py`：VM 创建成本的可复现基准（宿主侧与脚本内两条路径，附线程/进程参照）。实测：脚本内创建子 VM 约 0.05 ms，宿主侧创建+运行全流程约 0.04 ms（Intel i3-9100，CPython 3.13/3.14），与线程同数量级、比进程便宜一到两个数量级；design 文档相应段落由"有待量化验证"更新为实测陈述。
- 新增 `benchmarks/instruction.py` 与 `benchmarks/debugging.py`：按真实指令计数测量连续执行、逐指令与逐语句调试成本，编译和 VM 创建不计时。在 Intel i3-9100、CPython 3.13.13 上，代表性循环约 0.65 µs/指令，逐指令约 1.86 µs/指令，逐语句约 4.91 µs/次调用；中英文架构文档与 README 同步记录结果。
- 英文文档补齐：`docs/architecture.md`（架构说明全译）；`docs/`、`docs/stages/`、`docs/behind-the-scenes/`、`demo/` 的索引页按"英文 `.md`、中文 `.zh-CN.md` 单文件不混排"的规范拆分为独立英文版。stages 正文与 behind-the-scenes 长文保持中文（历史文档，翻译成本高、价值低）。
- 回归测试增至 221 个用例。

## [0.2.0] - 2026-10-22

### Changed
- 项目更名：Mica/MicaLang → Sericite。发行包名 `micalang` → `sericite`，import 包名 `mica` → `sericite`，CLI 命令 `micalang` → `sericite`，源码扩展名 `.mica` → `.sericite`，Python API 类名 MicaEngine/MicaError/MicaLimits → SericiteEngine/SericiteError/SericiteLimits。更名缘由见 README "The name"。
- design 文档修正先例论述：补充 Safe-Tcl 作为直接祖先的考据，新增 docs/prior-art.md《先例与相关工作》（中英双语）。

## [0.1.0] - 2026-10-22

首次公开发布。构建过程见构建手记 `docs/stages/`（tag `stage-0`…`stage-6`）。

### Added

- Sericite-PY 参考实现：源码经白名单校验编译为内部指令流，由统一调度循环执行，不经 `exec`/`eval`。
- 语言：int/float/str/bool/None/list/dict；`if/while/for`、`break/continue`、`try/except/else/finally`、`raise`、三元表达式；函数、递归、默认参数与关键字实参。
- 嵌套 VM：任意层可创建子 VM，子 VM 不感知层深；父 VM 可预置文件、喂输入、单步调试、快照、终止。
- 能力授予（FFI）：宿主向 root VM 注入函数，任意层 VM 向下一层授予函数；跨宿主边界双向深拷贝 + 纯数据类型白名单。
- 资源治理：指令数、输出字节、调用深度、子 VM 数量、嵌套深度、容器大小、字符串字节、整数位宽、近似内存总量、VM 总数、文件数与单文件字节配额；子 VM 消耗计入所有祖先。
- 每个 VM 自带私有虚拟文件系统（纯内存、纯文本）。
- 回归测试：198 个用例。
- demo：HTTP 能力授予 + 多层虚拟化的 LLM 代码执行示例（`demo` extra，含离线桩服务器）。
