from __future__ import annotations

import unittest
from dataclasses import FrozenInstanceError

from sericite import SericiteEngine, SericiteError, SericiteFrame, SericiteLimits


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

    def test_public_error_contract_includes_location_and_frames(self):
        manual = SericiteError(
            "bad", kind="value_error", filename="/main.sericite", line=3, column=5
        )
        self.assertEqual(str(manual), "/main.sericite:3:5: value_error: bad")
        self.assertEqual(manual.args, ("bad",))
        self.assertEqual(manual.frames, ())
        frame = SericiteFrame("inner", 2)
        with self.assertRaises(FrozenInstanceError):
            frame.line = 3

        vm = SericiteEngine().create_root(
            "def inner():\n    raise 'failed'\ndef outer():\n    inner()\nouter()\n"
        )
        with self.assertRaises(SericiteError) as caught:
            vm.run()
        error = caught.exception
        expected = (
            SericiteFrame("<module>", 5),
            SericiteFrame("outer", 4),
            SericiteFrame("inner", 2),
        )
        self.assertEqual(error.filename, "<sericite>")
        self.assertEqual(error.line, 2)
        self.assertIsNone(error.column)
        self.assertEqual(error.frames, expected)
        self.assertEqual(str(error), "<sericite>:2: raise_error: failed")
        self.assertEqual(
            vm.snapshot()["error"]["frames"],
            [
                {
                    "function": frame.function,
                    "line": frame.line,
                    "filename": "<sericite>",
                }
                for frame in expected
            ],
        )
        vm.dispose()

    def test_compile_error_has_position_without_runtime_frames(self):
        with self.assertRaises(SericiteError) as caught:
            SericiteEngine().create_root("if True print(1)\n")
        error = caught.exception
        self.assertEqual(error.kind, "syntax_error")
        self.assertEqual(error.filename, "<sericite>")
        self.assertEqual(error.line, 1)
        self.assertEqual(error.column, 9)
        self.assertEqual(error.frames, ())
        self.assertEqual(
            str(error),
            "<sericite>:1:9: syntax_error: expected ':' after a block header",
        )

    def test_host_error_captures_frames_without_becoming_catchable(self):
        def bad():
            raise ValueError("secret")

        vm = SericiteEngine().create_root(
            "from __addon__ import bad\n"
            "try:\n"
            "    bad()\n"
            "except ...:\n"
            "    print('caught')\n",
            addons={"bad": bad},
        )
        with self.assertRaises(SericiteError) as caught:
            vm.run()
        error = caught.exception
        self.assertEqual(error.kind, "host_error")
        self.assertEqual(error.line, 3)
        self.assertEqual(error.frames, (SericiteFrame("<module>", 3),))
        self.assertEqual(vm.stdout(), "")
        self.assertEqual(vm.snapshot()["error"]["line"], 3)
        self.assertEqual(
            vm.snapshot()["error"]["frames"],
            [{"function": "<module>", "line": 3, "filename": "<sericite>"}],
        )
        vm.dispose()

    def test_cross_vm_host_frames_belong_to_the_original_vm(self):
        vm = SericiteEngine().create_root(
            "sub = VM(\"def inner():\\n    raise 'child'\\ninner()\")\nsub.run()\n"
        )
        with self.assertRaises(SericiteError) as caught:
            vm.run()
        error = caught.exception
        self.assertEqual(error.line, 2)
        self.assertEqual(
            error.frames,
            (SericiteFrame("<module>", 3), SericiteFrame("inner", 2)),
        )
        self.assertEqual(
            vm.snapshot()["error"]["frames"],
            [{"function": "<module>", "line": 2, "filename": "<sericite>"}],
        )
        vm.dispose()

    def test_own_resource_exhaustion_degrades_to_empty_frames(self):
        vm = SericiteEngine(SericiteLimits(max_work=1)).create_root(
            "while True:\n    pass\n"
        )
        with self.assertRaises(SericiteError) as caught:
            vm.run()
        error = caught.exception
        self.assertEqual(error.kind, "resource_exhausted")
        self.assertEqual(error.frames, ())
        self.assertIsNone(error.filename)
        self.assertIsNone(error.line)
        self.assertTrue(str(error).startswith("<sericite>: resource_exhausted:"))
        self.assertEqual(vm.snapshot()["error"]["frames"], [])
        vm.dispose()


if __name__ == "__main__":
    unittest.main()
