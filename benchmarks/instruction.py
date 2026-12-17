from __future__ import annotations

import statistics
import time

from sericite import SericiteEngine

SOURCE = """
i = 0
total = 0
while i < 1000:
    total = total + i
    i = i + 1
"""


def main() -> None:
    for _ in range(3):
        engine = SericiteEngine()
        engine.create_root(SOURCE).run()
    samples = []
    for _ in range(10):
        engine = SericiteEngine()
        vm = engine.create_root(SOURCE)
        start = time.perf_counter()
        vm.run()
        elapsed = time.perf_counter() - start
        view = vm.view()
        samples.append((elapsed, view.retired, view.work))
        vm.dispose()
    median = statistics.median(sample[0] for sample in samples)
    retired = samples[-1][1]
    work = samples[-1][2]
    print(f"median_run_seconds={median:.6f}")
    print(f"instructions_retired={retired}")
    print(f"work={work}")
    if median:
        print(f"seconds_per_retired_instruction={median / retired:.9f}")


if __name__ == "__main__":
    main()
