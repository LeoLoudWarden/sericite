# 贡献指南

## 环境

- Rust stable，目标 `wasm32-unknown-unknown`，配置见 `rust-toolchain.toml`。
- Python ≥ 3.12，包管理使用 [uv](https://docs.astral.sh/)。
- Python 宿主通过 `wasmtime` 加载同一份 WASM，不使用 PyO3；Rust 核心不引入第三方依赖。

## 验证

修改核心或宿主后，按影响范围运行：

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
python scripts/build_wasm.py
uv run --locked ruff check .
uv run --locked ruff format --check .
uv run --locked python tests/python/smoke.py
uv run --locked python -m unittest discover -s tests/python -p 'test_*.py'
uv run --locked python conformance/run_conformance.py
uv run --locked python -m unittest discover -s conformance -p 'test_*.py'
```

`conformance/run_conformance.py` 必须执行全部语义用例，不维护默认跳过清单。与 0.23.1 的可选差分需要显式提供旧版 checkout，不得成为主 CI 的依赖。

## 文档

说明性文档可以由 AI 起草，但入库前必须由作者人工通读和修改。

- 中文文档使用 `.zh-CN.md`，英文文档使用 `.md`，同一文件不混排两种语言。
- 同名中英文版在所在目录 README 并列收录，不要求正文互链。
- 新增、删除、重命名、拆分文档或改变定位时，同步更新相应 README；上级索引只保留必要入口。
- 正文只保留理解论述或完成任务所必需的链接，不写语言切换、返回索引、上下篇导航或一般性的“相关文档”。
- `spec/` 定义必须做到什么；`docs/architecture` 描述当前实现；手册面向具体使用任务，不互相复制全文。

修改手册或站点配置后，必须严格构建：

```bash
uv run --project docs/site --locked mkdocs build -f docs/site/mkdocs.yml --strict
```

同时检查相对链接、双语页面配对和示例真实输出。

## 构建与发布检查

```bash
uv build --clear
uvx twine check dist/*
python scripts/check_distribution.py
```

wheel 必须是通用 Python wheel，WASM 与当前核心逐字节一致。sdist 同样携带构件，安装时不应需要 Rust。发布物不得包含旧参考实现、`.awb`、IDE/虚拟环境、缓存、施工清单、生成的 `target` 或其他本地产物。

发布前还需：

1. 确认 `src/sericite/__init__.py` 的版本、`CHANGELOG.md` 的对应章节和 tag 一致。
2. 确认 `SECURITY.md` 包含对应 minor 支持行。
3. 在支持的 Python 版本上分别安装 wheel 和 sdist，并执行 `tests/python/smoke.py` 与宿主测试。
4. 确认文档严格构建和全量测试均通过。

发布工作流只负责构建、校验和发布，不替代人工审查版本说明、安全边界和变更记录。

## 提交与历史

提交信息使用中文，一句话说明本提交做了什么。开发过程可以保留细粒度提交；合并 main 的节点必须是文档、测试、分发和安全边界完整的交付形态。

禁止提交真实 `.env`、凭据、个人隐私、IDE 配置、虚拟环境、缓存或生成的二进制构建物。发现敏感信息时先停止发布并评估历史影响，不能用后续删除掩盖已经公开的秘密。
