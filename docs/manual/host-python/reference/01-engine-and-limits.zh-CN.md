# 引擎与配额

## `SericiteEngine`

```python
SericiteEngine(
    limits: SericiteLimits | None = None,
    *,
    compile_limits: CompileLimits | None = None,
)
```

创建一个 Python 宿主引擎。`limits` 是 root 的默认运行配额，`compile_limits` 是默认编译配额；两者都可以被单次 `create_root` 替换。传入其他类型报 `TypeError`。

一个引擎只创建一个 root，root 销毁或被回收后也不能创建第二个。需要新的独立 root 时创建另一个引擎。首次创建因语法、参数或资源错误失败时，可以在同一个引擎上修正后重试。

## `create_root`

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
) -> VMHandle
```

`source` 与 `entry_file` 必须恰好提供一个：

- `source` 是直接编译的 Sericite 源码，模块从工作区根 `/` 解析。
- `entry_file` 是工作区内的入口路径，入口所在目录成为模块解析根；它不改变文件函数的工作区根。
- `files` 在创建前把路径和文本复制进 root 工作区，使用 `entry_file` 时通常用来提供入口和依赖文件。
- `inputs` 按顺序提供脚本 `input()` 的行，元素必须全部是字符串。
- `addons` 把宿主函数经 `__addon__` 授予 root，见 [Addon](03-addons.zh-CN.md)。
- `buffer_output=False` 仍计量并执行输出，但 `run()`、`stdout()` 和快照不保留输出文本。

`limits` 或 `compile_limits` 提供时替换本次创建使用的整套配置，不与引擎默认逐字段合并。参数、文件读取或编译失败不会提交一个可用 root；校验通过并提交后返回 `VMHandle`。

当前 API 不提供宿主 VFS 句柄或宿主 output/input 回调。脚本 VFS 和 output writer 是脚本侧能力。

## `SericiteLimits`

| 字段 | 默认值 | 限制对象 |
|---|---:|---|
| `max_work` | 1,000,000 | VM 及后代累计抽象 work |
| `max_live_heap_bytes` | 67,108,864 | 当前存活自管堆字节 |
| `max_allocation_bytes` | `None` | 累计分配的自管堆字节 |
| `max_heap_objects` | 1,000,000 | 当前存活自管堆对象数 |
| `max_integer_bits` | 4096 | 单个整数的值域位宽 |
| `max_text_codepoints` | 1,048,576 | 单字符串的合法 Unicode 标量数 |
| `max_sequence_length` | 1,000,000 | 单个 list、tuple 或参数序列的元素数 |
| `max_mapping_entries` | 1,000,000 | 单个 dict 的不同键数量 |
| `max_output_octets` | 1,048,576 | 单 VM 累计提交的 stdout UTF-8 字节数 |
| `max_nesting_depth` | 64 | 后代嵌套深度 |
| `max_live_descendants` | 1024 | 当前整棵存活后代数，不含自身 |
| `max_frames` | 100 | 单 VM 活跃逻辑调用帧数 |
| `max_workspace_files` | 1000 | 工作区当前文件数 |
| `max_workspace_file_octets` | 1,048,576 | 单文件正文 UTF-8 字节数 |
| `max_workspace_octets` | 67,108,864 | 工作区当前 UTF-8 存储量 |

`max_work`、`max_allocation_bytes` 和 `max_output_octets` 接受 `None`，表示本层不设累计上限；其他字段必须是有限非负整数。`None` 不会移除有限祖先约束，也不代表物理资源无限。默认值用于开发调试，运行不可信代码时应显式收紧。

存活堆与累计分配是两个维度：回收可降低存活量，不退还累计分配。工作区限制允许已有超限世界收缩或删除，拒绝增长使用 `file_limit_error`，与 `resource_exhausted` 不同。

## `CompileLimits`

```python
CompileLimits(
    max_compile_work: int = 10_000_000,
    max_compile_heap_bytes: int = 67_108_864,
    max_source_octets: int = 4_194_304,
    max_syntax_nesting: int = 64,
    max_emitted_instructions: int = 100_000,
)
```

每次编译都有独立的局部会话。root 编译 work 不消耗未来 root 的 `max_work`；脚本运行期的 VM 创建、exec 和 import 编译还沿 caller/home/祖先路由计入运行 work。局部编译耗尽使用 `compile_resource_exhausted`，与运行账户的 `resource_exhausted` 区分。

这些类型是不可变 dataclass。字段验证拒绝 bool、负数、超位宽整数和其他类型；详细所有权与继承规则见 `spec/resources.zh-CN.md`。
