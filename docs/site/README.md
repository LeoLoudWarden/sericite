# Sericite syntax tooling

This guide is for developers who want to display or analyze `.sericite` source in their tools, and for contributors maintaining the compiler, documentation, and editor adapters. For the language itself, see the [scripting manual](../manual/scripting/README.md); for internal layers and invariants, see the [architecture notes](../architecture.md).

## What it provides

Sericite's strict compiler and syntax tools share one Rust lexer. Analysis results contain token kinds, UTF-8 byte spans, line numbers, name roles, lexical diagnostics, and delimiter depth, delivered to different hosts through the versioned SCA1 protocol.

| Capability | Status | Entry point |
|---|---|---|
| Lexical analysis for strict compilation | Available | `crates/sericite-core/src/compiler/` |
| Internal Python analysis API | Available, not a stable public API | `sericite._wasm.host.WasmHost.analyze()` |
| CLI static imports and REPL decisions | In use | `src/sericite/cli/_syntax.py` |
| Pygments and MkDocs highlighting | In use | `docs/site/src/sericite_docs/lexer.py` |
| Command-line `pygmentize` | Available | See the next section |
| VS Code highlighting | Planned through WASM + semantic tokens | No published extension yet |
| Browser editors, LSP, and other IDEs | Adapters can be added as needed | No published interface yet |

The current highlighting is lexical. It does not resolve variable definitions, infer types, jump to definitions, or provide cross-module completion. An f-string is currently returned as one atomic token.

## Use it from the command line

Install the documentation project and its local dependencies from the repository root:

```bash
uv sync --project docs/site --locked
```

This builds Sericite's WASM and registers a Pygments lexer named `sericite`. You can then highlight a file directly:

```bash
uv run --project docs/site --locked \
  pygmentize -l sericite path/to/file.sericite
```

To generate a complete HTML page, choose an output directory such as the ignored `build/` directory and run:

```bash
uv run --project docs/site --locked \
  pygmentize -l sericite -f html -O full \
  -o build/sericite-example.html path/to/file.sericite
```

A missing WASM artifact, analysis ABI mismatch, or malformed response fails the call; the plugin does not silently fall back to the Python lexer.

## Use it from Python tools

The internal analysis API returns structured results directly:

```python
from sericite._wasm.host import WasmHost

analysis = WasmHost().analyze(
    "schema Point:\n"
    "    value: int\n"
)

for token in analysis.tokens:
    print(token.kind, token.role, token.start, token.end)

print(analysis.diagnostics)
print(analysis.delimiter_depth)
```

This interface is suitable for repository tools, tests, and static checks. It is not currently a stable third-party extension API. External users should prefer the Pygments entry point or accept that this internal interface may change.

## Use it in documentation and CI

Sericite examples in MkDocs use their own fence:

````markdown
```sericite
schema Point:
    value: int
```
````

Real Python host examples continue to use `python`; output, signatures, and pseudocode continue to use `text`. Sphinx and other tools that look up lexers by name through Pygments can use the same `sericite` plugin.

Shared syntax cases live in `conformance/cases/syntax/`. Documentation tests check that:

- every `sericite` fence can be processed by the shared analyzer;
- joining tokens reproduces the original source;
- mirrored English and Chinese examples have the same token structure after ignoring comments and layout.

These checks analyze source without executing the examples. Use semantic conformance when runtime behavior needs verification.

## Integrate IDEs and browsers

VS Code integration is planned as a full-document semantic tokens provider. The extension will read `.sericite` source, call the same WASM, and map core roles to standard VS Code token types. The first version does not require a TextMate grammar or LSP; the extension package will include the WASM artifact.

CodeMirror, Monaco, and online playgrounds in the browser can also reuse the analyzer. JetBrains, Neovim, and other IDEs each need a plugin or language-server adapter; they cannot use the Pygments plugin directly.

All adapters follow the same rules:

- Do not duplicate keyword, built-in, or regular-expression lexer tables; map the core-provided `kind` and `role` instead.
- Core spans are UTF-8 byte offsets. Convert them to the host's character positions, such as UTF-16 in VS Code.
- `indent`, `dedent`, and `end` are synthetic layout events, not ordinary source text to color.
- Split multiline tokens when required by the host, and preserve error tokens and diagnostics for incomplete source.
- Use a separate WASM Instance for independent or concurrent analyses so input/output buffers are never shared accidentally.
- Internal f-string spans require a future analysis-protocol extension; adapters must not re-parse them independently.

Completion, hover, go-to-definition, renaming, and cross-module analysis require parser, scope, and symbol information. They belong to later language-server work and are not automatically provided by lexical highlighting.

## Maintain it when syntax changes

1. Define the grammar, valid and invalid examples, keywords, and diagnostic contract in the language manual first.
2. Update the Rust lexer, `compiler/names.rs` when necessary, parser, and semantic lowering. Do not add keyword tables to adapters.
3. Update golden cases in `conformance/cases/syntax/` and review token kinds and spans manually. Confirm the public contract before accepting output generated by the current implementation.
4. Update semantic conformance, the CLI, documentation examples, and relevant adapter tests.
5. Build the same `src/sericite/_wasm/artifacts/sericite_core.wasm` and verify that Python, documentation, and other consumers do not use a stale artifact.

Common verification commands:

```bash
python scripts/build_wasm.py
uv run --locked python conformance/run_syntax_conformance.py
uv run --locked python -m unittest discover -s tests/python -p 'test_*.py'
uv sync --project docs/site --locked
uv run --project docs/site --locked \
  python -m unittest discover -s docs/site/tests -p 'test_*.py'
uv run --project docs/site --locked \
  mkdocs build -f docs/site/mkdocs.yml --strict
```

Generated WASM, MkDocs `site/`, virtual environments, and other build outputs are not committed to version control.
