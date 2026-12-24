# 自定义记录对象

Sericite 支持自定义数据结构，使用点号进行成员访问。本章介绍具体使用方法。这涉及到 Sericite 如何对待自定义数据结构：**结构包含契约与数据**，契约属于 **事实约束**，从不存在 **名义类型**。也即**称呼不改变实质**。

## 一个简单记录

```sericite
schema Point via make_point:
    x: int
    y: int

p = make_point(1, 2)          # 按声明顺序位置构造
p = make_point(x=1, y=2)      # 也支持
print(p.x)                    # 点号读成员
p.x = 10                      # 点号写成员
```

`schema` 直接表明这里声明的是结构契约，`via` 则声明一个普通工厂函数。schema 自身不可调用。这些声明不定义 Python 风格的类。

## 记录

### 契约与数据

每个 record 对象由两部分构成：

- 结构契约（schema）：声明这个对象包含哪些成员，这些成员必须满足什么样的类型约束。
- 成员属性（attribute）：可以通过点号访问的数据内容。

可以这么理解：`record = schema + dict`。三个转换接口分别明确转换方向：

```sericite
d = dict.from_record(p)                # 浅拷贝
p2 = record(Point, d)                  # 字典到 record 的精确转换
print(schema.from_record(p2) == Point) # True：p2 已经持有的 schema
```

`record` 要求键集完全一致，不应用工厂默认值，也不调用 `make_point`。`schema.from_record` 返回 record 已有的 schema，不从字段值推断契约。

### 构造与相等性

1. 若两个 record 的 schema 相等，所有成员也相等，则其相等。
2. 两处分别定义的同构 schema 彼此相等，字段顺序不影响判断。

```sericite
schema A via make_a:
    x: int
    y: int

schema B via make_b:
    y: int
    x: int

print(A == B)                            # True：与声明顺序无关
print(make_a(1, 2) == make_b(2, 1))      # True：按各自声明顺序绑定
```

### 类型注解

```sericite
schema Color via make_color:
    r: int
    g: int
    b: int

schema Label:
    name: str
    color: Color      # 用另一个 schema 作契约：嵌套约束
    tag: any          # any：任意值，等价于不写注解

schema Bag:
    content           # 不写注解 = any
    items: list
    table: dict
    pair: tuple
    flag: bool

def f(x: Color) -> Color:            # 参数注解与返回注解
    return x

black: Color = make_color(0, 0, 0)  # 带注解的赋值
```

### 注解的运行时行为

**注解是契约的一部分**，不同于 Python，Sericite 在运行期会对契约做动态检查。检查发生在以下时点：

| 时点 | 触发 | 报错前缀 |
|---|---|---|
| record 构造 | `make_point(1, 2)` 或 `record(Point, data)` | `field x` |
| 字段写入 | `p.x = ...` | `field x` |
| 函数参数 | 调用 `f(...)` | `argument x of f` |
| 函数返回 | 执行 `return ...` | `return value of f` |
| 带注解的赋值 | `x: int = ...` | `annotated assignment` |

检查是**宽度**的：实参 record 只要包含期望 schema 的全部字段，且对应字段契约兼容即可通过，多余字段放行。

```sericite
schema Point:
    x: int
    y: int

schema Point3D via make_point_3d:
    x: int
    y: int
    z: int

def show(p: Point) -> int:            # 接受任何宽于 Point 的 record
    return p.x

print(show(make_point_3d(1, 2, 3)))   # 1：多出的 z 被放行
```

## 为什么是这样

请看下面的例子：

工作区：

```text
/
├── main.sericite
└── util.sericite
```

`/util.sericite`：

```sericite
schema Coord via make_coord:
    x: float
    y: float

schema Vec2 via make_vec2:
    x: float
    y: float

def mid(a: Coord, b: Coord):
    c_x = (a.x + b.x) / 2
    c_y = (a.y + b.y) / 2
    return make_coord(c_x, c_y)

def rot90(v: Vec2):
    x_new = v.x * 0 - v.y * 1
    y_new = v.x * 1 + v.y * 0
    return make_vec2(x_new, y_new)
```

`/main.sericite`：

```sericite
from util import mid, rot90

schema Point via make_point:
    x: float
    y: float

a = make_point(0.0, 0.0)
b = make_point(2.0, 4.0)
midpoint = mid(a, b)      # 通过
print(midpoint)           # record(x=1.0, y=2.0)

v = make_point(3.0, 4.0)
w: Point = rot90(v)       # 同样通过
print(w)                  # record(x=-4.0, y=3.0)
```

`main` 的作者从未 import `Coord`/`Vec2`。`mid` 和 `rot90` 只按结构契约收参数，`Point` 与它们同构，自然放行。

名字是接收方的本地行为，值身上没有名字：

```sericite
p = mid(a, b)             # 不起名
print(p.z)                # attribute_error: record {x: float, y: float} has no field 'z'

q: Point = mid(a, b)      # 接收方自己起名
print(q.z)                # attribute_error: record Point {x: float, y: float} has no field 'z'
```

在 `util` 的视角里，`mid` 的返回值是 `Coord`。但 `main` 的视角中不存在 `Coord` 标记。报错里要么是匿名结构，要么是 `main` 自己写下的 `Point`。

这便是**称呼不改变实质**：`record {x: float, y: float}`是伴随着对象的**契约事实**，`Coord`/`Vec2`/`Point`都只是某个作用域内的**局部名字**。
