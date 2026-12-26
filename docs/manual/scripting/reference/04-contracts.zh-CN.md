# schema、record 与契约

本文是 schema、record、契约检查、结构相等和诊断标签的权威参考。名字角色见[名字与内建符号](02-symbols.zh-CN.md)，点号与调用见[运算、访问与赋值](03-operators.zh-CN.md)，具体转换接口见[值类型接口](06-types.zh-CN.md)。

## 定义与构造

schema 是只包含字段名与字段契约的结构值。每次执行 `schema` 语句都会创建新的 schema 值，并把它绑定到声明的运行期名字：

```sericite
schema Point:
    x: int
    y: int

schema Bag:
    content
```

`content` 的契约为 `any`。schema 体也可只写 `pass`，创建没有字段的空 schema。schema 不支持继承、方法或装饰器。

创建 record 有两种方式。

第一种是在声明 schema 时，用 `via` 同时定义一个普通工厂函数，之后调用工厂：

```sericite
schema Box via make_box:
    a: int
    b: int = 1

first = make_box(2)
second = make_box(a=2, b=3)
```

`via` 声明同时创建 schema 和工厂，两个名字表示不同的值。带默认值的字段必须位于所有无默认值字段之后。

第二种是不定义工厂函数，直接使用 `record(S, data)` 从字典构造：

```sericite
schema Point:
    x: int
    y: int

point = record(Point, {"x": 1, "y": 2})
```

`record` 要求字典键集与 schema 字段集完全一致，并逐字段检查契约；它不应用工厂默认值。两种方式创建的都是 record，schema 本身不可调用。

不带 `via` 的声明中出现字段默认值，或者 schema 与工厂同名，均报 `syntax_error`。

带 `via` 的声明按以下顺序执行：

1. 创建 schema。
2. 在声明所在的词法环境中，按字段声明顺序对每个默认表达式求值一次。
3. 创建工厂并捕获该 schema。
4. 两个值都创建成功后，先绑定 schema 名，再绑定工厂名。

默认表达式在两个名字绑定之前求值。调用工厂时不会重新求值默认值。

工厂是普通函数值。位置实参按字段声明顺序绑定，关键字实参按字段名绑定，两者可以组合。调用支持 `*` 和 `**` 展开。字段名就是工厂的关键字参数名。

应用默认值后仍缺参，以及多参、未知关键字或重复绑定，均报 `arity_error`。展开错误遵循普通函数调用。绑定完成后逐字段检查契约，失败报 `contract_error`。

字段通过 `record.field` 读取和写入。字段集合固定，不可增删；不存在的字段报 `attribute_error`，写入不满足字段契约报 `contract_error`。record 不可迭代、不可下标、不可作为字典键。

## 契约文法与检查

可用契约为：

- `any`：接受包括 `None` 在内的任意值；
- `None`：只接受值 `None`；
- `int`、`float`、`str`、`bool`、`list`、`dict`、`tuple`：接受对应的内建值类别；
- `function`：只接受函数值，包括脚本函数、`via` 工厂、addon 以及 native/bound native 函数值；record 不属于 `function`；
- `record`：只接受 record 值，不要求预先知道字段集合；schema、dict 和其他值不满足；
- 另一个 schema 名字：形成嵌套结构契约；
- `?T`：接受 `None` 或满足 `T` 的值。`T` 可以是除 `any`、`None` 外的内建原子或 schema 名字，包括 `function` 和 `record`。

`?T` 只允许一层。`??int`、`?any`、`?None` 等重复或冗余形式报 `syntax_error`；数字注解也报 `syntax_error`。不提供 `|` 联合、任意 predicate 或递归 schema。

`?T` 不提供工厂默认值，字段是否可省略仍只由 `via` 工厂的尾部默认值决定。

函数参数和返回值省略注解时不执行契约检查，schema 字段省略注解时等同于 `any`。`None`、省略注解、`any` 和调用结果通道中的真空是不同概念。

所有注解位置共享同一文法与运行期检查：

| 位置 | 检查时点 | 责任位置 |
|---|---|---|
| `def f(x: Contract)` | 调用时 | 参数 |
| `def f(*args: Contract, **kwargs: Contract)` | 调用时 | 收集后的 tuple / dict |
| `def f(...) -> Contract` | 返回时 | 返回值 |
| `schema S` 中的 `field: Contract` | record 构造及字段写入时 | 字段 |
| `x: Contract = value` | 赋值时 | 带注解赋值 |

契约中的 schema 名字在执行包含它的 `def` 或 `schema` 声明时解析并保存。之后重绑定该名字，不会改变已经创建的函数或 schema 所持有的契约。重复声明中的自引用名字只读取本次提交前的已有绑定，不形成递归 schema。

检查是宽度的：当期望契约是 schema 时，实际 record 必须包含全部期望字段；只检查这些同名字段的实际值是否满足契约，多余字段允许存在且不参与检查。字典不会隐式转换成 record。

返回契约遇到裸返回时，只在检查环节按 `None` 判断，检查后仍保留 Vacuum。因此 `-> None` 和 `-> ?int` 允许裸返回，`-> int` 的裸返回报 `contract_error`；`return None` 始终产生正常值。普通调用仍把 Vacuum 物化为 `None`，result-else 和函数迭代仍能观察它，见[真空与 result-else](01-language.zh-CN.md#真空与-result-else)。

## 结构相等与诊断标签

schema 相等只看字段名和契约，不看声明顺序；可空标记和内层 schema 契约也递归参与比较。record 相等要求 schema 与载荷都相等，record 与字典即使形状相同也不相等。

声明顺序仍决定工厂位置实参和 `dict.from_record` 的输出顺序，因此跨定义位置传参时优先使用关键字构造。

`schema Point` 既把新建的 schema 绑定到 `Point`，也让编译器在这个名字词法可见的位置把 `Point` 用作相关诊断标签。注解接收方也可以用另一个名字提供局部标签：

```sericite
schema Coord via make_coord:
    x: int

p = make_coord(1)
q: Coord = make_coord(2)
```

`p` 的接收表达式没有提供标签，属性错误使用匿名结构；`q: Coord` 是接收方写下的名字，相关属性错误使用 `Coord`。契约检查本身不会改写 record 的 schema。

标签只用于错误文本，不进入值，不参与相等或契约判断。闭包可以继续使用词法可见的标签；global/import 等写入会清理或传播标签，控制流无法确定同一标签时退回匿名结构。跨 VM 的值不携带定义方标签，外来代码的诊断使用结构描述或授予名。

## 校验成本与显式边界

契约是显式、受限并实际计费的运行期 validator，不是定理证明器或通用计算。嵌套校验会展开实际要求的数据并产生成本。多个参数、返回值、字段和注解赋值位置会分别检查。

一次通过不是永久的静态保证。record 的后续写入仍受它原有 schema 的字段契约约束。任意深度或复杂业务校验应写成普通函数，让循环、分支和费用由代码显式表达。

Sericite 不提供通用 `A | B` 的分支匹配。`?T` 只覆盖常用的 None-or-T 用法：额外的 None 分支是常量成本，但 `T` 自身仍可能有嵌套成本。

下面的函数在每次循环中显式检查当前节点，并用 `max_nodes` 限制工作量；循环引用形成的 record 链也会在达到上限时正常返回 `False`：

```sericite
schema Node via make_node:
    value: int
    next: ?record

def validate_chain(node, max_nodes):
    current = node
    count = 0
    while current != None:
        if count >= max_nodes:
            return False
        checked: Node = current
        current = checked.next
        count += 1
    return True
```

`next: ?record` 只要求下一项是 record 或 `None`，不宣称整条链表都满足 `Node`。

`checked: Node = current` 检查当前节点的 `value: int` 和 `next: ?record`；是否继续检查下一项由循环显式决定。这样，链表深度和校验费用不会隐藏在契约语法中。

## 转换接口

- [`record(schema, data)`](06-types.zh-CN.md#record)：字典到 record 的精确转换；
- [`dict.from_record(record)`](06-types.zh-CN.md#dictfrom_record)：浅字段字典提取；
- [`schema.from_record(record)`](06-types.zh-CN.md#schemafrom_record)：取得 record 当前持有的 schema。
