# 性能基准

这些脚本测量当前 Rust/WASM 引擎的不同路径。墙钟时间与 `work`、`compile_work`、退休指令数分别报告，不把它们混成同一种成本。

## 运行

```bash
uv run --locked python benchmarks/instruction.py
uv run --locked python benchmarks/workloads.py
uv run --locked python benchmarks/compile.py
uv run --locked python benchmarks/vm_creation.py
uv run --locked python benchmarks/debugging.py
```

逐一运行计时脚本，避免其他基准或高负载任务争用同一台机器。

## 覆盖范围

| 脚本 | 工作负载与输出 |
|---|---|
| `instruction.py` | 1000 次算术循环的 root 执行；报告中位时间、退休指令数、work 和单条退休指令耗时 |
| `workloads.py` | 算术、函数调用、list/dict、字符串与 f-string 工作负载；校验固定 stdout，并报告各负载的时间与计数 |
| `compile.py` | 直线代码、控制流、函数、容器和 2000 项左结合表达式；报告源码字节数、中位编译时间、compile_work 等计数 |
| `vm_creation.py` | 宿主创建 root、创建后运行、脚本批量创建子 VM、创建并运行子 VM；报告每 VM 时间及相应的单 VM 或总量计数 |
| `debugging.py` | 同一个 2000 次循环分别通过 `run()`、`step_instruction()` 和 `step()` 执行；报告指令/语句单步、快照和调用次数成本 |

`compile.py` 的深表达式使用 `max_syntax_nesting=4096` 及相应提高的编译 work/heap 配额，其他编译负载使用默认 `CompileLimits`。比较该负载时须保持这些配置不变。

## 计时与校验口径

共享辅助层 `_support.py` 负责预热、重复采样和中位数计算。每轮使用新的引擎和 root，要求最终状态、stdout（有预期值时）、退休指令数、work 与 compile_work 在各轮一致。

- `instruction.py`、`workloads.py` 和 `debugging.py` 在计时前完成 root 创建与编译，只测指定的驱动过程。
- `compile.py` 测量 `create_root()`，不执行源码；引擎构造、视图读取和销毁在计时之外。
- `vm_creation.py` 的 `host_create` 测量共享已编译 WASM Module 后的引擎与 `create_root()` 创建，`host_create_run` 还包括 `run()`。当前每个引擎只有一个 root，因此每个 root 使用独立引擎和 Store；视图读取与批量销毁在计时之外。每个进程的首次 Module 编译只发生一次，且被预热排除；测量新进程冷启动时应单独计时。
- 脚本侧 VM 基准在计时前编译父脚本，计时包含父循环以及子 VM 的指定操作。`work_total` 等总量包含父级和子级，不与宿主路径的 `_per_vm` 计数混淆。
- 调试基准的每次单步调用都包含安全快照；它测量一个简单整数局部变量，不代表大型或深层值的快照成本。
- 所有基准的视图读取和显式销毁均不计入报告的运行或创建时间。

结果只代表当前机器、工作负载、Python/Wasmtime 版本和 WASM 构件，不构成跨平台性能承诺。比较实现变化时，应在相同环境和配额下重复运行，并同时检查语义与预算测试；保留这些校验，避免把少执行逻辑误认为性能提升。
