from __future__ import annotations

import io
import token
import tokenize
from collections.abc import Iterator

_IGNORED = {
    token.ENCODING,
    token.ENDMARKER,
    token.INDENT,
    token.DEDENT,
    token.NEWLINE,
    token.NL,
    token.COMMENT,
}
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


def _logical_lines(source: str) -> list[list[tokenize.TokenInfo]]:
    lines: list[list[tokenize.TokenInfo]] = []
    current: list[tokenize.TokenInfo] = []
    try:
        tokens = tokenize.generate_tokens(io.StringIO(source).readline)
        for item in tokens:
            if item.type == token.NEWLINE:
                if current:
                    lines.append(current)
                    current = []
                continue
            if item.type in _IGNORED:
                continue
            current.append(item)
    except (tokenize.TokenError, IndentationError, SyntaxError):
        return []
    if current:
        lines.append(current)
    return lines


def _dotted(items: list[tokenize.TokenInfo], position: int) -> tuple[str, int]:
    parts = []
    while position < len(items) and items[position].type == token.NAME:
        parts.append(items[position].string)
        position += 1
        if position >= len(items) or items[position].string != ".":
            break
        position += 1
    return ".".join(parts), position


def _scan_import(
    items: list[tokenize.TokenInfo], position: int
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
    items: list[tokenize.TokenInfo], position: int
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
        if items[position].type != token.NAME:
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
            if item.type != token.NAME or item.string not in {"import", "from"}:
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


def is_complete(source: str) -> bool:
    stripped = source.rstrip()
    if not stripped:
        return True
    if stripped.endswith("\\"):
        return False
    try:
        tokens = list(tokenize.generate_tokens(io.StringIO(source).readline))
    except tokenize.TokenError:
        return False
    except (IndentationError, SyntaxError):
        return True
    depth = 0
    significant = []
    for item in tokens:
        if item.type not in _IGNORED:
            significant.append(item)
        if item.string in {"(", "[", "{"}:
            depth += 1
        elif item.string in {")", "]", "}"}:
            depth = max(0, depth - 1)
    if depth or stripped.endswith(":"):
        return False
    if significant and significant[0].string in _COMPOUND and "\n" in source:
        return source.endswith("\n")
    return True
