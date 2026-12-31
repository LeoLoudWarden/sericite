from __future__ import annotations

import re
import unittest
from pathlib import Path

from pygments.lexers import get_lexer_by_name
from pygments.token import Token
from sericite_docs.lexer import SericiteLexer

from sericite._wasm.host import WasmHost

ROOT = Path(__file__).resolve().parents[3]
FENCE = re.compile(r"^```sericite\s*$([\s\S]*?)^```\s*$", re.MULTILINE)


def structure(source: str) -> list[tuple[str, str]]:
    analysis = WasmHost().analyze(source)
    encoded = source.encode("utf-8")
    ignored = {"whitespace", "comment", "newline", "physical_newline"}
    return [
        (token.kind, encoded[token.start : token.end].decode("utf-8"))
        for token in analysis.tokens
        if not token.synthetic and token.kind not in ignored
    ]


class SericiteLexerTests(unittest.TestCase):
    def test_entrypoint_and_lossless_tokens(self) -> None:
        source = 'schema Point:\n    值: int\nprint(f"{Point(1)}", None)  # note\n'
        lexer = get_lexer_by_name("sericite")
        self.assertIsInstance(lexer, SericiteLexer)
        tokens = list(lexer.get_tokens(source))
        self.assertEqual("".join(value for _, value in tokens), source)
        roles = {value: token for token, value in tokens}
        self.assertEqual(roles["schema"], Token.Keyword)
        self.assertEqual(roles["print"], Token.Name.Builtin)
        self.assertEqual(roles["None"], Token.Keyword.Constant)
        self.assertEqual(roles["# note"], Token.Comment.Single)

    def test_type_and_contract_keywords_match_current_roles(self) -> None:
        source = "x: int\nr: record\nf: function\n"
        roles = {
            value: token
            for token, value in SericiteLexer().get_tokens(source)
            if value.strip()
        }
        self.assertEqual(roles["int"], Token.Keyword)
        self.assertEqual(roles["record"], Token.Keyword)
        self.assertEqual(roles["function"], Token.Name.Builtin)

    def test_incomplete_source_has_error_tokens_without_fallback(self) -> None:
        tokens = list(SericiteLexer().get_tokens("value = 1e+\nnext = $\n"))
        self.assertIn(Token.Error, {token for token, _ in tokens})

    def test_all_manual_sericite_fences_use_the_shared_analyzer(self) -> None:
        paths = list((ROOT / "docs" / "manual").rglob("*.md"))
        sources = [
            source for path in paths for source in FENCE.findall(path.read_text())
        ]
        self.assertGreater(len(sources), 100)
        for source in sources:
            with self.subTest(source=source[:80]):
                tokens = list(SericiteLexer().get_tokens_unprocessed(source))
                self.assertEqual("".join(value for _, _, value in tokens), source)

    def test_mirrored_manuals_have_identical_sericite_fences(self) -> None:
        root = ROOT / "docs" / "manual"
        for english in root.rglob("*.md"):
            if english.name.endswith(".zh-CN.md"):
                continue
            chinese = english.with_name(english.name.removesuffix(".md") + ".zh-CN.md")
            if not chinese.is_file():
                continue
            with self.subTest(path=english.relative_to(root)):
                self.assertEqual(
                    [
                        structure(source)
                        for source in FENCE.findall(english.read_text())
                    ],
                    [
                        structure(source)
                        for source in FENCE.findall(chinese.read_text())
                    ],
                )


if __name__ == "__main__":
    unittest.main()
