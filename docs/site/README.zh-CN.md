# Sericite 语法设施使用与维护

本文面向需要在工具中显示或分析 `.sericite` 源码的开发者，以及维护编译器、文档和编辑器适配器的贡献者。脚本语言本身见[脚本手册](../manual/scripting/README.zh-CN.md)，内部分层与不变量见[架构说明](../architecture.zh-CN.md)。

## 能做什么

Sericite 的严格编译器与语法工具共用同一个 Rust 词法分析器。分析结果包含 token 类型、UTF-8 字节区间、行号、名字角色、词法诊断和分隔符深度，经版本化 SCA1 协议传给不同宿主。

| 能力 | 当前状态 | 入口 |
|---|---|---|
| 严格编译所需的词法分析 | 已可用 | `crates/sericite-core/src/compiler/` |
| Python 内部分析接口 | 已可用，尚非稳定公开 API | `sericite._wasm.host.WasmHost.analyze()` |
| CLI 静态 import 与 REPL 判断 | 已使用 | `src/sericite/cli/_syntax.py` |
| Pygments 与 MkDocs 高亮 | 已使用 | `docs/site/src/sericite_docs/lexer.py` |
| 命令行 `pygmentize` | 已可用 | 见下节 |
| VS Code 高亮 | 后续通过 WASM + semantic tokens 接入 | 尚无发布的扩展 |
| 浏览器编辑器、LSP 与其他 IDE | 后续按需要增加适配层 | 尚无发布接口 |

当前高亮是词法高亮，不包含变量定义解析、类型推导、跳转定义或跨模块补全。f-string 暂时作为一个完整 token 返回。

## 在命令行中使用

先在仓库根目录安装文档项目及其本地依赖：

```bash
uv sync --project docs/site --locked
```

该过程会构建 Sericite 的 WASM，并注册名为 `sericite` 的 Pygments lexer。随后可直接高亮一个文件：

```bash
uv run --project docs/site --locked \
  pygmentize -l sericite path/to/file.sericite
```

需要生成完整 HTML 时，先选择一个输出目录，例如仓库中被忽略的 `build/`，再运行：

```bash
uv run --project docs/site --locked \
  pygmentize -l sericite -f html -O full \
  -o build/sericite-example.html path/to/file.sericite
```

WASM 缺失、分析 ABI 不匹配或响应损坏都会使调用失败；插件不会静默回退到 Python lexer。

## 在 Python 工具中使用

内部分析接口可以直接返回结构化结果：

```python
from sericite._wasm.host import WasmHost

analysis = WasmHost().analyze(
    "schema Point:\n"
    "    value: int\n"
)

for token in analysis.tokens:
    print(token.kind, token.role, token.start, token.end)

print(analysis.diagnostics)
print(analysis.delimiter_depth)
```

该接口适合仓库内工具、测试和静态检查。它目前不是稳定的第三方扩展 API；外部使用者应优先复用 Pygments 入口，或在需要接受其内部接口变化的前提下使用它。

## 在文档与 CI 中使用

MkDocs 中的 Sericite 示例使用独立围栏：

````markdown
```sericite
schema Point:
    value: int
```
````

真实 Python 宿主示例继续使用 `python`，输出、签名和伪代码继续使用 `text`。Sphinx 或其他通过 Pygments 按名字查找 lexer 的工具，也可以使用同一个 `sericite` 插件。

共享语法用例位于 `conformance/cases/syntax/`。文档测试会检查：

- 每个 `sericite` 围栏都能由同源分析器处理；
- token 拼接与原始源码一致；
- 中英文示例忽略注释和排版后具有相同的 token 结构。

这些检查分析源码但不执行示例。需要验证运行行为时，仍应使用语义 conformance。

## 在 IDE 与浏览器中接入

VS Code 计划使用 full-document semantic tokens provider。扩展读取 `.sericite` 源码，调用同一个 WASM，再把核心角色映射为 VS Code 标准 token 类型。首版不需要 TextMate grammar 或 LSP；扩展包需要同时携带 WASM。

浏览器中的 CodeMirror、Monaco 或在线 playground 也可以复用同一分析器。JetBrains、Neovim 和其他 IDE 各自需要插件或语言服务器适配，不能直接使用 Pygments 插件。

这些适配层共同遵守以下规则：

- 不复制关键字、内建名或正则词法表，只映射核心提供的 `kind` 与 `role`；
- 核心区间使用 UTF-8 字节，VS Code 等宿主需要转换成自己的字符位置；
- `indent`、`dedent`、`end` 是合成布局事件，不作为普通源码文本着色；
- 多行 token 按宿主限制拆分，不完整源码仍保留 error token 和诊断；
- 每次独立或并发分析使用独立的 WASM Instance，避免共享输入输出缓冲区；
- f-string 的内部区间需要后续扩展分析协议，不能由适配器自行再解析。

补全、hover、跳转定义、重命名和跨模块分析需要 parser、作用域与符号信息。它们属于后续语言服务器工作，不由当前词法高亮自动提供。

## 新增语法时如何维护

1. 先在语言手册中确定语法、合法与非法示例、关键字及诊断契约。
2. 修改 Rust lexer、必要的 `compiler/names.rs`、parser 和语义 lowering；适配层不新增关键字表。
3. 更新 `conformance/cases/syntax/` 的 golden，人工审查 token 类型与区间，并从当前输出批量接受结果前先确认公开契约。
4. 更新语义 conformance、CLI、文档示例和相关适配器测试。
5. 构建同一份 `src/sericite/_wasm/artifacts/sericite_core.wasm`，验证 Python、文档和其他消费者没有使用 stale artifact。

常用验证命令：

```bash
python scripts/build_wasm.py
uv run --locked python conformance/run_syntax_conformance.py
uv run --locked python -m unittest discover -s tests/python -p 'test_*.py'
uv sync --project docs/site --locked
uv run --project docs/site --locked \
  python -m unittest discover -s docs/site/tests -p 'test_*.py'
uv run --project docs/site --locked \
  mkdocs build -f docs/site/mkdocs.yml --strict
```

生成的 WASM、MkDocs `site/`、虚拟环境和其他构建产物不纳入版本控制。
