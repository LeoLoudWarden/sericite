# 语义基线

本文规定新实现与 0.23.1 参考实现之间的语义关系。公开用法的详细参数、示例和错误清单由旧手册对应页面权威展开；本文只固定继承范围，并展开有意改变的部分。

## 继承的公开语言

除后文明确重定义的项目外，以下行为全部继承：

| 范围 | 权威参考 | 继承内容 |
|---|---|---|
| 值与字面量 | [语言与模块](../sericite-0.23.1/docs/manual/scripting/reference/01-language.zh-CN.md#值与字面量) | 标量、容器、record、schema、函数、模块与句柄的类别和可变性 |
| 运算与求值 | [运算与求值](../sericite-0.23.1/docs/manual/scripting/reference/01-language.zh-CN.md#运算与求值) | 运算分派、结果类别、优先级、求值顺序、真值、短路与结构比较 |
| 赋值与控制流 | [赋值、索引与切片](../sericite-0.23.1/docs/manual/scripting/reference/01-language.zh-CN.md#赋值索引与切片)及后续章节 | 解构、切片、循环、推导式及其作用域 |
| 函数 | [函数](../sericite-0.23.1/docs/manual/scripting/reference/01-language.zh-CN.md#函数) | 参数绑定、默认值、可变参数、词法作用域、闭包与装饰器 |
| record 与 schema | [record 与 schema](../sericite-0.23.1/docs/manual/scripting/reference/01-language.zh-CN.md#record-与-schema) | 当前 `class` 语法、结构契约、宽度检查、诊断标签与跨层结构语义 |
| 格式化 | [f-string 与格式化](../sericite-0.23.1/docs/manual/scripting/reference/01-language.zh-CN.md#f-string-与格式化) | 插值、转换符和格式说明符的语言表面 |
| 模块与能力入口 | [模块与包](../sericite-0.23.1/docs/manual/scripting/reference/01-language.zh-CN.md#模块与包) | 解析、缓存、相对导入、`__addon__` 与失败恢复 |
| 内建与值方法 | [通用内建](../sericite-0.23.1/docs/manual/scripting/reference/02-builtins.zh-CN.md)、[值类型方法](../sericite-0.23.1/docs/manual/scripting/reference/03-types.zh-CN.md) | 封闭接口集合、参数、返回、浅拷贝和错误规则 |
| 文件与工作区 | [文件与目录](../sericite-0.23.1/docs/manual/scripting/reference/04-files.zh-CN.md)、[VFS](../sericite-0.23.1/docs/manual/scripting/reference/07-vfs.zh-CN.md) | 逻辑路径、纯文本工作区、排他移交与失败时所有权 |
| 错误 | [错误与异常](../sericite-0.23.1/docs/manual/scripting/reference/05-errors.zh-CN.md) | 已有 kind、异常展开、可捕获性和跨 VM 脱敏原则 |
| VM 会话 | [VM](../sericite-0.23.1/docs/manual/scripting/reference/06-vm.zh-CN.md) | 隔离、状态、驱动、断点、快照、终止、销毁与 addon 授予的公开行为 |

“继承”不等于复制旧实现。新引擎可以改变编译产物、对象表示、调度粒度和错误文本，只要不改变这里继承的可观察行为。

## 重定义：数值与文本由 Sericite 定义

### 整数

Sericite 整数是任意精度值，其实际大小受当前 VM 的整数值域限制。字面量和运行期转换都使用 Sericite 自有的十进制解析与渲染，不读取 CPython 的整数字符串阈值，也不建议脚本修改宿主配置。

- 整数字面量按语言词法规则解析；超过当前整数值域时产生 Sericite 定义的编译期资源错误。
- `int(str)` 继承手册规定的十进制、可带符号和忽略两端空白的表面规则；无效文本报 `conversion_error`，结果超过当前值域报 `resource_exhausted`。
- Python 未在手册中承诺的额外输入形式不自动进入 Sericite。
- 整数转字符串的结果只由整数值和 Sericite 数值规范决定。

### 浮点

浮点值采用 IEEE 754 binary64。解析、舍入、NaN 规范化和文本渲染由 Sericite 规定，不能随 Python、Rust 标准库或宿主机 libm 静默漂移。具体算法在数值原语实现时选定，并固定到一致性测试中。

阶段 3.11 的 Float 是保存 64 位位型的立即值，不进入堆。十进制输入通过自有任意精度有理数计算执行 round-to-nearest/ties-to-even；文本输出通过相邻中点区间生成最短可逆十进制，定点/科学计数法边界与参考表面一致。NaN 统一为固定正 quiet NaN 位型，无穷使用标准位型，符号零在解析、运算、转换和渲染中保留。

二元 `+`、`-`、`*`、`/` 和平方根使用确定的 binary64 指令并规范化 NaN。整数指数幂使用逐位平方法；`±0.5` 指数使用平方根及可选倒数；其他非整数幂使用固定 24 项对数/指数级数。最后一种是 Sericite 自己的固定数值算法，不承诺逐位复刻 CPython 当前 libm，但绝不读取宿主 libm。浮点取模使用二进制指数对齐和精确相减，再做余数符号修正，不调用宿主 `fmod`。

`int(float)` 向零截断，NaN/无穷报 `conversion_error`；`float(int)` 按同一 ties-to-even 规则舍入，超出浮点值域报 `conversion_error`。`bool` 使用统一真值规则，NaN 为真，正负零为假。混合整数/浮点比较按整数 mantissa 与浮点有理值精确比较，不先把大整数舍入。

### Unicode 与字符串

字符串仍是由 Unicode 码点组成的文本，没有独立字节类型；旧版允许存在但无法直接 UTF-8 编码的孤立代理仍按原规则处理。语言使用的 Unicode 数据表必须随引擎构件固定版本；标识符、空白、大小写或其他分类不得读取宿主正在使用的 Unicode 表。

字符串的逻辑字符规则继承旧手册；输出和文件的 UTF-8 字节规则也继承。实现可以改变内部编码，但不能让索引、长度、比较和格式化随内部编码改变。

### 哈希与顺序

字典保留插入顺序，键白名单和结构相等规则不变。新实现使用自有哈希表与明确的哈希策略；哈希随机化不得改变字典顺序、渲染或脚本结果。成本确定性要求见[成本模型](cost-v0.zh-CN.md)。

阶段 3.14 实现了标量键子集、字面量、零参数 `dict()`、读写下标、`len`、真值与同 Handle 相等快路径。阶段 3.15 已加入 list/tuple/dict 深比较、`in`/`not in`、dict 与混合循环安全渲染，以及 `str`/`repr` 内建。dict 视图仍是后续步骤。

键白名单不因容器深比较而扩大：tuple、list、dict 和 VM 仍不可哈希。NaN 在容器深比较中保持 `NaN != NaN`；由于当前 Float 是无对象身份的立即位型，NaN dict 键继续显式未实现，不能用“相同位型”冒充参考语义中的对象身份。

## 重定义：错误是语言数据

错误以 Sericite 的 kind、逻辑源码位置和安全参数构造。脚本可见错误不得直接包含：

- 宿主异常原文或 traceback；
- 宿主真实路径、模块名或配置入口；
- 要求修改宿主运行时才能执行的建议；
- 当前层源码不可见的其他 VM 内部名字。

除规范明确要求稳定的消息外，旧版错误文本不逐字冻结。新的大整数与编译资源错误必须有稳定、可操作的 Sericite 文本；资源耗尽的账户归属与可捕获性按[资源契约](resources.zh-CN.md)处理。

## 不继承的实现表面

以下内容不属于共享语义基线：

- Python `SericiteLimits` 的字段集合、`-1` 无限值写法和默认值；
- `instruction_count` 同时表示指令与工作量的旧账法；
- Python 对象大小估值、CPython AST、旧 opcode 和内部帧布局；
- Python 宿主 API、CLI、观察回调和发布配置的函数签名；
- 任何只能由 CPython 版本或配置解释的阈值与错误文本。

这些项目需要新规范时，应在资源契约或后续宿主规范中重新定义，而不是从参考代码反推。

## 当前函数子集（阶段 3.19）

已支持任意层级的 `def`、普通位置/关键字参数、尾随默认参数、`*args/**kwargs`、位置/关键字实参、`*iterable` 与 `**dict` 展开、函数别名、直接和相互递归，以及函数读取定义模块的全局名字。`*args` 收集为 tuple，额外关键字收集为 dict；重复展开关键字、重复绑定、缺参、多参和未知关键字均为 `arity_error`，不可迭代值、非 dict 的 `**` 来源或非字符串键等展开类型错误为 `type_error`。不支持仅位置、仅关键字和变参默认值。

默认参数在定义环境从左到右求值一次，函数对象浅保存结果。装饰器表达式从上到下求值，装饰器调用从下到上应用，最终结果重新绑定函数名。普通名字和索引目标支持现有二元运算符的增强赋值，读取、计算和写回服从同一名字存储规则。

函数内没有声明时，任何普通赋值、增强赋值、循环目标、解构目标或函数定义绑定的名字在整个函数 CodeUnit 中都是局部名字，未初始化读取不会回退到同名全局值。嵌套函数按引用捕获最近外层函数的局部 cell，读取最新绑定；同一次外层调用产生的闭包共享 cell，不同调用的环境独立。`nonlocal` 可穿过没有绑定该名字的中间函数，但不能穿过同名 `global` 屏障；`global` 读写定义模块。模块级 `global` 合法，模块级或找不到外层绑定的 `nonlocal` 报 `syntax_error`。参数冲突、重复声明及声明前的名字读写也在编译期拒绝。

当前实现让所有函数局部绑定都使用堆 cell，根模块绑定仍使用寄存器；尚未做“未捕获局部变量回退到寄存器”的优化。函数对象保存捕获 cell，帧保存本次调用的局部 cell 和继承捕获，二者都进入对象图与增量 GC。这个表示选择不改变词法语义。

`return expr` 产生 `ReturnPayload::Value`；裸 `return` 和自然结束产生 `ReturnPayload::Vacuum`。普通调用点把 Vacuum 物化为真实 `None`，因此公开可观察结果仍与手册一致；`return f()` 也先物化再返回，不做透明真空传播。顶层停止使用独立的 `STOP`，函数返回使用显式帧弹出和调用 continuation。cell、默认参数、装饰器和可变参数复用同一调用 continuation，没有增加隐式结果转发通道。

本步不包含参数/返回契约和 result-else 语法；`range` 仍留待内建阶段。

## record、schema 与契约（阶段 3.20）

当前保留 `class` 表面语法，后续是否改为 `schema` 仍按暂缓事项单独决定。类体只接受字段声明和 `pass`；裸字段契约是 `any`，不支持继承、方法、装饰器、字段默认值和重复字段。每次执行类语句都创建新的 Schema 对象，空 schema 合法。

Schema 可按声明顺序用位置实参或按字段名用关键字实参构造 Record，并复用普通调用的 `*`/`**` 展开。缺字段、多字段、未知字段、重复绑定和字段契约失败均为 `contract_error`，不是 `arity_error`。Record 的字段集合固定，成员读取与写入使用 `record.field`，未知字段为 `attribute_error`；Record 不可迭代、不可下标、不可作为字典键。字段后接调用表示先读取字段再调用该值。

可用契约为 `any`、`int`、`float`、`str`、`bool`、`list`、`dict`、`tuple` 和另一个 schema。`int` 与 `bool` 严格区分。注解在定义环境求值并保存为运行期 Contract；函数参数在调用时检查，返回值在清帧前检查，带注解赋值在写回前检查，字段构造、字段写入和 `wrap` 在构造或写入时检查。`*args` 与 `**kwargs` 的注解分别检查收集后的 tuple 和 dict。显式 `None` 注解和裸注解为 `syntax_error`，非契约值在注解求值时为 `contract_error`。

Schema 契约采用宽度检查：实际 Record 必须包含全部期望字段并满足对应契约，额外字段允许存在；同形 dict 不会自动视为 Record。检查嵌套结构时使用显式任务栈，不使用宿主递归。Schema 结构相等只比较字段名和契约，不看声明顺序；Record 先要求结构契约相等，再按字段名深比较字段值。Record 与 dict 永不相等。

`wrap(schema, dict)` 要求精确字段集合并构造 Record，`unwrap(record)` 按声明顺序构造浅拷贝 dict。record/schema 的输出复用安全显式渲染栈，分别采用 `record(name=value)` 和 `schema(name: contract)`，循环引用有界显示。两类对象及其字段名、契约和字段值全部进入增量 GC。

诊断标签是独立的编译期元数据，不进入 Value，也不参与 schema/record 相等或契约判断。`class` 绑定产生带字段注解映射的结构标签；普通名字和直接构造调用会传播标签，普通注解产生无字段映射的文本标签。`p = P(1)` 可保留 `P`，`r = make()` 不自动获得类名。

`if` 合流只保留所有路径完全一致的标签；`while/for` 在循环头先清除循环体赋值的标签，循环退出按整个循环保守清除，因此不会误用第一轮或某一热路径的标签。嵌套函数通过捕获环境保留可确定的定义处标签。字段诊断从表达式标签的字段映射取提示，不从堆中的 schema 对象反推标签；没有可靠标签时退回 `{field: contract}` 或 `record {field: contract}` 结构文本。

错误对象可以拥有独立 `DiagnosticData`，由 Sericite 自己构造和持有动态文本，不借用堆字符串 Handle，也不暴露宿主异常。构造、参数、返回、带注解赋值、字段写入、缺失字段和 `wrap` 的诊断覆盖各自责任位置；静态错误继续使用零分配的静态文本。addon/跨层函数能力的标签可见性仍待对应阶段处理，当前不虚构跨层名称可见性。result-else 与 `range` 仍不在本步范围。

## 异常展开与清理（阶段 3.21）

当前支持 `try/except/else/finally`、带字符串消息的 `raise` 和词法异常作用域内的裸 `raise`。`except` 过滤器必须是直接写出的 kind、非空括号列表、`...` 或裸形式；支持旧版 `file_error`、`lookup_error` 组。新实现另允许直接过滤 `compile_resource_exhausted`，以对应独立的局部编译预算错误。动态过滤器、空列表、未知名字及 `host_error`/`internal_error` 均为 `syntax_error`。`else` 只在 try 体正常完成后执行；同一源码不能捕获自己的编译错误。

`except ... as error` 绑定普通 Record 安全副本，字段为 `kind`、`message`、`frames`。每个帧 Record 包含 `function` 和 `line`，根函数名为 `<module>`，调用者指向实际调用指令，错误点指向失败指令。修改异常 record、其字段或帧列表不改变内部错误。裸 `raise` 重抛词法上当前或最近外层异常并保留原栈；没有活动异常时产生 `raise_error`。带值 `raise` 只接受字符串，其他值为 `type_error`。

`finally` 只编译一份。运行时用显式退出原因保存正常完成、异常、返回值、`break` 或 `continue`，清理结束后恢复原原因；清理中的新错误或新提前退出替换旧原因，并越过当前保护块进入外层，不会重复执行当前 `finally`。异常可以穿过任意函数帧，帧拆除复用增量清理任务。

当前 VM 或其祖先的 `resource_exhausted` 不可由该 VM 捕获；`host_error` 和 `internal_error` 不可捕获。已终止子 VM 的普通错误和资源错误可由父级处理。子 VM 错误传入父级时不保留子层调用栈，而是捕获父层实际 `run()` 调用现场；子层契约/属性诊断中的标签退回通用安全文本，主动 raise 的公开消息保留。异常捕获、record 构造和清理均计费并可中止；GC 和宿主强制 dispose 不执行脚本 `finally`。

## 工作区与路径（阶段 3.23.1–3.23.4）

每台 root 和子 VM 创建后即拥有独立空白工作区，重复运行、等待输入、普通文件错误和运行失败不会重置它。路径参数必须是字符串；绝对与相对写法均从工作区根解析，重复 `/`、空段和 `.` 被忽略，`..` 删除前一段且在根处钳制。文件内容仍为 Unicode 文本，本步没有真实磁盘或二进制通道。

当前提供 `path_exists(path)`、`read_file(path)`、`write_file(path, text)` 和 `delete_file(path)`。根目录始终存在；其他目录由文件路径前缀隐式存在。`path_exists` 不区分文件和目录，缺失时返回 False；`read_file` 对缺失路径报 `file_not_found`，对目录报 `is_directory`，成功时返回独立的新字符串。

`write_file` 要求路径和正文均为字符串，创建或完整替换文件并返回 None；目标为目录时报 `is_directory`，中间路径段为文件时报 `not_directory`。`delete_file` 删除已存在文件并返回 None，缺失时报 `file_not_found`，目录报 `is_directory`。最后一个文件删除后，不再被任何文件路径引用的隐式目录自动消失。写入先完成路径、冲突、配额和内存准备再原子提交，覆盖失败保留旧文件。

`make_dir` 显式创建目标及原本不存在的父目录，已有文件或目录报 `file_exists`，根也报 `file_exists`。显式目录即使没有文件也保留。`list_dir` 返回直接子文件和子目录的名称列表，按 Unicode 码点顺序排序，不包含路径前缀；多个文件形成的同名隐式目录只出现一次。目录不存在报 `file_not_found`，目标是文件报 `not_directory`。

`rename_file` 移动文件并保留正文，`copy_file` 创建独立副本；二者都隐式创建目标父目录，源缺失报 `file_not_found`，源为目录报 `is_directory`，目标已存在不覆盖，目标中间段为文件报 `not_directory`。规范化后源与目标相同也拒绝。

`delete_dir` 递归删除目录及全部后代，包括显式空目录。`rename_dir` 和 `copy_dir` 递归移动或复制整棵目录树，保留文件正文和显式目录，目标父目录按既有隐式目录规则形成。源不存在报 `file_not_found`，源为文件报 `not_directory`，目标已存在报 `file_exists`；根目录作为源或目标、目标位于源内部均报 `runtime_error`。这些操作先构造完整结果再提交，失败不留下半棵目录树。

## 分离 VFS 与排他移交

`VFS()` 创建无参数的分离工作区。分离句柄提供与文件内建同名的 11 个方法，参数、路径、返回和错误规则不变；已依附或已消费句柄调用文件方法报 `runtime_error`。VFS 句柄具有身份相等、恒真 truthiness 和 `<VFS>` 渲染，不可作为 dict 键。

`VM(source=..., fs=...)` 或 `VM(entry_file=..., fs=...)` 接受有效分离 VFS。`source` 与 `entry_file` 必须恰好存在一个，入口必须显式配合 `fs`。入口在编译前读取；编译、入口读取、目标配额或账户迁移失败均不消费原句柄。成功创建后，文件树排他依附新 VM，所有旧别名都成为已消费句柄。

终态 `done`、`error`、`resource_exhausted` 或 `terminated` 的 VM 可以 `take_fs()`，得到新的分离句柄。`ready`、`waiting_input`、正在运行、已销毁或已经取出的 VM 拒绝操作且保持原所有权。取回同时解除 VM 对象与保存的执行现场对文件树的依附；之后销毁原 VM 不影响返回的 VFS。当前只实现脚本内 VFS 值和子 VM 移交，宿主 API 仍使用 3.23.5 的文件预置，不提供宿主侧 VFS 句柄或取回方法。

## 暂缓

以下事项不属于阶段 0 决定：

- 以 `schema` 或其他关键字替代 `class`；
- 新增数值转换参数、容器方法或语法；
- 公开逻辑指令编码；
- 编译缓存是否跨 VM 或跨引擎共享；
- 新宿主语言 API 的最终名称与安装形态。
