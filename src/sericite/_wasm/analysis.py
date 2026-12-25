from __future__ import annotations

from dataclasses import dataclass
from typing import Any

MAGIC = b"SCA1"
RECORD_BYTES = 16

TOKEN_KINDS = {
    1: "name",
    2: "integer",
    3: "float",
    4: "string",
    5: "fstring",
    6: "equal",
    7: "equal_equal",
    8: "not_equal",
    9: "less",
    10: "less_equal",
    11: "greater",
    12: "greater_equal",
    13: "plus",
    14: "plus_equal",
    15: "minus",
    16: "minus_equal",
    17: "arrow",
    18: "star",
    19: "star_equal",
    20: "double_star",
    21: "double_star_equal",
    22: "double_slash",
    23: "double_slash_equal",
    24: "slash",
    25: "slash_equal",
    26: "percent",
    27: "percent_equal",
    28: "left_paren",
    29: "right_paren",
    30: "left_bracket",
    31: "right_bracket",
    32: "left_brace",
    33: "right_brace",
    34: "dot",
    35: "at",
    36: "comma",
    37: "colon",
    38: "semicolon",
    39: "newline",
    40: "indent",
    41: "dedent",
    42: "end",
    43: "whitespace",
    44: "comment",
    45: "physical_newline",
    46: "error",
    47: "question",
}
SYNTHETIC_KINDS = {"indent", "dedent", "end"}
NAME_ROLES = {2: "keyword", 4: "builtin", 8: "constant"}
DIAGNOSTIC_KINDS = {
    1: "token_error",
    2: "indent_error",
    3: "error_token",
    4: "incomplete_literal",
}


@dataclass(frozen=True)
class AnalysisToken:
    kind: str
    start: int
    end: int
    line: int
    synthetic: bool
    role: str | None = None

    def to_dict(self) -> dict[str, Any]:
        result = {
            "kind": self.kind,
            "start": self.start,
            "end": self.end,
            "line": self.line,
            "synthetic": self.synthetic,
        }
        if self.role is not None:
            result["role"] = self.role
        return result


@dataclass(frozen=True)
class AnalysisDiagnostic:
    kind: str
    start: int
    end: int
    line: int

    def to_dict(self) -> dict[str, int | str]:
        return {
            "kind": self.kind,
            "start": self.start,
            "end": self.end,
            "line": self.line,
        }


@dataclass(frozen=True)
class InputAnalysis:
    status: str
    continuation: str | None
    expression: bool


@dataclass(frozen=True)
class Analysis:
    tokens: tuple[AnalysisToken, ...]
    diagnostics: tuple[AnalysisDiagnostic, ...]
    delimiter_depth: int

    def to_dict(self) -> dict[str, Any]:
        return {
            "tokens": [token.to_dict() for token in self.tokens],
            "diagnostics": [item.to_dict() for item in self.diagnostics],
            "delimiter_depth": self.delimiter_depth,
        }


class Reader:
    def __init__(self, data: bytes) -> None:
        self.data = memoryview(data)
        self.position = 0

    def read(self, length: int) -> bytes:
        end = self.position + length
        if end > len(self.data):
            raise ValueError("truncated syntax analysis data")
        result = self.data[self.position : end].tobytes()
        self.position = end
        return result

    def u8(self) -> int:
        return self.read(1)[0]

    def u16(self) -> int:
        return int.from_bytes(self.read(2), "little")

    def u32(self) -> int:
        return int.from_bytes(self.read(4), "little")

    def record(self) -> tuple[int, int, int, int, int]:
        kind = self.u8()
        flags = self.u8()
        if self.u16() != 0:
            raise ValueError("syntax analysis record flags are invalid")
        return kind, flags, self.u32(), self.u32(), self.u32()


def _boundaries(source: str) -> tuple[bytes, set[int]]:
    encoded = source.encode("utf-8")
    boundaries = {0}
    position = 0
    for character in source:
        position += len(character.encode("utf-8"))
        boundaries.add(position)
    if position != len(encoded):
        raise ValueError("source UTF-8 length is inconsistent")
    return encoded, boundaries


def _validate_span(
    start: int, end: int, line: int, size: int, boundaries: set[int]
) -> None:
    if line < 1 or start > end or end > size:
        raise ValueError("syntax analysis span is invalid")
    if start not in boundaries or end not in boundaries:
        raise ValueError("syntax analysis span splits a UTF-8 character")


def decode_analysis(data: bytes, source: str) -> Analysis:
    encoded, boundaries = _boundaries(source)
    reader = Reader(data)
    if reader.read(4) != MAGIC:
        raise ValueError("invalid syntax analysis header")
    token_count = reader.u32()
    diagnostic_count = reader.u32()
    delimiter_depth = reader.u32()
    expected_length = 16 + (token_count + diagnostic_count) * RECORD_BYTES
    if expected_length != len(data):
        raise ValueError("syntax analysis record count is invalid")
    tokens = []
    position = 0
    for _ in range(token_count):
        code, flags, start, end, line = reader.record()
        if code not in TOKEN_KINDS or flags & ~0x0F:
            raise ValueError("syntax analysis token kind is invalid")
        kind = TOKEN_KINDS[code]
        synthetic = bool(flags & 1)
        if synthetic != (kind in SYNTHETIC_KINDS):
            raise ValueError("syntax analysis synthetic flag is invalid")
        role_flags = flags & 0x0E
        role = NAME_ROLES.get(role_flags)
        if role_flags not in NAME_ROLES and role_flags != 0:
            raise ValueError("syntax analysis name role is invalid")
        if role is not None and (kind != "name" or synthetic):
            raise ValueError("syntax analysis name role is misplaced")
        _validate_span(start, end, line, len(encoded), boundaries)
        if not synthetic:
            if start != position or end == start:
                raise ValueError("syntax analysis tokens do not cover the source")
            position = end
        tokens.append(AnalysisToken(kind, start, end, line, synthetic, role))
    if position != len(encoded):
        raise ValueError("syntax analysis tokens have a missing suffix")
    diagnostics = []
    for _ in range(diagnostic_count):
        code, flags, start, end, line = reader.record()
        if code not in DIAGNOSTIC_KINDS or flags != 0:
            raise ValueError("syntax analysis diagnostic kind is invalid")
        _validate_span(start, end, line, len(encoded), boundaries)
        diagnostics.append(AnalysisDiagnostic(DIAGNOSTIC_KINDS[code], start, end, line))
    if reader.position != len(data):
        raise ValueError("trailing syntax analysis data")
    return Analysis(tuple(tokens), tuple(diagnostics), delimiter_depth)


def decode_input_analysis(data: bytes) -> InputAnalysis:
    if len(data) != 8 or data[:4] != b"SCI1" or data[7] != 0:
        raise ValueError("invalid input analysis response")
    status = {0: "complete", 1: "continue", 2: "invalid"}.get(data[4])
    if status is None:
        raise ValueError("input analysis status is invalid")
    continuation = {
        0: None,
        1: "delimiter",
        2: "literal",
        3: "block_header",
        4: "open_block",
        5: "decorator",
    }.get(data[5], "unknown")
    if continuation == "unknown":
        raise ValueError("input analysis continuation is invalid")
    if data[6] not in (0, 1):
        raise ValueError("input analysis expression flag is invalid")
    expression = bool(data[6])
    if (status == "continue") != (continuation is not None):
        raise ValueError("input analysis continuation is inconsistent")
    if status != "complete" and expression:
        raise ValueError("incomplete input cannot be an expression")
    return InputAnalysis(status, continuation, expression)
