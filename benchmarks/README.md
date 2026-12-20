# Performance benchmarks

These scripts measure distinct paths through the current Rust/WASM engine. Wall-clock time is reported separately from `work`, `compile_work`, and retired instructions rather than treating them as the same cost.

## Run

```bash
uv run --locked python benchmarks/instruction.py
uv run --locked python benchmarks/workloads.py
uv run --locked python benchmarks/compile.py
uv run --locked python benchmarks/vm_creation.py
uv run --locked python benchmarks/debugging.py
```

Run timing scripts one at a time, without other benchmarks or heavy workloads competing for the same machine.

## Coverage

| Script | Workload and output |
|---|---|
| `instruction.py` | Root execution of a 1000-iteration arithmetic loop; median time, retired instructions, work, and time per retired instruction |
| `workloads.py` | Arithmetic, function calls, list/dict operations, strings, and f-strings; validates fixed stdout and reports time and counters for each workload |
| `compile.py` | Straight-line code, control flow, functions, containers, and a 2000-term left-associative expression; source octets, median compilation time, compile_work, and other counters |
| `vm_creation.py` | Host root creation, creation plus execution, scripted child creation, and child creation plus execution; per-VM time and explicitly labelled per-VM or total counters |
| `debugging.py` | The same 2000-iteration loop through `run()`, `step_instruction()`, and `step()`; instruction/statement stepping, snapshot, and call-count costs |

The deep expression in `compile.py` uses `max_syntax_nesting=4096` and correspondingly raised compile work/heap quotas. Other compilation workloads use the default `CompileLimits`. Keep these configurations unchanged when comparing that workload.

## Timing and validation

The shared `_support.py` helper handles warmups, repeated samples, and medians. Every sample uses a fresh engine and root. Final state, stdout where an expected value is specified, retired instructions, work, and compile_work must be identical across samples.

- `instruction.py`, `workloads.py`, and `debugging.py` create and compile the root before timing, so only the selected driving operation is measured.
- `compile.py` measures `create_root()` without executing the source. Engine construction, view reads, and disposal are outside the timed interval.
- `host_create` in `vm_creation.py` measures engine and `create_root()` creation while sharing the already-compiled WASM Module; `host_create_run` also includes `run()`. Each root currently requires its own SericiteEngine, with a separate Wasmtime Store per root. View reads and batch disposal are outside the timed interval. The first Module compilation in each process happens once and is excluded by warmup; time new-process cold starts separately.
- Scripted VM benchmarks compile the parent before timing. The timed interval includes the parent loop and the selected child operations. Totals such as `work_total` include both parent and children and are distinct from the host paths' `_per_vm` counters.
- Every stepping call in the debugging benchmark includes a safe snapshot. The workload has one simple integer local; it does not represent snapshot costs for large or deeply nested values.
- View reads and explicit disposal are excluded from reported execution and creation times in every benchmark.

Results describe only the current machine, workload, Python/Wasmtime versions, and WASM artifact; they are not cross-platform performance promises. Compare implementations on the same machine with identical versions and quotas, and check semantic and budget tests as well. Keep these validations in place so that doing less work is not mistaken for a performance improvement.
