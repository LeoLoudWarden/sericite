# Conformance testing

This directory contains language-neutral semantic cases and a real execution entry point for the current engine. The main suite uses golden cases based on the public contracts in the scripting manual and resource-governance documentation to test the current implementation, without depending on an old reference implementation.

## Run all semantic cases

Build the same WASM artifact used by the Python package, then run:

```bash
python scripts/build_wasm.py
uv run --locked python conformance/run_conformance.py
uv run --locked python -m unittest discover -s conformance -p 'test_*.py'
```

`run_conformance.py` uses Wasmtime to execute every case in `cases/semantics/`. There are no default skips or separately maintained support lists. Case-loading errors, duplicate names, unknown fields, and result differences all fail the command. The second command runs unit tests for the runner and its result mapping.

## Case format

Each `cases/semantics/*.json` file contains:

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

Case fields:

- `name`: a string unique across the suite;
- `source` and `entry_file`: exactly one must be provided;
- `inputs`: an optional array of input-line strings;
- `files`: an optional object mapping VFS paths to text content;
- `expected`: the expected result.

`expected` supports `state`, `stdout`, `error_kind`, `error_message`, and the string arrays `error_message_contains` and `error_message_excludes`. Omitted fields are not checked. If `error_kind` is absent, no Sericite error is expected. Assert error messages only when they are stable, safe, and necessary.

When adding or changing public behavior, update the relevant public manual and the current implementation's independent tests before adding or updating the corresponding golden case. Expectations should come from the public contract rather than being copied directly from the current implementation's output. Differences from an old version are review signals and cannot override intentional new semantics.

## Optional: differential testing against 0.23.1

`differential_fuzz.py` is a supplementary validation tool from the Rust/WASM rewrite. It generates valid and invalid programs with a fixed seed and compares stdout and error kinds between 0.23.1 and the current implementation. It is not a dependency of the main CI suite or a prerequisite for running the golden cases above.

The current repository does not contain the 0.23.1 implementation. To run this tool, prepare the old source tree separately from Git history and explicitly pass its path through `--reference`:

```bash
uv run --locked python conformance/differential_fuzz.py \
  --reference /path/to/sericite-0.23.1 --seed 3335 --cases 120
```

The `SERICITE_REFERENCE` environment variable can also provide this path. The path must contain `src/sericite`. The differential tool applies only to the semantic subset whose behavior should remain consistent between the two implementations; intentional changes continue to follow the current public manuals. It supplements, but does not replace, the golden cases and Rust/Python governance tests that the current engine must pass.
