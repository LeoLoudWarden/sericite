from __future__ import annotations

from collections.abc import Iterator
from typing import Any, ClassVar

from pygments.lexer import Lexer
from pygments.token import Token

from sericite._wasm.host import WasmHost

_ROLE_TOKENS = {
    "keyword": Token.Keyword,
    "constant": Token.Keyword.Constant,
    "builtin": Token.Name.Builtin,
}
_KIND_TOKENS = {
    "integer": Token.Number.Integer,
    "float": Token.Number.Float,
    "string": Token.Literal.String,
    "fstring": Token.Literal.String.Interpol,
    "comment": Token.Comment.Single,
    "error": Token.Error,
}
_OPERATOR_KINDS = {
    "equal",
    "equal_equal",
    "not_equal",
    "less",
    "less_equal",
    "greater",
    "greater_equal",
    "plus",
    "plus_equal",
    "minus",
    "minus_equal",
    "arrow",
    "star",
    "star_equal",
    "double_star",
    "double_star_equal",
    "double_slash",
    "double_slash_equal",
    "slash",
    "slash_equal",
    "percent",
    "percent_equal",
    "at",
}


class SericiteLexer(Lexer):
    name = "Sericite"
    aliases: ClassVar[list[str]] = ["sericite"]
    filenames: ClassVar[list[str]] = ["*.sericite"]

    def get_tokens_unprocessed(self, text: str) -> Iterator[tuple[int, Any, str]]:
        analysis = WasmHost().analyze(text)
        encoded = text.encode("utf-8")
        byte_position = 0
        character_position = 0
        for item in analysis.tokens:
            if item.synthetic:
                continue
            if item.start != byte_position:
                raise ValueError("syntax analysis tokens are not sequential")
            value = encoded[item.start : item.end].decode("utf-8")
            token_type = _ROLE_TOKENS.get(item.role) or _KIND_TOKENS.get(item.kind)
            if token_type is None:
                if item.kind == "name":
                    token_type = Token.Name
                elif item.kind in _OPERATOR_KINDS:
                    token_type = Token.Operator
                elif item.kind in {"whitespace", "newline", "physical_newline"}:
                    token_type = Token.Text
                else:
                    token_type = Token.Punctuation
            yield character_position, token_type, value
            byte_position = item.end
            character_position += len(value)
