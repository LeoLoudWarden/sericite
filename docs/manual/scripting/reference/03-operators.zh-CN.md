# 运算、访问与赋值

本文定义运算、调用、成员访问、赋值、下标和切片。名字与静态符号见[名字与内建符号](02-symbols.zh-CN.md)，record/schema 的结构规则见[schema、record 与契约](04-contracts.zh-CN.md)，各值的方法见[值类型接口](06-types.zh-CN.md)。

## 算术

| 运算 | 支持的操作数与结果 |
|---|---|
| `a + b` | 数值相加；同类型字符串、列表或元组拼接 |
| `a - b` | 数值相减 |
| `a * b` | 数值相乘；字符串、列表或元组与整数双向重复 |
| `a / b` | 数值相除，结果为 `float` |
| `a // b` | 向下取整除 |
| `a % b` | 取模 |
| `a ** b` | 幂运算，右结合 |
| `-a` | 数值取负 |
| `not a` | 对真值取反，结果为 `bool` |

`bool` 不是算术中的整数：`True + 1` 报 `type_error`。不同类型的序列不能拼接。零或负数重复产生同类型空序列。拼接、重复和切片都创建新序列；列表和元组的新序列只浅拷贝元素。

两个整数进行非负整数次幂时结果为 `int`；涉及 `float` 或使用负整数指数时结果为 `float`。幂运算优先于一元负号：`-2 ** 2` 等于 `-(2 ** 2)`。非整数浮点幂使用 Sericite 自有确定算法，不承诺与平台 libm 末位一致。

主要错误：

- 除数或模数为零：`zero_division`；
- 零的负数次幂：`zero_division`；
- 运算会产生复数：`type_error`；
- 浮点幂运算溢出：`conversion_error`；
- 类型不支持该运算：`type_error`；
- 整数位宽、字符串或序列规模超限：`resource_exhausted`。

不支持二元 `@`、位移、按位运算和一元 `+`。

## 比较与成员判断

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

元素查找不使用容器自身的身份快路径；`count` 和成员判断仍逐元素比较。record/schema 的完整结构相等规则见[结构相等与诊断标签](04-contracts.zh-CN.md#结构相等与诊断标签)。

## 真值、短路与优先级

`None`、`False`、数值零、空字符串、空列表、空元组和空字典为假，其他值为真。record 恒为真。

`not` 返回布尔值。`and` 和 `or` 短路求值并返回决定结果的操作数，不强制转成 `bool`。条件表达式写作 `yes_value if condition else no_value`，只执行选中的分支。

优先级由低到高为：

1. `or`
2. `and`
3. `not`
4. 比较与成员判断
5. `+`、`-`
6. `*`、`/`、`//`、`%`
7. 一元 `-`
8. `**`
9. 后缀调用 `()`、点号 `.`、下标 `[]`

幂运算在指数位置允许一元负号，例如 `2 ** -2`。复杂表达式应使用括号明确意图。

## 调用与成员访问

后缀调用、点号和下标按表达式从左到右组合。调用先求值目标，再从左到右求值实参；下标先求值容器，再求值下标。普通调用目标必须是函数值，否则报 `type_error`；schema 不可调用。

实参形式、展开和绑定规则见[函数定义与参数](01-language.zh-CN.md#定义与参数)。

点号统一表示按名字读取公开成员：

- record 读取真实字段的原值。普通 `r.f()` 调用该函数值，不自动传入 `r`。
- module 读取导出，模块属性只读。
- list、tuple、dict、str 以及 VM/VFS 从封闭的 native 成员描述取得绑定到该对象的函数值；调用时仍操作原对象。
- 其他值没有相应公开成员时，报 `attribute_error`。

只有 record 允许按字段契约写字段；module 和 native 成员不可写。不支持通用 `__getattr__` 或任意属性拦截。

`int.new(...)`、`tuple.from_float(...)`、`dict.from_record(...)`、`schema.from_record(...)` 等限定内建函数使用完整登记的限定路径，不属于这里的普通点号成员求值，见[限定内建函数](02-symbols.zh-CN.md#限定内建函数)。`keyword(...)` 构造糖与对应的 `keyword.new(...)` 等价，也不经过普通调用目标求值。具体函数接口见[内建函数](05-builtins.zh-CN.md)，值方法接口见[值类型接口](06-types.zh-CN.md)。

## 赋值与解构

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

带注解赋值写作 `name: Contract = value`，在赋值时检查契约，详见[契约](04-contracts.zh-CN.md#契约文法与检查)。语句级裸注解 `name: Contract` 不合法；schema 体中的字段声明是唯一例外。

增强赋值支持 `+=`、`-=`、`*=`、`**=`、`/=`、`//=`、`%=`。目标可以是名字、列表/字典下标或 record 字段。目标地址只求值一次，再按普通二元运算和写入规则处理。列表的 `+=`、`*=` 也创建新列表，不是原地扩展。

## 下标

字符串、列表和元组接受整数下标，支持负索引；越界报 `index_error`。只有列表支持下标写入。字典按键读取，缺键报 `key_error`，写入可新增或替换键。

下标位置必须严格为 `int`，`bool` 不作为下标整数。record 不可下标，使用点号访问字段。

## 切片

字符串、列表和元组支持只读切片：

```sericite
value[start:stop]
value[start:stop:step]
```

三个位置都可省略；每个位置只能是 `int` 或 `None`。缺省步长为 1，步长不能为零。负索引、越界截断和负步长遵循 Python 的切片规则，结果总是新序列。切片赋值不合法。
