# 一致性用例

本目录把[语义基线](../spec/README.zh-CN.md)转成可执行示例。`cases/semantics/` 中的用例必须同时被 0.23.1 参考引擎和未来的新引擎通过；`cases/governance/` 只描述新实现的资源治理目标，本阶段不在参考引擎上执行。

## 运行参考基线

从新根执行，使用 Python 3.12 或更新版本：

```bash
python conformance/run_reference.py
```

运行器只使用 Python 标准库，直接加载 `sericite-0.23.1/src`，不要求安装参考包。它校验全部 JSON，再逐个在全新 `SericiteEngine` 中执行用例。任何未知字段、重复名字、输出差异或意外错误都会使命令失败。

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

用例按语言主题分文件，优先覆盖公开手册、边界条件和跨 VM 行为，不迁移依赖 `_contexts`、旧 opcode、旧配额字段或旧成本数字的 Python 内部测试。

新增语义时先更新规范，再添加共享用例并确认参考引擎通过。重定义宿主相关行为时，将共享用例保持在新旧都应有相同结果的部分，把新行为加入 `governance/`。

治理文件同样使用 `format: 1`，并标记 `"target": "next"`。它们可以包含新配额字段和符号化断言；在新运行器实现前，这些字段是明确的验收契约，不会在参考运行时被静默忽略。
