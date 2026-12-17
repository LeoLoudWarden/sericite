from __future__ import annotations

import argparse
import json
import os
import random
import subprocess
import sys
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parent.parent


def arithmetic(rng: random.Random, depth: int = 0) -> str:
    if depth >= 3 or rng.random() < 0.35:
        return str(rng.randint(-1000, 1000))
    left = arithmetic(rng, depth + 1)
    right = arithmetic(rng, depth + 1)
    operator = rng.choice(["+", "-", "*", "//", "%", "**"])
    if operator in {"//", "%"}:
        right = f"({right} + {rng.randint(1, 997)})"
        right = f"({right} if {right} != 0 else 1)"
    if operator == "**":
        left = str(rng.randint(-8, 8))
        right = str(rng.randint(0, 6))
    return f"({left} {operator} {right})"


def valid_cases(count: int, seed: int) -> list[dict[str, Any]]:
    rng = random.Random(seed)
    cases = []
    for index in range(count):
        kind = index % 6
        if kind == 0:
            source = f"print({arithmetic(rng)})\n"
        elif kind == 1:
            stop = rng.randint(3, 12)
            factor = rng.randint(2, 9)
            source = (
                "i = 0\ntotal = 0\n"
                f"while i < {stop}:\n"
                f"    total = total + (i * {factor} % 7)\n"
                "    i += 1\n"
                "print(total)\n"
            )
        elif kind == 2:
            offset = rng.randint(1, 20)
            divisor = rng.randint(1, 7)
            source = (
                "def calculate(value):\n"
                f"    return (value * value + {offset}) // {divisor}\n"
                "print([calculate(value) for value in range(-3, 4)])\n"
            )
        elif kind == 3:
            values = [rng.randint(-50, 50) for _ in range(4)]
            increment = rng.randint(1, 9)
            source = (
                f"items = {values!r}\n"
                f"items[0] += {increment}\n"
                "items.append(len(items))\n"
                "data = {'items': items, 'pair': (items[0], items[-1])}\n"
                "print(data)\n"
            )
        elif kind == 4:
            left = rng.randint(2, 30)
            right = rng.randint(1, 9)
            child = f"print(({left} * {left} + {right}) // {right})\n"
            source = f"child = VM({child!r})\nprint(child.run(), end='')\n"
        else:
            initial = rng.randint(-20, 20)
            increment = rng.randint(1, 30)
            source = (
                f"vm = VM('value = {initial}')\n"
                "vm.run()\n"
                f"print(vm.exec('print(value + {increment})'), end='')\n"
            )
        cases.append({"name": f"valid_{index}", "source": source})
    return cases


def invalid_cases(seed: int) -> list[dict[str, Any]]:
    rng = random.Random(seed)
    templates = [
        "value = ({value}\n",
        "value = object.__class__\n",
        "value = 1 < 2 < {value}\n",
        "value = lambda: {value}\n",
        "value = {{1, {value}}}\n",
        "def value(parameter):\n    global parameter\n",
        "class Value:\n    def method(self):\n        pass\n",
        "first, *rest = [1, {value}]\n",
        "value = [1]\nvalue[:] = [{value}]\n",
        "from util import *\n",
    ]
    cases = []
    for index, template in enumerate(templates):
        for variant in range(2):
            value = rng.randint(2, 99)
            cases.append(
                {
                    "name": f"invalid_{index}_{variant}",
                    "source": template.format(value=value),
                }
            )
    return cases


def execute_reference(case: dict[str, Any]) -> dict[str, Any]:
    from sericite.errors import SericiteError

    from sericite import SericiteEngine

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


def reference_results(
    cases: list[dict[str, Any]], reference: Path
) -> list[dict[str, Any]]:
    process = subprocess.run(
        [
            sys.executable,
            str(Path(__file__).resolve()),
            "--reference-worker",
            "--reference",
            str(reference),
        ],
        input=json.dumps(cases).encode("utf-8"),
        capture_output=True,
        check=False,
    )
    if process.returncode != 0:
        raise RuntimeError(process.stderr.decode("utf-8", errors="replace"))
    return json.loads(process.stdout)


def reference_worker(reference: Path) -> int:
    sys.path.insert(0, str(reference / "src"))
    cases = json.load(sys.stdin)
    json.dump([execute_reference(case) for case in cases], sys.stdout)
    return 0


def next_results(cases: list[dict[str, Any]]) -> list[dict[str, Any]]:
    sys.path.insert(0, str(ROOT / "src"))
    from run_conformance import (
        COMPILE_WORK,
        INTEGER_BITS,
        OUTPUT_OCTETS,
        RUNTIME_WORK,
        actual_from_result,
    )

    from sericite._wasm.host import WasmHost

    host = WasmHost()
    results = []
    for case in cases:
        result = host.execute(
            case["source"],
            compile_work=COMPILE_WORK,
            work=RUNTIME_WORK,
            bits=INTEGER_BITS,
            output=OUTPUT_OCTETS,
        )
        results.append(actual_from_result(result))
    return results


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--reference-worker", action="store_true")
    parser.add_argument(
        "--reference",
        type=Path,
        default=os.environ.get("SERICITE_REFERENCE"),
        help="path to a Sericite 0.23.1 checkout containing src/sericite",
    )
    parser.add_argument("--seed", type=int, default=3335)
    parser.add_argument("--cases", type=int, default=120)
    args = parser.parse_args()
    if args.reference_worker:
        if args.reference is None:
            parser.error("--reference is required")
        return reference_worker(args.reference)
    if args.reference is None:
        parser.error("--reference or SERICITE_REFERENCE is required")
    if args.cases <= 0 or args.cases % 6:
        parser.error("--cases must be a positive multiple of 6")

    cases = valid_cases(args.cases, args.seed) + invalid_cases(args.seed)
    reference = reference_results(cases, args.reference)
    owned = next_results(cases)
    failures = 0
    for case, expected, actual in zip(cases, reference, owned, strict=True):
        fields = ("stdout", "error_kind")
        problems = [
            f"{field}: reference={expected[field]!r}, owned={actual[field]!r}"
            for field in fields
            if expected[field] != actual[field]
        ]
        if problems:
            failures += 1
            print(f"FAIL {case['name']}: {case['source']!r}")
            for problem in problems:
                print(f"  {problem}")
    if failures:
        print(f"{failures} of {len(cases)} differential cases failed", file=sys.stderr)
        return 1
    print(
        f"PASS: {len(cases)} deterministic differential cases "
        f"({args.cases} valid, {len(cases) - args.cases} invalid, seed={args.seed})"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
