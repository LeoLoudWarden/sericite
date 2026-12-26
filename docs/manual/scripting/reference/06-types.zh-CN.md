# 值类型接口

本文按值类别集中列出构造器、限定关联内建和全部公开值方法：`bool`、`int`、`float`、`str`、`list`、`tuple`、`dict`、`schema`、`record`。这些名字的角色见[名字与内建符号](02-symbols.zh-CN.md)，点号与调用见[运算、访问与赋值](03-operators.zh-CN.md)，record/schema 的结构与契约见[schema、record 与契约](04-contracts.zh-CN.md)。VM 和 VFS 的接口分别见 [VM](09-vm.zh-CN.md) 与 [VFS](10-vfs.zh-CN.md)。

构造和限定关联内建使用静态符号，不引入类型对象。值方法集合是封闭的，未列出的属性报 `attribute_error`。索引、切片、迭代和运算见[运算、访问与赋值](03-operators.zh-CN.md)。

值方法按位置传参。签名中的 `None` 表示可以省略该位置，也可以显式传 `None`。方法标题按“值类别.成员名”标识接口；签名中的 `text`、`items`、`mapping` 是实际接收者的占位符。值方法可以作为绑定方法值传递，调用时仍操作原对象。`tuple.from_float`、`dict.from_record` 和 `schema.from_record` 等关联内建只能使用完整路径直接调用；这些路径不是运行期值，也不能作为属性取出。

## `bool`

```text
bool() -> bool
bool(value) -> bool
```

使用与 `if`、`while`、短路逻辑相同的真值规则。`bool()` 返回 `False`。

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

十进制解析与渲染采用 Sericite 自有实现，不读取 Python 整数转换阈值；结果受当前 `max_integer_bits` 约束。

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

所有字符串方法返回新值，不修改原字符串。

### `str.strip` / `str.lstrip` / `str.rstrip`

```text
text.strip(chars=None) -> str
text.lstrip(chars=None) -> str
text.rstrip(chars=None) -> str
```

分别去除两端、左端或右端字符。`chars` 省略或为 `None` 时去除空白；提供字符串时，去除其中列出的任意字符，而不是匹配整个前后缀。`chars` 类型错误报 `type_error`。

### `str.split`

```text
text.split(sep=None, maxsplit=-1) -> list
```

把字符串拆成列表。

- `sep=None`：按连续空白拆分，忽略两端空白。
- `sep` 为非空字符串：按该分隔符拆分，保留空字段。
- `maxsplit < 0`：不限制拆分次数。
- `maxsplit >= 0`：最多拆分指定次数，剩余文本留在最后一项。

空分隔符、`sep` 类型错误或 `maxsplit` 非严格整数均报 `type_error`。

```sericite
print("  a  b ".split())
print("a,,b".split(","))
print("a,b,c".split(",", 1))
```

```text
['a', 'b']
['a', '', 'b']
['a', 'b,c']
```

### `str.splitlines`

```text
text.splitlines(keepends=False) -> list
```

按通用换行边界拆行。`keepends` 必须严格为 `bool`；为 `True` 时保留行尾换行符。末尾换行不会额外产生空字符串。类型错误报 `type_error`。

### `str.join`

```text
separator.join(values) -> str
```

以调用方法的字符串 `separator` 为分隔符，连接 `values` 中的字符串。`values` 可以是字符串、列表、元组或字典；字典遍历键。

所有元素必须严格为 `str`，否则报 `type_error`。空可迭代对象返回空字符串，单元素结果不含分隔符。

### `str.find`

```text
text.find(sub, start=None, end=None) -> int
```

返回子串 `sub` 在指定区间内首次出现的位置，不存在时返回 `-1`。边界遵循切片规范化规则。`sub` 必须为字符串，边界必须为整数或 `None`，否则报 `type_error`。

### `str.replace`

```text
text.replace(old, new, count=-1) -> str
```

替换不重叠的 `old` 子串。`count` 为负数时不限制次数，为零时不替换，正数限制最多替换次数。

`old` 和 `new` 必须为字符串，`count` 必须严格为整数，否则报 `type_error`。`old` 为空串时按 Python 语义在字符之间及两端插入。

### `str.partition`

```text
text.partition(sep) -> tuple
```

按首个非空分隔符拆成 `(before, sep, after)` 三元元组。未找到时返回 `(原字符串, "", "")`。分隔符为空或不是字符串时报 `type_error`。

### `str.rpartition`

```text
text.rpartition(sep) -> tuple
```

按最后一个非空分隔符拆成 `(before, sep, after)`。未找到时返回 `("", "", 原字符串)`。参数错误与 `partition` 相同。

## `list`

```text
list() -> list
list(value) -> list
```

接受 `list`、`tuple`、`str`、`dict`。`list/tuple` 按元素构造，`str` 按字符构造，`dict` 按键构造，元素本身不递归复制。其他类型报 `type_error`。`list()` 返回空列表。

### `list.append`

```text
items.append(value) -> None
```

在列表末尾原地追加一个值。列表达到 `max_sequence_length` 时报 `resource_exhausted`。

### `list.pop`

```text
items.pop() -> any
items.pop(index) -> any
```

删除并返回指定位置的元素，默认 `index=-1`。支持负索引。`index` 必须严格为 `int`；空列表或越界报 `index_error`，类型错误报 `type_error`。

### `list.count`

```text
items.count(value) -> int
```

返回列表中与 `value` 结构相等的元素数，不修改列表。

### `list.index`

```text
items.index(value, start=None, stop=None) -> int
```

返回搜索区间内首个与 `value` 结构相等的元素位置。边界规则与切片相同，支持负索引和越界截断。找不到报 `value_error`，边界类型错误报 `type_error`。

## `tuple`

```text
tuple() -> tuple
tuple(value) -> tuple
```

元组不可写入。输入和顺序规则同 `list`。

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

分解保留调用时输入的 NaN 符号和 payload，不对输入再次规范化。文本构造和数值运算（包括一元 `-`）产生的 NaN 会统一为规范形式 `(0, 2047, 2251799813685248)`；`float(n)` 在 `n` 已是 float 时保留输入位模式。

这个转换不修改普通浮点的 `==` 规则。例如 `0.0 == -0.0`，但二者的分解结果不同。

参数必须严格为 float。其他类型或参数数量错误报 `type_error`。

```sericite
print(tuple.from_float(0.0))
print(tuple.from_float(-0.0))
print(tuple.from_float(1.0))
print(tuple.from_float(float("inf")))
print(tuple.from_float(float("nan")))
```

```text
(0, 0, 0)
(1, 0, 0)
(0, 1023, 0)
(0, 2047, 0)
(0, 2047, 2251799813685248)
```

### `tuple.count`

```text
items.count(value) -> int
```

返回元组中与 `value` 结构相等的元素数。

### `tuple.index`

```text
items.index(value, start=None, stop=None) -> int
```

返回搜索区间内首个匹配元素的位置。规则与 [`list.index`](#listindex) 相同，找不到报 `value_error`。

## `dict`

```text
dict() -> dict
dict(value) -> dict
dict(**entries) -> dict
dict(value, **entries) -> dict
```

`value` 需为以下之一：

- 另一个 dict；
- 由二元 list/tuple 组成的 list/tuple。键值对长度不是 2 报 `value_error`。

否则报 `type_error`。

字典复制和键值对构造都是浅拷贝。

字典方法遵循字典键白名单和插入顺序，见[值与字面量](01-language.zh-CN.md#值与字面量)。

### `dict.from_record`

```text
dict.from_record(record) -> dict
```

按 schema 声明顺序以浅拷贝返回包含 record 字段名和字段值的新字典。

接受位置参数或 `record=` 关键字，也支持 `*`/`**` 实参展开。参数不是 record 或参数数量错误时，报 `type_error`。

### `dict.keys`

```text
mapping.keys() -> list
```

按插入顺序返回键的新列表。之后修改字典不会改变该列表。

### `dict.values`

```text
mapping.values() -> list
```

按插入顺序返回值的新列表。列表容器独立，元素本身不复制。

### `dict.items`

```text
mapping.items() -> list
```

按插入顺序返回 `(key, value)` 二元元组的新列表。之后修改字典不会改变已返回的列表和元组。

### `dict.get`

```text
mapping.get(key) -> any
mapping.get(key, default) -> any
```

键存在时返回对应值；不存在且提供 `default` 时返回该默认值。未提供默认值的缺键调用在内部产生真空，普通调用仍把它物化为 `None`，而 [result-else](01-language.zh-CN.md#真空与-result-else) 可以区分缺键与命中 `None`。本方法不修改字典，非法键类型报 `type_error`。

| 调用情况 | 调用完成时的结果 |
|---|---|
| 命中，存储值是 `None` | 正常值 `None` |
| 未命中，未提供默认值 | 真空 |
| 未命中，提供了非 `None` 默认值 | 正常值 `default` |
| 未命中，显式提供 `None` 默认值 | 正常值 `None` |

```sericite
value = data.get(key) else:
    print("missing")
```

### `dict.pop`

```text
mapping.pop(key) -> any
mapping.pop(key, default) -> any
```

键存在时删除并返回对应值。键不存在时，如果提供 `default` 就返回它且不修改字典，否则报 `key_error`。非法键类型报 `type_error`。

## `schema`

### `schema.from_record`

```text
schema.from_record(record) -> schema
```

返回 record 当前持有的同一个 schema 对象。

接受位置参数或 `record=` 关键字，也支持 `*`/`**` 实参展开。参数不是 record 或参数数量错误时，报 `type_error`。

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

参数可按位置传递，也可使用 `schema=` 和 `data=` 关键字，支持 `*`/`**` 实参展开。返回新 record，其字段容器按 schema 声明顺序建立。字段值只浅拷贝，嵌套的可变值仍然共享。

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
