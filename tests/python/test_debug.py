from __future__ import annotations

import unittest
from dataclasses import FrozenInstanceError
from unittest.mock import patch

from sericite import SericiteEngine, SericiteError, SericiteFrame, SericiteLimits
from sericite._wasm.snapshot import Reader, decode_snapshot


def nested_value(value, depth):
    for _ in range(depth):
        value = [value]
    return value


def deep_local_source(depth):
    return f"x = [0]\ni = 0\nwhile i < {depth - 1}:\n    x = [x]\n    i += 1\n"


class DebugApiTests(unittest.TestCase):
    def test_snapshot_protocol_depth_and_controlled_errors(self):
        nested = b"\x00"
        for _ in range(64):
            nested = b"\x06" + (1).to_bytes(4, "little") + nested
        Reader(nested).value()
        empty_at_limit = b"\x06" + (0).to_bytes(4, "little")
        for _ in range(63):
            empty_at_limit = b"\x06" + (1).to_bytes(4, "little") + empty_at_limit
        Reader(empty_at_limit).value()
        with self.assertRaises(ValueError):
            Reader(b"\x06" + (1).to_bytes(4, "little") + empty_at_limit).value()

        vm = SericiteEngine().create_root("")
        with (
            patch("sericite._api.decode_snapshot", side_effect=ValueError("secret")),
            self.assertRaises(SericiteError) as caught,
        ):
            vm.snapshot()
        self.assertEqual(caught.exception.kind, "internal_error")
        self.assertNotIn("secret", caught.exception.message)
        self.assertTrue(vm._host._poisoned)
        with self.assertRaises(SericiteError) as poisoned:
            vm.snapshot()
        self.assertEqual(poisoned.exception.kind, "internal_error")

    def test_snapshot_decoder_rejects_malformed_values(self):
        with self.assertRaises(ValueError):
            decode_snapshot(b"BAD!")
        with self.assertRaises(ValueError):
            Reader(b"\x03\x02\x00\x00\x00\x00").value()
        with self.assertRaises(ValueError):
            Reader(b"\x02").optional_line()
        with self.assertRaises(ValueError):
            Reader(b"\xff").value()
        reader = Reader(b"\x00\x00")
        reader.value()
        with self.assertRaises(ValueError):
            reader.finish()

        text = b"\x05\x02\x00\x00\x00\xe4\xb8"
        for end in range(len(text)):
            with self.subTest(end=end), self.assertRaises(ValueError):
                Reader(text[:end]).value()
        with self.assertRaises(ValueError):
            Reader(text + b"\xff").value()

    def test_rust_snapshot_depth_matches_python_decoder(self):
        for depth in (64, 65):
            with self.subTest(depth=depth):
                vm = SericiteEngine().create_root(deep_local_source(depth))
                vm.run()
                expected = nested_value(0 if depth == 64 else "<max depth>", 64)
                self.assertEqual(vm.snapshot()["locals"]["x"], expected)
                self.assertEqual(vm.step()["locals"]["x"], expected)
                self.assertEqual(vm.step_instruction()["locals"]["x"], expected)
                vm.dispose()

    def test_host_snapshot_marks_python_key_collisions(self):
        vm = SericiteEngine().create_root(
            "valid = {(1, 'x'): 1}\n"
            "values = {1: 'integer', True: 'boolean'}\n"
            "tuples = {(1,): 'integer', (True,): 'boolean'}\n"
            "other = 7\n"
        )
        vm.run()
        snapshot = vm.snapshot()
        self.assertEqual(snapshot["locals"]["valid"], {(1, "x"): 1})
        self.assertEqual(snapshot["locals"]["values"], "<host-incompatible dict>")
        self.assertEqual(snapshot["locals"]["tuples"], "<host-incompatible dict>")
        self.assertEqual(snapshot["locals"]["other"], 7)
        self.assertEqual(vm.snapshot()["state"], "done")
        self.assertFalse(vm._host._poisoned)
        vm.dispose()

    def test_observation_snapshot_accepts_the_rust_depth_boundary(self):
        engine = SericiteEngine()
        scenes = []
        observation = None

        def sink(event):
            if event.data.get("new_state") == "done":
                scenes.append(observation.snapshot(event.vm_id))

        observation = engine.observe(sink)
        root = engine.create_root(deep_local_source(65))
        root.run()
        self.assertFalse(observation.failed)
        self.assertEqual(scenes[0]["locals"]["x"], nested_value("<max depth>", 64))
        observation.close()
        root.dispose()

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

    def test_host_exec_preserves_breakpoint_identity_and_visibility(self):
        vm = SericiteEngine().create_root("a = 1\n")
        vm.add_breakpoint(1)
        self.assertEqual(vm.run(), "")
        self.assertEqual(vm.state, "paused")
        self.assertEqual(vm.run(), "")
        self.assertEqual(vm.state, "done")
        self.assertEqual(vm.exec("a = 2\nprint(a)\n"), "")
        self.assertEqual(vm.state, "paused")
        self.assertEqual(vm.breakpoints(), [{"line": 1, "path": None}])
        with self.assertRaises(SericiteError) as caught:
            vm.exec("invalid = (")
        self.assertEqual(caught.exception.kind, "syntax_error")
        self.assertEqual(vm.breakpoints(), [{"line": 1, "path": None}])
        self.assertEqual(vm.run(), "2\n")
        self.assertEqual(vm.exec("a = 3\nprint(a)\n"), "")
        self.assertEqual(vm.state, "paused")
        self.assertEqual(vm.breakpoints(), [{"line": 1, "path": None}])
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

    def test_stepping_decodes_binary_snapshots_with_large_integer_locals(self):
        for method_name in ("step", "step_instruction"):
            with self.subTest(method=method_name):
                vm = SericiteEngine().create_root("value = 255\nvalue = value + 1\n")
                for steps in range(1, 21):
                    snapshot = getattr(vm, method_name)()
                    if snapshot["state"] == "done":
                        break
                else:
                    self.fail("stepping did not finish")
                self.assertEqual(snapshot["locals"]["value"], 256)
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

    def test_snapshot_distinguishes_shared_dag_nodes_from_cycles(self):
        vm = SericiteEngine().create_root("a = [1]\nb = [a, a]\nc = []\nc.append(c)\n")
        vm.run()
        snapshot = vm.snapshot()
        self.assertEqual(snapshot["locals"]["b"], [[1], [1]])
        self.assertEqual(snapshot["locals"]["c"], ["[...]"])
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

    def test_nested_foreign_diagnostics_hide_definition_details(self):
        cases = [
            (
                (
                    "def secret_helper(value):\n"
                    "    return value / 0\n"
                    "def entry():\n"
                    "    return secret_helper(5)\n"
                ),
                (
                    "except zero_division as error:\n"
                    "    for frame in error.frames:\n"
                    "        print(frame.function, frame.line)\n"
                ),
                ["<module> 3", "entry None", "function None"],
                "division by zero",
            ),
            (
                (
                    "schema SecretSchema:\n"
                    "    value: int\n"
                    "def secret_helper(value) -> SecretSchema:\n"
                    "    return 'bad'\n"
                    "def entry():\n"
                    "    return secret_helper(1)\n"
                ),
                (
                    "except contract_error as error:\n"
                    "    print(error.message)\n"
                    "    for frame in error.frames:\n"
                    "        print(frame.function, frame.line)\n"
                ),
                [
                    "return value of function: expected {value: int}, got str",
                    "<module> 3",
                    "entry None",
                    "function None",
                ],
                "SecretSchema",
            ),
            (
                (
                    "def secret_helper():\n"
                    "    import secret_module_name\n"
                    "def entry():\n"
                    "    secret_helper()\n"
                ),
                (
                    "except import_error as error:\n"
                    "    print(error.message)\n"
                    "    for frame in error.frames:\n"
                    "        print(frame.function, frame.line)\n"
                ),
                [
                    "module import failed",
                    "<module> 3",
                    "entry None",
                    "function None",
                ],
                "secret_module_name",
            ),
        ]
        for definitions, handler, expected, hidden in cases:
            with self.subTest(hidden=hidden):
                body = "from __addon__ import entry\ntry:\n    entry()\n" + handler
                root = SericiteEngine().create_root(
                    definitions
                    + "\nchild = VM("
                    + repr(body)
                    + ", addons={'entry': entry})\n"
                    + "print(child.run(), end='')"
                )
                self.assertEqual(root.run().splitlines(), expected)
                self.assertNotIn(hidden, root.stdout())
                self.assertNotIn("secret_helper", root.stdout())
                root.dispose()

    def test_nested_foreign_host_error_and_observation_snapshot_are_sanitized(self):
        engine = SericiteEngine()
        events = []
        observation = engine.observe(events.append)
        root = engine.create_root(
            "def secret_helper():\n"
            "    return 1 / 0\n"
            "def entry():\n"
            "    return secret_helper()\n"
            "child = VM('from __addon__ import entry\\nentry()', addons={'entry': entry})\n"
            "child.run()\n"
        )
        with self.assertRaises(SericiteError) as caught:
            root.run()
        self.assertNotIn("secret_helper", repr(caught.exception.frames))
        child_id = next(
            event.vm_id
            for event in events
            if event.kind == "vm.created" and event.vm_id != 0
        )
        snapshot = observation.snapshot(child_id)
        frames = snapshot["error"]["frames"]
        self.assertEqual(frames[-1]["function"], "function")
        self.assertIsNone(frames[-1]["line"])
        self.assertIsNone(frames[-1]["filename"])
        self.assertNotIn("secret_helper", repr(frames))
        observation.close()
        root.dispose()

    def test_foreign_import_compile_location_is_sanitized_everywhere(self):
        engine = SericiteEngine()
        events = []
        observation = engine.observe(events.append)
        root = engine.create_root(
            "def entry():\n"
            "    import secret_module\n"
            "child = VM('from __addon__ import entry\\nentry()', addons={'entry': entry})\n"
            "child.run()\n",
            files={"/secret_module.sericite": "if True print(1)\n"},
        )
        with self.assertRaises(SericiteError) as caught:
            root.run()
        error = caught.exception
        self.assertEqual(error.kind, "syntax_error")
        self.assertIsNone(error.filename)
        self.assertIsNone(error.line)
        self.assertIsNone(error.column)
        self.assertNotIn("secret_module", repr(error._diagnostic_frames))
        child_id = next(
            event.vm_id
            for event in events
            if event.kind == "vm.created" and event.vm_id != 0
        )
        snapshot = observation.snapshot(child_id)
        self.assertIsNone(snapshot["error"]["line"])
        self.assertNotIn("secret_module", repr(snapshot))
        observation.close()
        root.dispose()

    def test_foreign_call_back_to_session_function_restores_local_frames(self):
        body = (
            "from __addon__ import entry\n"
            "def local_helper():\n"
            "    return 1 / 0\n"
            "try:\n"
            "    entry(local_helper)\n"
            "except zero_division as error:\n"
            "    for frame in error.frames:\n"
            "        print(frame.function, frame.line)\n"
        )
        root = SericiteEngine().create_root(
            "def entry(callback):\n"
            "    return callback()\n"
            "child = VM(" + repr(body) + ", addons={'entry': entry})\n"
            "print(child.run(), end='')"
        )
        self.assertEqual(
            root.run().splitlines(),
            ["<module> 5", "entry None", "local_helper 3"],
        )
        root.dispose()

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
