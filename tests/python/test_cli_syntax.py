from __future__ import annotations

import unittest
from pathlib import Path

from sericite.cli._project import _ProjectError, _ProjectLoader
from sericite.cli._syntax import expression_delivery, is_complete, static_imports


class StaticImportSyntaxTests(unittest.TestCase):
    def test_relative_imports_and_inactive_blocks_are_preserved(self) -> None:
        source = (
            "from ...pkg import value as alias, other\nif False:\n    import util\n"
        )
        self.assertEqual(
            list(static_imports(source)),
            [("pkg", 3, True, ["value", "other"]), ("util", 0, False, [])],
        )

    def test_token_error_abandons_the_entire_import_scan(self) -> None:
        self.assertEqual(list(static_imports("import util\nvalue = 1e+\n")), [])

    def test_error_token_does_not_hide_previous_imports(self) -> None:
        self.assertEqual(
            list(static_imports("import util\nvalue = $\n")),
            [("util", 0, False, [])],
        )


class ProjectAnalysisTests(unittest.TestCase):
    def test_analysis_failure_uses_the_project_error_channel(self) -> None:
        loader = _ProjectLoader(Path.cwd())
        with self.assertRaises(_ProjectError) as caught:
            loader.scan("x" * (64 * 1024 + 1), "/large.sericite")
        self.assertIn("source size limit exceeded", str(caught.exception))


class ReplSyntaxTests(unittest.TestCase):
    def test_expression_delivery_keeps_schema_as_a_compound_statement(self) -> None:
        self.assertEqual(expression_delivery("schema Point:"), ("schema Point:", 0))

    def test_expression_delivery_wraps_a_plain_expression(self) -> None:
        self.assertEqual(
            expression_delivery("value + 2"),
            ("_ = (value + 2)\nif _ != None:\n    print(repr(_))", 0),
        )

    def test_incomplete_constructs_are_distinguished_from_syntax_errors(self) -> None:
        for source in ("(1,\n", "name = 'open\n", "value = 1e+\n"):
            with self.subTest(source=source):
                self.assertFalse(is_complete(source))
        self.assertTrue(is_complete("\tvalue = 1\n"))

    def test_compound_source_requires_a_final_newline(self) -> None:
        self.assertFalse(is_complete("schema Point:\n    value: int"))
        self.assertTrue(is_complete("schema Point:\n    value: int\n"))


if __name__ == "__main__":
    unittest.main()
