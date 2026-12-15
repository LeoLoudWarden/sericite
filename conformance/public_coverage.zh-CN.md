# 公开行为覆盖矩阵

本文是 3.33.2 建立的覆盖基线，服务语义收口与评审。它回答每个公开主题的规范出处、参考测试、当前证据和仍需补强的组合；不按测试数量声明语言完成率。主题总览见[覆盖视图](coverage.zh-CN.md)，已决定的新旧差异见[已接受语义差异](../spec/differences.zh-CN.md)。

## 证据类别

- **共享**：`cases/semantics/` 中由参考引擎和新引擎共同执行的 JSON；精确名单归 `next_support.json`。
- **Rust**：直接验证工作、内存、continuation、GC、销毁和跨 VM 不变量的 Rust 测试。
- **Python**：经真实 WASM 执行公开宿主接口的测试。
- **差异**：新旧行为有意不同，使用 `tests/python/test_semantic_differences.py` 等 golden tests，不强行放进共享 JSON。
- **待补**：当前已有基础证据，但旧公开测试中的重要组合尚未明确投影。3.33.3 优先关闭高风险组合，后续仍可继续扩充。

旧测试中的 `_contexts`、旧 opcode、旧账户字段、CPython traceback 和 Python 近似对象大小属于实现内部，不因出现在旧测试文件中就要求迁移。

## 值、运算与文本

| ID | 公开主题与规范 | 参考测试来源 | 当前证据 | 待补或维护边界 |
|---|---|---|---|---|
| P01 | 值、字面量、真值：[语言参考](../sericite-0.23.1/docs/manual/scripting/reference/01-language.zh-CN.md#值与字面量) | `test_phase2.py`、`test_engine.py` | 共享 `values_and_operators`、`scalar_truthiness_and_comparison`；Rust `scalars`、`value` | 增加未绑定名字、字面量边界与封闭值类型组合 |
| P02 | 整数算术：[算术](../sericite-0.23.1/docs/manual/scripting/reference/01-language.zh-CN.md#算术) | `test_phase2.py`、`test_phase5.py` | 共享 `minimal_integer_execution`；Rust `integer_arithmetic`、`decimal` 的算法、预算和清理矩阵 | D01/D02 已接受；保持大整数与宿主阈值独立 |
| P03 | 浮点与混合数值：[浮点规则](../spec/semantics.zh-CN.md#浮点) | `test_phase2.py`、`test_phase5.py` | 共享 `floats_and_numeric_conversion`；Rust `float_core`、`float_language`、`float_parse`、`float_render` | D08 已接受；继续保留确定性、特殊值和混合比较边界 |
| P04 | 比较、成员与深语义：[比较与成员判断](../sericite-0.23.1/docs/manual/scripting/reference/01-language.zh-CN.md#比较与成员判断) | `test_phase2.py`、`test_phase5.py` | 共享 `deep_semantics`；Rust `deep_semantics` 覆盖循环、余归纳和收费 | 补充跨类型、循环 dict/record 与异常路径组合 |
| P05 | 字符串词法与文本：[Unicode 与字符串](../spec/semantics.zh-CN.md#unicode-与字符串) | `test_engine.py`、`test_phase2.py` | 共享 `basic_strings`；Rust `strings`、固定 XID 表与生成器测试 | D04/D05 已接受；保留非法转义、CR/CRLF、原始拼写与 Unicode 表版本证据 |
| P06 | f-string 与格式化：[格式化参考](../sericite-0.23.1/docs/manual/scripting/reference/01-language.zh-CN.md#f-string-与格式化) | `test_fstrings.py` | 5 个共享 f-string 文件；Rust `fstrings`、`format_*` 的精确舍入、配额和清理 | 补充异常恢复、嵌套动态 spec 与旧错误矩阵中的高价值组合 |
| P07 | 通用转换、`str/repr/bool`：[通用内建](../sericite-0.23.1/docs/manual/scripting/reference/02-builtins.zh-CN.md) | `test_constructors.py`、`test_phase2.py` | 共享构造、转换和渲染用例；Rust `conversion`、`output` | D01/D02/D04/D07 已接受；不迁移 CPython 额外输入形式 |

## 赋值、控制流与迭代

| ID | 公开主题与规范 | 参考测试来源 | 当前证据 | 待补或维护边界 |
|---|---|---|---|---|
| P08 | 赋值、下标、切片、解构：[赋值与切片](../sericite-0.23.1/docs/manual/scripting/reference/01-language.zh-CN.md#赋值索引与切片) | `test_tuples.py`、`test_phase2.py` | 共享 `sequences`、`iteration`；Rust `sequences`、`iteration` | **3.33.3 已补：多目标、嵌套解构、增强赋值和失败原子性组合** |
| P09 | if/while、break/continue/else：[控制流](../sericite-0.23.1/docs/manual/scripting/reference/01-language.zh-CN.md#控制流) | `test_phase2.py`、`test_phase3.py` | 共享 `basic_control_flow`、`control_flow`；Rust `control_flow` | **3.33.3 已补：嵌套循环、异常和 finally 的交叉** |
| P10 | for/range 与迭代视图：[控制流](../sericite-0.23.1/docs/manual/scripting/reference/01-language.zh-CN.md#控制流)、[range](../sericite-0.23.1/docs/manual/scripting/reference/02-builtins.zh-CN.md#range) | `test_phase2.py`、`test_phase5.py` | 共享 `iteration`；Rust `iteration`、`range` 覆盖活视图、快照与任意精度边界 | 保持迭代中修改、重复恢复和解构错误证据 |
| P11 | 列表/字典推导式：[推导式](../sericite-0.23.1/docs/manual/scripting/reference/01-language.zh-CN.md#推导式) | `test_comprehensions.py` | 共享 `comprehensions`；Rust `comprehensions` 覆盖作用域、GC 和销毁 | **3.33.3 已补：求值顺序、外层名字遮蔽和异常恢复** |
| P12 | 条件表达式与短路：[运算与求值](../sericite-0.23.1/docs/manual/scripting/reference/01-language.zh-CN.md#运算与求值) | `test_phase5.py`、`test_engine.py` | 共享控制流与标量用例；Rust 条件表达式精确 work 和每片 GC | 与异常、调用和推导式组合纳入 P09/P11 |

## 容器与封闭方法

| ID | 公开主题与规范 | 参考测试来源 | 当前证据 | 待补或维护边界 |
|---|---|---|---|---|
| P13 | list/tuple 构造与协议：[值类型方法](../sericite-0.23.1/docs/manual/scripting/reference/03-types.zh-CN.md) | `test_tuples.py`、`test_constructors.py`、`test_methods.py` | 共享 `sequences`；Rust `sequences` 的容量、浅拷贝、切片和清理 | **3.33.3 已补：方法参数矩阵、越界和浅拷贝边界** |
| P14 | dict 构造、哈希与视图：[dict](../sericite-0.23.1/docs/manual/scripting/reference/03-types.zh-CN.md#dict) | `test_methods.py`、`test_phase4.py` | 共享 `dictionaries`；Rust `dicts` 覆盖碰撞、迁移、快照与默认值 | D06 已接受；补充数值等价键、碰撞删除与非法键组合 |
| P15 | 十个 str 方法：[str](../sericite-0.23.1/docs/manual/scripting/reference/03-types.zh-CN.md#str) | `test_methods.py` | 共享 `builtins_and_methods`；Rust `string_methods` 覆盖全部方法、工作、限额与销毁 | **3.33.3 已补： None/默认参数、负边界和空串组合** |
| P16 | 安全渲染与共享/循环：[渲染规则](../spec/semantics.zh-CN.md#共享引用与循环渲染) | `test_phase5.py`、`test_records.py` | Rust `output`、`deep_semantics`；D07 Python golden test | 共享 JSON 只放新旧一致的循环行为；共享引用差异不伪装成双引擎用例 |

## 函数、契约与异常

| ID | 公开主题与规范 | 参考测试来源 | 当前证据 | 待补或维护边界 |
|---|---|---|---|---|
| P17 | 函数、参数、返回：[函数](../sericite-0.23.1/docs/manual/scripting/reference/01-language.zh-CN.md#函数) | `test_phase2.py`、`test_variadics.py` | 共享 `functions_basic`；Rust `functions` 覆盖帧、绑定、递归和回收 | **3.33.3 已补：参数展开、重复绑定、默认值与返回路径组合** |
| P18 | 闭包、global/nonlocal、装饰器：[词法作用域与闭包](../sericite-0.23.1/docs/manual/scripting/reference/01-language.zh-CN.md#词法作用域与闭包) | `test_closures.py`、`test_variadics.py` | 共享 `functions_and_closures`；Rust `functions`、跨 exec Home 测试 | **3.33.3 已补：闭包跨 exec、循环捕获和非法声明组合** |
| P19 | record/schema、构造与字段：[record 与 schema](../sericite-0.23.1/docs/manual/scripting/reference/01-language.zh-CN.md#record-与-schema) | `test_records.py` | 共享 `records`；Rust `records` 覆盖结构、构造中止和回收 | **3.33.3 已补：宽度契约、字段写入、wrap/unwrap 和错误责任位置** |
| P20 | 注解与诊断标签：[契约](../sericite-0.23.1/docs/manual/scripting/reference/01-language.zh-CN.md#契约) | `test_records.py`、`test_methods.py` | Rust `diagnostics`、`records`、跨 VM addon/import 测试 | **3.33.3 已补：标签合并、foreign 脱敏和参数/返回契约组合** |
| P21 | try/except/else/finally、raise：[错误参考](../sericite-0.23.1/docs/manual/scripting/reference/05-errors.zh-CN.md) | `test_phase3.py`、`test_phase5.py` | 共享 `errors`；Rust `exceptions` 覆盖跨帧展开和清理 | **3.33.3 已补：提前退出、嵌套 finally、重抛、静态过滤器和异常 record** |
| P22 | 资源错误来源与不可捕获错误：[资源来源](../sericite-0.23.1/docs/manual/scripting/reference/05-errors.zh-CN.md#资源错误的来源边界) | `test_phase3.py`、`test_phase5.py` | Rust `nested_resources`、`exceptions`、Python addon/host 错误测试 | **3.33.3 已补：父子资源错误可捕获性和不可捕获 kind 的脚本矩阵** |

## VM、IO、VFS 与模块

| ID | 公开主题与规范 | 参考测试来源 | 当前证据 | 待补或维护边界 |
|---|---|---|---|---|
| P23 | VM 构造、run、状态与销毁：[VM](../sericite-0.23.1/docs/manual/scripting/reference/06-vm.zh-CN.md) | `test_engine.py`、`test_phase3.py` | 共享 `native_vm_handles`、`nested_vm*`；Rust `native_vm`、`nested_resources`、`disposal_incremental` | 保持终态、失效句柄、嵌套销毁和空世界隔离证据 |
| P24 | exec 会话历史：[VM.exec](../sericite-0.23.1/docs/manual/scripting/reference/06-vm.zh-CN.md#vmexec) | `test_engine.py`、`test_closures.py`、`test_imports.py` | 共享 `vm_and_vfs` exec 用例；Rust `exec_vm`、`home`、`module_lifecycle` | **3.33.3 已补：编译失败保留现场、旧闭包读新绑定和等待替换组合** |
| P25 | 子 VM 配额与因果路由：[资源契约](../spec/resources.zh-CN.md#继承与因果路由) | `test_phase3.py`、`test_phase5.py` | Rust `vm_limits`、`nested_resources`、`addons`、`cross_vm_imports` | 新限额字段不做双引擎共享；保持 k-1/k、祖先去重和账户退休证据 |
| P26 | print/stdout/writer：[输出](../sericite-0.23.1/docs/manual/scripting/reference/06-vm.zh-CN.md#输出转发与缓冲) | `test_io.py`、`test_methods.py` | 共享 `output`、`session_io`；Rust `output`、`output_writer` | **3.33.3 已补：参数预检无半输出、writer 失败保留已提交输出** |
| P27 | input、等待和批量喂入：[input](../sericite-0.23.1/docs/manual/scripting/reference/02-builtins.zh-CN.md#input) | `test_io.py`、`test_phase3.py` | 共享 `input`、`session_io`；Rust `input`、`session_io` | 保持挂起不退休、不重复入口收费及批量失败无前缀 |
| P28 | 路径与文件基本操作：[文件与目录](../sericite-0.23.1/docs/manual/scripting/reference/04-files.zh-CN.md) | `test_vfs.py`、`test_io.py` | 共享 `vfs_read`、`vfs_mutation`、`vfs_host`；Rust `vfs` | **3.33.3 已补：失败保留旧内容、修复后重试和路径冲突组合** |
| P29 | 目录与递归操作：[目录操作](../sericite-0.23.1/docs/manual/scripting/reference/04-files.zh-CN.md#delete_dir) | `test_vfs.py` | 共享 `vfs_directories`、`vfs_recursive`；Rust 目录原子性和每片 GC | 保持递归目标位于源内部、根目录和隐式目录清理证据 |
| P30 | 分离 VFS 与排他移交：[VFS](../sericite-0.23.1/docs/manual/scripting/reference/07-vfs.zh-CN.md) | `test_vfs_transfer.py` | 共享 `vfs_ownership`；Rust `vfs_ownership`、transfer 测试 | **3.33.3 已补：多别名、失败不消费、终态和旧 home 拒绝访问** |
| P31 | 绝对/包/相对导入：[模块与包](../sericite-0.23.1/docs/manual/scripting/reference/01-language.zh-CN.md#模块与包) | `test_imports.py` | 共享 `modules`；Rust `absolute_imports`、`package_imports`、`relative_imports` | 增加导出优先、逗号绑定和修复后重试的共享证据 |
| P32 | 模块缓存、失败与跨 Home：[执行、缓存与失败](../sericite-0.23.1/docs/manual/scripting/reference/01-language.zh-CN.md#执行缓存与失败) | `test_imports.py`、`test_methods.py` | Rust `module_lifecycle`、`cross_vm_imports`、`import_test` | **3.33.3 已补：失败重试、循环链、定义 Home 和 foreign 脱敏共享矩阵** |
| P33 | addon 与定义环境：[addon 授予](../sericite-0.23.1/docs/manual/scripting/reference/06-vm.zh-CN.md#addon-授予) | `test_methods.py`、`test_phase4.py` | 共享授予函数用例；Rust `addons`、`bound_methods`；Python `test_addons.py` | **3.33.3 已补：重复授予、闭包 home、foreign 参数名与 writer 交叉** |

## 调试、宿主与生命周期

| ID | 公开主题与规范 | 参考测试来源 | 当前证据 | 待补或维护边界 |
|---|---|---|---|---|
| P34 | 单步与断点：[VM 调试](../sericite-0.23.1/docs/manual/scripting/reference/06-vm.zh-CN.md#vmstep) | `test_breakpoints.py` | Rust `debug_*`、`breakpoints`；Python `test_debug.py` | 3.33.5 增加长 continuation、异常和反复恢复的对抗组合 |
| P35 | 安全快照与观察：[观察契约](../spec/resources.zh-CN.md#失败与恢复) | `test_observation.py`、`test_breakpoints.py` | Rust `snapshots`；Python `test_observation_*.py` | 保持独立副本、事件顺序、重入和 tombstone；宿主历史队列属后续运行层工作 |
| P36 | 宿主 addon 与 HostCall：[addon 数据边界](../sericite-0.23.1/docs/manual/host-python/reference/04-addons.zh-CN.md) | `test_phase4.py`、`test_phase5.py` | Rust `host_calls`、`host_value`；Python `test_host_call.py`、`test_addons.py` | 3.33.5 增加非法响应、嵌套值和挂起期间销毁的对抗验证 |
| P37 | GC、dispose 与最终性：[对象图与回收](../spec/resources.zh-CN.md#对象图gc-与销毁) | `test_phase5.py`、`test_observation.py` | Rust `incremental_gc`、`liveness_contract`、`disposal_incremental`；Python GC tombstone | 3.33.5 做每片 GC/销毁汇总；公开宿主自动 GC 策略不属于本次语义矩阵 |
| P38 | 封闭语法与负能力：[编译期拒绝](../sericite-0.23.1/docs/manual/scripting/reference/01-language.zh-CN.md#编译期拒绝的常见形式) | `test_engine.py`、`test_closures.py`、`test_tuples.py` | 各主题共享负用例和 Rust 编译失败清理 | **3.33.3：集中补 dunder、动态属性、星号解构、链式比较和不支持语句** |
| P39 | 宿主公开配置与分发 | `test_cli.py`、`test_engine.py` 中仅公开部分 | Python `test_api.py`；CI wheel/sdist 安装与构件一致性 | CLI、完整宿主 VFS/output 回调和发布文档不属于 3.33 语义收口 |

## 3.33.3 的范围与结果

本步按 P08、P09、P11、P13、P15、P17–P22、P24、P26、P28、P30、P32、P33、P38 的高风险组合补充了 87 个共享用例。选择标准是跨子系统交互、失败恢复、隔离边界和旧公开测试已有明确预期，而不是把所有旧测试逐行翻译。

| 新增文件 | 用例数 | 主要覆盖 |
|---|---:|---|
| `exceptions_matrix.json` | 12 | try/else/finally、提前退出、嵌套清理、重抛、异常 record 与过滤器 |
| `negative_syntax.json` | 20 | dunder、链式比较、星号目标、封闭 schema/import/内建语法 |
| `functions_exec_addons.json` | 12 | 参数绑定、循环闭包、exec、重复授予、foreign 脱敏和契约 |
| `records_matrix.json` | 9 | 字段写入、宽度契约、wrap/unwrap、结构相等和 foreign 标签 |
| `methods_matrix.json` | 10 | 序列与字符串方法的默认参数、边界和错误 |
| `vfs_recovery.json` | 7 | 文件冲突原子性、目录清理、失败移交和终态恢复 |
| `modules_recovery.json` | 7 | 语法/运行失败重试、导出优先、独立环境、菱形缓存 |
| `control_assignment_matrix.json` | 10 | 链式/增强赋值、推导式求值顺序、循环控制和 print/writer 预检 |

新增用例同时暴露并修复了三处实现缺口：属性名以 `__` 开头时统一在 parser 拒绝；完全未定义的名字通过 `LOAD_NAME` 延迟到运行期产生 `name_error`；链式赋值使用独立 AST，右侧只求值一次并从左到右绑定。

P25、P34–P37 已有大量专门治理/宿主测试，本步未重复搬运；3.33.4 和 3.33.5 分别负责治理证据映射与对抗组合。P39 属发布范围决策，不通过语义用例收口。

## 明确不迁移的旧测试内容

- 直接读取或修改 `_contexts`、旧 `CodeUnit`、旧 opcode、旧 Python 帧对象；
- 断言 Python `instruction_count` 等于新 work，或沿用旧内存近似系数；
- 依赖 CPython AST、宿主 traceback、真实路径或 Python 反射；
- 测试旧 Python CLI 的每个内部辅助函数，而不是公开行为；
- 已由 `spec/differences.zh-CN.md` 接受的新旧差异。

这些测试可以作为设计线索，但不能通过复制其实现耦合来制造“覆盖完成”。


## 3.33.5 的对抗验证与收口

- `differential_fuzz.py` 以固定种子 3335 生成 120 个有效程序和 20 个无效程序，在独立参考进程与新 WASM 宿主中比较 stdout 和错误 kind。生成器覆盖算术、循环、函数/推导式、容器、嵌套 VM、exec 和封闭语法，可由 `--seed` 与 `--cases` 复现或扩展。
- `adversarial_budgets.rs` 对包含函数、循环、推导式、dict 和 print 的复合程序扫描 `0..required-1` 的每个运行预算，要求均以 work 耗尽停止且 VM/program 销毁后 live 为零，并验证 `required` 恰好成功。
- Python HostCall 测试增加空输入、截断值、尾随数据和未知响应类型，要求均成为可清理的 `addon_error`；另验证嵌套值深度和非法整数符号的结构预算。
- 扫描实际发现并修复了 FrameReturn 的收据清理顺序：现在先收 work，再 pop/release 收据；帧 abort 同时迭代清理 caller 链。该回归由逐预算测试持续约束。

至此，3.33 的语义证据工作收口：公开主题有矩阵、共享语义有双引擎执行、治理目标有真实映射、对抗验证可重复。后续宿主 GC 策略、观察历史、完整嵌入接口和发布文档仍按 `spec/status.zh-CN.md` 独立处理，不在本矩阵中伪装成已完成的发布能力。
