from __future__ import annotations

import unittest

from sericite import (
    CompileLimits,
    SericiteEngine,
    SericiteError,
    SericiteLimits,
)

DEPTH = 2200


def deep_compile_limits(*, max_emitted_instructions: int = 100_000) -> CompileLimits:
    return CompileLimits(
        max_compile_work=200_000_000,
        max_compile_heap_bytes=512 * 1024 * 1024,
        max_source_octets=32 * 1024 * 1024,
        max_syntax_nesting=8192,
        max_emitted_instructions=max_emitted_instructions,
    )


class CompilerStackTests(unittest.TestCase):
    def compile_error(
        self, source: str, *, compile_limits: CompileLimits | None = None
    ) -> SericiteError:
        engine = SericiteEngine(compile_limits=compile_limits)
        try:
            vm = engine.create_root(source)
        except SericiteError as error:
            return error
        vm.dispose()
        self.fail("deep source unexpectedly compiled")

    def run_source(
        self, source: str, *, compile_limits: CompileLimits | None = None
    ) -> str:
        engine = SericiteEngine(
            limits=SericiteLimits(
                max_work=None,
                max_live_heap_bytes=512 * 1024 * 1024,
                max_nesting_depth=8192,
                max_frames=8192,
            ),
            compile_limits=compile_limits,
        )
        vm = engine.create_root(source)
        try:
            return vm.run()
        finally:
            vm.dispose()

    def test_ast_height_matches_the_default_syntax_limit(self) -> None:
        expressions = {
            "not": "not " * 63 + "True",
            "addition": "0 + " * 63 + "0",
            "short_circuit": "False" + " and False" * 63,
            "call": "f" + "()" * 63,
            "attribute": "value" + ".field" * 63,
            "index": "value" + "[0]" * 63,
        }
        for name, expression in expressions.items():
            with self.subTest(name=name, height=64):
                vm = SericiteEngine().create_root(f"value = {expression}\n")
                vm.dispose()
            with self.subTest(name=name, height=65):
                expression = {
                    "not": "not " + expression,
                    "addition": "0 + " + expression,
                    "short_circuit": expression + " and False",
                    "call": expression + "()",
                    "attribute": expression + ".field",
                    "index": expression + "[0]",
                }[name]
                error = self.compile_error(f"value = {expression}\n")
                self.assertEqual(error.kind, "compile_resource_exhausted")
                self.assertNotIn("trapped", error.message)

    def test_iterative_parser_preserves_negative_syntax(self) -> None:
        sources = [
            "value = 0 and 1 < 2 < 3\n",
            "value = not 1 < 2 < 3\n",
            "value = 1 if True else 2 < 3 < 4\n",
            "value = {1: 2 3: 4}\n",
            "value = {1: 2, 3: 4 for x in [0]}\n",
            "value = 0 == not 1\n",
            "value = 1 + not 0\n",
            "value = 2 ** not 0\n",
            "value = 1 + )\n",
        ]
        for source in sources:
            with self.subTest(source=source):
                self.assertEqual(self.compile_error(source).kind, "syntax_error")

        error = self.compile_error("value = f\"{0!q:'}'}\"\n")
        self.assertEqual(error.kind, "syntax_error")
        self.assertEqual(error.message, "unmatched '}' in format spec")

    def test_deep_expressions_compile_and_execute_on_wasm(self) -> None:
        sources = {
            "not": ("value = " + "not " * DEPTH + "True\nprint(value)\n", "True\n"),
            "addition": ("value = " + "0 + " * DEPTH + "0\nprint(value)\n", "0\n"),
            "short_circuit": (
                "value = False" + " and False" * DEPTH + "\nprint(value)\n",
                "False\n",
            ),
            "call": (
                "def f():\n    return f\nvalue = f" + "()" * DEPTH + "\n",
                "",
            ),
            "attribute": (
                "schema Box via make_box:\n    value\n"
                "root = make_box(None)\ncursor = root\n"
                f"for _ in range({DEPTH}):\n"
                "    cursor.value = make_box(None)\n    cursor = cursor.value\n"
                "cursor.value = 7\nprint(root" + ".value" * (DEPTH + 1) + ")\n",
                "7\n",
            ),
            "index": (
                "root = []\ncursor = root\n"
                f"for _ in range({DEPTH}):\n"
                "    cursor.append([])\n    cursor = cursor[0]\n"
                "cursor.append(9)\nprint(root" + "[0]" * (DEPTH + 1) + ")\n",
                "9\n",
            ),
        }
        for name, (source, expected) in sources.items():
            with self.subTest(name=name):
                self.assertEqual(
                    self.run_source(source, compile_limits=deep_compile_limits()),
                    expected,
                )

    def test_deep_expression_errors_and_partial_ownership_are_safe(self) -> None:
        sources = {
            "parser": "not " * DEPTH,
            "scope": "0 + " * DEPTH + "x\nglobal x\n",
            "drop_after_error": "not " * DEPTH + "True\nreturn 1\n",
        }
        for name, source in sources.items():
            with self.subTest(name=name):
                error = self.compile_error(source, compile_limits=deep_compile_limits())
                self.assertEqual(error.kind, "syntax_error")
                self.assertNotIn("trapped", error.message)

        error = self.compile_error(
            "value = " + "not " * DEPTH + "True\n",
            compile_limits=deep_compile_limits(max_emitted_instructions=64),
        )
        self.assertEqual(error.kind, "compile_resource_exhausted")
        self.assertEqual(error.message, "emitted instruction limit exceeded")

    def test_deep_expressions_cross_function_and_finally_boundaries(self) -> None:
        source = (
            "def f():\n"
            "    try:\n"
            "        return " + "not " * DEPTH + "True\n"
            "    finally:\n"
            "        pass\n"
            "print(f())\n"
        )
        self.assertEqual(
            self.run_source(source, compile_limits=deep_compile_limits()), "True\n"
        )

    def test_deep_tuple_targets_and_values_are_iterative(self) -> None:
        target = "x"
        value = "0"
        for _ in range(DEPTH):
            target = f"({target}, x)"
            value = f"({value}, 0)"
        self.assertEqual(
            self.run_source(
                f"{target} = {value}\nprint(x)\n",
                compile_limits=deep_compile_limits(),
            ),
            "0\n",
        )

    def test_deep_statement_nesting_executes_and_fails_safely(self) -> None:
        lines = ["    " * depth + "if True:\n" for depth in range(DEPTH)]
        lines.append("    " * DEPTH + "print(7)\n")
        self.assertEqual(
            self.run_source("".join(lines), compile_limits=deep_compile_limits()),
            "7\n",
        )

        lines[-1] = "    " * DEPTH + "return 1\n"
        error = self.compile_error("".join(lines), compile_limits=deep_compile_limits())
        self.assertEqual(error.kind, "syntax_error")
        self.assertNotIn("trapped", error.message)

    def test_deep_nested_functions_compile_and_execute_on_wasm(self) -> None:
        lines = []
        for index in range(DEPTH):
            lines.append("    " * index + f"def f{index}():\n")
        lines.append("    " * DEPTH + "return 7\n")
        for index in reversed(range(DEPTH)):
            lines.append("    " * (index + 1) + f"return f{index + 1}()\n")
        lines.append("print(f0())\n")
        self.assertEqual(
            self.run_source("".join(lines), compile_limits=deep_compile_limits()),
            "7\n",
        )

    def test_deep_nested_fstrings_and_dynamic_specs_execute_on_wasm(self) -> None:
        expression = "0"
        for _ in range(DEPTH):
            expression = f'f"{{{expression}}}"'
        self.assertEqual(
            self.run_source(
                f"print({expression})\n", compile_limits=deep_compile_limits()
            ),
            "0\n",
        )

        expression = "0"
        for _ in range(DEPTH):
            expression = 'f"{0:{' + expression + '}}"'
        self.assertEqual(
            self.run_source(
                f"print({expression})\n", compile_limits=deep_compile_limits()
            ),
            "0\n",
        )


if __name__ == "__main__":
    unittest.main()
