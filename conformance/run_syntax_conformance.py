from __future__ import annotations

import pprint
import sys
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "src"))
sys.path.insert(0, str(ROOT / "conformance"))

from case_format import CaseError
from syntax_case_format import load_cases


def differences(case: dict[str, Any], actual: dict[str, Any]) -> list[str]:
    expected = {
        "tokens": case["tokens"],
        "diagnostics": case["diagnostics"],
        "delimiter_depth": case["delimiter_depth"],
    }
    if actual == expected:
        return []
    return [
        "expected:\n" + pprint.pformat(expected, sort_dicts=False),
        "actual:\n" + pprint.pformat(actual, sort_dicts=False),
    ]


def execute(case: dict[str, Any], host: Any) -> dict[str, Any]:
    return host.analyze(case["source"]).to_dict()


def main() -> int:
    try:
        cases = load_cases()
    except CaseError as exc:
        print(f"syntax case validation failed: {exc}", file=sys.stderr)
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
            problems = differences(case, execute(case, host))
        except Exception as exc:  # noqa: BLE001
            problems = [f"unexpected {type(exc).__name__}: {exc}"]
        if problems:
            failed += 1
            print(f"FAIL {path.name}:{case['name']}")
            for problem in problems:
                print(f"  {problem}")
    if failed:
        print(f"{failed} of {len(cases)} syntax cases failed", file=sys.stderr)
        return 1
    print(f"PASS: {len(cases)} syntax cases")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
