from __future__ import annotations

import time
from unittest.mock import patch

from _support import measure, sample_timed

from sericite import SericiteEngine, SericiteLimits, SessionView
from sericite._wasm.host import WasmModule

HOST_VMS = 5
SCRIPT_VMS = 100
CHILD_SOURCE = "value = 1\n"


def measure_host(*, run: bool, cold: bool) -> tuple[float, SessionView]:
    def operation() -> tuple[float, SessionView]:
        vms = []
        try:
            start = time.perf_counter()
            for _ in range(HOST_VMS):
                engine = SericiteEngine()
                vm = engine.create_root(CHILD_SOURCE)
                if run:
                    vm.run()
                vms.append(vm)
            elapsed = time.perf_counter() - start
            views = [vm.view() for vm in vms]
            counters = {
                (view.state, view.retired, view.work, view.compile_work)
                for view in views
            }
            if len(counters) != 1:
                raise AssertionError(f"host VM counters differ: {counters}")
            if any(vm.stdout() for vm in vms):
                raise AssertionError("host VM produced unexpected stdout")
            return elapsed, views[-1]
        finally:
            for vm in vms:
                vm.dispose()

    if cold:
        with patch.object(
            WasmModule, "shared", side_effect=lambda: WasmModule(cache=False)
        ):
            seconds, views = sample_timed(operation, samples=5, warmups=2)
    else:
        seconds, views = sample_timed(operation, samples=5, warmups=2)
    counters = {(view.retired, view.work, view.compile_work) for view in views}
    if len(counters) != 1:
        raise AssertionError(f"host VM samples differ: {counters}")
    return seconds, views[-1]


def print_host_result(name: str, seconds: float, view: SessionView) -> None:
    print(f"{name}:")
    print(f"  median_seconds_per_vm={seconds / HOST_VMS:.9f}")
    print(f"  instructions_retired_per_vm={view.retired}")
    print(f"  work_per_vm={view.work}")
    print(f"  compile_work_per_vm={view.compile_work}")


def main() -> None:
    for name, run, cold in (
        ("host_cold_create", False, True),
        ("host_create", False, False),
        ("host_cold_create_run", True, True),
        ("host_create_run", True, False),
    ):
        seconds, view = measure_host(run=run, cold=cold)
        print_host_result(name, seconds, view)

    limits = SericiteLimits(
        max_work=None,
        max_live_descendants=SCRIPT_VMS + 100,
    )
    create_source = (
        f"code = {CHILD_SOURCE!r}\n"
        f"for _ in range({SCRIPT_VMS}):\n"
        "    child = VM(code)\n"
    )
    run_source = create_source + "    child.run()\n"
    for name, source in (("script_create", create_source), ("script_run", run_source)):
        result = measure(
            source,
            limits=limits,
            samples=7,
            warmups=2,
            expected_stdout="",
        )
        print(f"{name}:")
        print(f"  median_seconds_per_vm={result.seconds / SCRIPT_VMS:.9f}")
        print(f"  instructions_retired_total={result.retired}")
        print(f"  work_total={result.work}")
        print(f"  compile_work_root={result.compile_work}")


if __name__ == "__main__":
    main()
