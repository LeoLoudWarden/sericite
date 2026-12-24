# 语言与模块

本文定义 Sericite 脚本的语言表面，供需要核对语法和运行语义时使用。函数与方法的详细签名见[通用内建](02-builtins.zh-CN.md)、[值类型接口](03-types.zh-CN.md)和各对象专页。

Sericite 借用 Python 的一部分语法，但不是 Python，本文没有列出的语言行为不能因此推定为可用。

## 值与字面量

| 类型 | 字面量或来源 | 可变性 |
|---|---|---|
| `None` | `None` | 不可变 |
| `bool` | `True`、`False` | 不可变 |
| `int` | `0`、`42`、`-3` | 不可变 |
| `float` | `1.0`、`.5`、`1e3` | 不可变 |
| `str` | `"text"`、`'text'`、三引号字符串、f-string | 不可变 |
| `list` | `[]`、`[1, 2]`、列表推导式 | 可变 |
| `tuple` | `()`、`(1,)`、`1, 2` | 不可变 |
| `dict` | `{}`、`{"key": value}`、字典推导式 | 可变 |
| schema | 执行 `schema` 语句 | 结构契约值 |
| record | 调用 schema 工厂或 `record(schema, data)` | 字段值可变，字段集合固定 |
| module | `import` | 属性只读 |
| function | `def`、装饰器、addon、绑定方法 | 可调用值 |
| VM / VFS | `VM(...)` / `VFS()` | 有生命周期的句柄 |

单元素元组必须写尾逗号：`(1,)`。`(1)` 只是带括号的整数。元组括号在解构和 `pair = 1, 2` 这类表达式中可以省略。

float 不能直接作为字典键，tuple 中含有 float 时也一样。需要按浮点的二进制表示作键时，使用 [`tuple.from_float`](03-types.zh-CN.md#tuplefrom_float) 把它转换成可哈希的整数 tuple。

字典保留插入顺序。

字符串由合法 Unicode 标量组成，没有独立的字节类型。孤立代理和超过 `U+10FFFF` 的值在编译期报 `syntax_error`。`max_text_codepoints` 限制单字符串的标量数量；文件内容和输出的相关配额使用 UTF-8 字节数，见 [VM 配额](06-vm.zh-CN.md#配额)。

字符串字面量只接受固定转义集合：`\\`、`\'`、`\"`、`\a`、`\b`、`\f`、`\v`、`\n`、`\r`、`\t`、`\xHH`、`\uHHHH`、`\UHHHHHHHH` 和一到三位八进制；未知转义与 `\N{...}` 报 `syntax_error`。三引号允许跨行，源码中的 CR、LF 和 CRLF 统一为 LF。

## 名字与保留名

名字用于变量、参数、函数、schema、模块绑定和字段。双下划线开头的名字及属性不可用；专用模块名 `__addon__` 只能出现在规定的导入语法中，不能作为普通值引用。

标识符使用 Unicode 16.0.0 XID_Start/XID_Continue 规则并允许下划线起始；变量、函数、参数、字段和 addon 授予名共用该规则。名字按原始码点拼写比较，不做 NFKC 或其他隐式归一化。

下列内建名不能被重新绑定，也不能由导入直接覆盖：

```text
input print VM VFS len int float str repr range
read_file write_file delete_file rename_file copy_file
make_dir delete_dir rename_dir copy_dir list_dir path_exists
any bool list dict tuple record
```

`int`、`float`、`str`、`bool`、`list`、`dict` 和 `tuple` 既可直接调用，也可作为契约名。`any` 只能作为契约名出现在注解位。可调用内建不能先保存为普通变量再间接调用。关联内建 `tuple.from_float(...)`、`dict.from_record(...)` 和 `schema.from_record(...)` 也只能通过这些已登记路径直接调用。

## 运算与求值

### 算术

| 运算 | 支持的操作数与结果 |
|---|---|
| `a + b` | 数值相加；同类型字符串、列表或元组拼接 |
| `a - b` | 数值相减 |
| `a * b` | 数值相乘；字符串、列表或元组与整数双向重复 |
| `a / b` | 数值相除，结果为 `float` |
| `a // b` | 向下取整改除 |
| `a % b` | 取模 |
| `a ** b` | 幂运算，右结合 |
| `-a` | 数值取负 |
| `not a` | 对真值取反，结果为 `bool` |

`bool` 不是算术中的整数：`True + 1` 报 `type_error`。不同类型的序列不能拼接。零或负数重复产生同类型空序列。拼接、重复和切片都创建新序列；列表和元组的新序列只浅拷贝元素。

两个整数进行非负整数次幂时结果为 `int`；涉及 `float` 或使用负整数指数时结果为 `float`。幂运算优先于一元负号：`-2 ** 2` 等于 `-(2 ** 2)`。非整数浮点幂使用 Sericite 自有确定算法，不承诺与宿主 libm 末位一致。

主要错误：

- 除数或模数为零：`zero_division`；
- 零的负数次幂：`zero_division`；
- 运算会产生复数：`type_error`；
- 浮点幂运算溢出：`conversion_error`；
- 类型不支持该运算：`type_error`；
- 整数位宽、字符串或序列规模超限：`resource_exhausted`。

增强赋值支持 `+=`、`-=`、`*=`、`**=`、`/=`、`//=`、`%=`。目标可以是名字、列表/字典下标或 record 字段。目标地址只求值一次，再按普通二元运算和写入规则处理。列表的 `+=`、`*=` 也创建新列表，不是原地扩展。

### 比较与成员判断

支持 `==`、`!=`、`<`、`<=`、`>`、`>=`、`in`、`not in`。不支持 `is`、`is not` 和链式比较。

- `==` 与 `!=` 可跨类型比较；类型不同通常分别为 `False` 和 `True`。
- 容器和 record 递归按结构比较。容器与自身比较走身份快路径。
- NaN 不等于自身，包括 record 字段和容器元素中的 NaN；同一个容器对象仍等于自身。
- 环状容器按余归纳结构比较，不因无限递归而展开。
- 大小比较只支持数值之间或字符串之间；其他组合报 `type_error`。
- `list`、`tuple` 和 `str` 的成员判断检查元素或子串，`dict` 检查键。
- schema 按字段名和字段契约比较，忽略字段声明顺序；record 还要求 schema 和载荷都相等。record 与字典即使形状相同也不相等。

```sericite
nan = float("nan")
print(nan == nan)

items = [nan]
print(items == items)
print([nan] == [nan])
print(items.count(nan))
print(nan in items)
```

```text
False
True
False
0
False
```

元素查找不使用容器自身的身份快路径；`count` 和成员判断仍逐元素比较。

### 真值与短路

`None`、`False`、数值零、空字符串、空列表、空元组和空字典为假，其他值为真。record 恒为真。

`not` 返回布尔值。`and` 和 `or` 短路求值并返回决定结果的操作数，不强制转成 `bool`。条件表达式只执行选中的分支。

优先级由低到高为：

1. `or`
2. `and`
3. `not`
4. 比较与成员判断
5. `+`、`-`
6. `*`、`/`、`//`、`%`
7. 一元 `-`
8. `**`

幂运算在指数位置允许一元负号，例如 `2 ** -2`。复杂表达式应使用括号明确意图。

## 赋值、索引与切片

### 赋值与解构

```sericite
name = value
first = second = value
items[0] = value
mapping["key"] = value
point.x = value
```

链式赋值只对右侧求值一次。多目标形式不允许混入下标或属性目标。

固定长度名字解构支持列表、元组、字符串和字典；字典遍历键。解构可以嵌套，但叶子只能是名字：

```sericite
a, b = (1, 2)
x, (y, z) = [3, (4, 5)]
```

长度不匹配报 `value_error`，不可迭代值报 `type_error`。不支持带星号解构、列表目标或下标/属性解构叶子。

带注解赋值写作 `name: Contract = value`，在赋值时检查契约。语句级裸注解 `name: Contract` 不合法；schema 体中的字段声明是唯一例外。

### 下标

字符串、列表和元组接受整数下标，支持负索引；越界报 `index_error`。只有列表支持下标写入。字典按键读取，缺键报 `key_error`，写入可新增或替换键。

下标位置必须严格为 `int`，`bool` 不作为下标整数。record 不可下标，使用点号访问字段。

### 切片

字符串、列表和元组支持只读切片：

```sericite
value[start:stop]
value[start:stop:step]
```

三个位置都可省略；每个位置只能是 `int` 或 `None`。缺省步长为 1，步长不能为零。负索引、越界截断和负步长遵循 Python 的切片规则，结果总是新序列。切片赋值不合法。

## 控制流

支持：

```sericite
if condition:
    pass
elif other_condition:
    pass
else:
    pass

while condition:
    break
else:
    pass

for item in iterable:
    continue
else:
    pass

for item by producer:
    pass
else:
    pass

result = yes_value if condition else no_value
```

- `while`/`else` 和 `for`/`else` 的 `else` 只在循环没有由 `break` 退出时执行。
- `for ... in ...` 可遍历 `list`、`tuple`、`dict`、`str` 和 `range()` 返回的列表。
- 两种 `for` 的目标都可以是名字或固定长度名字解构。
- 遍历列表使用活视图，循环中的修改会影响后续遍历；遍历字典使用开始时的键快照。
- `pass` 是空语句。
- 套件必须以换行和缩进开始；不支持 `if x: pass`、`while True: pass` 这样的单行套件。
- 不支持 `with`、`match`、`async`、`await`、`yield`、`lambda`、`assert`、`del` 和生成器语法。

### `for ... by ...`：函数迭代

`by` 表示元素由函数逐次生产：

```sericite
def make_counter(n):
    current = 0

    def next_value():
        nonlocal current
        if current >= n:
            return
        current += 1
        return current

    return next_value

for value by make_counter(3):
    print(value)
else:
    print("done")
```

输出为 `1`、`2`、`3`、`done`，各占一行。规则如下：

- 生产者表达式在循环开始时求值一次，结果必须是 `function`，否则报 `type_error`。
- 每轮以零显式实参调用生产者；默认参数和普通实参绑定规则照常适用。
- 任何正常返回值都是本轮元素，包括 `None`；裸 `return` 产生的真空表示正常耗尽。
- 普通错误直接传播，不视为耗尽，也不进入 `for/else`。
- 正常耗尽进入 `for/else`，`break` 跳过 `else`，`continue` 直接开始下一次调用。
- `by` 只在 `for` 目标后作为上下文分隔符，不是全局保留名；推导式仍只支持 `for ... in ...`。
- `range()` 仍返回完整列表。需要惰性生产时，可以定义返回生产函数的闭包并使用 `by`。

### 推导式

支持列表和字典推导式：

```sericite
squares = [x * x for x in range(6) if x % 2]
pairs = [(x, y) for x in [1, 2] for y in [3, 4]]
reverse = {value: key for key, value in mapping.items()}
```

每个推导式有独立作用域：循环目标不泄漏到外部，也不覆盖外部同名绑定，但可以读取外层变量。支持多个 `for`、多个 `if` 和名字解构。

最外层可迭代表达式在外层作用域求值一次；后续可迭代表达式、条件和结果表达式从左到右在推导式作用域中求值。字典推导式先求键再求值，重复键保留后写入的值。结果受列表、元组和字典规模及资源配额约束。

集合推导式和生成器表达式不合法。

## 函数

### 定义与参数

```sericite
def function(a, b=default, *args, **kwargs):
    return a
```

参数按以下顺序组成：

1. 普通位置/关键字参数；
2. 可选的 `*args`，把剩余位置实参收集为元组；
3. 可选的 `**kwargs`，把额外关键字实参收集为字典。

普通参数可有默认值，默认值在函数定义时求值一次。不支持仅位置参数 `/` 和仅关键字参数（`*` 后的命名参数）。

调用支持位置实参、关键字实参、`*iterable` 和 `**mapping`：

```sericite
def collect(a, *args, **kwargs):
    return [a, args, kwargs]

print(collect(1, *[2, 3], x=4))
```

```text
[1, (2, 3), {'x': 4}]
```

`*` 可展开列表、元组、字符串或字典；字典展开其键。`**` 只接受字典，且所有键必须是字符串。实参表达式按源码从左到右求值。

错误规则：

- 重复参数名、重复显式关键字标签：`syntax_error`；
- 缺参、多参、未知关键字、同一参数重复绑定：`arity_error`；
- `*`/`**` 展开值类型错误：`type_error`；
- 参数或返回契约不满足：`contract_error`。

裸 `return` 和函数自然结束产生真空；`return None` 产生正常值 `None`。普通调用把真空物化为 `None`，所以不改变普通接收调用的写法。递归合法，调用帧数受 `max_frames` 限制。

### 真空与 result-else

真空表示一次调用正常完成但没有结果值。它不是值，不能存储、比较或跨 VM 传递；普通调用立即把它物化为 `None`。只有 result-else 和函数迭代能显式观察真空。

```sericite
def no_result():
    return

def none_result():
    return None

print(no_result())          # None
print(none_result())        # None
print(no_result() else 42)  # 42
print(none_result() else 42)  # None

value = "keep"
value = no_result() else:
    print("no result")
print(value)                # keep
```

默认值形式为 `call() else fallback`。左侧必须是语法上的调用，fallback 可以是任意表达式；只有观察到真空时才求值 fallback，任何正常值，包括 `None`，都会立即停止后续处理。

连续形式从左到右、向右结合：

```sericite
value = first() else second() else third() else 42
```

任一调用返回正常值时，后续调用和 fallback 都不执行。若链尾调用仍产生真空，且后面没有新的 result-else，普通表达式上下文最终仍把它物化为 `None`。

控制流形式用于普通简单赋值。只有整条调用链都产生真空时才执行套件，目标保持原值或仍未绑定；得到正常值时只提交一次赋值并跳过套件。目标可复用简单赋值已有的名字、固定长度解构、下标和 record 字段形式。下标或字段目标的地址部分仍在调用前只求值一次，只有正常值路径执行写入。链式赋值和带注解赋值不提供这种 `else:` 套件。

result-else 与条件表达式处于同一低优先级，右侧按完整表达式递归解析。因此 `f() else a if condition else b` 的 fallback 是整个条件表达式；复杂混写可以使用括号明确意图。

错误和暂停与真空正交：调用错误照常传播并跳过 fallback/套件，暂停恢复后继续原来的调用链。返回契约遇到裸返回时按 `None` 检查，但检查后仍保留真空，因此 `-> int` 的裸返回报 `contract_error`。

`return f()` 中的 `f()` 是普通调用，会先物化为 `None`，不会把真空隐式转发给外层调用。需要显式转发时，用 result-else 接收结果，在真空套件中裸 `return`，并在正常路径返回接收到的值。

首版只有明确规定的 native 操作能产生真空，即无默认值的 `dict.get` 缺键。`print`、`list.append` 等仍返回正常值 `None`；Python addon 返回的 `None` 也始终是正常值。

### 词法作用域与闭包

模块级绑定属于定义模块。函数内没有 `global` 或 `nonlocal` 声明时，任何被赋值的名字在整个函数内都是局部名字；局部未绑定不会回退到同名模块变量。

嵌套函数按引用捕获外层函数的局部变量，调用时读取最新绑定。同一次外层调用产生的闭包共享捕获单元，不同次调用的环境独立。`for` 不会为每轮迭代创建新绑定；需要定义时快照可使用默认参数。

```sericite
count = 0

def increment():
    global count
    count += 1


def make_counter():
    count = 0
    def next_value():
        nonlocal count
        count += 1
        return count
    return next_value
```

- `global name` 读写当前定义模块的模块级绑定。
- `nonlocal name` 绑定最近的外层函数变量，可穿过没有绑定该名字的中间函数。
- 模块级 `global` 合法；模块级或找不到外层绑定的 `nonlocal` 报 `syntax_error`。
- 声明与参数、同一名字的其他声明或冲突的词法使用同时出现时，编译期拒绝。

普通赋值、增强赋值、解构、循环、导入、函数定义和异常绑定都服从这些声明。

### 装饰器

```sericite
@decorator
def function():
    pass
```

等价于先定义函数，再执行 `function = decorator(function)`。装饰器表达式从上到下求值，堆叠装饰器从下往上应用。装饰器结果重新绑定函数名，因此应是可调用值才能继续调用。

## record 与 schema

### 定义与构造

schema 是只包含字段名与字段契约的结构值。每次执行 `schema` 语句都会创建新的 schema 值，并把它绑定到声明的运行期名字：

```sericite
schema Point:
    x: int
    y: int

schema Bag:
    content
```

`content` 的契约为 `any`。schema 体也可只写 `pass`，创建没有字段的空 schema。schema 不支持继承、方法或装饰器。

schema 不可直接调用。需要同时声明一个普通函数工厂时，使用 `via`：

```sericite
schema Box via make_box:
    a: int
    b: int = 1

first = make_box(2)
second = make_box(a=2, b=3)
```

该声明同时创建 schema 和工厂，两个名字表示不同的值。默认值只属于工厂。带默认值的字段必须位于所有无默认值字段之后。不带 `via` 的声明中出现字段默认值，或者 schema 与工厂同名，均报 `syntax_error`。schema 声明不定义 `*args` 或 `**kwargs` 参数。

工厂在定义时捕获本次声明执行所创建的 schema 对象。之后重绑定 `Box` 或离开定义作用域，都不会改变 `make_box` 使用的 schema。

带 `via` 的声明按以下顺序执行：

1. 创建 schema。
2. 在定义环境中按字段声明顺序对每个默认表达式求值一次。
3. 创建工厂并捕获该 schema。
4. 全部构建成功后，先提交 schema 名绑定，再提交工厂名绑定；两者都是普通顺序写入。

默认表达式按既有词法规则解析，不能看到本次声明引入的任何一个新绑定。调用工厂时不会重新求值默认值。

工厂是普通函数值，实参绑定、调用帧、跨 VM 授予和返回都遵守普通函数规则。位置实参按字段声明顺序绑定，关键字实参按字段名绑定，两者可以组合。调用支持 `*` 和 `**` 展开。工厂参数标签就是合法 schema 字段名，不额外施加普通 `def` 参数的名字限制。

应用默认值后仍缺参，以及多参、未知关键字或重复绑定，均报 `arity_error`。展开错误遵循普通函数调用。绑定完成后逐字段检查契约，失败报 `contract_error`。

迁移直接调用 schema 的代码时，把 `schema Point:` 改为 `schema Point via make_point:`，并把 `Point(...)` 改为 `make_point(...)`。如果已有键集与 schema 字段集完全一致的字典，也可以改用 `record(Point, data)`。

字段通过 `record.field` 读取和写入。字段集合固定，不可增删；不存在的字段报 `attribute_error`，写入不满足字段契约报 `contract_error`。record 不可迭代、不可下标、不可作为字典键。

### 契约

可用契约为：

- `int`、`float`、`str`、`bool`、`list`、`dict`、`tuple`；
- `any`，接受任意值；
- 另一个 schema，形成嵌套结构契约。

`None` 是值，不是契约。显式 `None` 注解在参数、返回值、字段和带值注解赋值中均报 `syntax_error`；不需要检查时省略注解或使用 `any`。

注解会真实地在运行期检查：

| 位置 | 检查时点 | 责任位置 |
|---|---|---|
| `def f(x: Contract)` | 调用时 | 参数 |
| `def f(...) -> Contract` | 返回时 | 返回值 |
| `x: Contract = value` | 赋值时 | 带注解赋值 |
| `record.field = value` | 字段写入时 | 字段 |
| 工厂调用 / `record(schema, data)` | record 构造时 | 字段 |

检查是宽度的：当期望契约是 schema 时，实际 record 只要包含全部期望字段且对应契约兼容即可，多余字段允许存在。字典不会隐式转换成 record。

### 结构相等与诊断标签

schema 相等只看字段名和契约，不看声明顺序。声明顺序仍决定工厂位置实参和 `dict.from_record` 的输出顺序，因此跨定义位置传参时优先使用关键字构造。

schema 名是运行期绑定，但声明名和注解名只是编译期、作用域本地的诊断标签，用于错误文本。它们不进入值、不参与相等或契约判断，离开定义作用域后失效。没有可用标签时按结构显示。控制流无法确定同一标签时也会退回匿名结构。

转换接口为 [`record(schema, data)`](02-builtins.zh-CN.md#record)、[`dict.from_record(record)`](03-types.zh-CN.md#dictfrom_record) 和 [`schema.from_record(record)`](03-types.zh-CN.md#schemafrom_record)。不提供 `dict.from_schema`、`schema(data)` 或动态契约编码。

## f-string 与格式化

支持普通插值、多片段、多行、嵌套 f-string、转义花括号、调试形式和动态格式说明符：

```sericite
name = "world"
value = 12.345
print(f"hello {name}")
print(f"{value:.2f}")
print(f"{value=}")
print(f"{value:{width}.{precision}f}")
```

最后两例要求 `width` 和 `precision` 已经定义。`{expr=}` 输出表达式文本、等号和值的 `repr`。

转换符：

| 形式 | 含义 |
|---|---|
| `{value}` | 默认字符串渲染 |
| `{value!s}` | 先经 `str()` 语义转换 |
| `{value!r}` | 先经安全 `repr` 渲染 |
| `{value!a}` | 类似 `!r`，并对非 ASCII 字符递归转义 |

转换先于格式说明符执行。带非空格式说明符且没有显式转换时，只接受 `str`、`int`、`float`。

格式说明符依次为：

```text
[[fill]align][sign][z][#][0][width][grouping][.precision][type]
```

- 对齐：`<`、`>`、`^`、`=`；`=` 只适用于数值。
- 符号：`+` 对非负值显式输出 `+`，空格对非负值输出一个空格，`-` 仅让负数输出负号，也就是默认行为；负数始终输出 `-`。`z` 控制浮点负零；`#` 为备用形式。
- 分组：十进制整数和浮点数的整数部分都接受 `,` 和 `_`，两者均从右侧每三位分组；`b`、`o`、`x`、`X` 整数接受 `_`，每四位分组。
- 字符串类型：空或 `s`，可用宽度和精度截断，但不能使用数值专用选项。
- 整数类型：空、`b`、`c`、`d`、`o`、`x`、`X`；整数使用这些整数形式时不能有精度。整数也可用浮点类型。
- 浮点类型：空、`e`、`E`、`f`、`F`、`g`、`G`、`%`。

`width` 是最小宽度。格式旗标 `0` 产生的数值补零属于整数数字序列，与原有数字一起从右侧分组；普通 fill 不参与分组，包括非零 `=` fill。加入必要分组后，结果可以略超过 `width`：

```text
{1234:08,}          -> 0,001,234
{0:05,}             -> 0,000
{1234.5:012,.2f}    -> 0,001,234.50
{1234.5:012_.2f}    -> 0_001_234.50
```

浮点类型的具体规则：

- 空类型未指定精度时使用最短往返表示；指定精度时，有效数字、定点与科学计数的切换、末尾去零和 `#` 规则均与 `g` 相同（`G` 仅将字母大写）。因此 `{1.5:.0}` 和 `{1.5:.0g}` 都输出 `2`。
- `#` 强制保留小数点以及当前样式要求的零，也适用于没有精度的最短表示。已有小数点不会重复；`nan` 和 `inf` 不添加小数点。例如，`{1e100:#}` 输出 `1.e+100`，`{1e-7:#}` 输出 `1.e-07`。
- `%` 对 `int` 或 `float` 的原始精确数值执行十进制 `scale + 2`，再按精度做一次舍入并附加 `%`。它不会先执行 binary64 乘 100，因此有限 float 不会因格式化的中间乘法变成 `inf`。例如，`{0.005:.0%}` 输出 `1%`；`z` 在舍入后处理负零，清除负号时仍保留显式 `+` 或空格。
- 科学计数指数的绝对值不足两位时前补零，位数不设三位的上限。任意精度整数直接执行十进制舍入，不经过 binary64；例如，`{10 ** 1000:.2e}` 输出 `1.00e+1000`。

错误 kind 按以下边界区分：

- 说明符语法或选项组合非法，报 `conversion_error`。这包括字符串使用数值专用选项或非字符串呈现类型（如 `f"{'x':d}"`），以及整数形式与精度组合。
- 非空说明符直接用于不支持的值类型，或 `int`、`float` 使用各自不支持的呈现类型，报 `type_error`。例如，`f"{[1]:>3}"`、`f"{1:q}"` 和 `f"{1.5:d}"` 都属于这一类。
- 结果超限报 `resource_exhausted`。

## 模块与包

### 模块解析

| 模块名 | 文件形式 | 包形式 |
|---|---|---|
| `util` | `/util.sericite` | `/util/__init__.sericite` |
| `lib.math` | `/lib/math.sericite` | `/lib/math/__init__.sericite` |

每个中间目录都必须是含 `__init__.sericite` 的包，不支持 namespace package。同一模块名同时存在文件和包、父级不是包、模块不存在或指定导出不存在，均报 `import_error`。

`VM(source=...)` 从工作区根解析模块。`VM(entry_file=...)` 从入口文件所在目录解析模块，模块根在会话中保留。模块根只影响导入，不改变文件函数的根；文件路径始终以整个工作区根为基准。

### 导入形式与绑定

```sericite
import util
import util as u
import lib.math
import lib.math as math
from util import answer
from util import answer as value
from lib.math import double
```

- `import util` 绑定模块对象。
- `import lib.math` 绑定顶层包 `lib`，成功后把 `math` 挂到包的属性上。
- `import lib.math as math` 直接绑定目标模块。
- `from util import answer` 只绑定指定导出。
- `from pkg import child` 先读取包的已有导出；不存在时尝试加载子模块 `pkg.child`。
- 模块支持点号读取，不支持属性写入。
- 不支持通配符导入。

相对导入以当前定义模块的包为基准：`.` 表示当前包，`..` 表示上一级包。

```sericite
from . import util
from .util import answer
from ..util import answer
```

包外入口模块不能使用相对导入，越过顶层包报 `import_error`。

### 执行、缓存与失败

导入在实际执行到语句时发生，可以位于函数、条件和 `try` 中。绑定遵循普通词法作用域。每个模块有独立全局命名空间；模块函数的全局名字始终从自己的定义模块读取。

同一 VM 中，同一规范模块名成功执行后进入缓存，重复导入返回同一个模块对象。修改文件不会重新加载缓存；VFS 移交不会携带模块缓存。

直接或间接循环导入报 `import_error`。导入失败不缓存失败结果，修复后可以重试，但失败前的输出和文件副作用不回滚。模块自身的语法、运行和资源错误保留原 kind。

## `__addon__`：授予能力入口

每台 VM 都有预加载的内建模块 `__addon__`，只能通过以下形式导入：

```sericite
from __addon__ import name
from __addon__ import name as local_name
from __addon__ import first, second as alias
```

该模块不对应 VFS 文件，不能被工作区中的同名文件覆盖。每个源码模块必须自行导入；导入不会进入其他模块的全局命名空间。导入名和别名遵循普通词法作用域，成功导入在后续 `exec()` 所复用的模块作用域中保留。

只允许绝对 `from __addon__ import ...`。以下形式不合法：`import __addon__`、`import __addon__.http`、相对导入、从包中导入 `__addon__`、通配符导入和双下划线导出名。

缺失导出的普通错误为 `import_error`。addon 自身的调用契约由提供方定义；数据边界违规使用 `addon_error`。创建 VM 和转授 addon 见 [VM](06-vm.zh-CN.md#addon-授予)。

## 编译期拒绝的常见形式

除正文已经列出的限制外，以下形式也不可用：

- 二元 `@`（矩阵乘法）、位移、按位运算、一元 `+`、`is`、`is not`；
- 字面量中的 `*`/`**` 展开；字典字面量的 `**` 展开；
- 链式比较、切片赋值、带星号解构；
- 集合、集合推导式、生成器表达式；
- `lambda`、`with`、`assert`、`match`、`async`、`await`、`yield`、`del`；
- schema 定义中的继承、方法、装饰器，以及不带 `via` 的字段默认值；
- 语句级裸注解赋值；
- 通配符导入和双下划线名称；
- 重绑定内建名或在注解位以外使用 `any`。

这些错误通常报 `syntax_error`；局部编译资源超限报 `compile_resource_exhausted`。同一份源码不能用自身的 `try` 捕获自己的编译错误，因为编译先于执行；父程序创建或驱动子程序时可以捕获子源码的编译错误。
