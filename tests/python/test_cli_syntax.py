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
        for source in ("(1,", "value = '''open", "name = 'open\\"):
            with self.subTest(source=source):
                self.assertFalse(is_complete(source))
        for source in ("name = 'open", "value = 1e+", "values = )("):
            with self.subTest(source=source):
                self.assertTrue(is_complete(source))
        self.assertTrue(is_complete("\tvalue = 1\n"))

    def test_comments_do_not_hide_block_headers_or_create_continuations(self) -> None:
        self.assertFalse(is_complete("def f():  # say hi"))
        self.assertFalse(is_complete("if True: # comment"))
        self.assertTrue(is_complete("x = 1  # :"))
        self.assertTrue(is_complete("x = 1  # \\"))

    def test_decorator_and_multiline_expression_use_core_facts(self) -> None:
        self.assertFalse(is_complete("@decorator"))
        delivery, offset = expression_delivery("(1,\n 2)")
        self.assertEqual(
            delivery,
            "_ = ((1,\n 2))\nif _ != None:\n    print(repr(_))",
        )
        self.assertEqual(offset, 0)

    def test_compound_source_requires_a_final_newline(self) -> None:
        self.assertFalse(is_complete("schema Point:\n    value: int"))
        self.assertTrue(is_complete("schema Point:\n    value: int\n"))

    def test_dedent_to_top_level_completes_compound_source(self) -> None:
        self.assertTrue(is_complete("if True:\n    print('inside')\nprint('after')"))
        self.assertTrue(
            is_complete("if True:\n    if True:\n        pass\n    pass\npass")
        )
        self.assertFalse(is_complete("if True:\n    if True:\n        pass\n    pass"))


if __name__ == "__main__":
    unittest.main()
