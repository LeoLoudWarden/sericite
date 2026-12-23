# 贡献指南

English readers: this project's development workflow is currently documented in Chinese. An English version is planned.

## 开发环境

- Rust stable 与 `wasm32-unknown-unknown` 目标（工具链配置见 `rust-toolchain.toml`）。
- Python ≥ 3.12，包管理用 [uv](https://docs.astral.sh/uv/)。
- Rust 核心不引入第三方依赖；Python 宿主通过 `wasmtime` 加载 WASM 构件，不使用 PyO3。

## 验证

修改核心、宿主或脚本接口后，必须先运行回归套件：

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy --workspace --all-targets --target wasm32-unknown-unknown --locked -- -D warnings
cargo test --workspace --locked
python scripts/build_wasm.py
uv run --locked ruff check .
uv run --locked ruff format --check .
uv run --locked python tests/python/smoke.py
uv run --locked python -m unittest discover -s tests/python -p 'test_*.py'
uv run --locked python conformance/run_conformance.py
uv run --locked python -m unittest discover -s conformance -p 'test_*.py'
```

lint 与格式检查由 CI 强制执行。仓库采用 `src/` 布局；Python 宿主测试和一致性测试需要先构建 WASM 构件。CI 在 Ubuntu 上运行，覆盖 Python 3.12、3.13 和 3.14。

发布前还需要构建并检查分发包：

```bash
uv build --clear
uvx twine check dist/*
python scripts/check_distribution.py
```

## 发版

1. 更新 `src/sericite/__init__.py` 的 `__version__`。
2. 在 `CHANGELOG.md` 的 `[Unreleased]` 下新增 `## [X.Y.Z] - YYYY-MM-DD` 节。
3. 新 minor 版本在 `SECURITY.md` 的支持版本表加一行（patch 版本不动）。
4. 打 tag 并推送：`git tag vX.Y.Z && git push origin vX.Y.Z`。

`release.yml` 会先校验 tag 与 `__version__`、CHANGELOG 节、`SECURITY.md` 的 minor 行是否一致，并运行核心测试、严格文档构建、分发包检查与 wheel/sdist smoke test；任一项不符则构建失败，不会发布。

## 设计纪律

- 理念问题以 [`docs/design.zh-CN.md`](docs/design.zh-CN.md) 为准。改理念先改它，不要在别处另造表述。
- 架构不变量见 [`docs/architecture.zh-CN.md`](docs/architecture.zh-CN.md)。新语法必须先经编译器校验，禁止引入宿主 `exec`/`eval` 或绕过自有指令流。
- 不给引擎加网络/设备等内建能力；能力的正确形态是 addon 或宿主回调授予。安全边界见 [`docs/security.zh-CN.md`](docs/security.zh-CN.md)。
- 修改 CLI 命令、项目加载、addon 配置或退出码时，同步更新中英文 CLI 参考（[英文](docs/manual/cli/reference/01-cli.md)、[中文](docs/manual/cli/reference/01-cli.zh-CN.md)）与端到端测试。离线 root-agent 测试不得依赖真实 API。

## 文档流程

本项目的说明性文档遵循一条规则：**AI 可以起草，入库前必须经作者人工打磨**。如果你提交的 PR 改动文档，请确保文本由人通读并修改过，而不是直接提交模型输出。

文档语言规范：**中文文档统一使用 `.zh-CN.md` 后缀，英文文档统一使用 `.md` 后缀，同一文件内不混排两种语言**。同名文档的中英文版在所在目录的 README 中并列收录，不要求正文互链。例外：`CHANGELOG.md`、`SECURITY.md`、`CONTRIBUTING.md` 等受平台或社区约定固定文件名的文档，保留固定文件名，正文以中文书写，不拆分双语版本。

文档入口与导航由所在目录的 README 统一维护。新增、删除、重命名、拆分文档或调整其定位时，应同步更新相应 README；上级索引只提供必要的目录入口，不重复维护同一份文档清单。

正文只保留理解当前论述或完成当前任务所必需的链接，例如精确契约、安全边界、外部一手资料及必须查阅的其他文档。语言切换、返回索引、上下篇导航和一般性的"相关文档"链接不写入正文。保留的正文引用在相关文件变动时仍须检查。

在线手册只发布 `docs/manual/`，跟随 `main` 更新，不与 PyPI 发版同步。站点构建是 `docs/site/` 下独立、非打包的 uv 项目，其 `uv.lock` 需要纳入版本控制。修改手册或站点配置后运行：

```bash
uv sync --project docs/site --locked
uv run --project docs/site --locked python -m unittest discover -s docs/site/tests -p 'test_*.py'
uv run --project docs/site --locked mkdocs build -f docs/site/mkdocs.yml --strict
```

需要人工检查页面时可运行 `uv run --project docs/site --locked mkdocs serve -f docs/site/mkdocs.yml`。该命令默认使用本地 8000 端口，可用 `-a` 指定其他端口，例如 `-a 127.0.0.1:1234`。文档构建依赖变化时，通过 `uv lock --project docs/site` 单独更新文档锁文件。

代码语言规范：**Python 源码与示例中的注释和 docstring 统一使用英文**。字符串内容（demo 提示词、测试夹具数据等）不是注释，语言按内容需要保留。

## 提交信息

使用中文，一句话说明这次提交做了什么，格式参考已有历史（如 `docs: 文档初始化——设计理念、语言参考与构建手记框架`）。
