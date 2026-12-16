# v0 成本模型

本文定义抽象 work、逻辑内存和 Engine scratch 的 v0 计量规则。目标不是估算微秒，也不是让数字等于某台机器的指令数，而是让同一语义核心在不同宿主上得到确定、可测试、与实际处理规模共同增长的成本。

账户、路由和所有权规则见[资源契约](resources.zh-CN.md)；本文不重复定义配额继承，也不以当前实现子集限制[目标语义](semantics.zh-CN.md)。

## 计量原则

- work 使用非负整数；不接受墙钟时间、指针地址、宿主异常或 Wasmtime fuel 作为成本来源。
- 每条新逻辑指令收分发基础成本 1；长操作产生的额外工作另计。
- 每个原生调用入口成本为 1，参数绑定按实际参数数另计；不存在默认免费的原生操作。
- 下一片工作在执行前收费。片的大小必须有固定上界，最后一片按实际剩余量收费。
- 恢复既有 continuation 不重复收取指令基础或原生入口成本。只有结果写回并完成清理后才退休指令。
- 同一实际工作只在一个层级收费。叶子原语已计入的字符、元素或节点，上层不得重复计入；上层自己的验证、循环与结果构造仍需计入。
- 失败路径、错误构造、调试、异常展开和回收均适用同一模型。
- v0 不提供编译缓存。以后引入缓存时，必须另行规定缓存键、内存所有者、命中收费和跨层信息边界。

内存字节与 work 是两个维度，不能互相折算。分配前收取内存，释放时按 AllocationReceipt 更新 live 账；累计分配账不退款。容量取 Rust 缓冲实际报告值，不只按脚本可见长度计。所有固定开销和容量公式都是版本化逻辑账，不声称等于宿主进程物理内存。

## 编译与代码对象

### 编译工作

| 活动 | 计量单位 |
|---|---|
| 源码解码与词法扫描 | 每个实际读取的输入单位 1；当前词法子集按源字节执行 |
| token 与缩进项构造 | 每个实际生成项 1 |
| AST 构造与静态校验 | 每个实际构造或访问节点 1 |
| 作用域分析 | 每个名字声明、引用、捕获和外层候选 1 |
| 常量构造 | 标量常量 1；文本和数值按实际内容另计 |
| 操作数生成 | 每个实际写入寄存器、参数、关键字、字段或契约槽 1 |
| 指令生成与跳转修补 | 每条发射指令和每个实际修补目标 1 |
| 活性分析 | 每个实际处理的指令、位图 cell、后继合并、源寄存器和比较单位 1 |
| 诊断标签 | 每个实际查找候选、名字、字段和文本字节 1 |

括号、块、递归下降表达式和嵌套函数在进入下一层前检查 `max_syntax_nesting`。整个 CompileSession 的函数定义与发射指令共用同一总额，不能通过拆分 CodeUnit 绕过。

root 编译 work 只进入 CompileSession，不进入 VM Account。token、AST 等临时空间在编译结束或失败后释放 live 账；常量、函数定义、诊断标签和 CodeUnit 保留到程序销毁。

### CodeUnit 与持久元数据

CodeUnit 的基础逻辑字节为：

```text
size_of::<CodeUnit>()
+ size_of::<Instruction>() * instruction_capacity
+ size_of::<Value>() * constant_capacity
+ 24 * variable_capacity
+ 4 * variable_register_capacity
+ 4 * native_argument_capacity
+ 其他实际操作数表元素大小 * 各自实际容量
```

其他操作数表包括 call operand/keyword、cell、contract、field、异常 handler、异常作用域、源码行号和活性位图。变量名、关键字名和诊断文本的实际字节另计。活性位图每寄存器 1 bit，按 64 位 word 的实际容量入账。

编译期活性分析每轮和最后无变化确认轮都按实际发生收费。位图分配使用显式预留，不允许把整段初始化、清零或合并隐藏在一条指令的 1 work 中。

## 指令、帧与所有权辅助

### 通用执行

- `LOAD_CONST`、`MOVE`、`JUMP` 等简单指令各收基础成本 1。
- 条件跳转另收真值判断 1；循环重新执行的指令每次重新计费并计入退休数。
- 条件表达式复用条件跳转和结果写回，只有实际经过的分支产生运行 work；两个分支的 AST、代码生成和活性分析仍计入编译 work。
- `LOAD_CELL`、`STORE_CELL`、`LOAD_GLOBAL`、`STORE_GLOBAL` 都是 O(1) 指令，各收基础成本 1。`LOAD_NAME` 同样只收一次分发基础成本，随后按命名环境实际查找工作计费；完全未定义的名字在执行时产生 `name_error`，不在编译期冒充语法错误。
- 链式赋值只生成一次右侧求值；各名字目标按源码从左到右写回，每个目标的查找、解构和移动分别计量。多目标混入下标或属性仍在编译期拒绝。
- root 停止时，命名槽前缀及其收据以 O(1) 的 `truncate` 接管到 Home 的 ModuleEnvironment，临时后缀被丢弃；不改变原 STOP 基础成本。
- 原生参数寄存器槽在 CodeUnit 中按每项 4 字节计，编译期每个实际生成槽计 work 1。
- 实参表达式从左到右求值；编译器重排到固定参数槽的每个关键字比较和写入各计 compile work 1。未提供槽的哨兵不进入活性位图。

VM 寄存器槽按 `size_of::<Option<Value>>()` 计，自有结果 Handle 槽按 `size_of::<Handle>()` 计，寄存器初始化每槽计 work 1。

每个 Home 对象的固定逻辑字节为 64，模块绑定、导入注册表、module_root、输入、stdout 和工作区另按各自公式入账。执行器只保存 Home 句柄和共享状态引用，不重复计算同一份会话状态。

每个模块对象的固定逻辑字节为 64，加逻辑路径、模块全名和 package 的实际字符串容量。CompiledProgram 的同类元数据字符串容量随程序收据保留；默认主源码的 `<sericite>` 回退标签不分配堆字符串。模块环境、ProgramId、父包和注册表容量分别进入 Trace 与增量销毁，Loading 与 Loaded 使用同一回收路径。

绝对与相对导入按模块名、文件与 `__init__.sericite` 包候选路径的实际字节、候选探测、读取源码、编译 work 和根帧初始化分别计量。相对名按定义 package 的实际层级和全名长度解析；entry_file 使用逐片规范化后的逻辑路径派生模块根。点号导入逐级加载每个尚未缓存的前缀，不为整条路径预付后代工作。命中 Loaded 不重复收取探测、读取、编译或环境构造工作；首次导入的 Loading 注册、父包属性挂接和模块帧返回各按实际操作收费。`from` 的已有导出按名字查找计量，未命中且目标为包时才进入同名子模块加载；多个导出按实际顺序分别写回。循环诊断按实际模块帧栈中的规范名和分隔符逐段计量。模块根帧安装前检查 frame 限额，被拒绝的准备帧立即 abort；失败展开不重复收取已经完成的工作，展开清理帧完成前不得提前释放仍需读取的 CodeUnit，失败子模块的父包句柄不进入其销毁所有权。宿主直接销毁与增量销毁都消费模块的 retired 程序清单，不能遗留 Loading、ProgramId 或常量。

每个活跃函数帧的逻辑字节为固定 64，加实际寄存器、内部迭代器、Cell Handle 和异常槽容量。调用者帧链式保存，根帧单独保存；所有挂起帧、返回清理帧和 pending continuation 都进入 Trace/销毁。执行器长期持有的调用轨迹容量收据归执行会话账户；函数帧、模块和其他因果操作仍按 caller/home/target 路由收费，不能让 sibling 调用绕过定义 Home 配额。

### 临时容器与创建批次

`MeteredVec<T>` 的逻辑字节为 `size_of::<T>() * actual_capacity`。预留先按请求增加收据，再按实际新增容量补账；失败按统一协议回滚。

原生 Job 以 `CreatedObjects` 表示创建结果。VM 的每个 `CreatedBatch` 按以下公式入账：

```text
64 + size_of::<Handle>() * actual_handle_capacity
```

接管时 Job 的 Vec 原样成为 VM 持久存储，不执行额外整批复制。`owned.push` 使用相同增长规则。接管失败释放本批全部新 Handle 和收据；空批次先释放自身收据，再链接上一批。receipt Vec 的自身容量收据保留到最终销毁。

## 任意精度整数

### 表示与十进制解析

大整数采用小端 `u32` 二进制 limb，每个堆对象的逻辑字节为：

```text
64 + 4 * limb_capacity
```

`DecimalParseJob` 当前接受可选 ASCII 符号、ASCII 数字和两端 ASCII 空白。成本为：

- 入口 1；
- 每个实际消费输入字节 1；
- 每次 limb 乘加 1；
- 零长度完成检查不额外收费。

容量在入口按输入长度预留，但这只预留内存，不预付解析工作。每步最多消费一个输入字节或处理一个 limb。解析错误、预算耗尽和 abort 释放临时对象的 live 账，累计分配保留。

供宿主观察的十六进制调试渲染不是脚本原语，不纳入脚本配额，也不得替代脚本十进制渲染。

### 加减、比较与一元负号

加减指令先收指令基础 1，Job 入口 1。同号相加每个 limb 计 1；异号时每个比较 limb 和相减 limb 各计 1；每个实际去除的前导零 limb 另计 1。减法复用同一 Job，以有效右操作数符号选择相加或绝对值相减。

整数比较按符号和最高有效 limb 开始，每个实际检查的 limb 对计 1。符号不同或两边都是零时无需扫描；负数大小关系反转。

一元负号逐 limb 复制，每个 limb 计 1，只改变非零结果符号。所有结果完成后按当前路由检查精确位宽。

### 乘法

乘法采用逐 limb 学校算法。设两个非零输入宽度为 `L`、`R`，结果预分配宽度为 `W = L + R`：

- 结果清零每 limb 计 1；
- 每次内层乘加计 1；
- 每行写最高进位计 1；
- 每实际去除一个前导零 limb 计 1。

总 Job work 为：

```text
1 + W + L * R + L + Z
```

其中 `Z` 是实际去除的 limb 数。零结果跳过初始化和乘加。入口可用 `left_bits + right_bits - 1` 做保守超限预检，但不能预付后续 work。

### 整除与取模

整除与取模共用二进制长除法 Job：

- 商缓冲清零每 limb 计 1；
- 每个实际读取的被除数位计 1；
- 余数左移每个实际处理 limb 计 1，空余数的一次插入也计 1；
- 每次比较 limb、相减 limb、写入 1 商位和去除前导零各计 1。

符号不同且余数非零时，逐 limb执行商加一和 `|divisor| - remainder` 修正，使商向下取整、余数符号随除数。最后只保留请求结果并释放另一个，两者都检查精确位宽。

### 非负整数幂

从指数最高有效位到最低位扫描，每 bit 计 1；每位调用平方乘法，该位为 1 时再调用底数乘法。子乘法拥有自己的入口和逐 limb 成本，中间结果替换时立即释放，abort 清理当前结果和子乘法。

幂入口不把指数转换为宿主整数。`0`、`1`、`-1` 或指数为 0 使用常数空间快速路径；其他底数可按 `(base_bits - 1) * exponent + 1` 的数学下界拒绝必然超限，但不能把下界当作精确位宽。

## 十进制与浮点渲染

### 整数十进制渲染

`DecimalRenderJob` 先逐 limb 复制输入，再以 `1_000_000_000` 为数字块基数，从最高二进制 limb 开始反复除法：

- 入口 1；
- 复制每个源 limb 1；
- 每次实际处理一个除法 limb 1；
- 每个实际生成的十进制数字块 1。

设源 limb 数为 `L`、实际除法 limb 数为 `D`、数字块数为 `C`，渲染 work 为：

```text
1 + L + D + C
```

零直接生成一个零数字块，不执行复制或除法。数字块缓冲逻辑字节为 `32 + 4 * chunk_capacity`，预留容量为 `max(1, 2 * L)`，实际账取 Rust 报告容量。工作大整数按普通 BigInt 公式计费，并在渲染完成时释放。

### binary64 解析与渲染

Float 以 64 位位型存入立即 Value，不分配堆对象，但 `size_of::<Value>()` 的变化进入 CodeUnit 和寄存器容量账。

`FloatParseJob`：

- 入口 1；
- 每个实际读取字节 1；
- 十进制 significand 的每个乘加 limb 1；
- `10^scale`、有理数对齐、规范化、带余数除法、余数翻倍比较和最终加一复用对应 BigInt/Compare Job 成本。

`FloatFromIntegerJob` 入口 1，舍入时每个实际检查的 sticky limb 计 1。`FloatToIntegerJob` 入口 1，mantissa 的逐 limb 移位复用 ShiftJob。

`FloatRenderJob` 入口 1。初始 r/s、中点距离、十进制归一化、每个 digit 的商余、边界比较和进位传播使用可续跑 BigInt Job；每个普通 digit、最终进位 digit、已有 digit 的进位修正和实际输出文本字节各计 1。两个文本缓冲分别按 `32 + actual_byte_capacity` 计入 scratch。

混合数值运算的 NumericJob 入口 1，整数到浮点转换另计。常数时间 binary64 运算不隐藏额外循环；整数指数幂每个实际处理 bit 计 1，固定对数与指数级数每项各计 1，取模每次指数对齐和精确相减计 1，混合比较每个实际检查的整数 limb 计 1。

`int`、`float`、`bool` 使用普通 NATIVE_CALL 入口和参数绑定成本。`int(int)` 逐 limb 复制，避免共享 Handle 被重复登记。

## 字符串与文本

字符串对象使用自管 UTF-8 缓冲和码点数元数据，逻辑字节为：

```text
64 + utf8_byte_capacity
```

自有定长解码器一次读取一个 Unicode 标量，最多 4 字节，不读取宿主 Unicode 表，也不做隐式规范化。标识符使用随构件固定的 Unicode 16.0.0 XID 范围表；范围查询有固定上界，不按宿主当前版本重新分类。

- 字面量构造入口计 compile work 1，定界符内每个实际读取源字节计 1，包括转义数字和续行；词法扫描成本独立计算。三引号中的 CR/CRLF 归一化为 LF，续行不产生结果码点；每个实际产生的码点检查文本上限，非法标量不写入结果，失败时释放整个字面量分配。
- 拼接收指令基础 1 和原生入口 1，每个实际写入结果的码点计 1。入口可按元数据预检结果大小，但不预付复制 work。
- 字符串比较每个实际比较的码点对计 1，按 Unicode 标量值排序。
- `LEN` 对 string/list/tuple/dict 读取已保存长度，收指令基础 1 和原生入口 1；结果 BigInt 分配与位宽检查另计。
- UTF-8 编解码和输出按实际处理字节计 work，同时按起始字节增量维护码点数并检查文本上限。

`str` 与 `repr` 写入 TextRenderSink 而不是 stdout。结果 String 按实际容量增长，每写入一个字节计 work 1并检查文本上限，但不增加 output octets；只有后续 print 该结果才产生 stdout 费用。

### 基础 f-string

f-string 使用独立结构扫描器区分外层文本、插值、普通嵌套字符串和嵌套 f-string，前缀、花括号、转义、表达式和嵌套内容按实际源字节计入 compile work。每个文本/表达式片段和重新进入 parser 的表达式节点按普通 AST 规则计费；嵌套深度受 `max_syntax_nesting` 约束。

文本片段复用普通字面量转义与 String 构造；片段连接复用字符串 `Add`。默认插值与 `!s` 复用 `str`，`!r` 复用 `repr`，`!a` 使用同一 PrintJob 的 ASCII 模式。调试形式先拼接原始源码文本，再对目标求值一次；无显式转换时使用 repr，显式 `!s`/`!r`/`!a` 覆盖该默认值。比较运算符和调用参数中的等号不进入调试分派。

ASCII 模式递归进入容器和字段名，按码点生成 `\\xHH`、`\\uHHHH`、`\\UHHHHHHHH` 小写十六进制转义。每个实际输出字节计 work 1，并使用普通 String 容量收据；转义后的完整长度受文本上限约束。转义游标保存源位置、码点和输出位置，拒绝后续跑不会丢失或重复字节。

### 运行时格式说明符与字符串格式

插值只在最外层把冒号识别为 spec 边界；字典、切片、字符串和嵌套 f-string 中的冒号保持原义。spec 文本和调试源码按原始码点构造，不经过字面量转义。动态 spec 的嵌套表达式复用普通 parser 和 f-string 片段树。

运行顺序固定为目标求值一次、动态 spec 从左到右求值一次、显式转换、格式化。默认插值在 spec 存在时保留原始值直到 Format，从而保留类型错误；空调用结果或空 spec 使用普通 str。调试形式无 spec 时默认 repr，带 spec 时默认 str，显式转换始终覆盖默认值。

静态和动态 spec 共用增量 SpecParser，不提前到编译期报错。每个实际读取的 UTF-8 字节计 work 1；fill/align 双码点识别最多处理两个码点。宽度和精度逐位构造，每次写入前检查当前文本上限，超位宽或溢出使用资源错误，不使用宿主整数。

字符串格式支持任意 Unicode 标量 fill、`<`/`>`/`^`、宽度和码点精度。输出通过 TextRenderSink 逐码点写入，每个 UTF-8 字节计 work 1并按实际容量增长；不预付整段 bound。中间转换文本与格式化结果同时受 live 账约束。FormatJob 保存 spec 解析位置、内容游标、码点精度和左右填充余量，支持拒绝后续跑、Trace、abort 与增量销毁。

说明符语法错误和整数精度误用仍为 `conversion_error`，容器与 bool 不支持非空 spec。数值 presentation 必须与值类型匹配；整数可使用浮点 presentation，但不能使用字符串 presentation。

### 整数格式

IntegerFormatJob 支持 `b`、`c`、`d`、`o`、`x`、`X` 和默认十进制。十进制复用 DecimalRenderJob；二/八/十六进制按 BigInt limb 直接取位组，不把值截断为宿主整数。每个数字、分组符、符号、前缀和填充码点按实际输出计费，DecimalText 在 digits 完成后立即释放。

十进制分组每 3 位；`_` 的二/八/十六进制分组每 4 位。非十进制逗号分组、整数 `z`、整数精度以及 `c` 的符号/备用形式/分组均为 `conversion_error`。`c` 只接受有效 Unicode 标量，包括 NUL；负数、孤立代理和越界值被拒绝，不使用参考实现的代理内部表示。

数值默认右对齐。零标志在未显式提供 fill 时把 fill 设为 `0`，无显式对齐时使用 `=`，填充位于符号和前缀之后；显式 fill 优先于零标志。普通左右/居中填充、数值 padding、分组游标和 Unicode 码点位置均保存在 Job 中，支持拒绝后续跑、Trace、abort 和逐片销毁。

### 浮点格式

FloatFormatJob 入口计 work 1，支持默认 shortest、`e/E`、`f/F`、`g/G` 和 `%`。默认 shortest 复用 FloatRenderJob；科学计数和 general 先用最短浮点文本或整数十进制文本确定十进制指数，再进行精确缩放。fixed、scientific、general 和 percent 共用 ScaledDecimalJob，不调用宿主格式函数，也不把任意精度整数 narrowing 为 binary64。浮点 `%` 先按 binary64 对输入乘 100，包括由此产生的无穷；整数 `%` 则直接按原整数值精确缩放。

ScaledDecimalJob 入口计 work 1。binary64 的 mantissa 与二进制指数、任意精度整数的绝对值分别精确转为 BigInt 分子/分母；十进制幂按实际乘 5 的次数逐步构造，二进制对齐复用 ShiftJob，商余复用 DivModJob。余数翻倍和分母比较复用 Shift/Compare Job，严格大于、小于及相等时的末位奇偶共同实现 round-to-nearest/ties-to-even；需要进位时复用 BigIntAddJob。

科学计数和 general 在首次缩放后若数字多于有效位数，再以负 scale 二次舍入；只有二次结果溢出到更高十进制数量级时提升指数。前导 9 且二次结果为 10 的幂也按溢出处理。`#` 保留小数点和 general 尾随零，否则 general 在实际生成内容后移除尾随零；`z` 把输入负零或舍入后为零的负值归一为无符号零。浮点逗号分组每 3 位，下划线分组为 `conversion_error`。指数至少两位，非有限值使用固定的 `inf/nan` 或大写形式。

DecimalText、最短文本、舍入 BigInt、内容缓冲和结果 String 同时计入各自实际 live 账；内容每生成一个字节计 work 1，写入 TextRenderSink 时每字节再计 1，填充和符号同样按实际输出计费。任务保存缩放、二次舍入、数字游标、指数、分组与 padding 状态；子任务创建只在可重入准备阶段发生，任何状态变更前先完成对应 work 收费。正常完成、abort、任意前缀销毁和反复拒绝恢复均不得重复输出、遗失进位或遗留临时对象。

### 字符串方法

`strip/lstrip/rstrip`、`split/splitlines`、`join`、`find`、`replace`、`partition/rpartition` 是封闭的位置参数方法。属性绑定和调用复用普通 Function、Cell 与 CALL，不增加独立的方法值或 receiver 通道。每个方法任务收入口 1；所有结果字符串、结果容器和查找整数统一进入创建批次、Trace、增量 GC 与 abort。

- 共用子串搜索按码点执行朴素比较，每个实际比较的码点对计 1。任务接受已知的码点/UTF-8 字节双游标，连续拆分和替换不从开头重复 seek；只有 `find` 的规范化起点需要逐码点定位并各计 1。正向搜索可直接返回首个命中，也可保留最后命中供 `rpartition` 使用，不引入另一套反向 UTF-8 扫描。字符串切片按精确字节容量分配，每写入一个码点计 1。
- `strip` 每检查一个源码码点计 1；自定义 `chars` 时，每个实际检查的候选码点另计 1。空白使用固定码点集合，不读取宿主 Unicode 表。扫描后复用字符串切片任务复制保留区间。
- `split` 使用独立 list 和逐字段字符串。显式分隔符复用子串搜索；空白模式每检查一个源码码点计 1；`splitlines` 每个源码码点计 1，CR 后的换行前瞻另计 1。结果 list 的每次增长复用 ListAppendJob，字段复制复用字符串切片任务，因而扩容、结构上限、部分结果和 abort 不另设账外路径。
- `join` 先逐项验证并计算精确结果大小，每个实际读取的项计 1；全部验证通过后一次分配结果，分隔符和每项每复制一个码点计 1。字符串输入直接按单码点项读取，list/tuple/dict 保持各自迭代顺序。
- `find` 在入口规范化边界。空子串按原始起点和规范化区间返回位置，越界正起点仍返回 -1；非空子串复用子串搜索。结果 BigInt 的 Handle、limb 容量和位宽检查按普通分配入账。
- `split` 的 `maxsplit` 和 `replace` 的 `count` 都保留任意精度；负值表示不限，大的非负计数不截断为宿主整数。非空 `old` 复用子串搜索；空 `old` 在字符之间和两端插入。源文本和替换文本每实际写入结果一个 UTF-8 字节计 1，结果按实际容量增长并增量检查文本上限，不预先扣除整段构造工作。
- `partition/rpartition` 预分配三元 tuple，复用子串搜索定位首个或最后命中；三个结果字符串分别复用切片任务，每个实际写入 tuple 的元素计 1。未命中也创建完整的三字符串结果，不返回原字符串别名。

## 序列、dict 与深语义

### list / tuple

序列对象逻辑字节为：

```text
64 + size_of::<Value>() * actual_element_capacity
```

元素是浅拷贝；释放序列本身不递归释放元素。

- `BUILD_SEQUENCE` 收指令基础 1 和 SequenceJob 入口 1，每实际写入一个元素计 1。
- list/tuple 构造逐元素浅拷贝；dict 输入按插入顺序读取键；字符串输入每码点创建一个单字符 String，新建 Handle 和缓冲收据在调用完成时移交 VM。
- 拼接先检查元素总数；重复使用任意精度计数与 `max_sequence_length / source_length` 比较，不把巨大计数转成宿主整数。此后每写一个元素或码点计 1。
- `range` 按步长方向以 BigInt 减法求非负距离；负步长经 `BigIntNegateJob` 取绝对值，再用保留余数的 `BigIntDivModJob` 求商。空区间长度为零，非空区间长度为 `quotient + bool(remainder)`。只有精确长度通过序列上限和宿主索引域检查后才预分配 list 与整数 Handle 批次，不把 start/stop/step 或巨大长度静默截断为宿主整数。首元素写入计 1；后续元素复用 BigIntAddJob，另按每次列表写入计 1。默认整数、距离、商余、未完成列表及已生成整数都进入 Trace/abort，拒绝后不重复已退休工作。
- 下标只接受严格整数，序列读取和列表写入为常数时间；字符串读取按实际越过/写出的码点计 1。
- 切片边界在入口规范化，结果先检查结构上限；序列逐元素浅拷贝，字符串用显式码点/UTF-8 游标逐步 seek 和写入。
- list/tuple 方法只接受位置参数；属性绑定和调用复用普通 Function、Cell 与 CALL。`list.append` 复用 ListAppendJob 的扩容和原子提交成本。
- `list.pop` 收入口 1。末尾删除最后一次提交计 1；其他位置先按 `len - 1` 容量准备替代缓冲，每复制一个保留元素计 1，最后以 O(1) 交换收据和缓冲并计 1。abort 释放替代缓冲，原列表保持完整；提交后的拒绝也只能留下完整新列表。
- `count/index` 收入口 1，`index` 在入口按切片规则规范化 start/stop。每个候选复用 DeepCompareJob，完成时创建并检查返回 BigInt；`index` 未命中报 `value_error`，不分配结果。

### dict 与哈希

dict 保存插入顺序 entry 数组和开放寻址表，逻辑字节为：

```text
64
+ size_of::<DictEntry>() * actual_entry_capacity
+ size_of::<Option<usize>>() * (active_table_capacity + migration_table_capacity)
```

扩容期双表同时入账。

哈希没有随机种子。字符串使用带独立域前缀的 FNV-1a，逐 UTF-8 字节处理。数值统一使用模 `P = 2^61 - 1` 的表示：整数按小端 limb 累加，有限浮点用 mantissa/exponent 的同一剩余类，正负零为 0，无穷使用固定常数。数值相等的 int/float 键具有相同哈希，bool 与整数使用不同域。

每次 dict 访问收入口 1，键哈希另收准备 1：

- 整数每实际处理一个 limb、字符串每个字节各计 1；
- 每次真实表探针计 1；
- 不同候选键比较复用 CompareJob，同 Value 快路径比较计 1；
- 每个新 entry 写入计 1；
- `BUILD_DICT` 另收指令基础与构造入口 1，每个表槽初始化计 1。

表容量为 2 的幂，负载超过 3/4 时扩容两倍。新表先进入同一 receipt，再逐槽初始化；每个迁移 entry 计 1，每次迁移探针另计 1。完成后回退旧表容量，abort 只移除未完成新表。

`dict.keys/values/items` 收入口 1并预分配独立 list。keys/values 每个实际读取并写入的 entry 计 1；items 每个 entry 另创建一个二元 tuple，entry 处理计 1，tuple 与结果 list 的 Handle 和缓冲统一进入创建批次。所有快照只浅共享元素，item tuple 检查序列上限；完成、失败和 abort 都按同一所有权路径处理。

`dict.get/pop` 复用 DictAccessJob 的哈希、比较和探针成本。get 未命中返回 default 或 None；pop 未命中返回已提供的 default，否则报 `key_error`。pop 命中后按 `len - 1` 个 entry 和原 table 容量准备替代结构：每个 table 槽初始化计 1，每个保留 entry 复制计 1，每次新表探针计 1，最后交换 entries/table 与收据并计 1。准备期间原 dict 不变，abort 释放替代结构；缺失路径不创建替代结构。

### 深比较、成员判断与渲染

容器深比较每个实际访问节点计 1，每个实际检查的活跃容器对计 1；标量叶值复用普通比较成本。dict 与插入顺序无关，通过同一哈希查找匹配键，再深比较 value。

比较栈按 64 个 DeepTask 一块增长，逻辑 scratch 为实际新增容量乘 `size_of::<DeepTask>()`。活跃对象对、dict 游标和标量子 Job 全部进入 Trace，完成、失败和 abort 释放。

`CONTAINS` 收指令基础 1 和入口 1。list/tuple 逐候选深比较；dict 复用键哈希与探针；字符串按码点进行朴素子串比较，每个实际候选码点检查计 1。`not in` 只反转最终结果。

容器和 record 渲染使用固定 64 帧显式栈。每个容器访问节点计 1；标点、引号、字段名和转义逐字节收费。只有当前祖先链上的重复对象按循环处理，兄弟元素或 print 参数之间的无环共享仍逐位置展开并据实计费，不维护整次渲染的已访问对象集合。循环值和深度降级仍计费，但不使用宿主递归。序列渲染栈预留逻辑字节为 `64 * size_of::<SequenceFrame>()`。

## 迭代、解构与推导式

`ITER_RESET`、`ITER_NEXT`、`ITER_DROP` 各收指令基础 1。迭代器是 VM 内部槽，不为无循环程序创建或初始化。

- list/tuple 保持活视图，每个实际读取元素计 1；
- dict 开始时逐键复制快照，每复制或读取一个键各计 1；
- str 每读取一个码点计 1，并分配一个单字符 String。

固定长度解构复用 next 的 Value/Vacuum 边界，目标槽按实际数量进入 CodeUnit 操作数表和活性分析，不使用异常表示正常结束。

`LIST_APPEND` 收指令基础 1 和入口 1，每实际复制一个扩容前既有元素计 1，写入新元素计 1。扩容先按新缓冲实际容量计入 scratch，逐元素浅拷贝；最后写入时才把新缓冲并入原序列 receipt 并释放旧容量 live 账。abort 保留原列表并释放未完成新缓冲。

dict 推导式复用 DictAccessJob 的哈希、探针、扩容和写入成本。推导式局部名字使用普通临时寄存器，生命周期由活性分析决定，不进入永久变量表。

## 函数、闭包与契约

### 函数对象与调用

函数对象逻辑字节为：

```text
64
+ size_of::<Value>() * actual_default_capacity
+ size_of::<Handle>() * actual_capture_capacity
+ size_of::<Option<Contract>>() * actual_parameter_contract_capacity
```

`MAKE_FUNCTION` 收指令基础 1 和入口 1，每保存一个默认值、捕获 Handle 或契约槽各计 1。默认值在定义环境从左到右求值一次并浅保存。

`CALL` 收指令基础 1 和 FunctionCallJob 入口 1：

- 参数绑定槽初始化每槽 1；
- 每个实际检查的关键字候选名及其实际比较字节计 1；
- 每个实参绑定、默认值检查/填充和参数写入新帧计 1；
- 新帧每个寄存器、内部迭代器、Cell 和异常槽初始化各计 1；
- 临时位置 list、关键字 dict 和 kwargs dict 按普通容器成本计量；
- `*iterable` 复用 NextJob，直接位置实参复用 ListAppendJob，关键字与 `**dict` 复用 DictAccessJob；
- `*args` 结果 tuple 按实际剩余位置数分配，每复制一个元素计 1。

`max_frames` 在安装新帧前检查。CALL 只有在被调用者返回并完成 continuation 后才退休。

`RETURN` 收指令基础 1；返回清理每个实际迭代器槽、寄存器槽和帧 receipt 各计 1。清理期间调用者已恢复，被调用者 Frame 由 pending Job 持有，死亡寄存器不再作为 GC root。

### Cell

Cell 对象固定逻辑字节为 64；帧另按实际 Cell Handle 容量入账。每次调用每创建一个局部 Cell、保存一个继承捕获 Handle、写入一个参数 Cell 各计 1。局部 Cell 是否存活由闭包对象图决定，不随死亡帧强制释放。

### Schema、Record 与契约检查

Schema 和 Record 的逻辑字节分别为：

```text
64 + size_of::<SchemaField>() * actual_field_capacity
64 + size_of::<Value>() * actual_field_capacity
```

字段名是独立 String Handle，不在 schema 内重复保存文本字节。

`MAKE_SCHEMA` 收指令基础 1 和入口 1，每保存一个字段名/契约对计 1。Schema 调用复用普通 CALL 的参数展开和绑定成本，但不安装函数帧，也不消耗 `max_frames`。

ContractCheckJob 每检查一个值/契约节点计 1；字段名查找复用字符串比较成本。任务栈按 64 项增长并按实际容量计入 scratch，完成和 abort 释放。

`GET_ATTRIBUTE` 和 `SET_ATTRIBUTE` 各收指令基础 1，字段候选按长度检查或实际比较字节逐项计 1。`wrap` 逐项复用 DictAccessJob 和 ContractCheckJob；`unwrap` 分配 dict/哈希表，每初始化表槽和写入字段各计 1。

### 诊断标签

CompiledProgram 的诊断标签表按实际标签和字段文本字节计入持久产物，候选查找按实际项计 compile work。标签环境的名字查找、捕获、赋值和分支合流按实际名字计量；循环与分支不新增运行期指令。

动态 DiagnosticData 复用 PrintJob/TextRenderSink，形状、字段名和类型按节点及文本字节收费，复制到自有文本时每字节另计 1。静态错误继续使用 `&'static str`，不分配诊断对象。

## 异常展开与异常 record

异常 handler、异常作用域和源码行号按实际容量及元素大小入账，每个生成项计 compile work 1。逻辑帧的异常槽按 `size_of::<Option<Error>>() * actual_capacity` 入账，每初始化一槽计 1。诊断栈视图按实际 TraceFrame 容量计入 VM scratch，扩容量在帧变更前收费。

`RAISE` 收指令基础 1：

- 带消息时 RaiseJob 入口另计 1，每实际复制一个 UTF-8 字节计 1；
- 裸 raise 入口另计 1，每实际检查一个词法异常槽计 1；
- 错误首次出现时逐帧捕获，每帧计 1。

展开器每实际扫描一个静态处理项计 1。无匹配函数帧复用 FrameReturnJob 的丢弃路径，每个迭代器槽、寄存器槽和帧 receipt 沿用返回清理成本。`UNWIND`、`ENTER_FINALLY`、`FINISH_FINALLY` 各收指令基础 1。

ExceptionRecordJob 复用普通 Schema、Record、String、List 和 BigInt 分配。固定字段名、kind、消息和函数名按实际 UTF-8 字节计 work；每保存一个 schema 字段、帧字段、帧列表元素或异常字段计 1。跨 VM 重建父层安全栈和诊断按实际帧与文本计费。

## 输出、嵌套 VM 与输入

### stdout 与 print

虚拟 stdout 按固定 64 字节块保存已提交副作用，其累计字节由 `max_output_octets` 约束，不计作可回收脚本 live heap。

每个输出字节在写入前沿 AccountRoute 原子提交 work 1和 output 1。被拒绝的字节不收费、不写入；已提交前缀和费用保留。

独立 DecimalPrintJob 的总 work 为：

```text
1 + L + D + C + B
```

其中 `B` 是包含符号与换行的实际输出字节数；VM 指令分发和初始化另计。浮点渲染入口可兼作打印原生入口，不重复收费。

通用 print 先增量收集并校验参数。参数列表、迭代快照和展开产生的字符串按普通对象成本入账；渲染、分隔符和结束符逐字节输出。

未配置 output writer 时沿用上述直接输出路径。配置后，print 先把完整文本写入独立 String：每个文本字节按普通渲染缓冲规则计 work 1并持实际容量收据，随后提交 stdout 时每个字节再计 work 1和 output 1。文本在所有 stdout 字节提交后作为唯一位置实参调用 writer；函数准备、参数容器、帧、指令、异常和返回沿用普通调用公式，返回值被忽略。writer 保留文本时沿用普通对象图和 GC 规则，不在返回时强制释放仍可达对象。

VM 构造检查 output writer 入口计 work 1；诊断名 `output_writer` 按实际字符串分配和 13 个 UTF-8 字节入账，函数复用授予成本。每层嵌套 writer 调用按 `size_of::<OutputWriterState>()` 持有 VM scratch，保存文本、原 print continuation、调用深度、函数调用和链式前驱；正常返回、异常越过边界和 abort 都释放该层收据。

宿主读取、复制 stdout 和十六进制调试结果不是脚本原语；WASM 的固定观察缓冲也不是语言输出上限。

### VM 句柄与嵌套执行

VM 对象保存独立源码缓冲，基础逻辑字节为：

```text
64 + source_utf8_byte_capacity
```

构造时按码点复制源码。VM 句柄身份比较、恒真 truthiness 和固定 `<VM>` 渲染为常数时间。

`NATIVE_CALL` 收指令基础 1，NativeCallJob 入口另计 1，每个实际绑定参数计 1。原生方法不再使用独立指令：属性读取返回带原生实现 ID 的普通函数，receiver 存入一个普通 Cell 并进入 captures；直接调用与保存后调用都复用 GET_ATTRIBUTE 和 CALL。绑定分配一个 Cell 和一个捕获容量为 1 的函数对象，两者都进入显式所有权批次。绑定函数的参数适配按每个位置实参、关键字项和实际检查的候选名各计 1，随后沿用同一 NativeCallJob 成本。VM 构造每个实际复制到源码缓冲的码点计 1。

嵌套编译的局部 compile work 与父 runtime work 同时增加；持久产物从分配起归子 AccountRoute。当前编译器内部按实际单位收费并可中止，但完整编译过程不是外部可恢复 continuation，不能宣称为单个 O(1) 调度片。

`vm.run()` 每个外部 step 推进一个子 VM slice。StdoutReader 每步反转一个固定 64 字节输出块，准备每块计父 work 1；每向结果 String 写入一个 UTF-8 字节计父 work 1，并按新码点检查父文本上限。子 print 已计 output，返回字符串本身不再次产生 stdout。

`vm.stdout()` 使用相同的输出块反转和逐字节复制成本，但只沿调用方 AccountRoute 收费；目标 VM 不执行，也不增加其 work。`buffer_output=false` 时输出写入仍按原公式计 work 和 output octets，只是不保留输出块，因此 run/exec/stdout 的结果为空串。

`vm.exec()` 使用同一嵌套执行成本，另有以下投递费用：

- 源码临时副本每个码点计调用方 work 1，编译结束后释放临时容量；
- 外部模块读取名的预声明使用普通 compile work；新程序常量与 CodeUnit 从分配起归目标 AccountRoute，运行编译 work 不计入目标；
- 模块准备每次新旧名字比较及每个实际保存名字各计目标 work 1，绑定槽、名字槽和 UTF-8 容量按实际值入账；
- 投递后的根帧复用普通初始化成本，空 `owned` 预分配在提交前释放；命名环境提交每个当前变量计目标 work 1；
- 当前 CompiledProgram 以单前驱历史保留旧程序的 ProgramId，历史槽按 `size_of::<ProgramId>() * actual_capacity` 持收据；旧程序继续由 ProgramStore 统一持有，旧常量和 CodeUnit 本身沿用各自原有成本，不重复分配。
- 跨 home 的 LoadGlobal/StoreGlobal 先按名字扫描当前 root 候选，必要时扫描持久尾槽，每个实际比较计目标 work 1；当前 home 仍使用原寄存器直读，不增加成本。
- 当前程序常量游标由 ProgramStore 迭代覆盖整条历史，每个历史程序在增量销毁中是独立队列单元；执行按帧的 CodeIdentity 精确借出代码，Trace 和直接销毁使用迭代，不随投递次数产生宿主递归。

返回新增 stdout 时，旧前缀每跳过一个完整或部分输出块计父 work 1；只有新增字节复制到结果 String。模块绑定作为独立 GC 游标项逐条计量。

显式 dispose 保留固定 64 字节 tombstone，累计分配和 output 不退款。子执行器先于子程序销毁，嵌套 VM 复用同一增量路径。exec 保留原 Home 固定对象，新执行器准备的临时 Home 在提交时释放；旧 ModuleEnvironment 的收据逐张释放，不重复计入新环境。

### addon 与跨 Home 调用

`VM(addons=...)` 每个表项计调用方 work 1 进行名称和值检查。每个授予包装按默认值、捕获 cell、参数契约各计 work 1，返回契约再计 1；函数对象、参数存储和 addon 表容量沿用普通分配与实际容量收据。首次授予定义 Home 的函数时，以当前 root 和既有绑定准备命名环境，名字比较及保存成本复用 ModuleEnvironment 的公式；重复授予不重建该环境。

`from __addon__ import` 除普通指令入口 work 1 外，每个实际检查的授予名计目标 work 1；缺失导出生成 `import_error`。别名只改变本地绑定和外来诊断显示名，不复制定义环境。函数参数或返回值跨 Home 时按上述包装规则复制元数据，保留原 Home 和捕获 cell，包装及表项归接收方所有并由其增量销毁路径释放。

压入外来帧时，以 caller、定义 home 及全部祖先的去重 AccountRoute 计量和检查限额；弹帧、异常展开和销毁恢复相应 caller 现场。跨 home 全局访问按名字查询定义 ModuleEnvironment，每个实际比较计目标 work 1。外来诊断帧显示授予名或匿名并隐藏定义行号，捕获仍按每帧 work 1 计量。代码按 ProgramId 在 ProgramStore 与当前 ProgramContext 中解析，不把定义方程序复制进调用方 exec 历史。

### 输入

宿主 trusted 预置 root 输入不直接产生脚本 work；脚本输入结果和 `feed_input` 按实际字节增量构造并计 work。

每个输入行有独立缓冲区收据，队列扩容另持收据。`feed_input` 的入口、复制、文本检查和存储分配同时约束 caller、target 及共同祖先。完整消费后释放行 live 字节；队列容量和未消费行由销毁/GC 释放。无输入的重复等待恢复不增加 work。

`run(inputs)` 每个候选元素先计调用方 work 1 进行类型检查。每个有效行复用 `feed_input` 的入口、逐字节复制、文本检查和实际容量成本；准备好的行与临时 Vec 先持独立收据。只有全部元素准备完成后才按实际新增队列容量收费并一次提交，失败只释放临时存储，不产生队列前缀。提交后的执行和输出沿用普通 `vm.run()` 公式。

## Engine 图工作、GC 与销毁

### 图遍历与 Engine work

`inspect_graph` 每实际访问一条 root/对象引用边计 Engine work 1，每实际出队并扫描一个对象计 1。重复边仍计访问，但不重复展开对象。

CollectionJob 的 root 值、常量槽、变量槽、活性临时槽、VM 索引槽、出队对象、序列元素、pending 引用和清扫槽均按实际扫描单位计 Engine work 1。所有收集费用不进入 VM AccountRoute。

### Engine scratch

主要临时容量公式为：

```text
pending/marked = heap_slot_count * size_of::<Handle>()
VM owner index = account_count * size_of::<Option<Handle>>()
seen bitmap = ceil(heap_slot_count / 64) * 8
DisposalQueue growth = size_of::<DisposalPart>() * actual_additional_capacity
```

预留先检查 scratch 上限再执行，实际 Vec 扩容失败统一降级为 ScratchLimitExceeded。位图和 owner 数组逐项初始化并计 work，不在 Job 构造器中免费清零。

EngineScratchReceipt 与实际预留容量绑定，drop 时归还。GraphReport、CollectionReport 和 DisposalReport 只统计实际工作与移除项。

### 增量清扫与销毁

每个未标记普通对象在一个清扫槽内按 receipt 释放。不可达 VM 的 DisposalJob 把对象、Home、program、execution、pending 资源包、模块收据、stdout 块、scratch receipt、输入和账户注销拆成独立单元，每处理一个单元计 Engine work 1。

正在运行的子 VM 先归还暂时移出的 program/execution。pending Job 的堆引用先进入销毁队列，abort 使用延迟释放 Meter；handle release 和 scratch receipt 不在原地递归展开。

预算在动作执行前检查，已完成释放保留，未完成动作在恢复时继续。旧分配清单可以保留已回收代际 Handle，最终销毁通过存活检查跳过，不能重复释放。

## 工作区与 VFS

### 对象与路径成本

空工作区对象固定逻辑字节为 64。文件堆分配按以下方式增加同一 VFS receipt：

```text
size_of::<WorkspaceFile>() * actual_file_capacity
+ actual_path_byte_capacity
+ actual_text_byte_capacity
```

工作区存储配额独立按每文件 `64 + normalized_path_utf8_octets + text_utf8_octets` 计算，不能与堆容量口径合并。

路径规范化入口计 1，每个实际读取源路径 UTF-8 字节计 1。输出路径和分量栈按实际容量持有 scratch。候选文件/目录分类每个实际比较路径字节计 1，每个完成检查的候选项计 1。

读取正文沿当前 AccountRoute 分配普通 String 并逐字节复制，同时维护码点和文本上限，不写 stdout。

### 基本文件变更

写入和删除沿用指令、原生入口和实际参数绑定成本：

- 正文每实际复制一个 UTF-8 字节计 1；
- 写入或删除的实际提交各计 1；
- 候选命中和删除提交不在同一片合并收费。

写入准备收据覆盖 WorkspaceFile、正文实际容量和新文件表容量增量。提交时并入 VFS receipt，覆盖项旧结构、路径和正文容量同时从 live 账释放。失败或 abort 释放临时收据并收缩未提交表容量。

删除使用常数时间 `swap_remove`，按旧文件实际容量回退 live 字节，文件表容量可保留。

### 目录与单文件移动/复制

`make_dir` 每个新增目录按实际复制路径字节计 1，加入准备批次再计 1，最终提交计 1。准备收据覆盖批次、目录 Vec、每条路径和新增批次槽容量。

`list_dir`：

- 候选名称和前缀按实际字节及候选项计量；
- 唯一项加入发现缓冲计 1，缓冲按 `size_of::<DirectoryEntry>() * actual_capacity` 入账；
- 每个结果名称逐字节复制，写入列表元素计 1；
- 插入排序每对候选先计 1，再按实际比较字节计 1；
- 结果列表、名称 Handle 和创建 Handle Vec 的实际容量均入账。

`rename_file` 不复制正文，提交计 1并常数时间替换路径。`copy_file` 每复制一个正文字节计 1，准备独立文件和文件槽，提交计 1。

### 递归目录操作

计划阶段逐文件和显式目录扫描，每个路径比较字节和完成候选项计 1；目录计划数组按实际容量持有 scratch，初始化每项计 1。

构造阶段准备完整的新文件表和目录批次表：

- 表和每批目录 Vec 按最终长度预留，实际容量进入 PreparedWorkspaceTree 收据；
- 每条新路径和正文逐字节复制并计 1；
- 每个结果文件、目录或非空批次加入准备表再计 1；
- 未涉及项也复制到新结果表，因此成本覆盖整个最终工作区。

最终提交计 1，以常数时间交换文件表和目录批次表。旧表被替换部分沿原 AccountRoute 释放 live 字节，准备表不二次收费；失败或 abort 释放计划与准备表。

### 宿主预置与入口文件

宿主预置按请求顺序复用普通 WorkspaceMutationJob，不建立宿主专用路径规则。路径和正文先分配普通 String 并逐字节计 work，再支付规范化、候选扫描、正文复制和提交成本。预置 work 进入 root 运行账户，root 编译仍独立。

入口文件复用 WorkspaceQueryJob 的规范化、分类和逐字节读取成本。文件错误发生在编译前，入口语法错误仍属于编译期错误。

WASM 请求使用长度前缀 UTF-8 文本、程序种类和文件数，完整检查边界，输入/输出缓冲按需增长。文件数必须受实际请求大小约束，不能仅凭声明数量进行巨大分配。

### 分离 VFS 与移交

`VFS()` 收原生入口 1，分配 64 字节 Detached VFS。VFS 文件方法与对应文件内建使用相同入口、绑定和 Workspace Job 成本。

`VM(..., fs=...)` 创建完成时，每个既有文件计调用方 work 1，用于检查目标文件大小限制；文件数和总存储使用已保存元数据。随后常数时间移动文件表、目录表和存储量，不复制路径或正文。

移入创建一个新的 Attached 对象，旧 Handle 成为 64 字节 Consumed tombstone。账本按路由并集计算净 live/object 变化，累计分配只计新对象实际 64 字节。所有账户先检查净投影再统一提交，失败不改变旧对象。

`take_fs` 收原生方法入口 1，不分配新 VFS 对象。收据路由从子账户迁回调用方，累计分配不变。调用方先为返回 Handle 预留一个 owned 槽，预留失败发生在状态改变之前。

## HostCall 与值编码

宿主 addon 沿用普通函数调用的参数收集和 caller/home 路由，不另设免费参数通道。HostRequest 编码按值节点、容器元素、字典项、文本块和整数 limb 计费；HostResponse 解码同样按节点、limb、哈希表初始化和字典写入计费。解码产生的新对象归当前调用方账户，失败时释放已创建对象。

等待宿主执行期间不推进 VM，也不增加 work。宿主回调自身的 CPU、内存、阻塞和外部副作用不由 VM 配额托管；ABI 请求/响应复制、验证和结果构造仍由 Sericite 计量。完成响应必须匹配当前调用 ID，错误 ID 不清除等待现场。

## 变更与验证

任何成本变化必须同时更新本文件和治理用例。每类可增长操作至少验证：

1. 小规模与大规模的成本按公开公式增长；
2. 配额为 `k-1` 时在执行相应单位前失败，为 `k` 时允许该单位；
3. 多账户路由要么全部提交，要么全部不提交；
4. 中途失败后已执行工作保留，未执行工作和未提交副作用不收费、不发生；
5. 同一输入和配置在支持的宿主上得到相同结果与 work；
6. pending continuation 在各安全点可被 GC 追踪，并能在失败、abort 和销毁后释放全部 live 临时对象。

## 调试元数据与暂停现场

CodeUnit 使用与指令对齐的语句入口 bitset。每 64 条指令使用一个 `u64` word，容量按 `size_of::<u64>()` 计入 CodeUnit 收据，每个实际初始化 word 计 1 compile work。只有编译器开始发射一条语句的首条指令时才设置对应 bit；空行、注释和不发射指令的 `pass` 不占语句入口。

暂停只保存当前断点位置，不移动 PC，不执行指令、异常展开或 finally，也不产生 work。恢复时一次性取回该位置，后续执行仍走统一 `step_resolved` 路径。执行器只在错误最终逃逸时保存目标终态诊断，已被脚本捕获的错误不写成终态错误。

## 安全快照

`SafeValueJob` 使用显式任务栈生成不含 Handle 的宿主中立 `SafeValue`。每个访问节点、整数字 limb、字符串字节、容器元素和显示渲染片分别计 work；深度超过 64 使用 `<max depth>`，节点超过 1000 使用 `<max nodes>`，循环或重复复合对象使用类型对应的占位符。记录字段按 schema 声明顺序复制，record 以 `<record>` 包装，函数、模块和 VM/VFS 句柄只保留显示文本。

脚本快照先把执行现场转为 `SnapshotInput`，再逐值生成 `Snapshot`。执行器被临时取出期间不改变 PC 或寄存器；快照输入和任务 continuation 进入 Trace，完成后不持有目标对象图。

将 `SafeValue` 物化为脚本 dict/list/record 时，每个节点、字符串字节、序列槽、dict 表槽和真实哈希探针另行计费。任一子值、表初始化或写入失败时，释放已创建的子值与容器。快照 work 字段直接来自目标账户，不使用旧 `instruction_count` 的混合口径。

## 单步执行

`step_instruction()` 从当前 continuation 继续驱动，直到 `instructions_retired` 恰好增加 1；等待、暂停、错误和终态只返回快照，不重复执行。恢复一条指令不重复收取其基础成本，长指令仍按原 continuation 的逐片规则计费。

`step()` 记录起始帧深度和是否已退休指令，在同一或更浅帧深度遇到显式语句入口时停止。函数内部语句和断点可以影响停止位置，但不会把函数内第一条语句错误地当成根语句结束。单步返回 Snapshot，而不是 stdout。

脚本 `snapshot()` 对尚未初始化的目标只创建执行器和 Home 配置，不推进 PC。Error、ResourceExhausted、Paused 和 Terminated 直接读取既有现场，不经过可运行入口。每次 snapshot 与后续 step 都恢复目标 execution、workspace 和状态，禁止因临时取出执行器而丢失现场。

## 断点管理

断点表位于引擎的 DebugRegistry，而不是目标 Home。每个位置按固定 32 字节加实际路径字节计入控制方 AllocationReceipt；重复添加不分配新收据，删除和销毁目标时释放对应收据。路径仍由 VFS 规范化 Job 处理，枚举按实际位置数收费，命中查询只读，不消耗目标 work。

`path=None` 只匹配当前主 ProgramId，exec 因而自然重绑定；显式路径必须等于目标程序的逻辑路径。只有显式语句入口、目标 VM 自己的非 foreign 代码和对应行号同时满足时才暂停。暂停不移动 PC、不触发异常展开或 finally，恢复只豁免下一次可命中入口，循环再次到达仍可暂停。Terminated 会清除暂停标记但不恢复执行。

## SCS1 宿主快照编码

SCS1 是独立于 SCV1 的版本化快照编码，覆盖状态、last/next line、locals、stdout、错误与帧、断点和 work。标量、任意精度整数、容器、record 包装、显示占位符与路径均按实际节点和字节编码；work 使用独立 `u64` 字段。宿主解码后重新创建普通 Python 值，不包含 VM Handle、ProgramId 或内部账户引用。修改宿主快照不会回写 VM。

## 观察事件与 VM 身份

每个 `SericiteEngine` 只有一个 root 和一套账户/观察序号空间。root 的 `vm_id` 为 0，后代直接使用单调递增且永不复用的 AccountId；`parent_id` 来自账户树，`child_count` 只增不减。另一个 root 必须属于另一个引擎。

`ObservationBuffer` 按运行时保存事实事件。root 创建事件在第一次视图读取时产生，嵌套创建事件在账户、程序、工作区和 addon 全部提交后产生；失败创建不产生事件。状态事件只在外部可观察状态真实变化后产生：断点恢复先提交 `paused → ready(resume)`，`exec` 先提交到新程序的可驱动状态，输入等待与恢复分别提交，普通完成使用 `return`，终态错误附带稳定 `error_kind`。只读快照不推进状态，也不产生事件。

每次 `print()` 的完整文本在 stdout 计量和可选缓冲提交后、writer 调用前产生一个 `vm.output`；长输出不按内部 chunk 截断，`buffer_output=False` 也保留事件文本，writer 失败不回滚事件。输出归属实际写入自身 stdout 的 VM，嵌套转发在各层分别产生事件。观察缓冲与分发不计入脚本执行账户。

SCE1 为每个事件分别编码并携带魔数，解码时逐事件校验，不把事件序号或 Handle 当作公开身份。

显式销毁先对非终态 VM 提交 `→ terminated(dispose)`，再按后代先于祖先产生 `vm.disposed`；已完成或已出错 VM 不增加虚假的状态迁移，销毁载荷统一为 `state="terminated"`。重复销毁不重复通知，构造尚未提交的 `allocated` 半成品只清理资源。通知应用前从宿主注册表注销 ID，因此收到通知时已不能再读取目标快照。

宿主按 `vm_id` 的只读快照复用目标 VM 的快照准备路径：首次只初始化执行器而不推进 PC，暂停、输入等待和错误现场保持原状，快照本身不产生状态事件。返回数据附带当前 `vm_id`、`parent_id`、`depth` 和 `child_count`，修改宿主副本不会回写 VM。

自动回收使用独立 collect 路径，不伪造 `dispose` 状态迁移，`vm.disposed(reason="gc")` 保留回收前状态。root 的 Python finalizer 只关闭核心会话并入队纯数据 tombstone，不执行脚本或 sink；引擎不再强引用 root handle。通知在入队时取得单调序号并注销注册表，内部 poll 按序取出后清空队列，显式销毁不会产生重复 GC 通知。

`engine.observe(sink)` 返回 `SericiteObservation`，只接收注册后产生的事件，不回放历史。无活跃观察会话时不保留事件历史；普通事实同步投递，GC tombstone 只在有观察会话时排队，并由 `poll()` 或后续安全引擎入口按序冲刷。待投递 GC 事件最多保留 1024 条，溢出时清空队列并以 `failed/closed/failure="observation event queue overflow"` 故障关闭观察会话，不允许借历史队列绕过内存配额。关闭或故障会话立即停止后续及当前队列中的投递。每个 sink 得到独立的 `SericiteEvent` 与嵌套数据深拷贝。普通 `Exception` 以 `failed/closed/failure` 记录并只关闭对应会话，异常文本无法渲染时退化为类名；`BaseException` 向宿主传播。

观察回调中拒绝创建、驱动、喂输入、销毁、注册观察和 poll 等同一引擎重入，只允许 `close()` 与只读 `snapshot(vm_id)`。快照在目标注销或会话关闭后以 `runtime_error` 拒绝，非法 ID 以 `type_error` 拒绝。存在活动观察器时宿主逐片驱动，保证回调读取的是事件当时的现场；无观察器使用快速恢复路径，两种方式的脚本 work 一致。
