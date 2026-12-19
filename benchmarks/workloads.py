from __future__ import annotations

from _support import measure, print_counters

from sericite import SericiteLimits

ITERATIONS = 1000
COLLECTION_SIZE = 500
STRING_ITERATIONS = 500

ARITHMETIC = f"""
i = 0
total = 0
while i < {ITERATIONS}:
    total = total + i
    i = i + 1
print(total)
"""

FUNCTION_CALLS = f"""
def add(left, right):
    return left + right

i = 0
total = 0
while i < {ITERATIONS}:
    total = add(total, i)
    i = i + 1
print(total)
"""

COLLECTIONS = f"""
items = []
values = {{}}
i = 0
while i < {COLLECTION_SIZE}:
    items.append(i)
    values[i] = i * i
    i = i + 1
total = 0
for item in items:
    total = total + values[item]
print(total, len(items), len(values))
"""

STRINGS = f"""
text = ""
i = 0
while i < {STRING_ITERATIONS}:
    text = text + f"{{i}},"
    i = i + 1
print(len(text))
"""


def main() -> None:
    expected_sum = sum(range(ITERATIONS))
    workloads = {
        "arithmetic": (ARITHMETIC, f"{expected_sum}\n"),
        "function_calls": (FUNCTION_CALLS, f"{expected_sum}\n"),
        "collections": (
            COLLECTIONS,
            f"{sum(i * i for i in range(COLLECTION_SIZE))} {COLLECTION_SIZE} {COLLECTION_SIZE}\n",
        ),
        "strings": (
            STRINGS,
            f"{sum(len(f'{i},') for i in range(STRING_ITERATIONS))}\n",
        ),
    }
    limits = SericiteLimits(max_work=None)
    for name, (source, expected_stdout) in workloads.items():
        result = measure(
            source,
            limits=limits,
            expected_stdout=expected_stdout,
        )
        print(f"{name}:")
        print(f"  median_run_seconds={result.seconds:.6f}")
        print_counters(result)
        print(
            f"  seconds_per_retired_instruction={result.seconds / result.retired:.9f}"
        )


if __name__ == "__main__":
    main()
