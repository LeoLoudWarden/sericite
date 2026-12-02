from __future__ import annotations

import json
import sys
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parent.parent
CASES = Path(__file__).resolve().parent / "cases" / "semantics"
REFERENCE_SRC = ROOT / "sericite-0.23.1" / "src"
sys.path.insert(0, str(REFERENCE_SRC))

from sericite import SericiteEngine
from sericite.errors import SericiteError

DOCUMENT_KEYS = {"format", "cases"}
CASE_KEYS = {"name", "source", "entry_file", "inputs", "files", "expected"}
EXPECTED_KEYS = {
    "state",
    "stdout",
    "error_kind",
    "error_message",
    "error_message_contains",
    "error_message_excludes",
}


class CaseError(ValueError):
    pass


def reject_duplicate_keys(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    result = {}
    for key, value in pairs:
        if key in result:
            raise CaseError(f"duplicate JSON key: {key}")
        result[key] = value
    return result


def require_mapping(value: Any, where: str) -> dict[str, Any]:
    if not isinstance(value, dict):
        raise CaseError(f"{where} must be an object")
    return value


def require_string(value: Any, where: str) -> str:
    if not isinstance(value, str):
        raise CaseError(f"{where} must be a string")
    return value


def require_string_list(value: Any, where: str) -> list[str]:
    if not isinstance(value, list) or any(not isinstance(item, str) for item in value):
        raise CaseError(f"{where} must be an array of strings")
    return value


def validate_case(raw: Any, where: str) -> dict[str, Any]:
    case = require_mapping(raw, where)
    unknown = set(case) - CASE_KEYS
    if unknown:
        raise CaseError(f"{where} has unknown fields: {sorted(unknown)}")
    require_string(case.get("name"), f"{where}.name")
    source = case.get("source")
    entry_file = case.get("entry_file")
    if (source is None) == (entry_file is None):
        raise CaseError(f"{where} requires exactly one of source and entry_file")
    if source is not None:
        require_string(source, f"{where}.source")
    if entry_file is not None:
        require_string(entry_file, f"{where}.entry_file")
    if "inputs" in case:
        require_string_list(case["inputs"], f"{where}.inputs")
    files = require_mapping(case.get("files", {}), f"{where}.files")
    for path, text in files.items():
        require_string(path, f"{where}.files key")
        require_string(text, f"{where}.files[{path!r}]")
    expected = require_mapping(case.get("expected"), f"{where}.expected")
    unknown = set(expected) - EXPECTED_KEYS
    if unknown:
        raise CaseError(f"{where}.expected has unknown fields: {sorted(unknown)}")
    for key in ("state", "stdout", "error_kind", "error_message"):
        if key in expected:
            require_string(expected[key], f"{where}.expected.{key}")
    for key in ("error_message_contains", "error_message_excludes"):
        if key in expected:
            require_string_list(expected[key], f"{where}.expected.{key}")
    return case


def load_cases() -> list[tuple[Path, dict[str, Any]]]:
    loaded = []
    names = set()
    paths = sorted(CASES.glob("*.json"))
    if not paths:
        raise CaseError(f"no semantic cases found in {CASES}")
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
        if document.get("format") != 1 or type(document.get("format")) is not int:
            raise CaseError(f"{path}.format must be 1")
        raw_cases = document.get("cases")
        if not isinstance(raw_cases, list) or not raw_cases:
            raise CaseError(f"{path}.cases must be a non-empty array")
        for index, raw_case in enumerate(raw_cases):
            where = f"{path}.cases[{index}]"
            case = validate_case(raw_case, where)
            if case["name"] in names:
                raise CaseError(f"duplicate case name: {case['name']}")
            names.add(case["name"])
            loaded.append((path, case))
    return loaded


def execute(case: dict[str, Any]) -> dict[str, Any]:
    engine = SericiteEngine()
    files = case.get("files", {})
    fs = engine.create_vfs() if files or "entry_file" in case else None
    if fs is not None:
        for path, text in files.items():
            fs.write_file(path, text)
    request: dict[str, Any] = {}
    if "source" in case:
        request["source"] = case["source"]
    else:
        request["entry_file"] = case["entry_file"]
    if fs is not None:
        request["fs"] = fs
    if "inputs" in case:
        request["inputs"] = case["inputs"]
    handle = None
    error = None
    stdout = ""
    try:
        handle = engine.create_root(**request)
        stdout = handle.run()
    except SericiteError as exc:
        error = exc
        if handle is not None:
            stdout = handle.stdout()
    return {
        "state": handle.snapshot()["state"] if handle is not None else None,
        "stdout": stdout,
        "error_kind": error.kind if error is not None else None,
        "error_message": error.message if error is not None else None,
    }


def differences(case: dict[str, Any], actual: dict[str, Any]) -> list[str]:
    expected = case["expected"]
    failures = []
    for key in ("state", "stdout", "error_kind", "error_message"):
        if key in expected and actual[key] != expected[key]:
            failures.append(f"{key}: expected {expected[key]!r}, got {actual[key]!r}")
    if "error_kind" not in expected and actual["error_kind"] is not None:
        failures.append(f"unexpected error: {actual['error_kind']}")
    message = actual["error_message"] or ""
    for text in expected.get("error_message_contains", []):
        if text not in message:
            failures.append(f"error message does not contain {text!r}: {message!r}")
    for text in expected.get("error_message_excludes", []):
        if text in message:
            failures.append(
                f"error message unexpectedly contains {text!r}: {message!r}"
            )
    return failures


def main() -> int:
    try:
        cases = load_cases()
    except CaseError as exc:
        print(f"case validation failed: {exc}", file=sys.stderr)
        return 2
    failed = 0
    for path, case in cases:
        try:
            actual = execute(case)
            problems = differences(case, actual)
        except Exception as exc:  # noqa: BLE001
            problems = [f"unexpected {type(exc).__name__}: {exc}"]
        if problems:
            failed += 1
            print(f"FAIL {path.name}:{case['name']}")
            for problem in problems:
                print(f"  {problem}")
    if failed:
        print(f"{failed} of {len(cases)} cases failed", file=sys.stderr)
        return 1
    print(f"PASS: {len(cases)} reference conformance cases")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
