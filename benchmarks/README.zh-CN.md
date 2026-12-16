# 性能基准

`instruction.py` 测量一个 1000 次循环的 root 执行时间，并同时输出退休指令数和 work，避免把墙钟时间与抽象成本混为一谈。

```bash
uv run --locked python benchmarks/instruction.py
```

输出包括中位执行时间、退休指令数、work 和每条退休指令的墙钟时间。结果只代表当前机器、当前工作负载和当前构件，不构成跨平台性能承诺。

比较实现变化时，应在同一机器、同一 Python/Wasmtime 版本和相同配额下重复运行，并同时检查语义与预算测试，不能只追求指令耗时下降。
