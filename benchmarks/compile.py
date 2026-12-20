from __future__ import annotations

from _support import measure, no_run, print_counters

from sericite import CompileLimits

STRAIGHT_LINE = "".join(f"value = {index}\n" for index in range(1000))

CONTROL_FLOW = "value = 0\n" + "".join(
    f"if {index} % 2 == 0:\n"
    f"    value = value + {index}\n"
    "else:\n"
    f"    value = value - {index}\n"
    for index in range(300)
)

FUNCTIONS = "".join(
    f"def function_{index}(value: int = 0) -> int:\n    return value + {index}\n"
    for index in range(200)
)

CONTAINERS = "".join(
    f"value = [{index}, {index + 1}, {{'key': ({index}, None)}}]\n"
    for index in range(500)
)

DEEP_EXPRESSION = "value = " + "0 + " * 2000 + "0\n"
DEEP_LIMITS = CompileLimits(
    max_compile_work=100_000_000,
    max_compile_heap_bytes=128 * 1024 * 1024,
    max_syntax_nesting=4096,
)


def main() -> None:
    sources = {
        "straight_line": (STRAIGHT_LINE, None),
        "control_flow": (CONTROL_FLOW, None),
        "functions": (FUNCTIONS, None),
        "containers": (CONTAINERS, None),
        "deep_expression": (DEEP_EXPRESSION, DEEP_LIMITS),
    }
    for name, (source, compile_limits) in sources.items():
        result = measure(
            source,
            drive=no_run,
            compile_limits=compile_limits,
            include_creation=True,
            expected_state="ready",
            expected_stdout="",
        )
        print(f"{name}:")
        print(f"  source_octets={len(source.encode('utf-8'))}")
        print(f"  median_compile_seconds={result.seconds:.6f}")
        print_counters(result)


if __name__ == "__main__":
    main()
