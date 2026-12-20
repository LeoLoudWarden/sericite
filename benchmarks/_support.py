from __future__ import annotations

import statistics
import time
from collections.abc import Callable
from dataclasses import dataclass

from sericite import (
    CompileLimits,
    SericiteEngine,
    SericiteLimits,
    SessionView,
    VMHandle,
)


@dataclass(frozen=True)
class Measurement:
    seconds: float
    retired: int
    work: int
    compile_work: int
    steps: int


def run(vm: VMHandle) -> int:
    vm.run()
    return 0


def no_run(_: VMHandle) -> int:
    return 0


def sample_timed[T](
    operation: Callable[[], tuple[float, T]],
    *,
    samples: int,
    warmups: int,
) -> tuple[float, list[T]]:
    for _ in range(warmups):
        operation()
    results = [operation() for _ in range(samples)]
    return statistics.median(elapsed for elapsed, _ in results), [
        value for _, value in results
    ]


def measure(
    source: str,
    *,
    drive: Callable[[VMHandle], int] = run,
    limits: SericiteLimits | None = None,
    compile_limits: CompileLimits | None = None,
    samples: int = 9,
    warmups: int = 3,
    include_creation: bool = False,
    expected_state: str = "done",
    expected_stdout: str | None = None,
) -> Measurement:
    def once() -> tuple[float, tuple[SessionView, int]]:
        engine = SericiteEngine(limits=limits, compile_limits=compile_limits)
        if include_creation:
            start = time.perf_counter()
            vm = engine.create_root(source)
        else:
            vm = engine.create_root(source)
            start = time.perf_counter()
        try:
            steps = drive(vm)
            elapsed = time.perf_counter() - start
            view = vm.view()
            if view.state != expected_state:
                raise AssertionError(
                    f"expected state {expected_state!r}, got {view.state!r}"
                )
            if expected_stdout is not None and vm.stdout() != expected_stdout:
                raise AssertionError(
                    f"expected stdout {expected_stdout!r}, got {vm.stdout()!r}"
                )
            return elapsed, (view, steps)
        finally:
            vm.dispose()

    seconds, results = sample_timed(once, samples=samples, warmups=warmups)
    counters = {
        (view.retired, view.work, view.compile_work, steps) for view, steps in results
    }
    if len(counters) != 1:
        raise AssertionError(f"benchmark counters are not deterministic: {counters}")
    retired, work, compile_work, steps = counters.pop()
    return Measurement(
        seconds=seconds,
        retired=retired,
        work=work,
        compile_work=compile_work,
        steps=steps,
    )


def print_counters(result: Measurement) -> None:
    print(f"  instructions_retired={result.retired}")
    print(f"  work={result.work}")
    print(f"  compile_work={result.compile_work}")
