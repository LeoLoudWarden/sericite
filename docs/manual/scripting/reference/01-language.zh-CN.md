# 语言、函数与模块

本文定义 Sericite 脚本的值、控制流、函数、f-string、模块与 addon 入口，供需要核对语法和运行语义时使用。名字与静态符号见[名字与内建符号](02-symbols.zh-CN.md)，运算、调用和赋值见[运算、访问与赋值](03-operators.zh-CN.md)，record/schema 见[schema、record 与契约](04-contracts.zh-CN.md)，内建函数和值方法见[内建函数](05-builtins.zh-CN.md)与[值类型接口](06-types.zh-CN.md)。

Sericite 借用 Python 的一部分语法，但不是 Python，本手册没有列出的语言行为不能因此推定为可用。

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

float 不能直接作为字典键，tuple 中含有 float 时也一样。需要按浮点的二进制表示作键时，使用 [`tuple.from_float`](05-builtins.zh-CN.md#tuplefrom_float) 把它转换成可哈希的整数 tuple。

字典保留插入顺序。

字符串由合法 Unicode 标量组成，没有独立的字节类型。孤立代理和超过 `U+10FFFF` 的值在编译期报 `syntax_error`。`max_text_codepoints` 限制单字符串的标量数量；文件内容和输出的相关配额使用 UTF-8 字节数，见 [VM 配额](09-vm.zh-CN.md#配额)。

字符串字面量只接受固定转义集合：`\\`、`\'`、`\"`、`\a`、`\b`、`\f`、`\v`、`\n`、`\r`、`\t`、`\xHH`、`\uHHHH`、`\UHHHHHHHH` 和一到三位八进制；未知转义与 `\N{...}` 报 `syntax_error`。三引号允许跨行，源码中的 CR、LF 和 CRLF 统一为 LF。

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
```

- `while`/`else` 和 `for`/`else` 的 `else` 只在循环没有由 `break` 退出时执行。
- `for ... in ...` 可遍历 `list`、`tuple`、`dict`、`str` 和 `range()` 返回的列表。
- 两种 `for` 的目标都可以是名字或固定长度名字解构。
- 遍历列表使用活视图，循环中的修改会影响后续遍历；遍历字典使用开始时的键快照。
- `pass` 是空语句。
- 套件必须以换行和缩进开始；不支持 `if x: pass`、`while True: pass` 这样的单行套件。
- 不支持 `with`、`match`、`async`、`await`、`yield`、`lambda`、`assert`、`del` 和生成器语法。

条件表达式见[真值、短路与优先级](03-operators.zh-CN.md#真值短路与优先级)。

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
- `range()` 返回完整列表。需要惰性生产时，可以定义返回生产函数的闭包并使用 `by`。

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
def func(a, b=default, *args, **kwargs):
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

print(no_result())            # None
print(none_result())          # None
print(no_result() else 42)    # 42
print(none_result() else 42)  # None

value = "keep"
value = no_result() else:
    print("no result")
print(value)                  # keep
```

默认值形式为 `call() else fallback`。左侧必须是语法上的调用，fallback 可以是任意表达式；只有观察到真空时才求值 fallback，任何正常值，包括 `None`，都会立即停止后续处理。

连续形式从左到右、向右结合：

```sericite
value = first() else second() else third() else 42
```

任一调用返回正常值时，后续调用和 fallback 都不执行。若链尾调用仍产生真空，且后面没有新的 result-else，普通表达式上下文最终仍把它物化为 `None`。

控制流形式用于普通简单赋值。只有整条调用链都产生真空时才执行套件，目标保持原值或仍未绑定；得到正常值时只提交一次赋值并跳过套件。目标可复用简单赋值已有的名字、固定长度解构、下标和 record 字段形式。下标或字段目标的地址部分仍在调用前只求值一次，只有正常值路径执行写入。链式赋值和带注解赋值不提供这种 `else:` 套件。

result-else 与条件表达式处于同一低优先级，右侧按完整表达式递归解析。因此 `f() else a if condition else b` 的 fallback 是整个条件表达式；复杂混写可以使用括号明确意图。

错误和暂停与真空正交：调用错误照常传播并跳过 fallback/套件，暂停恢复后继续原来的调用链。返回契约遇到裸返回时，只在检查环节按 `None` 判断，检查后仍保留真空。因此 `-> None` 和 `-> ?int` 允许裸返回，`-> int` 的裸返回报 `contract_error`；`return None` 始终产生正常值。普通调用仍按既有规则把真空物化为 `None`，result-else 和函数迭代仍能观察真空。

`return f()` 中的 `f()` 是普通调用，会先物化为 `None`，不会把真空隐式转发给外层调用。需要显式转发时，用 result-else 接收结果，在真空套件中裸 `return`，并在正常路径返回接收到的值。

无默认参数的 `dict.get` 在缺键时产生真空。`print`、`list.append` 等仍返回正常值 `None`；Python addon 返回的 `None` 也始终是正常值。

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
def func():
    pass
```

等价于先定义函数，再执行 `func = decorator(func)`。装饰器表达式从上到下求值，堆叠装饰器从下往上应用。装饰器结果重新绑定函数名，因此应是可调用值才能继续调用。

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
- 模块支持[点号读取](03-operators.zh-CN.md#调用与成员访问)，不支持属性写入。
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

缺失导出的普通错误为 `import_error`。addon 自身的调用契约由提供方定义；数据边界违规使用 `addon_error`。创建 VM 和转授 addon 见 [VM](09-vm.zh-CN.md#addon-授予)。
