from __future__ import annotations

import unittest

from sericite import (
    CompileLimits,
    SericiteEngine,
    SericiteError,
    SericiteLimits,
)


class SemanticDifferenceTests(unittest.TestCase):
    def run_source(
        self,
        source: str,
        *,
        limits: SericiteLimits | None = None,
        compile_limits: CompileLimits | None = None,
    ) -> str:
        vm = SericiteEngine(limits=limits, compile_limits=compile_limits).create_root(
            source
        )
        try:
            return vm.run()
        finally:
            vm.dispose()

    def script_error(
        self,
        source: str,
        *,
        limits: SericiteLimits | None = None,
        compile_limits: CompileLimits | None = None,
    ) -> SericiteError:
        engine = SericiteEngine(limits=limits, compile_limits=compile_limits)
        try:
            vm = engine.create_root(source)
        except SericiteError as error:
            return error
        try:
            with self.assertRaises(SericiteError) as caught:
                vm.run()
            return caught.exception
        finally:
            vm.dispose()

    def test_large_decimal_values_ignore_cpython_conversion_limits(self) -> None:
        digits = "9" * 6000
        source = (
            f"value = {digits}\n"
            "text = str(value)\n"
            "restored = int(text)\n"
            "print(len(text), len(str(restored)))\n"
        )
        stdout = self.run_source(
            source,
            limits=SericiteLimits(
                max_work=None,
                max_allocation_bytes=None,
                max_integer_bits=20000,
            ),
        )
        self.assertEqual(stdout, "6000 6000\n")

    def test_decimal_conversion_has_a_closed_grammar(self) -> None:
        error = self.script_error("print(int('1_000'))\n")
        self.assertEqual(error.kind, "conversion_error")
        self.assertNotIn("sys", error.message)

    def test_compile_and_runtime_resource_errors_are_distinct(self) -> None:
        compile_error = self.script_error(
            "value = 1\n",
            compile_limits=CompileLimits(max_compile_work=1),
        )
        self.assertEqual(compile_error.kind, "compile_resource_exhausted")
        self.assertEqual(compile_error.message, "compile work limit exceeded")

        runtime_error = self.script_error(
            "print(42)\n", limits=SericiteLimits(max_work=1)
        )
        self.assertEqual(runtime_error.kind, "resource_exhausted")
        self.assertEqual(runtime_error.message, "work limit exceeded")

    def test_compile_limits_apply_to_exec(self) -> None:
        engine = SericiteEngine(compile_limits=CompileLimits(max_source_octets=8))
        root = engine.create_root("x = 1\n")
        with self.assertRaises(SericiteError) as caught:
            root.exec("y = 2\nz = 3\nprint(y + z)\n")
        self.assertEqual(caught.exception.kind, "compile_resource_exhausted")
        root.dispose()

        root = SericiteEngine().create_root("x = 1\n")
        self.assertEqual(root.exec("#" + "a" * 70000 + "\n"), "")
        root.dispose()

    def test_compile_limits_apply_to_nested_vm_and_import(self) -> None:
        large = "#" + "a" * 70000 + "\n"
        for source, files in (
            (
                "child = VM(read_file('/child.sericite'))\nchild.run()\n",
                {"/child.sericite": large},
            ),
            ("import large\n", {"/large.sericite": large}),
        ):
            with self.subTest(source=source):
                root = SericiteEngine().create_root(source, files=files)
                self.assertEqual(root.run(), "")
                root.dispose()

        for source, files in (
            (
                "child = VM(read_file('/child.sericite'))\nchild.run()\n",
                {"/child.sericite": large},
            ),
            ("import large\n", {"/large.sericite": large}),
        ):
            with self.subTest(source=source, limited=True):
                engine = SericiteEngine(
                    compile_limits=CompileLimits(max_source_octets=256)
                )
                root = engine.create_root(source, files=files)
                with self.assertRaises(SericiteError) as caught:
                    root.run()
                self.assertEqual(caught.exception.kind, "compile_resource_exhausted")
                root.dispose()

    def test_unicode_scalars_and_the_closed_escape_set_are_enforced(self) -> None:
        sources = [
            r"value = '\uD800'" + "\n",
            r"value = '\U00110000'" + "\n",
            r"value = '\N{LATIN CAPITAL LETTER A}'" + "\n",
            r"value = '\q'" + "\n",
        ]
        for source in sources:
            with self.subTest(source=source):
                error = self.script_error(source)
                self.assertEqual(error.kind, "syntax_error")

        error = self.script_error("result = f'{55296:c}'\n")
        self.assertEqual(error.kind, "conversion_error")

    def test_identifier_spelling_is_not_nfkc_normalized(self) -> None:
        source = "a\u0301 = 1\ná = 2\nprint(a\u0301, á)\n"
        self.assertEqual(self.run_source(source), "1 2\n")

    def test_non_ascii_schema_and_field_names_stay_unicode_in_diagnostics(self) -> None:
        error = self.script_error(
            "schema 记录:\n    字段: int\n"
            "schema 外层:\n    内层: 记录\n"
            "record(外层, {'内层': {}})\n"
        )
        self.assertEqual(error.kind, "contract_error")
        self.assertIn("记录", error.message)
        self.assertIn("字段", error.message)
        self.assertNotIn("å", error.message)

    def test_float_dict_keys_are_rejected(self) -> None:
        error = self.script_error("values = {}\nvalues[float('nan')] = 1\n")
        self.assertEqual(error.kind, "type_error")
        self.assertEqual(error.message, "dict key is not hashable")

    def test_shared_values_expand_and_only_cycles_use_placeholders(self) -> None:
        source = (
            "shared = [1, 2]\n"
            "print(shared, shared)\n"
            "print([shared, shared])\n"
            "cycle = [0]\n"
            "cycle[0] = cycle\n"
            "print(cycle)\n"
        )
        self.assertEqual(
            self.run_source(source),
            "[1, 2] [1, 2]\n[[1, 2], [1, 2]]\n[[...]]\n",
        )

    def test_noninteger_float_power_uses_frozen_numeric_semantics(self) -> None:
        source = "print(2.0 ** 0.3)\nprint(2.0 ** -0.3)\n"
        self.assertEqual(
            self.run_source(source),
            "1.2311444133449163\n0.8122523963562357\n",
        )


if __name__ == "__main__":
    unittest.main()
