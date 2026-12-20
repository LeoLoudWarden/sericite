from __future__ import annotations

import json
from pathlib import Path
from typing import Any

from case_format import (
    CaseError,
    reject_duplicate_keys,
    require_mapping,
    require_string,
)

CASES = Path(__file__).resolve().parent / "cases" / "syntax"
DOCUMENT_KEYS = {"format", "cases"}
CASE_KEYS = {"name", "source", "tokens", "diagnostics", "delimiter_depth"}
SPAN_KEYS = {"kind", "start", "end", "line"}
TOKEN_KEYS = SPAN_KEYS | {"synthetic", "role"}


def require_integer(value: Any, where: str) -> int:
    if type(value) is not int or value < 0:
        raise CaseError(f"{where} must be a non-negative integer")
    return value


def require_span(raw: Any, where: str, *, token: bool) -> dict[str, Any]:
    span = require_mapping(raw, where)
    allowed = TOKEN_KEYS if token else SPAN_KEYS
    unknown = set(span) - allowed
    if unknown:
        raise CaseError(f"{where} has unknown fields: {sorted(unknown)}")
    require_string(span.get("kind"), f"{where}.kind")
    for name in ("start", "end", "line"):
        require_integer(span.get(name), f"{where}.{name}")
    if span["start"] > span["end"] or span["line"] < 1:
        raise CaseError(f"{where} has an invalid span")
    if token and type(span.get("synthetic")) is not bool:
        raise CaseError(f"{where}.synthetic must be a boolean")
    if "role" in span and span["role"] not in {"keyword", "builtin", "constant"}:
        raise CaseError(f"{where}.role is invalid")
    return span


def validate_case(raw: Any, where: str) -> dict[str, Any]:
    case = require_mapping(raw, where)
    unknown = set(case) - CASE_KEYS
    if unknown:
        raise CaseError(f"{where} has unknown fields: {sorted(unknown)}")
    require_string(case.get("name"), f"{where}.name")
    require_string(case.get("source"), f"{where}.source")
    require_integer(case.get("delimiter_depth"), f"{where}.delimiter_depth")
    tokens = case.get("tokens")
    diagnostics = case.get("diagnostics")
    if not isinstance(tokens, list):
        raise CaseError(f"{where}.tokens must be an array")
    if not isinstance(diagnostics, list):
        raise CaseError(f"{where}.diagnostics must be an array")
    for index, token in enumerate(tokens):
        require_span(token, f"{where}.tokens[{index}]", token=True)
    for index, diagnostic in enumerate(diagnostics):
        require_span(diagnostic, f"{where}.diagnostics[{index}]", token=False)
    return case


def load_cases() -> list[tuple[Path, dict[str, Any]]]:
    loaded = []
    names = set()
    paths = sorted(CASES.glob("*.json"))
    if not paths:
        raise CaseError(f"no syntax cases found in {CASES}")
    for path in paths:
        try:
            document = json.loads(
                path.read_text(encoding="utf-8"),
                object_pairs_hook=reject_duplicate_keys,
            )
        except (OSError, UnicodeError, json.JSONDecodeError) as exc:
            raise CaseError(f"cannot load {path}: {exc}") from exc
        document = require_mapping(document, str(path))
        unknown = set(document) - DOCUMENT_KEYS
        if unknown:
            raise CaseError(f"{path} has unknown fields: {sorted(unknown)}")
        if document.get("format") != 1:
            raise CaseError(f"{path} requires syntax format 1")
        cases = document.get("cases")
        if not isinstance(cases, list):
            raise CaseError(f"{path}.cases must be an array")
        for index, raw in enumerate(cases):
            case = validate_case(raw, f"{path}.cases[{index}]")
            if case["name"] in names:
                raise CaseError(f"duplicate syntax case name: {case['name']}")
            names.add(case["name"])
            loaded.append((path, case))
    return loaded
