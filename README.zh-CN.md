# Sericite

Sericite 是一门脚本语言及其执行引擎，围绕廉价、可任意嵌套的 VM 隔离构建。程序默认没有环境能力；父级向子级显式授予函数、工作区和资源上限。

[English version](README.md)

## 当前状态

这个 `develop` 工作区用于实验性的自有 0.x 实现，不是稳定版本，也尚不能替代 Python 参考引擎。根目录现在构建 Rust 核心与 WASM 纵切面，不构建正式安装包。

- [`spec/`](spec/README.zh-CN.md)：新实现的语义与资源契约，现阶段以中文维护。
- [`conformance/`](conformance/README.zh-CN.md)：与参考引擎共享的可执行语义用例，以及面向新引擎的治理用例。
- [`sericite-0.23.1/`](sericite-0.23.1/README.zh-CN.md)：冻结的 Python 参考实现，完整保留源码、手册、测试和历史发布配置。

新引擎开发不修改参考目录。凡是有意改变 Python 宿主相关行为的地方，都必须写入规范，不能成为实现漂移。

## 验证语义基线

使用 Python 3.12 或更新版本：

```bash
python conformance/run_reference.py
```

## 验证自有内核

当前包含账户路由、原子收费、统一 Value 与通用堆对象、可续跑任务、可续跑 VM 销毁、Engine 计量的增量标记/清扫、显式对象图 root、逐位图计量的活性分析与 Engine 级图工作及 scratch 计量、增量十进制与 binary64 解析/渲染、虚拟 stdout、最小编译器和寄存器 VM。当前源码子集支持 ASCII 变量、`None`、bool、十进制整数、binary64 浮点、`int`/`float`/`bool` 转换与 `str`/`repr`、list/tuple/dict 字面量、list/tuple 构造与零参数 `dict()`、基础字符串字面量、字符串 `len`/拼接、嵌套 `VM(source)` / `VM(entry_file=..., fs=...)`、`run`、`feed_input`、`terminate`、`take_fs` 与 `dispose`、带全部文件方法和排他所有权移交的分离 `VFS()` 句柄、每 VM 独立工作区及 `read_file`/`write_file`/`delete_file`/`path_exists`、显式目录与 `make_dir`/`list_dir`、单文件 `rename_file`/`copy_file`、递归 `delete_dir`/`rename_dir`/`copy_dir`、括号、数值 `+`、`-`、`*`、`/`、`//`、`%`、`**` 与一元 `-`、`not`、`and`/`or` 短路、深比较、`in`/`not in`、下标、切片、列表与 dict 下标写入、序列浅拷贝、通用 `print(...)`（`sep`/`end`、序列与映射展开、返回 `None`），固定长度嵌套解构、list/dict 推导式（多重 `for`/`if`、独立作用域和嵌套目标解构）、任意嵌套 `def` 函数（尾随默认参数、`*args/**kwargs`、实参展开、词法闭包、`global`/`nonlocal`、装饰器、增强赋值、递归和显式帧栈），运行期 `class` schema 与 record（字段访问、结构相等、宽度契约、参数/返回注解、带注解赋值、`wrap`/`unwrap`、编译期诊断标签和自有动态错误文本），`try`/`except`/`else`/`finally`、字符串 `raise`、裸 `raise`、安全异常 record 和跨帧增量展开，以及空格缩进的 `if`/`elif`/`else`、`while`/`else`、`for`/`else`、`break` 和 `continue`；宿主可预置文件、执行内联源码或 `entry_file` 并观察 stdout，另有读取 `result` 的调试入口。共享 JSON 一致性运行器使用显式支持清单，只把实际执行的用例计入通过数。完整脚本语法尚未实现；`range` 留待内建补全，output writer 回调留待后续嵌入阶段；嵌套 VM 已支持构造时编译、`run`、`terminate`、递归销毁及深度/后代数量配额，`exec`、addon 与自定义子限额选项尚未接入。宿主持久 HostSession 支持单片推进、连续恢复、显式关闭和 trusted 喂输入；基础 `input()`、LF/CRLF 行处理、`waiting_input` 及同现场恢复已接入，子 VM 等待会保留现场并返回当前 stdout；脚本侧 `vm.feed_input(value)` 沿 caller/target/祖先联合路由逐字节复制并入队，唤醒目标但不会隐式执行目标。

```bash
rustup target add wasm32-unknown-unknown
cargo test --workspace
cargo build --release --target wasm32-unknown-unknown -p sericite-core
uv run --project embedding/python python embedding/python/smoke.py
uv run --project embedding/python --locked python conformance/run_next.py
python -m unittest discover -s conformance -p 'test_*.py'
```

Python 宿主通过 `wasmtime` 加载同一份 WASM，不使用 PyO3。核心 Rust 代码没有第三方依赖。
