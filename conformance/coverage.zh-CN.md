# 覆盖视图

本文帮助实现者判断“哪些公开主题已有可执行证据，下一步缺什么”。精确到用例的支持状态以 [`next_support.json`](next_support.json) 和 `run_next.py` 的实际输出为准；逐主题的规范出处、参考测试、当前证据和 3.33.3 缺口见[公开行为覆盖矩阵](public_coverage.zh-CN.md)。本文按主题解释覆盖，不用通过数量代替语言完成率。

## 证据层级

- **共享语义用例**：参考引擎和新引擎都执行同一 JSON，比较 stdout、状态和错误。这是跨实现行为证据。
- **Rust 治理测试**：验证增量收费、预算边界、GC、销毁、原子提交和内存归属。它不能替代脚本级语义用例。
- **符号化治理用例**：`cases/governance/` 保留 13 个原始目标描述，不直接执行，也不单独计为通过；`governance_evidence.json` 将每个目标映射到真实 Rust/Python 测试，`test_governance_evidence.py` 校验映射完整性。
- **确定性差分与对抗验证**：`differential_fuzz.py` 以固定种子生成有效/无效程序并比较新旧公开结果；`adversarial_budgets.rs` 扫描复合程序的每个拒绝预算和精确成功预算。它们补充共享语料，但不替代公开覆盖矩阵。
- **未充分迁移**：旧版已有更多公开行为测试，但尚未全部转成共享 JSON。一个主题有用例通过，不表示该主题的所有公开边界都已覆盖。

## 按公开主题查看

| 主题 | 共享语义证据 | 主要 Rust 治理证据 | 当前缺口 |
|---|---|---|---|
| 标量、整数和浮点 | `minimal_integer_execution`、`values_and_operators`、`scalar_truthiness_and_comparison`、`floats_and_numeric_conversion` | 精确 work/内存边界、确定性对照、长运算中止和清理 | 当前清单无未支持项，但旧数值测试仍未全量迁移 |
| 基础字符串与词法 | `basic_strings` 含 Unicode 标识符、三引号、十六进制/八进制转义和续行；`builtins_and_methods` 覆盖全部十个 str 方法；`fstrings_basic` 与 `fstrings_conversions` 覆盖插值、转换、调试形式、嵌套和相邻字符串 | 固定 XID 样本、原始拼写不归一化、CR/CRLF、多行行号、非法标量清理、精确 compile work、拼接和比较；方法覆盖精确 work、结构与文本限额、逐片 GC、嵌套 VM 和任意前缀销毁；ASCII 转换覆盖展开限额、字段名和共享引用 | 当前清单无未支持项，旧词法边界仍需持续迁移 |
| 控制流 | `basic_control_flow`、`control_flow`，含条件表达式只执行选中分支 | 跳转修补、循环配额和退休指令；条件表达式覆盖优先级、异常、精确 work、逐指令 GC 和前缀销毁 | 当前清单无未支持项，旧控制流边界仍需持续迁移 |
| list / tuple | `sequences` 及深语义用例，含结构搜索和默认参数共享列表 | 容量、浅拷贝、切片、部分结果释放和 GC；方法覆盖绑定 receiver、精确 work、变更原子性、逐片 GC 和前缀销毁 | 当前清单无未支持项，旧序列与方法边界仍需持续迁移 |
| dict | `dictionaries`、`deep_semantics`，含 keys/values/items 插入顺序 | 碰撞、增量扩容、探针成本和循环回收；方法覆盖浅快照、default、删除碰撞链、精确 work、变更原子性、逐片 GC 和前缀销毁 | 当前清单无未支持项；NaN dict 键明确拒绝 |
| 迭代与解构 | `iteration` | 列表活视图、dict 快照、嵌套目标和切片中止；`range` 覆盖任意精度边界、精确 work、重复拒绝续跑、逐片 GC 和前缀销毁 | 当前清单无未支持项，旧迭代边界仍需持续迁移 |
| 推导式 | `comprehensions`，含两个 `range` 组合用例 | 独立作用域、增长配额、每片 GC 和销毁 | 共享 JSON 尚未覆盖旧推导式测试的全部边界 |
| 函数与闭包 | `functions_basic`、`functions_and_closures` | 参数绑定、显式帧栈、默认值、捕获、递归和每片 GC | 共享 JSON 尚未覆盖旧函数测试的全部边界 |
| record / schema / 契约 | `records` | 结构契约、宽度检查、诊断标签、构造中止和回收 | 诊断与跨层行为的共享覆盖仍需扩充 |
| 错误与异常 | `errors` | 静态过滤、跨帧展开、异常 record、finally、资源来源和清理 | 旧异常矩阵尚未全部迁入共享 JSON |
| print / input / stdout | `output`、`input`、`session_io` 中的 writer 转发与异常用例 | 输出配额、参数预检、等待恢复、非缓冲输出、stdout 复制、批量输入原子性、writer 完整文本/同步限制/精确 work 和逐片副作用；共享引用与循环渲染有独立语义测试 | 宿主 output 回调接口 |
| 嵌套 VM | `native_vm_handles`、`nested_vm`、`nested_vm_state`、`vm_and_vfs` 中的基础、复杂 `exec` 与授予函数用例，以及 `session_io` 的 writer 用例 | 编译归属、祖先配额、输入、销毁、后代槽、全部自定义子限额及收紧规则、编译初始化失败回滚、共享 Home 及其跨 exec 身份、旧模块收据释放、混合 home、失败恢复、长代码历史、授予闭包、caller/home 联合路由、writer 生命周期和每片 GC；`bound_methods` 覆盖普通函数化绑定、接收者 Cell、跨 VM 逃逸与精确 work | 调试接口 |
| 文件、目录和分离 VFS | `vfs_*` 系列 | 准备—提交、递归操作、失败所有权、账户净迁移和每片 GC | 宿主侧完整 VFS 句柄 API 不在当前共享语料中 |
| 模块与包 | `modules` 中 7 个用例均已支持 | `absolute_imports` 覆盖基础缓存、别名和独立 globals；`package_imports` 覆盖嵌套包、点号绑定、from 导出优先与子模块回退、逗号恢复和解析冲突；`relative_imports` 覆盖相对导入、包初始化子加载、入口根和定义 Home；`module_lifecycle` 覆盖完整循环链、菱形缓存、跨 exec、输入挂起、writer/帧限额失败和嵌套销毁；`cross_vm_imports` 覆盖独立世界、定义 Home、foreign 脱敏、配额、入口根和逐片 GC；`import_test` 覆盖失败重试与父子引用 | 模块主题已收口；宿主 FFI 见独立主题 |
| 通用内建和值方法 | 构造、转换、`range`、list/tuple/dict/str 方法、`str/repr` 等覆盖 | 对应长操作和错误路径有 Rust 测试 | 当前共享清单无未支持项，旧方法的完整参数矩阵仍需持续迁移 |
| f-string 与格式化 | `fstrings_basic`、`fstrings_conversions`、`fstrings_format_strings`、`fstrings_format_integers` 与 `fstrings_format_floats` 的 46 个用例由新旧引擎共同执行，覆盖插值、转换、调试、动态 spec、字符串、整数和浮点格式 | Rust 覆盖结构化扫描、精确 work/文本边界、ASCII 展开、宽度增长、整数符号/前缀/分组、字符值域、精确有理数舍入、二次舍入进位、极小浮点和任意精度整数、逐片 GC、前缀销毁及反复拒绝恢复 | 当前清单无未支持项，旧格式边界仍需持续迁移 |
| 单步、断点、快照与观察 | 脚本与 Python 宿主调试接口均已真实执行，覆盖长指令退休、函数边界、命中恢复、exec 重绑定、foreign、显式路径、宿主错误和独立副本；SCE1 全类事实事件与账户 ID 注册已覆盖单 root、嵌套树、宿主调用挂起恢复、非缓冲长输出和 writer 失败；按 ID 的后代只读快照、后代优先销毁顺序、root finalizer、GC tombstone、公开观察会话与 poll 已覆盖 | `debug_steps`、`snapshots`、`breakpoints`、`tests/python/test_observation_*.py` 覆盖首次初始化、反复 snapshot/step、循环命中、目标错误、销毁收据、显式/GC 销毁、物化失败清理、sink 故障隔离、深拷贝、重入、晚注册与计费一致性；核心独立 GC 另由 `disposal_incremental` 覆盖 | 宿主 output 回调尚未实现 |
| 宿主 FFI / addon | `vm_and_vfs` 的授予函数共享用例已支持 | Rust 覆盖定义环境、闭包与重复授予、caller/home 路由、跨 exec、诊断脱敏、销毁和逐片 GC；`host_calls` 覆盖 SCV1 往返、HostCall 等待与恢复、错误 ID 和待处理销毁；Python 覆盖自动注册与调用、嵌套值与大整数、独立副本、转授/exec、契约与宿主异常、BaseException 和重入 | 宿主 output/input 回调和完整宿主 VFS 句柄 API |

## 当前未支持原因

当前 `unsupported` 为空，共享清单中的 354 个用例全部由新引擎实际执行。后续新增暂不支持用例时，必须使用明确原因代码并在此同步记录；不能把未执行的用例列为 supported。

## 如何更新

新增共享用例时，先确认参考引擎通过，再把它恰好加入 `supported` 或 `unsupported`。只有新引擎通过 WASM 实际执行后才能列为 `supported`；改变原因代码时同步更新本文。

增加一个主题的少量用例不代表该主题完成。判断主题收口时，还要检查旧公开手册和旧测试是否仍有未迁移的可见行为，以及 Rust 治理测试是否覆盖预算、中途失败、GC 和销毁。

0.x 自定义子限额使用新资源字段，旧参考实现的选项名和资源口径不同，因此 `vm_limits` 只作为 Rust 治理证据，不加入双引擎共享 JSON，也不改变 `next_support.json` 的 supported/unsupported 清单。
