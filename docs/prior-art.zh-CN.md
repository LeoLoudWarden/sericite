# 附录：先例与相关工作

本附录为[设计说明](design.zh-CN.md)提供史实与对照：已有系统各自解决什么问题，哪些机制与 Sericite 相似，哪些差异来自不同的出发点。时间先后不等于思想传承，正文的论证不依赖本附录建立。

## 1. Safe-Tcl 与 Tcl 安全解释器

### 1.1 主动邮件与能力中介

Safe-Tcl 的直接背景是主动邮件。Borenstein 与 Rose 在 1992 年实现原型，Borenstein 的 1994 年论文描述了目标：邮件可以携带在收件人环境中执行的程序，因此既要限制这些程序的能力，也要保留交互和扩展能力。

1998 年的《The Safe-Tcl Security Model》把机制概括为 **safe interpreter + alias**。不可信 applet 在受限解释器中运行；可信 master 不直接执行不可信代码，而是通过 alias 提供经过中介的操作。security policy、security package 和 trust map 进一步组织能力授予与信任配置。

这是一套为送达的不可信代码建立能力边界与中介机制的设计。它自身的问题意识已经足以解释这些机制，无须借另一套世界观来追认。

### 1.2 已经存在的机制

Tcl 7.5 在 1996 年把 Safe-Tcl 的一般化形式纳入公开 Tcl 版本。现行 `interp` 手册记录了以下能力：

- `interp create -safe` 创建受限子解释器。安全解释器自身也保留 `interp`，可以创建自动处于安全状态的子解释器，因此不可信代码也能继续创建受限后代。
- 各解释器有独立的命令、过程和全局变量命名空间；文件、环境和进程创建等危险能力默认受到限制。
- alias 把子解释器里的命令连接到父级或另一个子解释器的命令，形成受保护的服务请求。
- 父级可以通过 `interp` 及子解释器命令在子级执行代码、删除解释器、管理 alias、读取部分调试信息和取消求值。

所以，语言内创建隔离解释器、递归层级和显式能力授予都不是 Sericite 独有的历史事实。

### 1.3 资源治理时间线

1998 年论文明确说，当时的 Safe-Tcl 尚不能防止多数拒绝服务攻击，并把 resource controls 与 kill key 留作后续工作。

TIP 143 为 Tcl 8.5 引入按解释器设置的命令数与绝对时间限制；内存限制被列为可能方向，而非已经完成的能力。现行手册还规定，受限解释器创建的子解释器会继承至少同样严格的限制。TIP 285 为 Tcl 8.6 引入 `interp cancel`，处理外部事件触发的求值取消。

Tcl 的限制继承与 Sericite 的祖先消耗记账不是同一项机制；后者当前的资源类别和因果计量见[架构说明](architecture.zh-CN.md)。这里不能用"Tcl 完全没有层级限制"来制造差异。

### 1.4 在同一坐标上比较

| 考察轴 | Safe-Tcl / Tcl | Sericite |
|---|---|---|
| 要解决的问题 | 安全执行送达的 applet，由可信方中介其能力 | 让任何程序创造并治理另一个完整世界 |
| 被创建的单位 | 具有受限命令集合的 Tcl 解释器 | 具有代码、状态、交换、保存和再创造能力的程序世界 |
| 层级关系 | 安全解释器可以继续创建安全子级 | 每个下位世界都能成为上位者 |
| 能力组织 | alias、安全策略与信任配置 | 创造关系中的显式授权；授予不能放大已有权力 |
| 控制组织 | 父级通过 `interp` 和子级命令实施管理 | 单一控制面服务嵌套世界，权力仍归属于创造关系 |

Safe-Tcl 已经具备若干相似零件。Sericite 的差异不在宣称这些零件首次出现，而在让递归世界、单一控制面、向下治理和内生可检查性作为同一条创造关系同时成立。两者从不同问题出发，不能写成同一命题的先后版本。

## 2. Starlark

Starlark 是为 Bazel 等系统设计的配置语言，语法受 Python 影响。其规范强调确定性、封闭性、并行求值和宿主可扩展性；默认用户代码不能访问文件系统、网络或系统时钟。不同实现可以提供执行步数等额外控制，但那属于实现与嵌入接口。

Python 风格语法、默认收紧的环境和宿主注入能力构成了它与 Sericite 的表观相似。目标则不同：Starlark 以确定、封闭的配置求值为中心，其规范没有把"脚本再创建一个同类隔离世界"定义为语言核心操作；Sericite 以递归创造、经授权交换与保存内容、下位世界治理为中心。

需要可复现配置时，Starlark 的目标更直接；需要程序自行创造并治理子程序时，才进入 Sericite 的问题域。

## 3. WebAssembly

WebAssembly 定义可移植的二进制指令格式与栈式执行语义。其安全文档描述了模块与宿主运行时之间的沙箱隔离、线性内存边界和显式导入；核心规范把具体嵌入环境所需的接口留给 embedder。

宿主可以提供模块实例化、导入函数、燃料计量或调试接口，但这些能力需要按所选运行时逐项确认，不能从 Wasm 核心规范直接推出。Wasm 的出发点是可移植编译目标及其宿主边界，不是语言内部每个程序都拥有的递归创造关系。

二者可以处在不同实现层：Wasm 提供模块执行与宿主隔离机制，Sericite 规定世界之间的创造、授权与治理关系。这种比较不意味着互相替代。

## 4. 进程、容器与硬件虚拟化

这些机制把边界交给操作系统、虚拟化平台或宿主基础设施。它们可以提供独立于语言运行时的部署与防御边界，也不要求被隔离程序理解 Sericite。

Sericite 关心的是正在运行的程序能否自己建立下级边界。外部机制不会因此自动成为语言内能力；语言内治理也不能代替外部机制抵御宿主进程或执行实现本身的缺陷。

部署时二者可以组合。对抗性代码所需的外部边界见[安全模型](security.zh-CN.md)。

## 5. 一手资料

### Safe-Tcl / Tcl

- Nathaniel S. Borenstein, "Email with a Mind of Its Own: The Safe-Tcl Language for Enabled Mail," 1994。主动邮件的背景、约束与双解释器扩展模型。<http://guppylake.com/pubs/ulpaa-94.pdf>
- Jacob Y. Levy、Laurent Demailly、John K. Ousterhout、Brent B. Welch, "The Safe-Tcl Security Model," USENIX 1998。safe interpreter、alias、安全策略，以及当时尚未解决的拒绝服务问题。<https://www.usenix.org/publications/library/proceedings/usenix98/full_papers/levy/levy.pdf>
- Tcl 7.5 发布说明，1996-04-21。`interp` 与 Safe-Tcl 一般化形式进入公开 Tcl 版本。<https://www.tcl-lang.org/software/tcltk/7.5.html>
- Tcl `interp` 手册。解释器层级、安全解释器、alias、隐藏命令、资源限制、调试与取消。<https://www.tcl-lang.org/man/tcl8.6/TclCmd/interp.htm>
- TIP 143, "Resource Limits for Tcl Interpreters," Tcl 8.5。命令数和时间限制及未纳入的内存方向。<https://core.tcl-lang.org/tips/doc/trunk/tip/143.md>
- TIP 285, "Script Cancellation with [interp cancel]," Tcl 8.6。求值取消的动机与语义。<https://core.tcl-lang.org/tips/doc/trunk/tip/285.md>

### Starlark

- Starlark Language Specification。确定性、封闭性、并行求值与语言契约。<https://starlark-lang.org/spec.html>
- Bazel 的 Starlark 语言说明。配置语言背景、Python 风格语法及求值上下文。<https://bazel.build/rules/language>

### WebAssembly

- WebAssembly Core Specification。与具体嵌入环境相独立的核心执行语义。<https://webassembly.github.io/spec/core/>
- WebAssembly Security。模块沙箱、内存安全、控制流与宿主嵌入策略。<https://webassembly.org/docs/security/>
