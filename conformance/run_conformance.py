from __future__ import annotations

import sys
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "src"))

from case_format import CaseError, differences, load_cases

from sericite._errors import ERROR_KINDS

COMPILE_ERROR_STATUSES = {4, 5}
COMPILE_WORK = 10_000_000
RUNTIME_WORK = 10_000_000
INTEGER_BITS = 20_000
OUTPUT_OCTETS = 1024 * 1024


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
    except CaseError as exc:
        print(f"case validation failed: {exc}", file=sys.stderr)
        return 2
    try:
        from sericite._wasm.host import WasmHost

        host = WasmHost()
    except Exception as exc:  # noqa: BLE001
        print(f"engine initialization failed: {exc}", file=sys.stderr)
        return 2
    failed = 0
    for path, case in cases:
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
        print(f"{failed} of {len(cases)} conformance cases failed", file=sys.stderr)
        return 1
    print(f"PASS: {len(cases)} conformance cases")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
