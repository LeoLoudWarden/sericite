# 一致性用例

本目录把[语义基线](../spec/README.zh-CN.md)转成可执行示例。`cases/semantics/` 中的用例必须全部被 0.23.1 参考引擎通过，并以新引擎最终全部通过为目标；新引擎当前实际覆盖哪些用例由 `next_support.json` 显式声明。`cases/governance/` 只描述新实现的资源治理目标，本阶段不在参考引擎上执行。

## 运行参考基线

从新根执行，使用 Python 3.12 或更新版本：

```bash
python conformance/run_reference.py
```

运行器只使用 Python 标准库，直接加载 `sericite-0.23.1/src`，不要求安装参考包。它校验全部 JSON，再逐个在全新 `SericiteEngine` 中执行用例。任何未知字段、重复名字、输出差异或意外错误都会使命令失败。

## 运行新引擎

先构建同一份 WASM，再通过 Wasmtime 执行：

```bash
python scripts/build_wasm.py
uv run --locked python conformance/run_next.py
uv run --locked python conformance/differential_fuzz.py
python -m unittest discover -s conformance -p 'test_*.py'
```

`run_next.py` 与参考运行器共用 `case_format.py` 的 JSON 校验和结果差异判断，但调用新引擎的纯执行入口，不要求源码定义调试用 `result`。每次调用创建独立 Kernel，比较共享契约中的 state、stdout 和错误字段。

`next_support.json` 必须对全部共享语义用例进行且只进行一次分类：

- `supported`：本轮必须在 WASM 新引擎上实际执行并通过；
- `unsupported`：尚未实现的功能，值为封闭集合中的原因代码，不计入通过数，也不伪装成成功。原因分类和按公开手册组织的证据见[覆盖视图](coverage.zh-CN.md)。

清单存在未知名字、重复分类、遗漏分类、空原因或未知原因代码时，运行器在执行前失败。新增共享用例后必须同步分类，因此不能用默认跳过悄悄扩大未验证范围。当前 `run_next.py` 只执行 `semantics/`；`governance/` 的 13 个符号化场景不由它解释。每个场景必须在 [`governance_evidence.json`](governance_evidence.json) 中映射到实际 Rust/Python 测试，由 `test_governance_evidence.py` 校验场景无遗漏、引用文件存在且测试函数真实存在。标准 `cargo test` 与 Python unittest 负责执行这些证据，映射本身不把符号化目标计为独立通过。

## 语义用例格式

每个 `semantics/*.json` 文件包含：

```json
{
  "format": 1,
  "cases": [
    {
      "name": "integer_addition",
      "source": "print(1 + 2)\n",
      "expected": {
        "state": "done",
        "stdout": "3\n"
      }
    }
  ]
}
```

用例字段：

- `name`：全库唯一的字符串；
- `source` 与 `entry_file`：恰好提供一个；
- `inputs`：可选的输入行字符串数组；
- `files`：可选的 VFS 路径到文本内容的对象；使用 `entry_file` 时可由它提供入口；
- `expected`：预期结果。

`expected` 支持 `state`、`stdout`、`error_kind`、`error_message`，以及字符串数组 `error_message_contains`、`error_message_excludes`。未列出的字段不检查；没有 `error_kind` 表示不应出现 Sericite 错误。旧宿主错误文本不应成为共享契约，只有稳定、安全且确有必要时才断言消息。

## 覆盖与变更

[覆盖视图](coverage.zh-CN.md)按公开手册主题区分共享语义、Rust 治理证据、未实现和未充分迁移；[公开行为覆盖矩阵](public_coverage.zh-CN.md)逐项记录规范出处和待补组合；通过数量不代表对应主题已经完整。

用例按语言主题分文件，优先覆盖公开手册、边界条件和跨 VM 行为，不迁移依赖 `_contexts`、旧 opcode、旧配额字段或旧成本数字的 Python 内部测试。

新增语义时先更新规范，再添加共享用例并确认参考引擎通过。重定义宿主相关行为时，将共享用例保持在新旧都应有相同结果的部分，把新行为加入 `governance/`。

治理文件同样使用 `format: 1`，并标记 `"target": "next"`。它们可以包含新配额字段和符号化断言，是明确的验收意图，不会在参考运行时被静默忽略，也不因 `run_next.py` 当前只处理共享语义用例而被视为已通过。3.33.4 起必须同步维护 `governance_evidence.json`；新增治理目标若还没有真实测试，应明确保留为未满足，而不是添加空映射或指向不相关测试。
