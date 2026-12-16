# 引擎与配额

本文定义 `SericiteEngine`、`SericiteLimits` 和 `CompileLimits`。它们与本文涉及的其他公开类型都可以直接从 `sericite` 顶层包导入。

## SericiteEngine

```python
SericiteEngine(
    limits: SericiteLimits | None = None,
    *,
    compile_limits: CompileLimits | None = None,
)
```

创建一个 Python 宿主引擎。引擎统一执行由它创建的 root VM 以及这些 VM 的全部脚本后代。

`limits` 是新建 root VM 默认使用的整套运行配额，`compile_limits` 是默认编译配额；`None` 分别表示使用 `SericiteLimits()` 和 `CompileLimits()` 的默认值。传入其他类型由 Python 抛出 `TypeError`。这些配置对象都不可变，之后可以通过 `create_root()` 的 `limits`、`compile_limits` 参数为某次创建选择另一整套配置。

一个引擎只创建一个 root VM；root 销毁或被回收后，不能在同一个引擎上再创建第二个 root。需要另一段独立 root 时创建另一个引擎。首次创建因参数、语法或资源错误失败时，可以在同一个引擎上修正后重试。

引擎核心以 Rust 编写并编译为 WASM，由 Python 宿主通过 `wasmtime` 加载。宿主不使用 Python `exec()` 或 `eval()` 执行 Sericite 源码。编译和执行的内部结构不属于宿主 API。

## SericiteEngine.create_root

```python
engine.create_root(
    source: str | None = None,
    *,
    entry_file: str | None = None,
    files: dict[str, str] | None = None,
    inputs: list[str] | tuple[str, ...] | None = None,
    addons: dict[str, Callable[..., object]] | None = None,
    limits: SericiteLimits | None = None,
    compile_limits: CompileLimits | None = None,
    buffer_output: bool = True,
    fs: VFSHandle | None = None,
    argv: Iterable[str] | None = None,
    input_provider: Callable[[], str | None] | None = None,
    output_writer: Callable[[str], object] | None = None,
) -> VMHandle
```

编译并创建一台 root VM，返回与它绑定的 `VMHandle`。不要直接实例化 `VMHandle`。`source` 与 `entry_file` 必须恰好提供一个。

### 程序来源

| 参数 | 契约 |
|---|---|
| `source` | Sericite 源码字符串。模块从工作区根 `/` 解析。源码大小受有效 `CompileLimits.max_source_octets` 约束，超限报 `compile_resource_exhausted` |
| `entry_file` | 工作区中的入口文件路径。入口必须存在于工作区；以入口所在目录为模块解析根。入口可由 `files` 预置或由 `fs` 提供 |
| `files` | 可选的 `dict[str, str]`，在创建前把虚拟路径和文本复制进 root 工作区；预置操作不检查 `max_workspace_*` |
| `fs` | 可选的 `VFSHandle`。成功创建后，分离工作区排他移入 root，旧句柄失效；缺省时创建空白 VFS |

文件函数始终以工作区根为基准，模块解析根只影响 import。`entry_file` 的读取、路径和文件错误遵循[VFS 与文件规则](03-vfs-and-files.zh-CN.md)。

使用 `entry_file` 时可以只提供 `files`，也可以只提供 `fs`，或同时提供；入口文件必须在最终工作区中存在。`source` 同样可以配合 `files` 和 `fs`。

创建失败不会使 `fs` 失效。`fs` 必须属于当前引擎，是有效句柄，且其文件树处于分离状态；跨引擎或其他无效句柄会被拒绝。入口读取和编译失败同样保留工作区所有权。

### 输入与输出

| 参数 | 默认 | 契约 |
|---|---|---|
| `inputs` | `None` | 预置输入的字符串 `list` 或 `tuple`；创建时复制并按顺序进入队列 |
| `input_provider` | `None` | 队列耗尽后调用的无参数宿主函数，返回下一行字符串或 `None` |
| `output_writer` | `None` | root 每次提交虚拟 stdout 后，以本次文本块调用的宿主函数 |
| `buffer_output` | `True` | 是否在内存中保留 root stdout；必须严格为 `bool` |

`inputs` 只接受 `list[str]` 或 `tuple[str, ...]`，不接受直接传入字符串或其他可迭代对象；元素必须全部是字符串，创建时复制。`argv` 也接受字符串可迭代对象，但明确拒绝单个字符串；两者的元素都必须全部是字符串，之后宿主对原容器的修改不会影响 VM。

provider 返回字符串时，该字符串成为一行输入。provider 返回 `None`、抛出 `EOFError` 或 `StopIteration` 时，当前实现关闭输入源：VM 继续执行，之后脚本的 `input()` 得到可捕获的 `input_error`。provider 返回其他类型时，驱动调用以 `SericiteError(kind="type_error")` 失败；provider 抛出其他异常（包括 `SericiteError`）时转为 `SericiteError(kind="host_error")`，消息只含异常类型名。输入回调不得重入同一 VM 的驱动方法。

writer 收到的字符串包含本次 `print()` 的分隔符和 `end`。输出计量、上限检查和可选缓冲先于转发；writer 返回值被忽略。writer 抛出 `SericiteError` 时原样向驱动调用传播；其他普通异常转为 `SericiteError(kind="host_error")`，消息只含异常类型名。`buffer_output=False` 时，`run()`、`stdout()` 和快照的缓冲视图为空，但 writer 和观察事件仍能看到已提交输出，输出上限也继续生效。

root 的 input provider 和 output writer 不会被脚本后代自动继承。它们是可信宿主回调，其内部资源消耗和外部副作用由宿主负责。

### 能力、参数与配额

| 参数 | 默认 | 契约 |
|---|---|---|
| `addons` | `None` | 字符串导入名到 Python 可调用对象的字典，经 `__addon__` 授予 |
| `argv` | `None` | root 初始 `argv` 的字符串可迭代对象；缺省为空列表；单个字符串会被拒绝 |
| `limits` | `None` | 此 root 使用的整套 `SericiteLimits`；`None` 使用引擎默认配置 |
| `compile_limits` | `None` | 此 root 使用的整套 `CompileLimits`；`None` 使用引擎默认配置 |

`create_root(limits=...)` 和 `create_root(compile_limits=...)` 都是替换整套配置，不与引擎默认值逐字段合并。root 的后代按脚本 VM 规则继承并只能收紧执行配额；三个 `max_workspace_*` 字段由每台 VM 独立配置。

`argv` 是 root 的初始模块变量，不会自动出现在子 VM 中。它可以与 addon 导入名相同；若导入会重绑定本地内建，接收方需要使用导入别名。

addon 的完整校验、数据和异常契约见[addon 参考](04-addons.zh-CN.md)。

### 创建失败

参数形状错误通常以 `SericiteError(kind="type_error")` 报告；未知 Python 关键字参数和配置 dataclass 的非法字段值由 Python 抛出 `TypeError`。

参数校验、入口读取和编译全部成功后才提交 VM 创建及观察事件。失败创建不产生 `vm.created`，也不应留下可用的新 root 句柄。源码或入口编译错误使用 `syntax_error` 或 `compile_resource_exhausted`，文件读取使用相应文件错误。

## SericiteEngine.create_vfs

```python
engine.create_vfs() -> VFSHandle
```

创建一个空的分离工作区。根目录 `/` 始终存在。返回的句柄只能在当前引擎中使用，可通过文件方法预置内容，再移交给 `create_root(fs=...)`。

不要直接实例化 `VFSHandle`。分离句柄的文件写入不检查 `max_workspace_*`；依附 VM 后，宿主通过 `VMHandle` 管理时也不检查这三项。它们只约束脚本文件内建的单次变更，详见[VFS 与文件](03-vfs-and-files.zh-CN.md)。

## SericiteEngine.observe

```python
engine.observe(
    sink: Callable[[SericiteEvent], object],
) -> SericiteObservation
```

注册观察会话，接收此引擎之后提交的 root 和后代事件。sink 不可调用时报 `SericiteError(kind="type_error")`。完整接口见[观察参考](05-observation.zh-CN.md)。

## SericiteLimits

```python
SericiteLimits(
    max_work: int | None = 1_000_000,
    max_live_heap_bytes: int = 67_108_864,
    max_allocation_bytes: int | None = None,
    max_heap_objects: int = 1_000_000,
    max_integer_bits: int = 4096,
    max_text_codepoints: int = 1_048_576,
    max_sequence_length: int = 1_000_000,
    max_mapping_entries: int = 1_000_000,
    max_output_octets: int | None = 1_048_576,
    max_nesting_depth: int = 64,
    max_live_descendants: int = 1024,
    max_frames: int = 100,
    max_workspace_files: int = 1000,
    max_workspace_file_octets: int = 1_048_576,
    max_workspace_octets: int = 67_108_864,
)
```

这是不可变 dataclass。所有字段都有默认值；使用前应评估这些值是否适合任务。默认值面向开发调试，不是运行不可信代码的安全建议。

| 字段 | 默认值 | 限制对象 |
|---|---:|---|
| `max_work` | 1,000,000 | VM 及后代累计工作量；累计量，可设 `None` |
| `max_live_heap_bytes` | 67,108,864 | 当前存活自管堆字节；回收后可下降 |
| `max_allocation_bytes` | `None` | 累计分配的自管堆字节；累计量，可设 `None` |
| `max_heap_objects` | 1,000,000 | 当前存活自管堆对象数 |
| `max_integer_bits` | 4096 | 单个整数的值域位宽 |
| `max_text_codepoints` | 1,048,576 | 单个字符串的合法 Unicode 标量数 |
| `max_sequence_length` | 1,000,000 | 单个 list、tuple 或参数序列的元素数 |
| `max_mapping_entries` | 1,000,000 | 单个 dict 的实际不同键数量 |
| `max_output_octets` | 1,048,576 | 单 VM 累计提交的 stdout UTF-8 字节数；累计量，可设 `None` |
| `max_nesting_depth` | 64 | 当前 VM 可创建的后代嵌套深度 |
| `max_live_descendants` | 1024 | 当前 VM 的整棵存活后代数，不含自身 |
| `max_frames` | 100 | 单 VM 活跃逻辑调用帧数 |
| `max_workspace_files` | 1000 | 文件内建一次操作后的工作区文件数 |
| `max_workspace_file_octets` | 1,048,576 | 文件内建写入的单文件正文 UTF-8 字节数 |
| `max_workspace_octets` | 67,108,864 | 文件内建一次操作后的工作区当前 UTF-8 存储量 |

字段只接受严格整数（累计字段额外允许 `None`），`bool` 不被当作整数。只有 `max_work`、`max_allocation_bytes` 和 `max_output_octets` 接受 `None`，表示该层相应累计配额不设上限；其他字段必须是非负有限整数。非法字段值由 Python 抛出 `TypeError`，未知字段同样由 Python 抛出 `TypeError`。

### 继承与跨层约束

脚本内创建子 VM 时每项执行配额逐项取相关层级的更严格值：

- Python 侧请求 `None` 不会移除祖先的有限上限；脚本侧对应写法是 `-1`；
- 只有所有相关层级都不设上限时，该项累计用量才不受上限约束；
- 子 VM 的工作量、累计分配、输出和创建消耗也计入相关祖先，有限祖先始终是硬上限；
- `max_live_descendants=0` 禁止该 VM 创建任何后代，不影响其父级创建它；
- 无限配额只取消上限检查，不停止记账，也不代表物理资源无限；
- 存活堆与累计分配是两个维度：回收可以降低前者，不会退还后者。

三个 `max_workspace_*` 字段只约束脚本直接调用文件内建时的单次变更，不是 VFS 容量限制，不检查宿主文件管理、VFS 句柄方法或 `fs=` 依附。它们由每台 VM 独立配置，不参与上述继承收紧；父程序用这些选项配置子程序的外存扩张策略，VFS 内存仍计入相关执行账户。VM 可以接管已有超限工作区；文件内建仍允许收缩或不进一步扩张的操作，拒绝其他超限变更时使用普通、可捕获的 `file_limit_error`，与执行配额耗尽的 `resource_exhausted` 不同。

## CompileLimits

```python
CompileLimits(
    max_compile_work: int = 10_000_000,
    max_compile_heap_bytes: int = 67_108_864,
    max_source_octets: int = 4_194_304,
    max_syntax_nesting: int = 64,
    max_emitted_instructions: int = 100_000,
)
```

每次编译都使用独立的局部编译会话。root 编译工作量不消耗未来 root 的 `max_work`；脚本运行期的 VM 创建、`exec()` 和 import 触发的编译还沿 caller/home/祖先路由计入运行工作量。局部编译耗尽使用 `compile_resource_exhausted`，与运行账户耗尽的 `resource_exhausted` 区分。

| 字段 | 默认值 | 限制对象 |
|---|---:|---|
| `max_compile_work` | 10,000,000 | 本次编译的局部工作量 |
| `max_compile_heap_bytes` | 67,108,864 | 编译过程的当前临时堆与保留产物 |
| `max_source_octets` | 4,194,304 | 单份 UTF-8 源码大小 |
| `max_syntax_nesting` | 64 | 词法、语法和分析结构的嵌套深度 |
| `max_emitted_instructions` | 100,000 | 整个编译会话实际生成的逻辑指令总数 |

`CompileLimits` 也是不可变 dataclass，字段验证拒绝 `bool`、负数、超位宽整数和其他类型，非法值由 Python 抛出 `TypeError`。
