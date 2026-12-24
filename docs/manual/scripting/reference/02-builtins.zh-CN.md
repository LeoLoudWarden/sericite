# 通用内建

本文列出不依附于特定容器、文件系统或 VM 句柄的脚本内建。文件函数见[文件与目录](04-files.zh-CN.md)，构造器 `VM` 和 `VFS` 分别见 [VM](06-vm.zh-CN.md) 与 [VFS](07-vfs.zh-CN.md)。

签名中的 `*` 表示其后的参数只能用关键字传入。未注明默认值的参数必须提供。除特别说明外，内建不修改参数本身。

## `input`

```text
input() -> str
```

从 stdin 读取一行并返回字符串，不返回行尾换行符。

- 输入可用时立即返回。
- 程序暂时没有输入但以后仍可能提供时，进入 `waiting_input`，不是异常，可由控制方继续喂输入。
- 输入源明确关闭、不会再有输入时抛 `input_error`。

`input()` 不读取父程序的隐式标准输入。子程序的输入由 `run(inputs)` 或 `feed_input()` 显式提供。

## `print`

```text
print(*values, sep=" ", end="\n") -> None
```

把各个值渲染为文本，依次写入当前程序的 stdout。`print(...)` 是返回 `None` 的表达式，可以出现在其他表达式内部，并遵循所在表达式的求值与短路顺序。它仍是封闭内建，不能重绑定或保存为普通变量后间接调用。

| 参数 | 类型 | 含义 |
|---|---|---|
| `*values` | 任意值 | 要输出的零个或多个值 |
| `sep` | `str` | 相邻值之间的分隔符，默认一个空格 |
| `end` | `str` | 末尾文本，默认换行 |

没有值时只输出 `end`。`sep=""` 或 `end=""` 分别表示无分隔符或无末尾文本。`sep`、`end` 不是字符串时报 `type_error`。

每次调用产生一段完整输出，包含分隔符和末尾文本；全部计入输出配额。输出可先经 VM 配置的 writer 转发，详见 [VM 输出](06-vm.zh-CN.md#输出转发与缓冲)。

有限输出配额按 UTF-8 字节计量；任何无法按 UTF-8 编码的内容都报 `conversion_error`，该段输出不会提交。字符串值域中的非法标量会先在编译或转换时被拒绝。

容器使用安全递归渲染，只有祖先链上的循环结构使用占位符；无环共享引用会在各位置独立展开。

## `len`

```text
len(value) -> int
```

返回字符串字符数、列表元素数、元组元素数或字典键数。其他类型报 `type_error`。

## `int`

```text
int() -> int
int(value) -> int
```

把 `int`、`float`、`bool` 或 `str` 转成整数。`int()` 返回 `0`。

- 整数保持不变，仍检查整数位宽配额。
- 布尔值变为 `1` 或 `0`。
- 浮点数向零截断；NaN 和无穷值不能转换，报 `conversion_error`。
- 字符串按十进制整数解析，可带符号，两端忽略的空白与 `str.strip`/`str.split` 的 Unicode 空白规则一致；下划线等额外形式与其他无效文本一样报 `conversion_error`。
- 其他类型报 `type_error`。

十进制解析与渲染采用 Sericite 自有实现，不读取宿主整数转换阈值；结果受当前 `max_integer_bits` 约束。

这里允许转换布尔值，不表示布尔值可以参与普通算术。

## `float`

```text
float() -> float
float(value) -> float
```

把 `int`、`float`、`bool` 或 `str` 转成浮点数。`float()` 返回 `0.0`。

字符串忽略与 `str.strip`/`str.split` 规则一致的两端 Unicode 空白，接受常规十进制浮点写法以及规范定义的 `nan`、`inf` 等特殊浮点文本。无效文本报 `conversion_error`，其他类型报 `type_error`。

输入已是 float 时原样返回，包括 NaN 的符号和 payload。文本形式的 NaN（包括带符号形式）统一生成为规范 NaN。

## `str`

```text
str() -> str
str(value) -> str
```

返回值的字符串表示。字符串返回自身；其他标量、容器、record、schema、函数、模块和句柄使用 Sericite 的安全渲染规则。无参数 `str()` 返回空字符串。

容器递归渲染，字符串元素在容器内带引号。渲染结果受 `max_text_codepoints` 约束，超限可能报 `resource_exhausted`。

## `bool`

```text
bool() -> bool
bool(value) -> bool
```

使用与 `if`、`while`、短路逻辑相同的真值规则。`bool()` 返回 `False`。

## `repr`

```text
repr(value) -> str
```

返回适合单行诊断的表示。顶层字符串也会带引号，并转义换行、制表符、引号和反斜杠；容器递归使用相同规则。

`str("a\n")` 会包含实际换行，而 `repr("a\n")` 返回形如 `'a\\n'` 的单行文本。渲染工作和结果都受资源配额约束。

## `range`

```text
range(stop) -> list
range(start, stop) -> list
range(start, stop, step) -> list
```

按 Python `range` 的整数区间规则生成值，但直接返回列表，而不是惰性 range 对象。

| 参数 | 默认 | 含义 |
|---|---:|---|
| `start` | `0` | 起始值，包含在结果中 |
| `stop` | 无 | 终止值，不包含在结果中 |
| `step` | `1` | 步长，可为负数 |

三个参数必须严格为 `int`，布尔值不接受。参数数量不是 1 到 3 个报 `arity_error`；类型错误报 `type_error`；步长为零也报 `type_error`。结果长度受 `max_sequence_length` 约束。

```sericite
print(range(4))
print(range(3, 0, -1))
```

```text
[0, 1, 2, 3]
[3, 2, 1]
```

## `record`

```text
record(schema, data) -> record
```

通过精确转换，用字典构造 record。

| 参数 | 要求 |
|---|---|
| `schema` | 由 `schema` 声明创建的 schema 值 |
| `data` | 字典，键集必须与 schema 字段集完全一致 |

转换会逐字段检查契约。缺少或增加键，或者字段值不满足契约，均报 `contract_error`。参数类型或数量错误报 `type_error`。

参数可按位置传递，也可使用 `schema=` 和 `data=` 关键字，支持 `*`/`**` 实参展开。返回新 record，其字段容器按 schema 声明顺序建立。字段值只浅拷贝，嵌套的可变值仍然共享。转换不应用工厂默认值、不调用工厂，也不要求工厂存在。

```sericite
schema Point:
    x: int
    y: int

point = record(Point, {"x": 1, "y": 2})
data = dict.from_record(point)
data["x"] = 10
print(point.x, data["x"])
print(record(Point, data))
```

```text
1 10
record(x=10, y=2)
```

原有的 `wrap` 和 `unwrap` 内建被删除，两个名字均释放为普通可用名字。迁移方式如下：

| 原写法 | 当前写法 |
|---|---|
| `wrap(Point, data)` | `record(Point, data)` |
| `unwrap(point)` | `dict.from_record(point)` |
