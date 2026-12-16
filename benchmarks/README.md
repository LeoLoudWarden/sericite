# Performance benchmarks

`instruction.py` measures a 1000-iteration root execution and reports retired instructions alongside abstract work, keeping wall-clock time separate from the cost model.

```bash
uv run --locked python benchmarks/instruction.py
```

Output includes median execution time, retired instructions, work, and wall-clock seconds per retired instruction. Results describe only the current machine, workload, and artifact; they are not cross-platform performance promises.

Compare implementations on the same machine with identical Python/Wasmtime versions and quotas. Keep semantic and budget checks in place; a faster instruction is not automatically a correct optimization.
