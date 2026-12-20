from __future__ import annotations

import unittest

from sericite import SericiteEngine, SericiteError, SericiteLimits

NESTED_SOURCE = """
n = int(read_file('/depth'))
if n == 0:
    print('leaf')
else:
    fs = VFS()
    fs.write_file('/main', read_file('/main'))
    fs.write_file('/depth', str(n - 1))
    child = VM(entry_file='/main', fs=fs)
    print(child.run(), end='')
"""

BOUND_HOST_SOURCE = """
from __addon__ import touch
n = int(read_file('/depth'))
if n == 0:
    print(touch(21))
else:
    fs = VFS()
    fs.write_file('/main', read_file('/main'))
    fs.write_file('/depth', str(n - 1))
    child = VM(entry_file='/main', fs=fs, addons={'touch': touch})
    run = child.run
    print(run(), end='')
"""

LOOP_SOURCE = """
n = int(read_file('/depth'))
if n == 0:
    i = 0
    limit = int(read_file('/loops'))
    while i < limit:
        i += 1
    print('leaf')
else:
    fs = VFS()
    fs.write_file('/main', read_file('/main'))
    fs.write_file('/depth', str(n - 1))
    fs.write_file('/loops', read_file('/loops'))
    child = VM(entry_file='/main', fs=fs)
    print(child.run(), end='')
"""

DISPOSE_HOST_SOURCE = """
from __addon__ import kill
n = int(read_file('/depth'))
if n == 0:
    kill()
else:
    fs = VFS()
    fs.write_file('/main', read_file('/main'))
    fs.write_file('/depth', str(n - 1))
    child = VM(entry_file='/main', fs=fs, addons={'kill': kill})
    print(child.run(), end='')
"""

DEBUG_SOURCE = """
n = int(read_file('/depth'))
if n == 0:
    inner = VM("print('leaf')")
    print(inner.run(), end='')
else:
    fs = VFS()
    fs.write_file('/main', read_file('/main'))
    fs.write_file('/depth', str(n - 1))
    child = VM(entry_file='/main', fs=fs)
    if n == 1:
        while child.snapshot()['state'] != 'done':
            child.METHOD()
        print(child.stdout(), end='')
    else:
        print(child.run(), end='')
"""


def nested_engine(max_nesting_depth: int = 256) -> SericiteEngine:
    return SericiteEngine(
        limits=SericiteLimits(
            max_work=None,
            max_nesting_depth=max_nesting_depth,
            max_live_descendants=512,
        )
    )


class NestedVmTests(unittest.TestCase):
    def test_256_nested_vms_run_without_wasm_stack_growth(self):
        engine = nested_engine()
        vm = engine.create_root(
            entry_file="/main", files={"/main": NESTED_SOURCE, "/depth": "256"}
        )
        self.assertEqual(vm.run(), "leaf\n")
        self.assertEqual(vm.run(), "leaf\n")
        vm.dispose()

    def test_nesting_limit_still_fails_as_a_language_resource_error(self):
        vm = nested_engine(max_nesting_depth=64).create_root(
            entry_file="/main", files={"/main": NESTED_SOURCE, "/depth": "65"}
        )
        with self.assertRaises(SericiteError) as caught:
            vm.run()
        self.assertEqual(caught.exception.kind, "resource_exhausted")
        self.assertIn("VM nesting depth limit exceeded", caught.exception.message)
        vm.dispose()

    def test_deep_bound_run_resumes_a_host_call_once(self):
        calls = []

        def touch(value):
            calls.append(value)
            return value * 2

        vm = nested_engine().create_root(
            entry_file="/main",
            files={"/main": BOUND_HOST_SOURCE, "/depth": "96"},
            addons={"touch": touch},
        )
        self.assertEqual(vm.run(), "42\n")
        self.assertEqual(calls, [21])
        vm.dispose()

    def test_deep_host_callback_can_dispose_the_whole_running_tree(self):
        engine = nested_engine()
        root = None

        def kill():
            root.dispose()

        root = engine.create_root(
            entry_file="/main",
            files={"/main": DISPOSE_HOST_SOURCE, "/depth": "128"},
            addons={"kill": kill},
        )
        self.assertEqual(root.run(), "")
        self.assertTrue(root.disposed)

    def test_deep_root_exec_preserves_the_drive_stack_during_host_calls(self):
        calls = []
        vm = nested_engine().create_root(
            "",
            files={"/main": BOUND_HOST_SOURCE, "/depth": "96"},
            addons={"touch": lambda value: calls.append(value) or value * 2},
        )
        self.assertEqual(vm.exec(BOUND_HOST_SOURCE), "42\n")
        self.assertEqual(calls, [21])
        vm.dispose()

    def test_deep_statement_and_instruction_steps_resume_the_same_drive(self):
        for method in ("step", "step_instruction"):
            with self.subTest(method=method):
                source = DEBUG_SOURCE.replace("METHOD", method)
                vm = nested_engine().create_root(
                    entry_file="/main", files={"/main": source, "/depth": "81"}
                )
                self.assertEqual(vm.run(), "leaf\n")
                vm.dispose()

    def test_leaf_work_delta_does_not_depend_on_nesting_depth(self):
        def work_delta(depth):
            works = []
            for loops in (100, 300):
                vm = nested_engine().create_root(
                    entry_file="/main",
                    files={
                        "/main": LOOP_SOURCE,
                        "/depth": str(depth),
                        "/loops": str(loops),
                    },
                )
                self.assertEqual(vm.run(), "leaf\n")
                works.append(vm.view().work)
                vm.dispose()
            return works[1] - works[0]

        self.assertEqual(work_delta(1), work_delta(64))


if __name__ == "__main__":
    unittest.main()
