# 内建函数

本文列出全部全局内建函数和限定内建函数。全局内建函数占用保留的全局名字；限定内建函数不占全局名字，只能使用完整登记的路径直接调用。二者都不是可取出的函数值。名字角色见[名字与内建符号](02-symbols.zh-CN.md)，值方法见[值类型接口](06-types.zh-CN.md)。

签名中的 `*` 表示其后的参数只能用关键字传入。未注明默认值的参数必须提供。除特别说明外，内建不修改参数本身。

## 全局内建函数

### `input`

```text
input() -> str
```

从 stdin 读取一行并返回字符串，不返回行尾换行符。

- 输入可用时立即返回。
- 程序暂时没有输入但以后仍可能提供时，进入 `waiting_input`，不是异常，可由控制方继续喂输入。
- 输入源明确关闭、不会再有输入时抛 `input_error`。

`input()` 不读取父程序的隐式标准输入。子程序的输入由 `run(inputs)` 或 `feed_input()` 显式提供。

### `print`

```text
print(*values, sep=" ", end="\n") -> None
```

把各个值渲染为文本，依次写入当前程序的 stdout。`print(...)` 是返回 `None` 的表达式，可以出现在其他表达式内部，并遵循所在表达式的求值与短路顺序。它是封闭内建，不能重绑定或保存为普通变量后间接调用。

| 参数 | 类型 | 含义 |
|---|---|---|
| `*values` | 任意值 | 要输出的零个或多个值 |
| `sep` | `str` | 相邻值之间的分隔符，默认一个空格 |
| `end` | `str` | 末尾文本，默认换行 |

没有值时只输出 `end`。`sep=""` 或 `end=""` 分别表示无分隔符或无末尾文本。`sep`、`end` 不是字符串时报 `type_error`。

每次调用产生一段完整输出，包含分隔符和末尾文本；全部计入输出配额。输出可先经 VM 配置的 writer 转发，详见 [VM 输出](09-vm.zh-CN.md#输出转发与缓冲)。

有限输出配额按 UTF-8 字节计量；任何无法按 UTF-8 编码的内容都报 `conversion_error`，该段输出不会提交。字符串值域中的非法标量会先在编译或转换时被拒绝。

容器使用安全递归渲染，只有祖先链上的循环结构使用占位符；无环共享引用会在各位置独立展开。

### `len`

```text
len(value) -> int
```

返回字符串字符数、列表元素数、元组元素数或字典键数。其他类型报 `type_error`。

### `repr`

```text
repr(value) -> str
```

返回适合单行诊断的表示。顶层字符串也会带引号，并转义换行、制表符、引号和反斜杠；容器递归使用相同规则。

`str("a\n")` 会包含实际换行，而 `repr("a\n")` 返回形如 `'a\\n'` 的单行文本。渲染工作和结果都受资源配额约束。

### `type`

```text
type(value) -> str
```

返回参数所属运行时值类别的名称，结果只可能为下表中的字符串。

| 值类别 | 返回字符串 |
|---|---|
| `None` | `"None"` |
| `bool` | `"bool"` |
| `int` | `"int"` |
| `float` | `"float"` |
| `str` | `"str"` |
| `list` | `"list"` |
| `tuple` | `"tuple"` |
| `dict` | `"dict"` |
| `function` | `"function"` |
| `schema` | `"schema"` |
| `record` | `"record"` |
| `module` | `"module"` |
| `VM` | `"VM"` |
| `VFS` | `"VFS"` |

`function` 包括普通函数、schema 工厂、addon 和 native/bound native 函数值。`schema` 与 `record` 只表示运行时值类别，不返回 `Point` 等本层诊断标签；需要判断 record 的结构时，使用 `schema.from_record` 和结构相等。

`int`、`list` 等类型关键字不是值，因此 `type(int)` 在编译期报 `syntax_error`。`type` 与其他全局内建一样，也不能取出作为函数值。参数数量不是 1 个时报 `type_error`。

### `range`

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

以下 11 个文件与目录函数操作当前程序的工作区。路径、隐式与显式目录、文件限制及错误恢复的共同规则见[文件与目录](07-files.zh-CN.md)。

### `read_file`

```text
read_file(path) -> str
```

读取指定文件的全部文本。

| 情况 | 错误 |
|---|---|
| 文件不存在 | `file_not_found` |
| 路径是目录 | `is_directory` |
| 路径不是字符串 | `type_error` |

### `write_file`

```text
write_file(path, text) -> None
```

把 `text` 写入文件。文件存在时替换全部内容，不存在时创建文件，并隐式创建缺失的父目录。`text` 必须是 `str`。

| 情况 | 错误 |
|---|---|
| 目标路径是目录 | `is_directory` |
| 中间路径段是文件 | `not_directory` |
| `text` 不是字符串 | `type_error` |
| `text` 含无法按 UTF-8 编码的内容 | `conversion_error` |
| 文件数、单文件或总存储限制拒绝变更 | `file_limit_error` |

### `delete_file`

```text
delete_file(path) -> None
```

删除文件。源不存在报 `file_not_found`，源是目录报 `is_directory`。因此变空的隐式父目录会自动移除。

### `rename_file`

```text
rename_file(old_path, new_path) -> None
```

重命名或移动文件，并隐式创建缺失的目标父目录。

- 源不存在：`file_not_found`。
- 源是目录：`is_directory`。
- 目标已存在且是文件：`file_exists`，不覆盖。
- 目标是目录：`is_directory`。
- 目标中间路径段是文件：`not_directory`。
- 规范化后源与目标相同：目标已经存在，因此报 `file_exists`。

重命名不增加文件数，但路径和目录元数据增长仍可能无法通过文件内建的总存储检查。

### `copy_file`

```text
copy_file(source_path, destination_path) -> None
```

复制文件文本，并隐式创建缺失的目标父目录。源和目标错误规则与 `rename_file` 相同。复制新增文件，因此受文件数、单文件大小和总存储限制；源文件保持不变。

### `make_dir`

```text
make_dir(path) -> None
```

显式创建目录及缺失的父目录。目标已有文件或目录时报 `file_exists`，包括目标已经是由本函数创建的目录；中间路径段是文件时报 `not_directory`。

根目录始终存在，因此对根调用也报 `file_exists`。

### `delete_dir`

```text
delete_dir(path) -> None
```

递归删除整棵目录树，包括显式空目录。源不存在报 `file_not_found`，源是文件报 `not_directory`。根目录不能作为删除源，报 `runtime_error`。

### `rename_dir`

```text
rename_dir(old_path, new_path) -> None
```

递归重命名或移动目录树，不覆盖已有目标。

| 情况 | 错误 |
|---|---|
| 源不存在 | `file_not_found` |
| 源是文件 | `not_directory` |
| 目标已存在 | `file_exists` |
| 根目录作为源或目标 | `runtime_error` |
| 目标位于源目录内部 | `runtime_error` |
| 目标中间路径段是文件 | `not_directory` |

目标父目录按需创建。移动后的目录保留显式/隐式属性和整棵子树。

### `copy_dir`

```text
copy_dir(source_path, destination_path) -> None
```

递归复制整棵目录树。路径和错误规则与 `rename_dir` 相同，但源保持不变。复制新增全部文件和目录，受文件数、单文件大小、总存储及一般资源配额约束。

### `list_dir`

```text
list_dir(path) -> list
```

返回目录直接子项名称的排序列表，文件和目录都包含，不递归。目录为空时返回 `[]`。

目录不存在报 `file_not_found`，路径是文件报 `not_directory`。

### `path_exists`

```text
path_exists(path) -> bool
```

文件或目录存在时返回 `True`，否则返回 `False`。根目录始终返回 `True`。该函数不区分文件和目录；路径不是字符串时报 `type_error`。

## 限定内建函数

限定内建函数使用已登记关键字作为限定名，不限于类型接口。完整路径只在直接调用位置有效，不能作为值取出。下列 `keyword(...)` 糖与对应的 `keyword.new(...)` 共用全部参数规则；既有 `from_xxx` 是独立接口，不由 `.new` 路由。

### `bool.new`

```text
bool.new() -> bool
bool.new(value) -> bool
```

`bool(...)` 是 `bool.new(...)` 的语法糖。使用与 `if`、`while`、短路逻辑相同的真值规则。`bool.new()` 返回 `False`。

### `int.new`

```text
int.new() -> int
int.new(value) -> int
```

`int(...)` 是 `int.new(...)` 的语法糖。把 `int`、`float`、`bool` 或 `str` 转成整数。`int.new()` 返回 `0`。

- 整数保持不变，仍检查整数位宽配额。
- 布尔值变为 `1` 或 `0`。
- 浮点数向零截断；NaN 和无穷值不能转换，报 `conversion_error`。
- 字符串按十进制整数解析，可带符号，两端忽略的空白与 `str.strip`/`str.split` 的 Unicode 空白规则一致；下划线等额外形式与其他无效文本一样报 `conversion_error`。
- 其他类型报 `type_error`。

十进制解析与渲染采用 Sericite 自有实现，不读取 Python 整数转换阈值；结果受当前 `max_integer_bits` 约束。这里允许转换布尔值，不表示布尔值可以参与普通算术。

### `float.new`

```text
float.new() -> float
float.new(value) -> float
```

`float(...)` 是 `float.new(...)` 的语法糖。把 `int`、`float`、`bool` 或 `str` 转成浮点数。`float.new()` 返回 `0.0`。

字符串忽略与 `str.strip`/`str.split` 规则一致的两端 Unicode 空白，接受常规十进制浮点写法以及规范定义的 `nan`、`inf` 等特殊浮点文本。无效文本报 `conversion_error`，其他类型报 `type_error`。

输入已是 float 时原样返回，包括 NaN 的符号和 payload。文本形式的 NaN（包括带符号形式）统一生成为规范 NaN。

### `str.new`

```text
str.new() -> str
str.new(value) -> str
```

`str(...)` 是 `str.new(...)` 的语法糖。返回值的字符串表示。字符串返回自身；其他标量、容器、record、schema、函数、模块和句柄使用 Sericite 的安全渲染规则。无参数 `str.new()` 返回空字符串。

容器递归渲染，字符串元素在容器内带引号。渲染结果受 `max_text_codepoints` 约束，超限可能报 `resource_exhausted`。字符串方法见[值类型接口](06-types.zh-CN.md#str)。

### `list.new`

```text
list.new() -> list
list.new(value) -> list
```

`list(...)` 是 `list.new(...)` 的语法糖。接受 `list`、`tuple`、`str`、`dict`。`list/tuple` 按元素构造，`str` 按字符构造，`dict` 按键构造，元素本身不递归复制。其他类型报 `type_error`。`list.new()` 返回空列表。

### `tuple.new`

```text
tuple.new() -> tuple
tuple.new(value) -> tuple
```

`tuple(...)` 是 `tuple.new(...)` 的语法糖。输入和顺序规则同 `list.new`，`tuple.new()` 返回空元组。元组不可写入。`tuple.from_float` 是独立的位段转换，不属于这里的输入路由；`tuple.new(float)` 报 `type_error`。

### `tuple.from_float`

```text
tuple.from_float(value) -> tuple
```

接受位置参数或 `value=` 关键字，也支持 `*`/`**` 实参展开。

需要按浮点的二进制表示作键时，可以使用这个内建。它把 float 转换成三个整数组成的 tuple，结果可直接作为字典键。

返回结构为：

```text
(sign, exponent, fraction)
```

| 位置 | 含义 | 值域 |
|---|---|---|
| `sign` | 符号位 | `0` 或 `1` |
| `exponent` | 原始 11 位指数字段（含偏置） | `0..2047` |
| `fraction` | 原始 52 位尾数字段，不含隐含位 | `0..4503599627370495` |

无穷的 `exponent` 为 2047、`fraction` 为 0。NaN 的 `exponent` 为 2047、`fraction` 非 0。

分解保留调用时输入的 NaN 符号和 payload，不对输入再次规范化。文本构造和数值运算（包括一元 `-`）产生的 NaN 会统一为规范形式 `(0, 2047, 2251799813685248)`；`float.new(n)` 在 `n` 已是 float 时保留输入位模式。

这个转换不修改普通浮点的 `==` 规则。例如 `0.0 == -0.0`，但二者的分解结果不同。

参数必须严格为 float。其他类型或参数数量错误报 `type_error`。

```sericite
print(tuple.from_float(0.0))
print(tuple.from_float(-0.0))
print(tuple.from_float(1.0))
print(tuple.from_float(float.new("inf")))
print(tuple.from_float(float.new("nan")))
```

```text
(0, 0, 0)
(1, 0, 0)
(0, 1023, 0)
(0, 2047, 0)
(0, 2047, 2251799813685248)
```

### `dict.new`

```text
dict.new() -> dict
dict.new(value) -> dict
dict.new(**entries) -> dict
dict.new(value, **entries) -> dict
```

`dict(...)` 是 `dict.new(...)` 的语法糖。`value` 需为以下之一：

- 另一个 dict；
- 由二元 list/tuple 组成的 list/tuple。键值对长度不是 2 报 `value_error`。

否则报 `type_error`。字典复制和键值对构造都是浅拷贝。

字典键白名单和插入顺序见[值与字面量](01-language.zh-CN.md#值与字面量)，字典方法见[值类型接口](06-types.zh-CN.md#dict)。

### `dict.from_record`

```text
dict.from_record(record) -> dict
```

按 schema 声明顺序以浅拷贝返回包含 record 字段名和字段值的新字典。

接受位置参数或 `record=` 关键字，也支持 `*`/`**` 实参展开。参数不是 record 或参数数量错误时，报 `type_error`。

### `record.new`

```text
record.new(schema, data) -> record
```

`record(schema, data)` 是 `record.new(schema, data)` 的语法糖。通过精确转换，用字典构造 record。

| 参数 | 要求 |
|---|---|
| `schema` | 由 `schema` 声明创建的 schema 值 |
| `data` | 字典，键集必须与 schema 字段集完全一致 |

转换会逐字段检查契约。缺少或增加键，或者字段值不满足契约，均报 `contract_error`。参数类型或数量错误报 `type_error`。

参数可按位置传递，也可使用 `schema=` 和 `data=` 关键字，支持 `*`/`**` 实参展开。返回新 record，其字段容器按 schema 声明顺序建立。字段值只浅拷贝，嵌套的可变值仍然共享。

```sericite
schema Point:
    x: int
    y: int

point = record.new(Point, {"x": 1, "y": 2})
data = dict.from_record(point)
data["x"] = 10
print(point.x, data["x"])
print(record.new(Point, data))
```

```text
1 10
record(x=10, y=2)
```

### `VM.new`

```text
VM.new(source, ...) -> VM
VM.new(source=source, ...) -> VM
VM.new(entry_file=path, fs=workspace, ...) -> VM
```

`VM(...)` 是 `VM.new(...)` 的语法糖。创建独立的 Sericite 运行环境。`source` 与 `entry_file` 必须恰好选择一种：

- `source` 是源码字符串，模块从工作区根解析。
- `entry_file` 是工作区中的入口文件路径，必须同时提供 `fs`。创建时读取并编译入口，模块从入口所在目录解析。

两种来源都缺失、同时提供或类型错误时报 `type_error`。入口文件必须显式配合分离 VFS；入口读取或编译失败不会消费该 VFS。

`fs` 接受分离 VFS（虚拟文件系统）：一份尚未依附 VM、可预先准备内容的纯文本工作区。未提供 `fs` 时创建空白 VFS。提供时，成功创建会把分离工作区排他移入新 VM，原句柄失效；详见 [VFS](10-vfs.zh-CN.md)。

| 非配额选项 | 默认 | 契约 |
|---|---|---|
| `fs` | `None` | 分离 VFS；创建成功后，工作区排他移入此 VM |
| `addons` | `None` | 字符串到函数的字典，经 `__addon__` 授予 |
| `output_writer` | `None` | 每次 VM `print()` 后调用的函数 |
| `buffer_output` | `True` | 是否保留 stdout；必须严格为 `bool` |

未知选项、无效的 addon 表、writer 或选项类型报 `type_error`。配额选项及收紧规则见 [VM 配额](09-vm.zh-CN.md#配额)，句柄状态和驱动方法见 [VM](09-vm.zh-CN.md)。

### `VFS.new`

```text
VFS.new() -> VFS
```

`VFS()` 是 `VFS.new()` 的语法糖。创建空的分离工作区。根目录 `/` 始终存在。构造不接受参数。句柄所有权、移交和文件方法见 [VFS](10-vfs.zh-CN.md)。

### `schema.from_record`

```text
schema.from_record(record) -> schema
```

返回 record 当前持有的同一个 schema 对象。

接受位置参数或 `record=` 关键字，也支持 `*`/`**` 实参展开。参数不是 record 或参数数量错误时，报 `type_error`。
