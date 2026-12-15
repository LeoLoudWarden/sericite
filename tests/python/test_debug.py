from __future__ import annotations

import unittest

from sericite import SericiteEngine, SericiteError


class DebugApiTests(unittest.TestCase):
    def test_breakpoint_pause_resume_and_snapshot(self):
        vm = SericiteEngine().create_root("x = 1\nx += 1\nprint(x)\n")
        vm.add_breakpoint(2)
        self.assertEqual(vm.run(), "")
        snapshot = vm.snapshot()
        self.assertEqual(snapshot["state"], "paused")
        self.assertEqual(snapshot["locals"]["x"], 1)
        self.assertEqual(snapshot["next_line"], 2)
        self.assertEqual(snapshot["breakpoint"], {"line": 2, "path": None})
        self.assertEqual(vm.breakpoints(), [{"line": 2, "path": None}])
        self.assertEqual(vm.run(), "2\n")
        self.assertEqual(vm.state, "done")
        vm.dispose()

    def test_statement_steps_return_safe_snapshots(self):
        vm = SericiteEngine().create_root("x = 10\nx += 5\nprint(x)\n")
        self.assertEqual(vm.step()["locals"]["x"], 10)
        self.assertEqual(vm.step()["locals"]["x"], 15)
        snapshot = vm.step()
        self.assertEqual(snapshot["state"], "done")
        self.assertEqual(snapshot["stdout"], "15\n")
        vm.dispose()

    def test_instruction_step_retires_one_instruction(self):
        vm = SericiteEngine().create_root("result = 4294967295 + 1\n")
        steps = 0
        while vm.snapshot()["state"] != "done":
            vm.step_instruction()
            steps += 1
            self.assertLessEqual(steps, 10)
        self.assertEqual(steps, 5)
        self.assertEqual(vm.snapshot()["locals"]["result"], 4294967296)
        vm.dispose()

    def test_terminal_error_is_preserved_in_snapshot(self):
        vm = SericiteEngine().create_root("int('bad')\n")
        with self.assertRaises(SericiteError) as caught:
            vm.run()
        self.assertEqual(caught.exception.kind, "conversion_error")
        snapshot = vm.snapshot()
        self.assertEqual(snapshot["state"], "error")
        self.assertEqual(snapshot["error"]["kind"], "conversion_error")
        self.assertEqual(snapshot["error"]["frames"][-1]["line"], 1)
        vm.dispose()

    def test_snapshot_is_an_independent_copy(self):
        vm = SericiteEngine().create_root("x = [1]\nprint(x)\n")
        vm.step()
        snapshot = vm.snapshot()
        snapshot["locals"]["x"].append(2)
        self.assertEqual(vm.run(), "[1]\n")
        vm.dispose()

    def test_breakpoint_table_and_validation(self):
        vm = SericiteEngine().create_root("x = 1\n")
        vm.add_breakpoint(2)
        vm.add_breakpoint(2)
        vm.add_breakpoint(3, "/module.sericite")
        self.assertEqual(
            vm.breakpoints(),
            [
                {"line": 2, "path": None},
                {"line": 3, "path": "/module.sericite"},
            ],
        )
        vm.remove_breakpoint(2)
        self.assertEqual(vm.breakpoints(), [{"line": 3, "path": "/module.sericite"}])
        for line, path in [(0, None), (True, None), (1, 3)]:
            with self.subTest(line=line, path=path):
                with self.assertRaises(SericiteError) as caught:
                    vm.add_breakpoint(line, path)
                self.assertEqual(caught.exception.kind, "type_error")
        vm.dispose()

    def test_disposed_handle_rejects_snapshot(self):
        vm = SericiteEngine().create_root("x = 1\n")
        vm.dispose()
        with self.assertRaises(SericiteError) as caught:
            vm.snapshot()
        self.assertEqual(caught.exception.kind, "runtime_error")


if __name__ == "__main__":
    unittest.main()
