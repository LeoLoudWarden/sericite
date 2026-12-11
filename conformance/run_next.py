from __future__ import annotations

import json
import sys
from pathlib import Path
from typing import Any

from case_format import (
    CaseError,
    differences,
    load_cases,
    reject_duplicate_keys,
    require_mapping,
    require_string,
    require_string_list,
)

ROOT = Path(__file__).resolve().parent.parent
SUPPORT = Path(__file__).resolve().parent / "next_support.json"
SUPPORT_KEYS = {"format", "supported", "unsupported"}
UNSUPPORTED_REASONS = {
    "missing_ranges",
    "missing_conditional_expressions",
    "missing_builtin_methods",
    "missing_modules",
    "missing_addons",
    "missing_exec",
}
ERROR_KINDS = {
    1: "resource_exhausted",
    2: "conversion_error",
    3: "internal_error",
    4: "compile_resource_exhausted",
    5: "syntax_error",
    6: "name_error",
    7: "type_error",
    8: "runtime_error",
    9: "zero_division",
    10: "index_error",
    11: "value_error",
    12: "key_error",
    13: "arity_error",
    14: "contract_error",
    15: "attribute_error",
    16: "raise_error",
    17: "input_error",
    18: "import_error",
    19: "file_not_found",
    20: "file_exists",
    21: "is_directory",
    22: "not_directory",
    23: "file_limit_error",
    24: "addon_error",
    25: "host_error",
}
COMPILE_ERROR_STATUSES = {4, 5}
COMPILE_WORK = 10_000_000
RUNTIME_WORK = 10_000_000
INTEGER_BITS = 20_000
OUTPUT_OCTETS = 1024 * 1024


def validate_support(raw: Any, cases: list[tuple[Path, dict[str, Any]]]) -> set[str]:
    document = require_mapping(raw, str(SUPPORT))
    unknown = set(document) - SUPPORT_KEYS
    if unknown:
        raise CaseError(f"{SUPPORT} has unknown fields: {sorted(unknown)}")
    if document.get("format") != 1 or type(document.get("format")) is not int:
        raise CaseError(f"{SUPPORT}.format must be 1")
    supported_items = require_string_list(
        document.get("supported"), f"{SUPPORT}.supported"
    )
    if not supported_items:
        raise CaseError(f"{SUPPORT}.supported must be non-empty")
    if len(set(supported_items)) != len(supported_items):
        raise CaseError(f"{SUPPORT}.supported contains duplicate names")
    supported = set(supported_items)
    unsupported_items = require_mapping(
        document.get("unsupported"), f"{SUPPORT}.unsupported"
    )
    for name, reason in unsupported_items.items():
        require_string(name, f"{SUPPORT}.unsupported key")
        reason = require_string(reason, f"{SUPPORT}.unsupported[{name!r}]")
        if not reason:
            raise CaseError(f"{SUPPORT}.unsupported[{name!r}] must not be empty")
        if reason not in UNSUPPORTED_REASONS:
            raise CaseError(
                f"{SUPPORT}.unsupported[{name!r}] has unknown reason code: {reason!r}"
            )
    unsupported = set(unsupported_items)
    overlap = supported & unsupported
    if overlap:
        raise CaseError(
            f"cases have duplicate support classifications: {sorted(overlap)}"
        )
    known = {case["name"] for _, case in cases}
    declared = supported | unsupported
    unknown_names = declared - known
    if unknown_names:
        raise CaseError(f"support manifest has unknown cases: {sorted(unknown_names)}")
    missing = known - declared
    if missing:
        raise CaseError(f"support manifest does not classify cases: {sorted(missing)}")
    return supported


def load_support(cases: list[tuple[Path, dict[str, Any]]]) -> set[str]:
    try:
        document = json.loads(
            SUPPORT.read_text(encoding="utf-8"),
            object_pairs_hook=reject_duplicate_keys,
        )
    except (OSError, UnicodeError, json.JSONDecodeError) as exc:
        raise CaseError(f"cannot load {SUPPORT}: {exc}") from exc
    return validate_support(document, cases)


def actual_from_result(result: Any) -> dict[str, Any]:
    if result.status == 0:
        state = "waiting_input" if getattr(result, "waiting_input", False) else "done"
        error_kind = None
        error_message = None
    else:
        if result.status not in ERROR_KINDS:
            raise ValueError(f"unknown WASM status: {result.status}")
        state = (
            None
            if result.status in COMPILE_ERROR_STATUSES
            and getattr(result, "compile_work", 0) == 0
            else "error"
        )
        error_kind = ERROR_KINDS[result.status]
        error_message = result.text
    return {
        "state": state,
        "stdout": result.stdout,
        "error_kind": error_kind,
        "error_message": error_message,
    }


def execute(case: dict[str, Any], host: Any) -> dict[str, Any]:
    result = host.execute(
        case.get("source"),
        compile_work=COMPILE_WORK,
        work=RUNTIME_WORK,
        bits=INTEGER_BITS,
        output=OUTPUT_OCTETS,
        inputs=case.get("inputs"),
        entry_file=case.get("entry_file"),
        files=case.get("files"),
    )
    return actual_from_result(result)


def main() -> int:
    try:
        cases = load_cases()
        supported = load_support(cases)
    except CaseError as exc:
        print(f"case validation failed: {exc}", file=sys.stderr)
        return 2
    sys.path.insert(0, str(ROOT / "embedding" / "python"))
    try:
        from sericite_host import WasmHost

        host = WasmHost()
    except Exception as exc:  # noqa: BLE001
        print(f"next engine initialization failed: {exc}", file=sys.stderr)
        return 2
    selected = [(path, case) for path, case in cases if case["name"] in supported]
    failed = 0
    for path, case in selected:
        try:
            actual = execute(case, host)
            problems = differences(case, actual)
        except Exception as exc:  # noqa: BLE001
            problems = [f"unexpected {type(exc).__name__}: {exc}"]
        if problems:
            failed += 1
            print(f"FAIL {path.name}:{case['name']}")
            for problem in problems:
                print(f"  {problem}")
    if failed:
        print(f"{failed} of {len(selected)} next cases failed", file=sys.stderr)
        return 1
    unsupported = len(cases) - len(selected)
    print(
        f"PASS: {len(selected)} next conformance cases; {unsupported} explicitly unsupported"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
