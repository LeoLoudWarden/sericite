from __future__ import annotations

from collections.abc import Iterator
from dataclasses import dataclass

from .._wasm.analysis import Analysis, AnalysisToken
from .._wasm.host import WasmHost

_COMPOUND = {
    "if",
    "elif",
    "else",
    "for",
    "while",
    "def",
    "class",
    "schema",
    "try",
    "except",
    "finally",
    "with",
}
_ASSIGNMENT = {
    "=",
    "+=",
    "-=",
    "*=",
    "/=",
    "//=",
    "%=",
    "**=",
    "&=",
    "|=",
    "^=",
    ">>=",
    "<<=",
}
_LOGICAL_TRIVIA = {"whitespace", "comment", "physical_newline"}


@dataclass(frozen=True)
class SyntaxToken:
    type: str
    string: str


def _text(encoded: bytes, token: AnalysisToken) -> str:
    return encoded[token.start : token.end].decode("utf-8")


def _logical_lines(source: str) -> list[list[SyntaxToken]]:
    analysis = WasmHost().analyze(source)
    if any(
        item.kind in {"token_error", "indent_error"} for item in analysis.diagnostics
    ):
        return []
    encoded = source.encode("utf-8")
    lines = []
    current = []
    for token in analysis.tokens:
        if token.synthetic:
            continue
        if token.kind == "newline":
            if current:
                lines.append(current)
                current = []
            continue
        if token.kind in _LOGICAL_TRIVIA:
            continue
        current.append(SyntaxToken(token.kind, _text(encoded, token)))
    if current:
        lines.append(current)
    return lines


def _dotted(items: list[SyntaxToken], position: int) -> tuple[str, int]:
    parts = []
    while position < len(items) and items[position].type == "name":
        parts.append(items[position].string)
        position += 1
        if position >= len(items) or items[position].string != ".":
            break
        position += 1
    return ".".join(parts), position


def _scan_import(
    items: list[SyntaxToken], position: int
) -> Iterator[tuple[str, int, bool, list[str]]]:
    position += 1
    while position < len(items):
        name, position = _dotted(items, position)
        if name:
            yield name, 0, False, []
        if position < len(items) and items[position].string == "as":
            position += 2
        if position >= len(items) or items[position].string != ",":
            break
        position += 1


def _scan_from(
    items: list[SyntaxToken], position: int
) -> tuple[str, int, bool, list[str]] | None:
    position += 1
    level = 0
    while position < len(items) and items[position].string in {".", "..."}:
        level += 3 if items[position].string == "..." else 1
        position += 1
    module = ""
    if position < len(items) and items[position].string != "import":
        module, position = _dotted(items, position)
    if position >= len(items) or items[position].string != "import":
        return None
    position += 1
    aliases = []
    while position < len(items):
        if items[position].string in {"(", ")"}:
            position += 1
            continue
        if items[position].type != "name":
            break
        aliases.append(items[position].string)
        position += 1
        if position < len(items) and items[position].string == "as":
            position += 2
        if position >= len(items) or items[position].string != ",":
            break
        position += 1
    return module, level, True, aliases


def static_imports(source: str) -> Iterator[tuple[str, int, bool, list[str]]]:
    for items in _logical_lines(source):
        for position, item in enumerate(items):
            if item.type != "name" or item.string not in {"import", "from"}:
                continue
            if position and items[position - 1].string not in {":", ";"}:
                continue
            if item.string == "import":
                yield from _scan_import(items, position)
            elif (result := _scan_from(items, position)) is not None:
                yield result


def expression_delivery(source: str) -> tuple[str, int]:
    if "\n" in source:
        return source, 0
    lines = _logical_lines(source)
    if len(lines) != 1:
        return source, 0
    items = lines[0]
    if not items or items[0].string in _COMPOUND | {
        "import",
        "from",
        "return",
        "raise",
        "pass",
        "break",
        "continue",
        "global",
        "nonlocal",
        "del",
        "assert",
    }:
        return source, 0
    depth = 0
    for item in items:
        if item.string in {"(", "[", "{"}:
            depth += 1
        elif item.string in {")", "]", "}"}:
            depth -= 1
        elif depth == 0 and item.string in _ASSIGNMENT | {";"}:
            return source, 0
    return f"_ = ({source})\nif _ != None:\n    print(repr(_))", 0


def _significant(analysis: Analysis, encoded: bytes) -> list[SyntaxToken]:
    return [
        SyntaxToken(token.kind, _text(encoded, token))
        for token in analysis.tokens
        if not token.synthetic and token.kind not in _LOGICAL_TRIVIA | {"newline"}
    ]


def is_complete(source: str) -> bool:
    stripped = source.rstrip()
    if not stripped:
        return True
    if stripped.endswith("\\"):
        return False
    analysis = WasmHost().analyze(source)
    if any(item.kind == "token_error" for item in analysis.diagnostics):
        return False
    if analysis.delimiter_depth or stripped.endswith(":"):
        return False
    significant = _significant(analysis, source.encode("utf-8"))
    if significant and significant[0].string in _COMPOUND and "\n" in source:
        return source.endswith("\n")
    return True
