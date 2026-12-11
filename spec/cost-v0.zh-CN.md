# v0 成本模型

本文定义抽象 work 的初版计量规则。目标不是估算微秒，也不是让数字等于某台机器的指令数，而是让同一语义核心在不同宿主上得到确定、可测试、与实际处理规模共同增长的成本。

## 计量原则

- work 使用非负整数；不接受墙钟时间、指针地址、宿主异常或 Wasmtime fuel 作为成本来源。
- 每个逻辑指令分发的基础成本为 1；长操作产生的额外工作另计。
- 每个原生调用的入口成本为 1，参数绑定按实际参数数另计；不存在默认免费的原生操作。
- 下一片工作在执行前收费。片的大小必须有固定上界，最后一片按实际剩余量收费。
- 同一实际工作只在一个层级收费。叶子原语已经计入的字符、元素或节点，上层不得重复计入；上层自己的验证、循环与结果构造仍需计入。
- 失败路径、错误构造、调试、异常展开和回收均适用同一模型。
- v0 不提供编译缓存。以后引入缓存时，必须另行规定缓存键、内存所有者、命中收费和跨层信息边界。

## 编译工作

| 活动 | v0 计量单位 |
|---|---|
| 源码解码与词法扫描 | 每个实际读取的 Unicode 标量 1 |
| token 构造 | 每个 token 1 |
| 语法树构造 | 每个语法节点 1 |
| 白名单与静态校验 | 每个实际访问节点 1 |
| 作用域分析 | 每个名字声明、引用和捕获分析单位 1 |
| 指令生成 | 每条实际发射的逻辑指令 1 |
| 常量构造 | 标量常量 1；文本和大整数另按实际内容计费 |
| 静态控制流或寄存器分析 | 每个实际处理的指令或基本块 1 |
| 诊断 | 按实际访问节点和渲染文本计费 |

一个词法、语法或分析阶段可以组合若干单位形成有界调度片，但不能只按源码总长度预收一次，然后把整个 CPython/Rust 库调用当作免费黑盒。

## 运行与原生工作

| 活动 | v0 计量单位 |
|---|---|
| 逻辑指令 | 每次开始一条新指令计基础 1；恢复既有 continuation 不重复收取该基础成本 |
| 标量操作 | 每个操作 1 |
| 大整数解析与渲染 | 每个实际处理的十进制数字块和结果 limb 按公开公式计费 |
| 大整数算术 | 每个实际处理的输入/中间 limb 操作按公开公式计费 |
| 浮点解析与渲染 | 每个实际处理的输入、数字块和输出单位按公开公式计费 |
| 字符串扫描、比较与复制 | 每个实际读取或写入的 Unicode 码点 1 |
| UTF-8 编解码 | 每个实际处理的输入或输出字节 1 |
| 序列构造、复制与切片 | 每个实际处理的元素 1 |
| 深比较、深拷贝与契约检查 | 每个实际访问节点 1，叶值内容另计 |
| 哈希键处理 | 每个实际处理的键内容单位 1 |
| 哈希表操作 | 每次实际探针 1，迁移元素另各计 1 |
| 渲染与格式化 | 每个访问节点和实际构造的文本单位分别计费 |
| VM/VFS 管理 | 每个实际访问的 VM、目录项、文件或结果节点 1 |

数值算法的具体 limb 宽度、数字块大小和公式必须与实现一起写入本文件的附录，并用小规模、大规模及紧配额测试验证。阶段 0 不凭性能猜测设置权重。

## 哈希确定性

v0 使用规范指定的确定性哈希算法和固定种子规则，使相同操作序列产生相同探针成本。每次真实探针都收费，因此构造碰撞不能获得无界免费工作。

若以后提供随机哈希种子，必须单独声明这会改变探针数量和 work，不得仍宣称跨运行成本完全一致。

## 内存与回收成本

内存字节与 work 是两个维度，不能互相折算。分配前收取对应内存，释放时按 AllocationReceipt 更新 live 账；累计分配账不退款。

- 容器按实际分配的容量计，不只按脚本可见长度计。
- 大整数按实际 limb 缓冲计，字符串按实际编码缓冲计。
- 哈希表按表容量和附加条目存储计。
- AST、CodeUnit、continuation、错误现场和 GC 工作栈均计入。
- GC 每标记一个对象、处理一个引用槽或清扫一个堆块，按对应实际单位计 work。

对象头、对齐、分配级别和每项字节公式在自管堆实现时加入本文件附录。那些数字属于版本化成本模型，不声称等于宿主进程物理内存。

## 实现附录：阶段 1 十进制解析

阶段 1 的大整数采用小端 `u32` 二进制 limb。每个堆对象的逻辑字节为 `64 + 4 * limb_capacity`，其中容量是 Rust 缓冲实际报告的容量；64 字节覆盖本阶段对象、槽位和 receipt 的固定逻辑开销。该公式随对象布局版本化，不是宿主 allocator 的物理字节承诺。

`DecimalParseJob` 当前接受可选 ASCII 符号、ASCII 数字和两端 ASCII 空白，不代表完整 `int(str)` 已支持全部 Unicode 规则。成本为：入口 1；每个实际消费的输入字节 1；每次 limb 乘加 1。零长度的完成检查不额外收费。分配容量在入口按输入长度计算并预留给 limb 缓冲，但这只预留内存，不预付解析工作。

每一步最多消费一个输入字节或处理一个 limb。恢复 continuation 不重复收取入口或已完成字符的成本；解析错误和预算耗尽都会释放临时对象的 live 账，累计分配账保留。

供宿主观察的十六进制调试渲染不属于脚本原语，不纳入脚本配额。脚本十进制渲染与输出使用阶段 3.2 的可续跑 Job，不得复用该宿主调试通道。

## 实现附录：阶段 2 编译器与寄存器 VM

最小词法器按实际读取字节和生成 token 收费，AST 按实际构造节点收费。大整数常量复用 `DecimalParseJob`，因此编译期大整数与运行期解析使用同一算法和成本公式；`None` 和 bool 标量常量各计构造 work 1。名字解析按实际扫描的变量槽收费，每个临时寄存器分配和发射指令各计 1。括号嵌套在进入下一层前检查局部上限。

root 编译 work 只进入 CompileSession，不进入 VM Account。token、AST 等临时空间在编译结束或失败后释放 live 账；常量与 CodeUnit 保留到程序显式销毁。

CodeUnit 的基础逻辑字节为 `size_of::<CodeUnit>() + size_of::<Instruction>() * instruction_capacity + size_of::<Value>() * constant_capacity + 24 * variable_capacity + 4 * variable_register_capacity + 4 * native_argument_capacity`，变量名实际字节另计。容量取 Rust 缓冲实际报告的容量。VM 寄存器槽按 `size_of::<Option<Value>>()` 计，自有结果 Handle 槽按每槽 8 字节计，寄存器初始化每个槽计 1 work。

`LOAD_CONST` 和 `MOVE` 各收一次指令基础成本并立即退休。`ADD` 先收指令基础成本，再收一次原生入口成本；同号相加每个 limb 计 1，异号时每个比较 limb 和相减 limb 各计 1。阶段 3.10 起，结果每实际去除一个前导零 limb 另计 1。只有结果写回目标寄存器后才增加 `instructions_retired`，恢复 pending continuation 不重复收指令基础成本。

VM 必须先于 CompiledProgram 销毁：VM 释放算术结果、未完成 continuation 和寄存器空间，程序随后释放常量与 CodeUnit 收据。任一运行错误也沿同一顺序清理。

## 实现附录：阶段 3.2 十进制渲染与虚拟 stdout

`DecimalRenderJob` 不调用宿主的整数转字符串功能。它先逐 limb 复制输入，再以 `1_000_000_000` 为十进制数字块基数，从最高二进制 limb 开始反复除法。成本为：入口 1；复制每个源 limb 1；每次实际处理一个除法 limb 1；每个实际生成的十进制数字块 1。零直接生成一个零数字块，不执行复制或除法。设源 limb 数为 `L`、实际除法 limb 数为 `D`、数字块数为 `C`，则渲染 work 为 `1 + L + D + C`。

数字块缓冲的逻辑字节为 `32 + 4 * chunk_capacity`，预留容量为 `max(1, 2 * L)`，实际账取 Rust 报告的容量。渲染使用的工作大整数仍按阶段 1 公式计费。渲染完成时释放工作大整数；数字块缓冲由输出 continuation 持有，并在完成或 abort 时释放。

最小 `print` 只接受一个表达式并追加换行，当前值类别为 `None`、bool、整数、字符串或实验性 VM 句柄。`PRINT` 先收逻辑指令基础成本 1；整数的渲染入口即本次原生操作入口成本，不另收重复的打印入口。符号、每个输出数字和换行逐字节提交；每字节同时计 work 1 和 `output_octets` 1。设包含符号与换行的输出字节数为 `B`，一个独立 `DecimalPrintJob` 的总 work 为 `1 + L + D + C + B`，VM 的指令分发和初始化成本另计。

输出字节在写入前沿 AccountRoute 原子检查并提交 work 与 output 两个维度。被拒绝的字节不收费、不写入；此前已提交的字节和费用保留，不因后续失败回滚。`PRINT` 只有在全部输出和 continuation 清理完成后才退休，恢复时不重复收指令基础成本。失败或显式 abort 后不得遗留渲染临时对象或数字块 live 账。

虚拟 stdout 是已提交外部副作用的 VM 私有缓冲，按固定 64 字节块增长；其累计字节由 `max_output_octets` 约束，不计作可回收的脚本 live heap。宿主读取、复制 stdout 和十六进制调试结果均不是脚本原语，不消耗脚本 work；WASM 演示宿主另设固定观察缓冲区，该宿主容量不是语言输出上限。

## 实现附录：阶段 3.4 标量、真值与比较

`None` 和 bool 是立即 Value，不分配堆对象。`NOT` 收指令基础成本 1 和标量操作成本 1；`None`、`False`、整数零与空字符串为假，其他当前值为真，结果总是 bool。整数的零判断只读取规范化 BigInt 的 limb 空状态，字符串只读取缓冲空状态，均不扫描内容。

`COMPARE` 收指令基础成本 1 和原生入口成本 1。`==`、`!=` 对 `None`、bool 和跨类型组合在常数时间内完成；bool 与整数属于不同类型，`True == 1`、`False == 0` 均为假。大小比较只接受两个整数或两个字符串，其他组合在入口检查后产生 `type_error`，已收取的指令与入口 work 保留；字符串规则见阶段 3.6。

两个整数比较按符号和最高有效 limb 开始，每个实际检查的 limb 对计 work 1。符号不同或两边都是零时无需扫描 limb；同号比较遇到首个不同 limb 即完成，负数的大小关系反转。比较只产生立即 bool，不分配结果堆对象；只有结果写回目标寄存器后才退休 `COMPARE`。

`None` 和 bool 的 `PRINT` 收指令基础成本 1 和原生入口成本 1，再分别按 `None\n`、`True\n` 或 `False\n` 的实际字节逐字节收取 work 与 output。整数仍使用阶段 3.2 的渲染公式。三类值共用同一 stdout 提交和失败清理规则。

## 实现附录：阶段 3.5 跳转与基础控制流

最小编译器支持空格缩进的 `if`/`elif`/`else`、`while`/`else`、`break`、`continue`。块头后必须换行并缩进，暂不接受 Tab 缩进、行内 suite 和空块。词法缩进栈与 Indent/Dedent token 按实际项计入编译临时空间；块嵌套与括号共用 `max_syntax_nesting`。

`JUMP` 只收指令基础成本 1。`JUMP_IF_FALSE` 和 `JUMP_IF_TRUE` 各收指令基础成本 1 与真值判断成本 1；整数真值仍只读取规范化 limb 空状态。跳转更新 pc 后即退休，循环重新执行的指令每次重新计费并计入退休数。

编译器每次修补一个跳转目标计 compile work 1，待修补的退出跳转槽按每项 4 字节计入临时空间。变量名与变量寄存器映射分开保存，变量寄存器槽每项 4 字节；临时寄存器和变量不得再因名字数组下标而隐式重叠。阶段 3.5 的指令和变量预留容量以 AST 节点数为上界，实际容量仍按 Rust 报告值入账。

`and`、`or` 使用条件跳转短路，结果寄存器先保存左操作数，只有需要时才求值并写入右操作数。Move、条件跳转和两侧表达式分别按自身规则收费，不另设免费的逻辑操作。短路返回决定结果的原值，不强制转换成 bool，也不复制堆值。

`while/else` 只在测试为假而正常退出时执行；`break` 跳过当前循环的 else，`continue` 跳回当前循环测试。嵌套循环各自持有补丁上下文。变量只在实际执行赋值后初始化，条件分支未执行时读取该名字产生运行期 `name_error`。

## 实现附录：阶段 3.6 字符串与基础文本操作

字符串是 `Object::String`，内部使用自管 UTF-8 缓冲，并保存码点数元数据。逻辑字节为 `64 + utf8_byte_capacity`，64 字节覆盖当前对象、码点数、槽位和 receipt 的固定逻辑开销，容量取 Rust 报告值。自有定长解码器一次读取一个 Unicode 标量，最多 4 字节，不读取宿主 Unicode 表，也不做隐式规范化。

当前字面量支持单引号、双引号、直接 Unicode 标量，以及 `\n`、`\r`、`\t`、`\\`、`\'`、`\"`。其他转义、三引号、跨行和未闭合字面量暂不进入最小编译器。字面量构造入口计 compile work 1，引号内每个实际读取的源字节计 1；词法扫描成本仍独立按 token 化阶段实际读取计。构造过程中逐码点检查 `max_text_codepoints`，超限产生编译期文本资源错误并释放部分对象。

字符串拼接使用 `StringConcatJob`：`ADD` 指令基础成本 1，原生入口 1，每个实际写入结果缓冲的码点计 1。入口根据两侧元数据预检结果码点数和字节容量，但不预付复制 work。每片最多准备一个 4 字节码点并写入一次；中途失败或 abort 释放部分结果。`max_text_codepoints` 在运行期拼接入口执行。

`LEN` 当前只接受字符串，收指令基础成本 1 和原生入口 1。结果直接读取已维护的码点元数据，因此长短字符串的运行 work 相同；结果 BigInt 的分配和位宽检查仍按既有规则执行。该指令为 O(1)，不扫描 UTF-8 内容。

字符串比较复用 `CompareJob`，入口成本与整数比较相同，每个实际比较的码点对计 work 1。按 Unicode 标量值排序，公共前缀后较短字符串更小；空串无需扫描。跨类型相等比较仍为常数时间，字符串与非字符串的大小比较报 `type_error`。

字符串 `PRINT` 收指令基础成本 1 和原生入口 1，再按原始 UTF-8 内容与实际换行逐字节计 work 和 output。它不生成带引号的 repr，也不构造额外宿主字符串；输出前缀和失败规则与其他 Value 一致。

## 实现附录：阶段 3.7 VM 句柄与原生方法调用

`Value::Vm` 指向 `Object::Vm`。当前对象保存独立源码 UTF-8 缓冲、码点数和 `Allocated`/`Disposed` 内部状态，逻辑字节为 `64 + source_utf8_byte_capacity`。构造时按码点复制源码，不借用字符串常量或拼接结果的 Handle；源值释放后句柄仍拥有自己的文本。VM 句柄按 Handle 身份比较，恒为真，打印为固定 `<VM>` 文本。

`NATIVE_CALL` 和 `NATIVE_METHOD_CALL` 各收逻辑指令基础成本 1。`NativeCallJob` 入口另计 work 1，每个实际绑定参数计 1；当前 `VM` 固定一个参数，`dispose` 固定零参数，因此绑定为 O(1)。错误 arity 和类型检查不形成免费通道，已收指令、入口和已绑定参数 work 保留。CodeUnit 的原生参数寄存器槽按每项 4 字节计，编译期每个实际生成槽另计 work 1。

`VM` 构造每个实际复制到句柄源码缓冲的码点计 work 1。只有新 Handle 写回目标寄存器后调用才退休，所有权同时登记到当前 VM；构造失败或 abort 释放部分句柄对象。`dispose` 在入口和参数检查后直接完成，不执行子脚本或 finalizer。

显式 `dispose` 是幂等状态转换：释放源码缓冲并把 live receipt 缩为 64 字节，累计分配和 output 账不退款。一个固定大小 tombstone 保留到父 VM 清理，以支持重复 dispose 和别名；父 VM 销毁时统一释放 tombstone 和对象数。后续子 Account、程序和后代资源必须挂接到同一销毁路径。

阶段 3.7 先建立实验性句柄与原生调用闭环；当时仅保存源码，不代表完整构造语义。阶段 3.8 已把编译因果路由、目标产物所有权和子执行接到同一 Job，见下节。

## 实现附录：阶段 3.8 最小嵌套 VM

`VM(source)` 在源码复制后创建子 Account 和嵌套 CompileSession。局部 compile work 与父 VM runtime work 同时增加，新子 Account 的初始 runtime work 为 0。词法、AST 等临时空间走父路由；CodeUnit、常量和其 receipt 在分配时切换到子 AccountRoute，因此持久产物从创建起归子账户及其祖先约束，不做事后重复分配或免费转移。语法错误在构造调用期间向父程序传播，失败不留下可运行半产品。

当前嵌套编译复用同步 `compile_inner`，其内部每个实际单位收费并可被预算中断，但完整词法/语法/代码生成过程尚未提升为外部可恢复 continuation。不得把这一编译阶段宣称为单条 O(1) 调度片；源码复制片和后续子执行片仍分别保持有界。

`vm.run()` 使用 `VmRunJob`，把 CompiledProgram 和子 RegisterVm 暂时移出句柄。每个外部 step 切换到子 AccountRoute 并推进一个子 VM slice，子 work、内存和 stdout 同时计入全部祖先。子指令自己的长操作仍使用其 continuation；只有父级结果字符串写回后 `NATIVE_METHOD_CALL` 才退休。

子完成后状态为 Done，保留程序和寄存器现场。重复 `run` 不重新执行子程序，而是再次返回保留 stdout。运行错误先恢复程序和执行器，再向父程序传播；Error、ResourceExhausted 和 Disposed 状态不可作为 Ready 重新运行。

返回 stdout 不建立一次性连续快照。`StdoutReader` 每步反转一个固定 64 字节输出块，准备每块计父 work 1；随后每向父账户拥有的结果 String 写入一个 UTF-8 字节计父 work 1。读取器在成功、失败和 abort 后恢复原分块 stdout，结果码点数按 UTF-8 起始字节增量维护；每个新码点在写入前检查父路由的 `max_text_codepoints`，超限字节不进入结果。子 print 已计 output；返回字符串本身不再次产生 stdout，父级 print 该字符串时才计父级输出。

显式 dispose 和父 VM 最终清理都先销毁子执行器，再销毁子程序和常量，最后收缩句柄载荷。嵌套子 VM 通过同一 release 路径递归清理，已验证三层执行和 live heap 归零。当前尚未实现 `exec`、run inputs、自定义子限额、VFS 和 addon。

## 实现附录：阶段 3.9 嵌套资源与状态基础

VM 树创建先沿全部祖先检查相对嵌套深度和当前后代数量，再统一提交计数；拒绝时没有任何祖先只增加一部分。深度和后代数量是当前结构量，不折算成 work，也不能通过兄弟差值绕过。账户管理属于既有 VM 构造原生操作，不暴露免费的独立脚本创建入口。

Account 注销采用幂等 live 标记。只有 live heap、heap objects 和 live descendants 都为零才允许 retire；随后沿祖先各减一个后代。编译失败、显式 dispose、父级递归清理都走该路径。已经消耗的 work、累计分配和 output 不因 retire 退款，子 Account 的历史账仍可被宿主观察。

`vm.terminate()` 使用现有原生方法调用成本：指令基础成本 1、原生入口 1，无参数绑定。Ready 转为 Terminated，重复 terminate 保持该状态；Done、Error 和 ResourceExhausted 为静默空操作，Disposed 报 `runtime_error`。Terminated 上的 run 不执行子程序，返回保留 stdout；本阶段 Ready 被终止时该值为空字符串。程序、执行器和账户资源仍保留到 dispose。

`exec` 不在本步实现。它需要跨 CodeUnit 共享模块作用域、变量寄存器映射和新增输出游标，不能把一次独立编译执行误当作同一 VM 的 exec。

## 实现附录：阶段 3.10 纯整数算术

最小编译器加入二元 `-`、`*`、`//`、`%`、`**` 和一元 `-`。加减、乘除取模分别从左结合，幂从右结合；一元减号低于左侧幂、高于乘法，因此 `-2 ** 2 == -(2 ** 2)`，幂右侧仍接受一元表达式。一元和幂的递归下降计入 `max_syntax_nesting`。阶段 3.10 当时只承诺整数结果；阶段 3.11 起负整数次幂和 `/` 已进入 binary64 路径。`//`、`%` 的零除数报 `zero_division`，不借用宿主异常类别。

所有算术指令先收逻辑指令基础成本 1，对应 BigInt Job 再收入口 1；恢复 pending 不重复收这两项。每个外部 step 最多执行一个收费单位，结果写回目标寄存器后才退休指令。临时结果归 continuation 所有，运行失败、pending abort 和 VM 销毁都释放其 live 账，累计分配不退款。

- **减法**复用加减 Job，以有效右操作数符号选择相加或绝对值相减。比较、相减、进位和借位沿用 `ADD` 规则，每实际去除一个前导零 limb 计 1。
- **一元负号**逐 limb 复制，每个 limb 计 1；只改变非零结果符号，完成后按当前路由检查位宽，不扫描宿主整数字符串。
- **乘法**采用逐 limb 学校算法。设两个非零输入宽度为 `L`、`R`，结果预分配宽度为 `W = L + R`。结果清零每 limb 计 1，每次内层乘加计 1，每行写最高进位计 1，每实际去除一个前导零 limb 计 1；总 Job work 为 `1 + W + L * R + L + Z`，其中 `Z` 是实际去除的 limb 数。零结果跳过初始化和乘加。入口用 `left_bits + right_bits - 1` 作为必然达到的最小位宽做保守预检，完成后按规范化结果再检查精确位宽。
- **整除与取模**共用一个二进制长除法 Job，先计算绝对值商和余数。商缓冲清零每 limb 计 1；每个实际读取的被除数位计 1；余数左移每个实际处理 limb 计 1（空余数的一次插入也计 1）；每次比较 limb、相减 limb、写入 1 商位和去除前导零各计 1。余数左移从低位到高位传播进位，相减覆盖包括额外最高位在内的整个当前余数，保证借位不会残留。操作数符号不同且余数非零时，逐 limb 执行商加一和 `|divisor| - remainder` 修正，使商向下取整、余数符号随除数。最后只保留指令请求的结果并释放另一个；两者都检查精确位宽。
- **非负幂**从指数最高有效位到最低位扫描，每 bit 计 1；每一位依次调用平方乘法，该位为 1 时再调用一次底数乘法。乘法 Job 有自己的入口和上述逐 limb 成本，幂不另收免费的整批调度费用。中间结果被替换时立即释放，abort 同时清理当前结果和未完成的子乘法。

幂入口不把指数转换成宿主整数。底数为 `0`、`1`、`-1` 或指数为 0 时使用常数空间快速路径，`-1` 只读取指数最低位判断奇偶。其他底数按 `(base_bits - 1) * exponent + 1` 的数学下界做保守预检：通过与账户位宽允许的最大指数比较来拒绝必然超限，不计算巨大乘积，也不把下界误当作精确结果位宽。不能由预检确定的超限由后续乘法的精确检查拒绝。子 VM 中所有扫描、乘除和修正 work 沿子账户及全部祖先 AccountRoute 计量。

## 实现附录：阶段 3.11 binary64 与数值转换

Float 以 64 位位型存入立即 `Value`，不分配堆对象，但 `size_of::<Value>()` 的变化会自然进入 CodeUnit 和寄存器容量账。浮点字面量复用运行期 `FloatParseJob`；编译期词法扫描、语法节点和 LOAD_CONST 仍按原规则收费，数值解析自己的实际单位另计。除早期零/无穷/特殊值快速路径外，解析不把整段文本交给宿主库。

`FloatParseJob` 入口计 1；每个实际读取字节计 1；十进制 significand 的每个乘加 limb 计 1。`10^scale`、有理数对齐、规范化、带余数除法、余数翻倍比较和最终加一分别复用对应 BigInt/Compare Job 的公开成本。`FloatFromIntegerJob` 入口计 1，舍入时每个实际检查的 sticky limb 计 1；`FloatToIntegerJob` 入口计 1，mantissa 的逐 limb 移位复用 ShiftJob。NaN/无穷转换错误、位宽耗尽和 pending abort 都沿同一临时对象清理路径。

`FloatRenderJob` 入口计 1。初始 r/s、上下中点距离、十进制归一化、每个 digit 的商余、边界比较和进位传播均使用可续跑 BigInt Job；每个普通 digit、最终进位 digit、已有 digit 的进位修正和实际输出文本字节各计 1。两个文本缓冲分别按 `32 + actual_byte_capacity` 计入 scratch，完成或 abort 时释放。`PRINT` 的浮点渲染入口即打印原生入口；渲染后的每个文本字节与换行逐字节收取 work 和 output，已提交前缀规则与整数一致。

混合数值运算的 NumericJob 入口计 1，整数到浮点的转换按上述规则另计。常数时间 binary64 运算不隐藏额外循环；整数指数幂每个实际处理 bit 计 1，固定对数与指数级数每项各计 1，取模每次指数对齐和精确相减计 1。混合比较每个实际检查的整数 limb 计 1。浮点运算溢出、复数结果和零除分别使用稳定的 `conversion_error`、`type_error`、`zero_division`。

`int`、`float`、`bool` 使用既有 NATIVE_CALL 入口和参数绑定成本。文本或浮点转换启动对应 Job；`bool` 直接读取当前值的真值元数据，`int(int)` 使用逐 limb 复制以避免共享 Handle 被重复登记。任何转换 continuation 在 VM 销毁时都释放部分结果。

## 实现附录：阶段 3.12 list、tuple 与序列协议

`Value::List` 和 `Value::Tuple` 保存通用 Handle，`Object::Sequence` 保存种类与 `Vec<Value>`。每个序列对象逻辑字节为 `64 + size_of::<Value>() * actual_element_capacity`，容量取 Rust 报告值；元素是浅拷贝。对象释放只移除序列本身，不递归释放元素。当前 VM 的显式分配清单仍负责最终清理，对象图 root 与增量 GC 留到 3.13a/3.13b。

`BUILD_SEQUENCE` 收指令基础成本 1 和 SequenceJob 入口 1，每实际写入一个元素计 1。操作数槽先在编译期按求值顺序收集寄存器，再连续写入 CodeUnit，嵌套序列和嵌套调用不得交错父级区间；每个实际槽仍计 compile work 1 和既有 4 字节容量。`list()`/`tuple()` 构造使用 NATIVE_CALL 与 SequenceJob；list/tuple 输入逐元素浅拷贝，字符串输入每码点创建一个单字符 String，新建 Handle 和缓冲收据在调用完成时移交 VM。

同类型 list/tuple 可以拼接，序列和字符串可与严格整数双向重复；类型不同或 bool 计数报 `type_error`。拼接先检查元素总数，重复使用 AccountRoute 上的 `max_sequence_length / source_length` 与任意精度计数比较，巨大计数不转成宿主整数；空序列在零/负/巨大计数下直接产生空结果。此后每写一个元素或码点计 1，不预付整段工作。

下标只接受严格整数，支持负索引，越界报 `index_error`。序列读取和列表写入是常数时间操作；字符串读取每个实际越过/写出的码点计 1，返回新单字符 String。只有 list 支持 `SET_INDEX`，tuple 和其他值报 `type_error`。`LEN` 对 string/list/tuple 读取已保存长度，结果 BigInt 按既有规则分配和检查。

切片支持省略或显式 `None` 的 start/stop/step、负索引、越界截断和负步长，步长零报 `type_error`。边界在入口做常数时间规范化，结果先检查结构上限；序列逐元素浅拷贝，字符串用显式码点/UTF-8 游标逐步 seek 和写入。省略的负步长 stop 与显式 `stop=-1` 是不同输入，不得共用未经区分的默认值。

序列输出使用显式帧栈，不使用宿主递归。栈固定预留 64 帧并按 `64 * size_of::<SequenceFrame>()` 计入 scratch，完成和 abort 都释放。括号、逗号、空格、引号和转义逐字节收取 work/output；单元素 tuple 带尾逗号，嵌套字符串使用单引号 repr。活跃栈中的循环序列渲染为 `[...]`/`(...)`，达到 64 帧时使用 `<max depth>`。深层结构比较和完整 `str/repr` 内建仍属 3.15，本步只提供序列相等性的同 Handle 快路径。

## 实现附录：阶段 3.13a 对象图、root 与 Engine 计量

`Trace::trace_handles` 只枚举逻辑引用，不把 VM 的显式分配清单当作 root。`EngineRoots` 接受宿主编外 Value 和 `RootSession { program, execution }`；会话覆盖 CodeUnit 常量、寄存器及 pending continuation。`Object::Vm` 继续展开其程序和子 RegisterVm，循环对象通过 Handle 身份去重。

`Kernel::inspect_graph` 是 Engine 管理操作。每实际访问一条 root/对象引用边计 Engine work 1，每实际出队并扫描一个对象计 1。重复边仍按实际访问计量，但不重复展开对象。GraphReport 分别报告可达对象、边、堆对象和本次 Engine work；失效 Handle 为 `InvalidGraph`，不改变任何 VM 的错误状态。

EngineLedger 始终累计实际工作，上限与计量分离。每次收费先检查再加总，被拒绝的单位不提交，已完成的图工作保留。Engine work 不沿 AccountRoute 传播，不计入 caller/home/target 或 root VM，也不影响脚本可捕获错误。宿主应在指令片安全点释放 Meter 后执行图检查；3.13a 不在对象写入中途启动收集。

此步没有标记/清扫和内存回收，也不把图遍历宣称为 GC 完成。3.13b 复用同一 Trace 与 Engine 账，按实际标记对象、扫描边和清扫槽继续计量。

## 实现附录：阶段 3.13b 增量标记—清扫与策略

编译器在指令生成后执行向后数据流活性分析。每个控制流后继的 live-in 参与合并，目的寄存器先 kill、源寄存器后 gen，循环迭代到不动点；每实际处理一条指令的一轮计 compile work 1。活性位图每个寄存器 1 bit，按 64 位 word 存储，逻辑字节按实际容量单独计入持久编译产物，完成或失败随 CodeUnit 收据清理。

CollectionJob 的 root/标记/清扫阶段使用 EngineLedger：宿主 root 值、常量槽、变量槽、活性临时槽和 VM 索引槽按实际扫描单位收费；每个出队对象、序列元素、pending 引用和清扫槽各计 1。重复 Handle 不重复展开，但实际访问边仍收费。pending continuation 的发现是幂等 Trace 页，预算耗尽重试时已完成收费不退款，尚未执行的清扫不会发生。

每个未标记普通对象在一个清扫槽内按其 receipt 释放，live 字节和对象数沿原 AccountRoute 回退；累计分配不退款。CollectionReport 记录标记数、回收对象数、回收字节和本次 Engine work。不可达 VM 在清扫中复用 dispose 的级联资源释放，CollectionReport 合并统计其实际移除的对象和字节；不执行脚本 finalizer。可达后代通过 VM 账户索引反向保留祖先，因此父级回收不会误杀外部仍可访问的后代。

策略只记录上次收集时的 root 累计分配水位。`min_allocation_bytes` 为 None 时不自动请求；有限阈值下，新增分配量大于 0 且达到阈值时 `should_collect` 为真，成功收集后更新水位。`maybe_collect` 是宿主安全点入口，内部仍逐片推进 CollectionJob，不消耗脚本 work，也不由脚本触发或捕获。

## 实现附录：阶段 3.13c 可续跑 VM 销毁

`DisposalJob` 将 VM 销毁拆为显式对象、program、execution、scratch 和账户注销单元。显式 `dispose` 保留固定大小 tombstone，GC release 和不可达对象清扫最终移除对象；两种路径复用同一状态机，不在一个清扫槽内递归销毁整棵 VM 子树。

正在运行的子 VM 先归还暂时移出的 program/execution，再继续拆解。pending Job 的堆引用先进入销毁队列，其 abort 使用延迟释放 Meter：handle release 不在原地递归执行，scratch receipt 则进入同一队列。序列转换创建的临时字符串和 `VmRunJob` 持用的子现场有独立拆解路径，避免整批资源藏在一个步骤中。

GC 每处理一个对象、常量、pending 资源包、scratch receipt 或账户注销计 Engine work 1。预算在动作执行前检查，已完成释放保留，未完成动作留待恢复。`DisposalReport` 的对象和字节只统计实际移除项，并汇入 CollectionReport；立即常量也必须全部弹出后才允许注销所属账户。

本步不引入 GC 临时数组的内存账，也不改变活性分析；它们分别属于后续 3.13d/3.13e。

## 实现附录：阶段 3.13d Engine scratch 账

EngineLedger 将 work 与 scratch 分开计量。`engine_scratch_used` 记录当前临时空间，`engine_scratch_limit` 是独立上限；两者都不进入 VM work 或 live heap。`EngineScratchReceipt` 与实际预留容量绑定，drop 时归还用量，因此收集中止、job 提前 drop 和完成后的临时空间都能归还。

`inspect_graph` 与 CollectionJob 的 pending/marked 容量为 `heap_slot_count * size_of::<Handle>()`，VM owner 索引容量为 `account_count * size_of::<Option<Handle>>()`，seen 位图容量为 `ceil(heap_slot_count / 64) * 8`。预留先检查 scratch 上限再执行，实际 Vec 扩容失败统一降级为 ScratchLimitExceeded。位图和 owner 数组逐项初始化并计 work，不在 `CollectionJob::new()` 中免费清零。

DisposalQueue 按 `size_of::<DisposalPart>() * actual_additional_capacity` 计量。每个销毁动作先按对象、program、execution 和 pending 创建项的上界预留队列槽位，再变更对象；因此 scratch 拒绝发生在动作前，提高限额后可以安全恢复。延迟释放产生的错误保存在队列并在 abort 后交付，不能因无返回值通道而丢失 receipt。

GraphReport 与 CollectionReport 报告本次临时空间；job 本身仍存活时收据保持有效，drop 后 `engine_scratch_used` 归零。首次预留、销毁前拒绝、提高限额恢复和收据生命周期均有边界测试。本步不改变活性分析，留给 3.13e。

## 实现附录：阶段 3.13e 活性分析契约收紧

向后数据流活性分析仍使用每指令位图，但不再把整段初始化和位图合并隐藏在一条指令的 1 work 中。每个位图 cell 的初始化、`next` 清零、后继合并和最终比较各计 compile work 1；每个实际读取的源寄存器及原生参数槽也各计 1。位图分配使用显式 `try_reserve_exact`，不再免费执行 `vec![0; n]` 或 `fill(0)`。

变化轮与最后无变化确认轮都按实际发生计费。测试直接构造三条指令，验证单 word 位图总 work 为 34、三 word 位图为 74，覆盖初始化、后继合并、原生参数读取和两轮分析。

超过 64 个寄存器的程序用于验证多 word 活性图、精确编译预算 `k-1/k`、失败清理和逐指令 GC；空程序的零 word 视图也必须有效。该步骤只收紧实际成本与契约，不改变活性语义或 GC root 规则。

## 实现附录：阶段 3.14 dict 与自有哈希表

`Value::Dict` 指向 `Object::Dict`。每个 dict 保存按插入顺序排列的 entry 数组和开放寻址表；表槽只保存 entry 下标，key/value 始终留在 entry 数组中。覆盖已有键不改变其位置。当前键子集为 `None`、bool、非 NaN binary64、任意精度整数和字符串；list、tuple、dict、VM 按既有键白名单不可哈希。NaN 键需要另行解决立即浮点值缺少对象身份的问题，不能按位型合并不同 NaN。不同 dict 的结构相等和完整安全渲染在 3.15 接入。

哈希策略没有随机种子。字符串使用带独立域前缀的 FNV-1a，逐 UTF-8 字节处理。数值统一使用模 `P = 2^61 - 1` 的表示：整数按小端 limb 累加 `limb * 2^(32*i) mod P`，负数的正余数再取模反；有限浮点把 binary64 表示为 `mantissa * 2^exponent`，用指数模 61 计算同一剩余类，正负零都为 0，正负无穷使用规范固定常数。因而所有数值相等的 int/float 键具有相同哈希，bool 与整数使用不同域，不读取 CPython 的哈希或随机化配置。

每次 dict 访问收入口 work 1；每次键哈希另收准备 work 1，整数每实际处理一个 limb、字符串每实际处理一个字节各计 1。每次真实表探针计 1；不同值候选键的比较复用 CompareJob 的入口与内容成本，同 Value 快路径的比较计 1；每个新 entry 写入计 1。`BUILD_DICT` 自身另收指令基础成本与构造入口 1，每个表槽初始化计 1。所有 pending 片在入口之后最多收取一个上述工作单位。

表容量为 2 的幂，使用线性探针，新 entry 使负载超过 3/4 时扩容为两倍。扩容先把新表挂到同一 Dict 对象并计入其 AllocationReceipt，再逐槽初始化；随后每个迁移 entry 计 work 1，每次迁移探针另计 1。迁移期间 key/value 不离开 entry 数组，GC 按 entry 游标依次扫描 key 和 value，pending Job 同时追踪目标、键、值及比较子任务。完成后旧表容量从 receipt 回退；abort 只移除未完成的新表，保留原表及已提交 entry。对象销毁按一个 receipt 释放 entry、当前表和可能存在的迁移表。

dict 的逻辑字节为 `64 + size_of::<DictEntry>() * actual_entry_capacity + size_of::<Option<usize>>() * (active_table_capacity + migration_table_capacity)`。扩容期双表同时入账，不能只计算最终表。`max_mapping_entries` 按实际不同键数量检查，覆盖已有键不增加用量；缺失键产生自有 `key_error`，不可哈希键产生 `type_error`。

阶段 3.14 的 `dict()` 只接受零参数。字面量 key/value 严格从左到右交替求值，原生操作数槽连续写入 CodeUnit，活性分析按两个槽对应一个 entry 扫描。测试覆盖数值等价键、碰撞、重复键顺序、真实扩容、迁移中逐片 GC、自引用回收、精确 work 边界、失败清理和嵌套 VM 父子账户路由。

## 实现附录：阶段 3.15 深比较、成员判断与安全渲染

容器 `==`/`!=` 使用 `DeepCompareJob`，不再把不同 Handle 直接判为不等。每个实际访问节点计 work 1，每个实际检查的活跃容器对计 1；标量叶值复用 CompareJob 的入口、limb 和码点成本。list/tuple 要求种类和长度一致并按下标比较；dict 与插入顺序无关，先比较条目数，再按左侧 entry 顺序在右侧执行同一自有哈希查找，最后深比较对应 value。相同 Handle 是常数时间相等快路径，但容器内独立 NaN 仍按标量规则不相等。

循环比较使用当前显式栈中的活跃 `(left_handle, right_handle)` 对，再次遇到同一对时按该分支相等处理，不使用宿主递归或对象地址作为脚本值。栈按 64 个 `DeepTask` 一块增长，逻辑 scratch 为实际新增容量乘 `size_of::<DeepTask>()`；每个分配块有独立 receipt，完成、失败清理和 abort 均释放。栈保存序列/字典游标、右侧 dict 查找结果和标量子 Job，全部进入 Trace。work 或 scratch 被拒绝时保留原节点、活跃对扫描位置及 dict 值游标，提高预算后可恢复。

`CONTAINS` 收指令基础成本 1 和 ContainsJob 入口 1。list/tuple 逐候选执行 DeepCompareJob；dict 复用键哈希与真实探针，但缺失返回 false 而不是 `key_error`；字符串要求 item 也是字符串，按码点进行朴素子串比较，每个实际候选码点检查计 1，空 needle 为真。`not in` 只反转最终 bool，不重复遍历。不支持的容器或不可哈希 dict 键产生 `type_error`。成员判断的比较栈、字符串 UTF-8 游标和 dict continuation 同样可计量、可追踪、可中止。

容器输出统一为固定 64 帧的显式渲染栈，覆盖 list、tuple 和 dict。每个容器访问节点（包括循环或深度降级）计 work 1；dict 按插入顺序依次渲染 key、`: `、value。活跃栈中的循环值显示为 `[...]`、`(...)`、`{...}`，达到 64 帧显示 `<max depth>`。括号、逗号、冒号、空格、引号与转义继续逐字节收费，单元素 tuple 保留尾逗号，嵌套字符串使用 repr。

`str` 与 `repr` 使用同一 PrintJob，但写入 `TextRenderSink` 而不是虚拟 stdout。两者固定一个参数；`str` 的顶层字符串不加引号，`repr` 加引号并转义，容器内字符串始终使用 repr。结果 String 从空缓冲开始按实际容量以 64 字节块增长，每写入一个字节计 work 1，并增量维护码点数、检查 `max_text_codepoints`；不增加 `output_octets`。只有后续 print 该结果才产生 stdout 费用。渲染失败或 abort 释放部分结果与全部帧/scratch，已提交 stdout 前缀仍按原规则保留。

本步不扩大 dict 键白名单：tuple 仍不可哈希，NaN 键仍显式未实现。测试覆盖不同顺序 dict 相等、独立循环图、NaN 叶值、Unicode 子串、混合循环渲染、超过 64 层的比较栈、拒绝后恢复、逐片 GC、`k-1/k` 配额、长返回文本及零输出路由。

## 变更与验证

任何成本变化必须同时更新本文件和治理用例。每类可增长操作至少验证：

1. 小规模与大规模的成本按公开公式增长；
2. 配额为 `k-1` 时在执行相应单位前失败，为 `k` 时允许该单位；
3. 多账户路由要么全部提交，要么全部不提交；
4. 中途失败后已执行工作保留，未执行工作和未提交副作用不收费、不发生；
5. 同一输入和配置在支持的宿主上得到相同结果与 work。


## 实现附录：阶段 3.16 迭代与固定长度解构

核心只使用 `ReturnPayload::Value(Value)` 与 `ReturnPayload::Vacuum` 表达内置 next 的有值/无值结果，不引入独立的 IterationOutcome，也不把真空加入 Value。普通原生调用同样经 CallContinuation 完成。调用 continuation 分为 `on_value: ValueRoute { destination, next }` 与 `on_vacuum: VacuumAction`；普通调用的真空动作是 `MaterializeNone`，迭代使用 `Branch { next }`。未来函数返回、result-else 和显式裸返回转发都可复用该控制边界，不需要额外的真空传播动作。

`ITER_RESET`、`ITER_NEXT`、`ITER_DROP` 各收指令基础成本 1。迭代器不是公开脚本值；VM 只按 CodeUnit 中实际循环数量分配稠密内部槽，不为无循环程序创建迭代槽或收取初始化 work。reset 防止循环重入续用旧游标，drop 在正常退出、break 和销毁路径释放内部状态。

list/tuple 保持活视图，每个实际读取元素计原生 work 1；dict 在开始迭代时逐键复制快照，每复制或读取一个键各计 1；str 每读取一个码点计 1，并分配一个长度为 1 的新字符串。所有源 Handle、快照和新字符串都进入 Trace；pending、驻留游标、普通 dispose 与增量 DisposalJob 共用释放规则。

固定长度解构复用 next 的 ReturnPayload，但由 Unpack 驱动器解释：提前 Vacuum 为 `value_error`，期望数量后的 Vacuum 为成功，额外元素为 `value_error`。解构目标槽按实际数量进入 CodeUnit 操作数表和活性分析；嵌套目标使用后续 Unpack，不使用异常或寄存器空槽判断正常结束。

`for/else` 只由 Vacuum 出口进入；break 经 IterDrop 跳过 else。`range` 不属于本阶段，仍是待补全的普通列表内建。

## 实现附录：阶段 3.17 list/dict 推导式

最小编译器支持 list 和 dict 推导式，包括多个 `for`、每个 `for` 后的多个 `if` 以及固定长度嵌套目标解构；集合推导式和生成器表达式仍为语法错误。最外层可迭代表达式在外层作用域求值一次，再创建空结果容器并进入推导式作用域。后续可迭代表达式、条件、结果元素以及 dict 的键和值按规定从左到右求值。

推导式目标使用编译期局部名字到普通临时寄存器的映射，读取名字时先查当前及外层推导式，再查外层程序变量；写入目标只查当前推导式，因而不会覆盖同名外层绑定。局部名字不进入 CodeUnit 的永久变量表，其值在表达式结束后由既有活性分析停止保留。每个推导式子句复用 `ITER_RESET`、`ITER_NEXT`、`ITER_DROP` 和双路由 CallContinuation，条件失败跳回当前子句的 next；多层子句按逆序关闭，不另建迭代协议，也不使用宿主递归执行嵌套循环。

`LIST_APPEND` 收指令基础成本 1 和 ListAppendJob 入口 1，每实际复制一个扩容前的既有元素计 1，写入新元素计 1。需要扩容时先按新缓冲实际容量计入 VM scratch，再逐元素浅拷贝；只有最后写入时才把新缓冲所有权并入原序列 receipt 并释放旧容量的 live 账，累计分配不退款。work 拒绝发生在复制或写入前，abort 保留原列表并释放未完成的新缓冲；目标、新元素和已复制引用全部进入 Trace。结果长度在追加前检查；当翻倍的扩容容量超过逻辑上限时，回退到实际所需容量，不得因此拒绝仍在上限内的结果。

dict 推导式复用 `SET_INDEX` 与 DictAccessJob 的哈希、探针、扩容和写入成本；重复键保留首次插入位置和后写入的值。空结果容器仍复用既有 BuildSequence/BuildDict 成本。新增一致性用例不使用 `range`，后者继续留到内建补全阶段。

## 实现附录：阶段 3.18 基础函数与显式帧栈

每个 `def` 生成独立函数 CodeUnit，参数和局部名字在函数体生成前预声明；未命中的读取通过 `LOAD_GLOBAL` 读取根帧寄存器，不把根寄存器编号当作当前帧编号。所有函数 CodeUnit 的常量、活性图和操作数表均进入同一 CompiledProgram 的 Trace 与销毁路径。`max_emitted_instructions` 按整个 CompileSession 的实际发射总数累计，不能通过拆分函数 CodeUnit 绕过。

`MAKE_FUNCTION` 收指令基础成本 1 和 FunctionBuildJob 入口 1，每实际保存一个默认参数值计 1。函数对象逻辑字节为 `64 + size_of::<Value>() * actual_default_capacity`；默认值在定义环境从左到右求值一次并浅保存。默认参数操作数先完整求值、收集寄存器，再连续写入操作数表，容器元素和嵌套调用不得交错父级区间。函数相等按 Handle 身份，函数不可作为 dict 键。

`CALL` 收指令基础成本 1 和 FunctionCallJob 入口 1。参数绑定槽初始化每槽计 1；每个实际检查的关键字候选参数名计 1；每个实参绑定计 1；每个检查或填充默认值的参数计 1；新帧每个逻辑寄存器和内部迭代器槽初始化各计 1；每个参数写入新帧计 1。缺参、多参、未知关键字和重复绑定使用 `arity_error`，重复显式关键字标签、位置实参跟在关键字后为编译期 `syntax_error`。

帧逻辑字节为固定 64 字节加实际寄存器与内部迭代器容量。调用者按链式 Frame 保存，根帧单独保存，因此 `LOAD_GLOBAL` 只收指令基础成本 1，不扫描调用链。`max_frames` 包含根帧，在安装新帧前沿 AccountRoute 检查；递归通过 VM 帧切换执行，不调用宿主递归。CALL 只有在被调用者返回并完成调用 continuation 后才退休。

`RETURN` 收指令基础成本 1；返回清理每个实际迭代器槽、寄存器槽和帧 receipt 各计 1。裸返回和自然结束产生 Vacuum，带值返回产生 Value；普通调用 continuation 将 Vacuum 物化为 None。返回清理期间调用者已恢复，被调用者 Frame 由 pending Job 持有；清理 Job 只追踪 payload 和尚未拆除的迭代器，不把已经死亡的寄存器槽继续当作 GC root。`STOP` 只用于根帧并收指令基础成本 1。

挂起调用者、根帧、部分初始化的新帧、函数默认参数和返回 payload 全部接入 Trace、普通 dispose 与增量 DisposalJob。调用和返回的每个续跑片最多计一个工作单位；精确 `k-1/k`、调用深度、逐步 GC 和嵌套 VM 中运行函数的销毁均有专项测试。


## 实现附录：阶段 3.19 闭包、完整参数与装饰器

函数定义统一注册到整个 CompileSession，嵌套 CodeUnit 使用稳定的全局定义编号。编译器先分析当前作用域的声明、读写和捕获，再生成函数体；作用域分析按实际访问的名字声明、引用和外层候选计 compile work。声明前读写、参数冲突、重复声明、缺失的 `nonlocal` 绑定及中间 `global` 屏障均为 `syntax_error`。

当前所有函数局部绑定都使用 Cell 对象，根模块绑定仍使用根帧寄存器。Cell 的逻辑字节为固定 64；函数对象逻辑字节改为 `64 + size_of::<Value>() * actual_default_capacity + size_of::<Handle>() * actual_capture_capacity`。帧另按实际 Cell Handle 容量计入逻辑字节。每次调用每创建一个局部 Cell、保存一个继承捕获 Handle 各计 work 1；参数写入对应 Cell 每槽计 1。局部 Cell 从创建起归 VM 所有，返回时不随死亡帧强制释放，是否存活由闭包对象图决定。

`MAKE_FUNCTION` 除默认参数外，每实际保存一个捕获 Handle 计 work 1。`LOAD_CELL`、`STORE_CELL`、`LOAD_GLOBAL` 和 `STORE_GLOBAL` 都是 O(1) 指令，各收指令基础成本 1；未初始化 Cell 读取为 `name_error`。普通读取捕获与 `nonlocal` 写入使用同一 Cell，不复制外层值。

`CALL` 先以实际显式操作数数量预留临时位置 list、关键字 dict 和可选的输出 kwargs dict；这些容器按既有实际容量公式计 live heap，哈希表每个初始化槽计 work 1。直接位置实参复用 ListAppendJob，`*iterable` 复用 NextJob 并逐项追加；直接关键字和 `**dict` 逐项复用 DictAccessJob，字符串键的哈希、探针、迁移与写入按既有规则收费。普通关键字名编译为字符串常量，和动态展开键走同一路径。重复动态关键字在发现时产生 `arity_error`，此前已经完成的展开和分配收费保留。

位置绑定和默认值检查仍每项计 work 1；关键字候选名按长度检查或实际比较的字节逐项计 work 1，不做免费的整段宿主字符串比较。`*args` 的结果 tuple 按实际剩余位置数分配，每复制一个元素计 1；未知关键字只有函数声明 `**kwargs` 时才写入输出 dict。参数展开和绑定完成后才安装新帧。临时参数容器、迭代快照、部分结果、Cell 和捕获 Handle 均进入 Trace、abort 与 VM 最终清理。

装饰器表达式按源码从上到下各求值一次，函数创建后按逆序产生普通 `CALL`，没有免费或特殊的装饰器调用通道。名字和索引增强赋值复用既有读取、二元运算与写回指令，分别计量；作用域声明决定最终写入根寄存器、当前 Cell 或捕获 Cell。

本阶段继续以逐片 GC、多个挂起点销毁、嵌套递归、装饰器透明转发及精确 `k-1/k` work 测试验证账户与对象图。Cell 全覆盖是现阶段的保守实现，不代表后续不能对未捕获局部变量做寄存器优化。


## 实现附录：阶段 3.20 record、schema 与契约

Schema 的逻辑字节为 `64 + size_of::<SchemaField>() * actual_field_capacity`，Record 为 `64 + size_of::<Value>() * actual_field_capacity`；字段名是独立 String Handle，不在 schema 内重复保存文本字节。函数对象另按 `size_of::<Option<Contract>>() * actual_parameter_contract_capacity` 计入契约槽。CodeUnit 的 ContractOperand 与 FieldOperand 按实际容量和元素大小入账。

`MAKE_SCHEMA` 收指令基础成本 1 和 SchemaBuildJob 入口 1，每保存一个字段名/契约对计 work 1。`MAKE_FUNCTION` 每解析一个参数或返回契约槽另计 work 1；内建契约直接编码，schema 契约在定义环境求值并保存 Handle，非契约值产生 `contract_error`。字段名和普通关键字名继续使用既有字符串常量成本。

Schema 调用复用 `CALL` 的参数展开、临时容器、关键字比较和绑定成本，不安装函数帧，也不消耗 `max_frames`。字段缺失、过多、未知或重复绑定使用 `contract_error`。构造 Record 后每字段启动契约检查；普通函数在参数写入 Cell 后逐参数检查，返回帧在拆除前检查返回值。裸返回按 None 检查，但成功时仍保留 Vacuum。

ContractCheckJob 每检查一个值/契约节点计 work 1；schema 字段名查找复用 CompareJob 的入口和逐码点比较成本，每命中一个字段后递归进入对应子契约。任务栈按 64 项增长并按实际容量计入 scratch，完成和 abort 释放。任意深度的嵌套契约不使用宿主递归。

`GET_ATTRIBUTE` 和 `SET_ATTRIBUTE` 各收指令基础成本 1；字段候选按长度检查或实际比较的字节逐项计 work 1。字段写入复用 ContractCheckJob，未知字段为 `attribute_error`。`CHECK_CONTRACT` 复用 CallContinuation，检查通过后才继续带注解赋值的写回。

`wrap` 收原生调用入口和参数绑定成本，先检查 schema/dict 类型及精确字段数，再逐项复用 DictAccessJob 和 ContractCheckJob。`unwrap` 分配 dict 和哈希表，每初始化一个表槽计 work 1，再逐字段复用 DictAccessJob；字段名和值均浅拷贝。完成的新 record/dict 移交 VM 所有权，失败或 abort 释放部分输出。

Schema/Record 深比较复用 DeepCompareJob：每访问结构节点、字段候选和字段值按既有节点与字符串比较规则收费，字段声明顺序不参与 schema 相等。渲染复用固定 64 帧的 SequencePrintJob，字段名、标点、契约名和嵌套值逐字节收取 work/output；record 和 schema 循环分别显示 `record(...)`、`schema(...)`，深度降级规则不变。

新增 pending 的契约现场、schema 字段名、嵌套契约、record schema 与字段值全部进入 Trace、普通 dispose 和增量 DisposalJob。专项测试覆盖逐片 GC、多个中止点、精确 `k-1/k` work，以及每个续跑片最多一个工作单位。


## 实现附录：阶段 3.20a 诊断标签与自有诊断数据

CompiledProgram 保存独立的诊断标签表。普通注解标签只含文本；`class` 结构标签另含字段名到注解标签 ID 的映射。每个新标签和字段文本按实际字节计入持久编译产物，查找已有标签按实际候选项计 compile work。标签 ID 保存在 ContractOperand、Call、NativeCall(wrap)、GetAttribute、SetAttribute 和函数定义中，不进入 Value、对象相等或活性寄存器集合。

标签环境的名字查找、捕获、赋值和分支合流按实际处理的名字计 compile work。`if` 仅合并完全相同 ID；`while/for` 的头部和出口清除按实际赋值目标计量。循环与分支不新增运行期指令，因此不改变既有执行 work。

DiagnosticData 自有动态错误文本，静态错误仍使用 `&'static str`，无需为普通错误分配诊断对象。结构诊断复用 SequencePrintJob 和 TextRenderSink，schema/record 形状、字段名和实际类型按既有节点及文本字节收费；复制到自有文本时每字节另计 work 1。临时 String Handle 在复制后立即释放，失败时同时中止 PrintJob 和 sink。动态文本不再引用 VM 堆，因此错误返回和程序销毁顺序不会使其失效。

构造错误按 schema 调用标签显示 `P()`，字段错误按表达式标签的字段映射显示注解标签；没有可靠映射时使用结构文本。参数、返回值、带注解赋值、成员字段和 `wrap` 均复用同一诊断渲染路径，不建立第二套未计量格式化器。跨 VM 标签脱敏不属于本阶段，后续必须与 addon 的名称可见性一起设计。


## 实现附录：阶段 3.21 异常展开与清理

CodeUnit 新增静态 ExceptionHandler 表、裸 raise 的词法异常作用域操作数和逐指令源码行号。处理项按实际容量乘 `size_of::<ExceptionHandler>()` 入账，作用域操作数与行号均按实际容量乘 4 字节入账；每个生成处理项或作用域操作数计 compile work 1。异常过滤在编译期展开为单个 kind 或 catch-all，不使用运行期名字查找或动态表达式求值。

每个逻辑帧按实际异常槽容量乘 `size_of::<Option<Error>>()` 入账，每初始化一个异常槽计 work 1。VM 另维护与帧切换同步的诊断栈视图，按实际 `TraceFrame` 容量计入 VM scratch；扩容量在帧变更前收费，容量保留到 VM 销毁。逻辑指令行号只描述安全源码位置，不包含宿主路径或 traceback。

`RAISE` 收指令基础成本 1。带消息时 RaiseJob 入口另计 1，每实际复制一个 UTF-8 字节计 1；裸 raise 入口另计 1，并按词法作用域链从内到外每实际检查一个槽位计 1。类型错误和没有活动异常的检查保留已收成本。诊断文本和已捕获栈在内部共享不可变数据，保存、重抛或进入 finally 不深拷贝长消息或整条栈。错误首次出现时逐帧捕获，每帧计 work 1；恢复捕获 continuation 不重复指令基础成本。

展开器每实际扫描一个静态处理项计 work 1。无匹配函数帧通过 FrameReturnJob 的无契约丢弃路径拆除，每个迭代器槽、寄存器槽和帧 receipt 沿用返回清理成本；该路径不完成调用 continuation。`UNWIND`、`ENTER_FINALLY`、`FINISH_FINALLY` 各收指令基础成本 1。finally 保存正常、异常或提前退出原因，return payload 进入 Trace；清理中的新原因替换旧原因，不重复进入当前保护区间。

只有带异常绑定的命中处理器构造脚本 Record。ExceptionRecordJob 复用普通 Schema、Record、String、List 和 BigInt 分配；每个固定字段名、kind、消息和函数名按实际 UTF-8 字节各计 work 1，每保存一个 schema 字段、帧字段、帧列表元素或异常字段计 1。行号整数复用 BigInt 账。所有部分对象进入 Trace、abort、普通 dispose 和增量 DisposalJob；失败产生的新资源错误不被当前 VM 捕获。

异常 record 是安全副本，其后续修改不改变内部错误。子 VM 错误跨入父级时重新捕获父层调用栈，并脱敏子层契约/属性标签；这一重建按父层实际帧和文本构造计费。专项测试覆盖逐片 GC、捕获/展开/record/finally 中途销毁、精确 `k-1/k` work，以及每个续跑片最多一个工作单位。



## 实现附录：阶段 3.23.1 工作区数据模型与路径协议

空工作区对象的固定逻辑字节为 64。新增文件的堆分配按 `size_of::<WorkspaceFile>() * actual_file_capacity + actual_path_byte_capacity + actual_text_byte_capacity` 增加同一 VFS receipt；工作区存储配额则独立按每文件 `64 + normalized_path_utf8_octets + text_utf8_octets` 计算，不能把这两个口径合并。文件正文读取不返回内部缓冲，而是沿当前 AccountRoute 分配普通 String 并逐字节复制。

`read_file` 和 `path_exists` 各收逻辑指令基础成本 1、原生入口 1 和参数绑定 1。PathNormalizeJob 入口另计 1，每个实际读取的源路径 UTF-8 字节计 1。规范化只追加 `/`、忽略空段和 `.`、弹出 `..` 的前一段，并在根处钳制；相对和绝对路径都从工作区根开始。路径输出和分量栈按实际容量持有 scratch 收据，完成查询或 abort 时释放。

当前文件项使用可增量扫描的扁平模型，不在单次宿主调用中哈希或比较整条长路径。查询每个实际比较的路径字节计 work 1，每个完成检查的候选文件项计 1。精确文件匹配表示文件存在；严格路径前缀后接 `/` 表示隐式目录存在。`path_exists` 对根直接返回 true；`read_file` 对根或隐式目录报 `is_directory`，扫描结束没有匹配则报 `file_not_found`。读取正文每字节复用 `write_render_byte`，同时计 work、维护码点数并检查文本上限，不写 stdout。

VM 句柄到工作区是 Trace 所有权边，工作区不反向强引用 VM。RootSession、嵌套 VmRunJob、pending 路径/读取任务和增量 VM 遍历都覆盖该边。路径 scratch、部分输出 String 和工作区对象分别进入 abort、普通 dispose 与 DisposalJob；文件归属子账户时，其收据先于子 Account 注销释放。专项测试覆盖 Unicode 与根钳制、父子隔离、成功读取、三项文件限制、逐片 GC、预算中止和最终 live heap 归零。



## 实现附录：阶段 3.23.2 基本文件变更

`write_file` 收逻辑指令基础成本 1、原生入口 1 和两个实参绑定各 1；`delete_file` 对应一个实参绑定。路径规范化沿用阶段 3.23.1 的入口和逐源字节成本，候选文件按每个实际比较字节及每个完成检查项各计 work 1。写入正文每实际复制一个 UTF-8 字节计 1，并增量维护码点元数据；正文来自已经合法的 Sericite String，不调用宿主整段编码器。写入和删除的实际提交各计 work 1，候选命中与删除提交不在同一片重复合并收费。

写入先以 NormalizedPath 的收据持有路径缓冲，再把 `size_of::<WorkspaceFile>()`、正文实际容量和新文件所需的文件表容量增量计入同一临时 AllocationReceipt。内存预留在对应片执行前完成，不预付后续复制 work。提交时临时收据字节并入 VFS receipt；覆盖项的旧 `size_of::<WorkspaceFile>() + old_path_capacity + old_text_capacity` 同时从 live 账释放，累计分配不退款。提交前失败或 abort 释放临时收据；已扩容但尚未提交的文件表收缩到旧容量。提交后不再执行可能失败的路径、配额或分配步骤。

总存储投影按覆盖前后每文件 `64 + path_utf8_octets + text_utf8_octets` 计算。文件数、单文件和总存储只在投影超过限额且超过对应当前量时拒绝，允许已有超限工作区收缩。`file_limit_error` 与 work/live heap 耗尽保持不同错误类别。

`delete_file` 使用 `swap_remove` 常数时间移除文件项，按旧文件实际路径、正文和结构容量回退 live 字节；文件表容量保留在 VFS receipt 中，后续文件可复用。隐式目录没有独立对象或元数据，最后一个引用其前缀的文件删除后自然消失。文件系统变更期间，RootSession、嵌套执行现场和 pending mutation 都追踪源字符串及工作区；销毁严格先拆除执行器，再释放工作区。专项测试覆盖逐片 GC、每片最多一个 work、覆盖时 work/heap 失败、文件槽预留后失败、嵌套逐点中止、配额拒绝后的旧内容以及删除后的精确 live 回退。



## 实现附录：阶段 3.23.3 单项目录与文件操作

`make_dir` 和 `list_dir` 各收指令基础成本、原生入口和一个实参绑定；`rename_file`/`copy_file` 各绑定两个实参。每次路径规范化沿用既有入口和逐源字节成本。PathClassifier 统一识别文件、隐式/显式目录和父文件冲突，每个实际比较字节及完成检查的候选项各计 work 1，防止不同内建使用不同目录规则。

`make_dir` 按目标路径的每个分量依次分类。每个新增目录按实际复制路径字节计 work 1，加入准备批次再计 1；已存在的隐式或显式父目录不复制。准备收据覆盖 `WorkspaceDirectoryBatch`、目录 Vec 实际容量、每条路径实际容量和新增批次槽容量。配额检查与全部准备完成后，提交计 work 1 并执行一次常数时间 `push`，没有逐目录可见的中间提交。abort 释放准备收据并收缩批次槽。

`list_dir` 的目标分类与目录项枚举分属不同调度片。文件路径在第一个下级 `/` 处合成隐式目录项，直接文件和显式目录也产生候选项；每个实际前缀/名称字节和候选项检查按 1 计量。去重逐个比较已保留名称，唯一项加入发现缓冲计 1，缓冲按 `size_of::<DirectoryEntry>() * actual_capacity` 持有 scratch。按去重后的数量分配 List，因此大量同目录文件不会虚增 `max_sequence_length` 用量。

每个结果名称分配普通 String 并逐字节复制，写入列表元素计 1。排序使用显式插入排序，每对候选先计 1，再按实际比较字节计 1，交换为常数时间。结果列表、名称 Handle 和创建 Handle Vec 的实际容量均入账；完成时创建清单及其 AllocationReceipt 移交 VM，失败或中止释放发现缓冲、部分名称、列表和所有权容量。

`rename_file` 不复制正文，两个路径扫描结束后按旧文件项释放与新路径增长计算存储投影，提交计 work 1 并常数时间替换路径。新路径收据并入 VFS，旧路径容量从 live 账释放，文件项、正文、文件数和单文件大小不变。`copy_file` 每复制一个正文字节计 1，准备独立 `WorkspaceFile` 与文件槽，提交计 1；任何失败都不提交目标。专项测试覆盖隐式目录去重、Unicode 排序、提交前不可见、逐片 GC、每片最多一个 work、列表逐点中止、移动/复制失败恢复和精确路径内存回退。



## 实现附录：阶段 3.23.4 递归目录操作

`delete_dir` 使用一个路径实参，`rename_dir`/`copy_dir` 使用两个路径实参，分别沿用指令、原生入口、参数绑定和逐路径规范化成本。源/目标分类与目标位于源内部的检查逐字节计量。根目录保护、已有目标、父文件和源内目标均在构造结果前拒绝。

计划阶段逐个扫描文件与显式目录项，每个路径比较字节和完成候选项计 work 1。按源路径与目标后缀计算最终文件数、最大单文件 UTF-8 大小和存储投影；目录计划数组按实际容量持有 scratch，初始化每项计 1。最终文件数、单文件和总存储沿用“只拒绝增长”的限额规则，删除允许收缩。

构造阶段准备完整的新文件表和目录批次表。文件表、批次表和每批目录 Vec 按最终长度预留，实际容量进入 PreparedWorkspaceTree 收据。每条新路径和正文缓冲逐字节复制并各计 work 1，每个结果文件、目录或非空批次提交到准备表再计 1。复制操作同时构造源项和目标项，移动只改变子树路径，删除跳过源子树；未涉及项也复制到新结果表，因此本步递归操作成本覆盖整个最终工作区，而非只覆盖源子树。

最终提交计 work 1，以常数时间交换文件表和目录批次表，并把 VFS receipt 替换为固定开销加准备表实际字节。旧表被替换部分的 live 字节沿原 AccountRoute 释放，准备表不做二次收费。计划 scratch 在成功时释放，失败或 abort 同时释放计划与准备表。专项测试覆盖空显式目录、嵌套后缀、根与源内目标、提交前不可见、每片最多一个 work、逐片 GC、work 耗尽后的原树保留及已有超限文件复制拒绝。



## 实现附录：阶段 3.23.4a 所有权与临时容器硬化

`MeteredVec<T>` 的逻辑字节为 `size_of::<T>() * actual_capacity`。`try_reserve` 先按请求增加收据，再按 Vec 报告的实际新增容量补账；预留失败回退本次收费，实际容量补账失败时缩回旧容量并回退请求。该容器用于临时发现/去重缓冲、Sequence 创建清单以及 VM 的 receipt Vec。`into_parts` 将 Vec 与收据一并移交，不能直接丢弃 Vec 而保留一份无对应缓冲的收据。

原生 Job 以 `CreatedObjects` 表示创建结果。VM 的每个 `CreatedBatch` 按 `64 + size_of::<Handle>() * actual_handle_capacity` 入账，64 是本批固定逻辑开销。接管时 Job 的 Vec 原样成为 VM 持久存储，不执行 `owned.extend` 或额外整批复制；新批次链接到旧批次之前，保持逆序销毁。`owned.push` 按同一公式增长当前批次，预留及实际容量补账失败遵循统一回滚协议。

接管需要补齐容量或批次固定开销时，如果资源被拒绝，本批全部新 Handle 和收据立即释放，不留下无主的脚本对象。批次中的 Handle 全部弹出后，先释放该批收据，再链接上一批。`receipts` 计量 Vec 的自身容量收据在元素收据全部弹出后继续保留，最后由 `has_receipts`/`pop_receipt` 释放。专项测试检查原创建缓冲直接接管、实际容量可能大于请求、`owned` 扩容、接管失败清理、多批次子账户注销和空 receipt Vec 的最终归零。



## 实现附录：阶段 3.23.5 宿主文件预置与入口

宿主工作区构造要求 `source` 与 `entry_file` 恰好存在一个。文件按请求顺序逐个执行，不对原始路径建立宿主字典或自行规范化。每个路径和正文先分配普通 String，并通过 `write_render_byte` 逐字节收取 work、维护码点和检查文本限制；随后复用 WorkspaceMutationJob，支付路径规范化、候选扫描、正文复制和提交成本。全部临时 String、路径 scratch 和 PreparedWorkspaceFile 都由 root AccountRoute 持有，失败时中止 Job 并释放本项输入；构造失败不留下可从外部继续驱动的 HostSession。

多个原始路径可以规范化到同一文件，后项按普通 `write_file` 覆盖前项；文件/目录冲突、文件数、单文件和总存储限制不另建宿主专用规则。预置的 work 计入 root 运行账户，root 编译仍使用独立 CompileSession，二者不相抵或退款。

`entry_file` 先分配路径 String，再复用 WorkspaceQueryJob 的规范化、分类和逐字节读取成本。读取得到的入口文本提交给 root 编译器；文件缺失或目录错误发生在编译前，编译配额不消耗，入口语法错误仍返回编译期错误。内联源码与入口文件最终共用同一个 `RegisterVm::with_workspace` 执行路径。

WASM 工作区请求由长度前缀 UTF-8 文本、程序种类和文件数组成。解析器检查所有长度和边界、完整消费输入并限制在 64 KiB 宿主缓冲内；文件数必须在实际请求可容纳的范围内，不能仅凭声明数量进行巨大分配。Python 只编码请求，路径与文件语义全部由 Rust 核心执行。

预置只作用于 root。子 VM 仍创建独立空白工作区，兄弟 VM 不共享文件；已有工作区在输入等待、重复 `run` 和销毁路径中持续遵守既有对象图和收据规则。共享用例同时由参考引擎和 WASM 新引擎执行，覆盖 Unicode、规范化覆盖、入口读取与编译错误、宿主准备冲突、父子/兄弟隔离、输入等待和重复运行。



## 实现附录：阶段 3.24 分离 VFS 与所有权移交

原生函数和原生方法使用关闭接口签名。实参表达式仍按源码从左到右求值，编译器再把寄存器重排到固定参数槽；未提供槽使用哨兵，不进入寄存器活性位图。未知关键字、位置/关键字重复、过多参数和序列/映射展开保留为运行期 `type_error`，直接重复关键字仍是编译期语法错误。编译期每个实际关键字与候选名的比较计 compile work 1，写入每个固定参数槽计 1；运行期沿用各原生操作的入口、实际参数绑定和 Job 成本。

`VFS()` 收原生入口 1，分配一个 64 字节 Detached VFS 并返回句柄。VFS 文件方法收与对应文件内建相同的入口和绑定成本，随后复用同一 Workspace Job，不建立另一套未计量文件实现。VFS 身份比较、truthiness、`<VFS>` 渲染、不可哈希和通用销毁与其他 Handle 值一致。

`VM(source=..., fs=...)` 先复制源码，`VM(entry_file=..., fs=...)` 先以 WorkspaceQueryJob 读取入口，再进入既有嵌套编译。入口读取发生在子账户创建前，编译失败不会消费 VFS。创建完成时，每个既有文件计调用方 work 1，用于检查目标文件大小限制；目标文件数和总存储使用已保存的工作区元数据。随后以常数时间移动文件表、目录表和存储量，不复制路径或正文。

移入创建一个新的 Attached 堆对象，旧 VFS Handle 成为保留 64 字节固定开销的 Consumed tombstone。账本按旧路由与新路由的并集计算净 live/object 变化：共享祖先只增加新对象固定 64 字节和一个对象，目标子账户承担完整迁入 live 收据，旧路由只释放被移出的载荷。所有账户先检查净投影，再统一提交；累计分配只计新对象实际 64 字节。堆槽预留失败或任一账户拒绝时不改变旧对象，预留后失败会归还槽位。

`take_fs` 收原生方法入口 1，只允许 Done、Error、ResourceExhausted 和 Terminated。取回不分配新 VFS 对象：同一工作区 Handle 改为 Detached，收据路由从子账户迁回调用方。共享祖先净 live/object 不变，旧子账户释放相应量，累计分配不变。VmObject 与保存的 RegisterVm 同时解除依附，之后销毁 VM 不再拥有该工作区。

调用方 VM 在实际取回前为返回 Handle 预留一个 owned 槽；预留失败发生在状态改变之前。成功后的寄存器写回不再扩容。Pending 的 fs、入口输出、VM 输出和显式 Detached 工作区均进入 Trace，失败/abort 只释放自己拥有的新对象，不释放仍归外部句柄所有的 Detached VFS。专项测试覆盖净账、目标拒绝、全部文件方法和关键字、旧别名失效、编译/入口失败、非终态取回、取回后销毁、逐片 GC、返回槽预留失败及最终 live 归零。
