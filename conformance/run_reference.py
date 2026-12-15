from __future__ import annotations

import sys
from pathlib import Path
from typing import Any

from case_format import CaseError, differences, load_cases

ROOT = Path(__file__).resolve().parent.parent
REFERENCE_SRC = ROOT / "sericite-0.23.1" / "src"
sys.path.insert(0, str(REFERENCE_SRC))

from sericite.errors import SericiteError

from sericite import SericiteEngine


def execute(case: dict[str, Any]) -> dict[str, Any]:
    engine = SericiteEngine()
    handle = None
    error = None
    stdout = ""
    try:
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
