from __future__ import annotations

from _support import measure

SOURCE = """
i = 0
total = 0
while i < 1000:
    total = total + i
    i = i + 1
"""


def main() -> None:
    result = measure(SOURCE, samples=10, expected_stdout="")
    print(f"median_run_seconds={result.seconds:.6f}")
    print(f"instructions_retired={result.retired}")
    print(f"work={result.work}")
    if result.seconds:
        print(f"seconds_per_retired_instruction={result.seconds / result.retired:.9f}")


if __name__ == "__main__":
    main()
