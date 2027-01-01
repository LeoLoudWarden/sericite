# 名字与内建符号

本文区分普通运行期绑定、语法关键字、类型关键字、常量、内建保留名和上下文连接词。同一拼写可以具有几种受限角色，但共享拼写不意味着存在 Python 式 type object，也不意味着这个名字本身是函数值。

## 标识符与普通绑定

标识符使用 Unicode 16.0.0 XID_Start/XID_Continue 规则，允许下划线起始，按原始码点比较，不做 NFKC 或其他隐式归一化。双下划线开头的名字及属性不可用；专用模块名 `__addon__` 只能出现在规定的导入语法中。

普通变量、参数、函数、schema、模块绑定和字段使用同一标识符规则。普通绑定可以持有与其名字无关的值；例如 `Point` 可以持有 schema 值，但 `Point` 不会因此成为内建类型或固定类别。

## 关键字、常量与内建保留名

### 语法关键字与上下文名字

当前语法关键字为：

```text
not and or in
if elif else while for break continue
def return global nonlocal class schema pass
try except finally raise as import from
```

`class` 不是可用的声明语法；使用它会得到指向 `schema` 的语法诊断。`via` 只在 schema 声明中连接工厂，`by` 只在 `for` 目标后分隔函数生产者；它们是上下文名字，不是全局内建值。

常量为 `None`、`True`、`False`。常量不能重新绑定。

### 类型关键字

```text
bool int float str list tuple dict record VM VFS
```

类型关键字不能重新绑定，也不能由导入直接覆盖。它们不是 type object 或函数值。`bool`、`int`、`float`、`str`、`list`、`tuple`、`dict` 和 `record` 可用于契约注解；所有类型关键字都通过 `.new` 构造，并可组成其他已登记的限定内建函数路径。

`keyword(...)` 是 `keyword.new(...)` 的语法糖。例如 `int("42")` 等价于 `int.new("42")`，`record(Point, data)` 等价于 `record.new(Point, data)`，`VM(source)` 等价于 `VM.new(source)`。糖形式不表示类型关键字自身是可调用值。

需要可传递的函数值时，应显式写普通函数：

```sericite
def to_int(value):
    return int.new(value)
```

此时 `to_int` 是普通函数值，`int` 仍只在规定的语法位置起作用。

### 全局内建保留名

下列全局内建函数名不能重新绑定，也不能由导入直接覆盖：

| 分组 | 名字 |
|---|---|
| 通用 | `input`、`print`、`len`、`repr`、`type`、`range` |
| 文件与目录 | `read_file`、`write_file`、`delete_file`、`rename_file`、`copy_file`、`make_dir`、`delete_dir`、`rename_dir`、`copy_dir`、`list_dir`、`path_exists` |

全局内建函数占用上表中的全局名字，只能使用规定的直接调用形式，不能保存为普通变量后间接调用。具体接口见[内建函数](05-builtins.zh-CN.md#全局内建函数)。

`any` 和 `function` 也是不可重绑定的契约专用保留名，只在注解位承担契约角色；`function` 没有直接调用形式。

## 同一拼写的受限角色

- `None` 既是常量值，也是只接受该值的契约。
- `record` 既是接受任意 record 的契约，也用于 `record.new(...)` 及其糖形式 `record(...)`。
- `function` 仅是契约，没有对应的内建函数值。
- `schema` 是声明关键字，也可作为限定内建函数的限定名；普通变量则可以持有 `schema` 声明产生的值。
- `Point` 等普通绑定没有固定角色，其实际值由程序绑定决定。

## 限定内建函数

限定内建函数不占全局名字，只能使用完整登记的路径直接调用，例如 `int.new(...)`、`tuple.from_float(...)`、`dict.from_record(...)` 和 `schema.from_record(...)`。限定名是已登记的关键字，不要求它表示类型；以后其他关键字也可以登记自己的限定内建函数。

这些路径不是先求值左操作数、再进行普通点号成员读取。路径本身不是值，也不能取出后间接调用。它们与普通点号成员访问的区别见[调用与成员访问](03-operators.zh-CN.md#调用与成员访问)，具体接口见[内建函数](05-builtins.zh-CN.md#限定内建函数)。

## `__addon__`

`__addon__` 只是规定的绝对导入入口，不是普通值或可覆盖的工作区模块。导入形式与授予规则见[`__addon__`](01-language.zh-CN.md#__addon__授予能力入口)。
