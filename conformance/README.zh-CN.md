# 一致性测试

本目录保存语言中立的语义用例和真实执行入口。它验证[语言与资源规范](../spec/README.zh-CN.md)，不包含参考实现、支持清单或不可执行的治理描述。

## 执行全部语义用例

先构建 Python 包使用的同一份 WASM，再运行：

```bash
python scripts/build_wasm.py
uv run --locked python conformance/run_conformance.py
uv run --locked python -m unittest discover -s conformance -p 'test_*.py'
```

`run_conformance.py` 通过 Wasmtime 执行 `cases/semantics/` 中的全部用例，不存在默认跳过或另行维护的支持清单。用例加载、重复名称、未知字段和结果差异都会使命令失败。运行器及结果映射自身的单元测试由第二个命令执行。

## 用例格式

每个 `cases/semantics/*.json` 文件包含：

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
- `files`：可选的 VFS 路径到文本内容的对象；
- `expected`：预期结果。

`expected` 支持 `state`、`stdout`、`error_kind`、`error_message`，以及字符串数组 `error_message_contains`、`error_message_excludes`。未列出的字段不检查；没有 `error_kind` 表示不应出现 Sericite 错误。只有稳定、安全且确有必要时才断言错误消息。

新增或修改公开行为时，先更新规范，再添加对应 golden case。与 0.23.1 有意不同的行为使用新实现的独立测试，不修改共享预期来制造一致。

## 可选差分工具

`differential_fuzz.py` 以固定种子生成有效和无效程序，并比较 0.23.1 与当前实现的 stdout 和错误 kind。它不是主 CI 的依赖，需要显式提供旧版源码树：

```bash
uv run --locked python conformance/differential_fuzz.py \
  --reference /path/to/sericite-0.23.1 --seed 3335 --cases 120
```

也可以使用环境变量 `SERICITE_REFERENCE`。该路径必须包含 `src/sericite`。差分工具用于补充审查，不代替当前引擎必须全部通过的 golden cases 和 Rust/Python 治理测试。
