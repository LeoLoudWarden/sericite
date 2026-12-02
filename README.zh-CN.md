# Sericite

Sericite 是一门脚本语言及其执行引擎，围绕廉价、可任意嵌套的 VM 隔离构建。程序默认没有环境能力；父级向子级显式授予函数、工作区和资源上限。

[English version](README.md)

## 当前状态

这个 `develop` 工作区用于实验性的自有 0.x 实现，不是稳定版本，也尚不能替代 Python 参考引擎。根目录当前不构建安装包或原生运行时。

- [`spec/`](spec/README.zh-CN.md)：新实现的语义与资源契约，现阶段以中文维护。
- [`conformance/`](conformance/README.zh-CN.md)：与参考引擎共享的可执行语义用例，以及面向新引擎的治理用例。
- [`sericite-0.23.1/`](sericite-0.23.1/README.zh-CN.md)：冻结的 Python 参考实现，完整保留源码、手册、测试和历史发布配置。

新引擎开发不修改参考目录。凡是有意改变 Python 宿主相关行为的地方，都必须写入规范，不能成为实现漂移。

## 验证语义基线

使用 Python 3.12 或更新版本：

```bash
python conformance/run_reference.py
```

当前处于阶段 0：先固定语义、编译记账和成本规则，再开始实现运行时。
