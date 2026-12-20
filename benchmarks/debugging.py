from __future__ import annotations

from _support import Measurement, measure, print_counters

from sericite import SericiteLimits, VMHandle

ITERATIONS = 2000
SOURCE = f"i = 0\nwhile i < {ITERATIONS}:\n    i = i + 1\n"
LIMITS = SericiteLimits(max_work=None)


def step_instructions(vm: VMHandle) -> int:
    steps = 0
    while True:
        snapshot = vm.step_instruction()
        steps += 1
        if snapshot["state"] == "done":
            return steps
        if snapshot["state"] != "ready":
            raise AssertionError(f"unexpected stepping state: {snapshot['state']}")


def step_statements(vm: VMHandle) -> int:
    steps = 0
    while True:
        snapshot = vm.step()
        steps += 1
        if snapshot["state"] == "done":
            return steps
        if snapshot["state"] != "ready":
            raise AssertionError(f"unexpected stepping state: {snapshot['state']}")


def print_result(name: str, result: Measurement, baseline: float) -> None:
    print(f"{name}:")
    print(f"  median_run_seconds={result.seconds:.6f}")
    print(f"  step_calls={result.steps}")
    print_counters(result)
    print(
        f"  microseconds_per_retired_instruction="
        f"{result.seconds / result.retired * 1_000_000:.3f}"
    )
    print(f"  slowdown_from_run={result.seconds / baseline:.2f}x")
    if result.steps:
        print(
            f"  microseconds_per_step_call="
            f"{result.seconds / result.steps * 1_000_000:.3f}"
        )


def main() -> None:
    run_result = measure(SOURCE, limits=LIMITS, expected_stdout="")
    instruction_result = measure(
        SOURCE,
        drive=step_instructions,
        limits=LIMITS,
        samples=5,
        warmups=1,
        expected_stdout="",
    )
    statement_result = measure(
        SOURCE,
        drive=step_statements,
        limits=LIMITS,
        samples=5,
        warmups=1,
        expected_stdout="",
    )
    if (
        len(
            {
                run_result.retired,
                instruction_result.retired,
                statement_result.retired,
            }
        )
        != 1
    ):
        raise AssertionError("drivers retired different instruction counts")
    if instruction_result.steps != instruction_result.retired:
        raise AssertionError("instruction steps differ from retired instructions")

    baseline = run_result.seconds
    print_result("run", run_result, baseline)
    print_result("step_instruction", instruction_result, baseline)
    print_result("step", statement_result, baseline)


if __name__ == "__main__":
    main()
