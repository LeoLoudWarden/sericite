from __future__ import annotations

import gc
import unittest

from sericite import CompileLimits, SericiteEngine, SericiteError, SericiteLimits
from sericite._api import VFSHandle


class HostExecutionTests(unittest.TestCase):
    def test_exec_preserves_environment_and_returns_only_new_output(self):
        engine = SericiteEngine()
        vm = engine.create_root("value = 40\n", argv=["program", "arg"])
        vm.run()
        self.assertEqual(
            vm.exec("value += 2\nprint(value, argv)\n"), "42 ['program', 'arg']\n"
        )
        self.assertEqual(vm.exec("print(value)\n"), "42\n")
        self.assertEqual(vm.state, "done")
        with self.assertRaises(SericiteError):
            vm.exec("print(missing)\n")
        self.assertEqual(vm.exec("print(value)\n"), "42\n")

    def test_stdout_remains_cumulative_after_exec_and_waiting_input(self):
        vm = SericiteEngine().create_root('print("a")\n')
        self.assertEqual(vm.run(), "a\n")
        self.assertEqual(vm.exec("print('绢🙂')\n"), "绢🙂\n")
        self.assertEqual(vm.stdout(), "a\n绢🙂\n")
        self.assertEqual(vm.snapshot()["stdout"], "a\n绢🙂\n")

        self.assertEqual(
            vm.exec("print('before')\nvalue = input()\nprint(value)\n"),
            "before\n",
        )
        self.assertEqual(vm.state, "waiting_input")
        self.assertEqual(vm.stdout(), "a\n绢🙂\nbefore\n")
        vm.feed_input("ok")
        self.assertEqual(vm.run(), "a\n绢🙂\nbefore\nok\n")
        vm.dispose()

    def test_exec_replaces_paused_program(self):
        vm = SericiteEngine().create_root("x = 1\nprint('old')\nx = 2\n")
        vm.add_breakpoint(2)
        vm.run()
        self.assertEqual(vm.state, "paused")

        self.assertEqual(vm.exec("print('new')\n"), "new\n")
        self.assertEqual(vm.state, "done")
        self.assertEqual(vm.stdout(), "new\n")

    def test_failed_exec_compilation_preserves_waiting_program(self):
        vm = SericiteEngine().create_root("x = 5\nvalue = input()\nx = 6\n")
        vm.run()
        before = vm.snapshot()
        with self.assertRaises(SericiteError) as caught:
            vm.exec("x =")
        self.assertEqual(caught.exception.kind, "syntax_error")

        after = vm.snapshot()
        before.pop("work")
        after.pop("work")
        self.assertEqual(after, before)
        self.assertEqual(vm.state, "waiting_input")
        vm.feed_input("ok")
        vm.run()
        self.assertEqual(vm.exec("print(x)\n"), "6\n")

    def test_terminate_and_take_fs_have_distinct_lifetimes(self):
        engine = SericiteEngine()
        vm = engine.create_root("print('unexpected')\n", files={"/a": "old"})
        vm.terminate()
        self.assertEqual(vm.state, "terminated")
        self.assertEqual(vm.run(), "")
        self.assertEqual(vm.run(), "")
        with self.assertRaises(SericiteError):
            vm.exec("print('new')")
        returned = vm.take_fs()
        self.assertEqual(returned.read_file("/a"), "old")
        with self.assertRaises(SericiteError):
            vm.read_file("/a")
        returned.dispose()

    def test_failed_root_debug_steps_return_unchanged_snapshots(self):
        cases = [
            ("error", "raise_error", SericiteLimits(), "raise 'boom'\n"),
            (
                "resource_exhausted",
                "resource_exhausted",
                SericiteLimits(max_work=20),
                "while True:\n    pass\n",
            ),
        ]
        for state, run_error, limits, source in cases:
            with self.subTest(state=state):
                vm = SericiteEngine(limits=limits).create_root(source)
                with self.assertRaises(SericiteError) as caught:
                    vm.run()
                self.assertEqual(caught.exception.kind, run_error)
                self.assertEqual(vm.state, state)
                before = vm.snapshot()
                for method in ("step", "step_instruction"):
                    self.assertEqual(getattr(vm, method)(), before)
                self.assertEqual(vm.snapshot(), before)

    def test_terminated_root_debug_steps_return_unchanged_snapshots(self):
        for method in ("step", "step_instruction"):
            with self.subTest(method=method):
                vm = SericiteEngine().create_root("print('unexpected')\n")
                vm.terminate()
                before = vm.snapshot()
                self.assertEqual(getattr(vm, method)(), before)
                self.assertEqual(getattr(vm, method)(), before)
                self.assertEqual(vm.snapshot(), before)
                self.assertEqual(vm.state, "terminated")

    def test_host_callback_dispose_is_deferred_and_stops_cleanly(self):
        engine = SericiteEngine()
        events = []
        observation = engine.observe(events.append)
        root = None

        def kill():
            root.dispose()
            return 1

        root = engine.create_root(
            "from __addon__ import kill\n"
            "print('before')\n"
            "x = kill()\n"
            "print('after', x)\n",
            addons={"kill": kill},
        )
        self.assertEqual(root.run(), "before\n")
        self.assertTrue(root.disposed)
        self.assertEqual(
            [event.kind for event in events],
            ["vm.created", "vm.output", "vm.state_changed", "vm.disposed"],
        )
        observation.close()

    def test_host_callback_reentry_covers_steps_and_vfs(self):
        engine = SericiteEngine()
        root = None
        errors = []

        def callback():
            operations = (
                lambda: root.step(),
                lambda: root.step_instruction(),
                lambda: workspace.read_file("/missing"),
                workspace.dispose,
            )
            for operation in operations:
                try:
                    operation()
                except SericiteError as error:
                    errors.append(error.kind)
            return 1

        root = engine.create_root(
            "from __addon__ import callback\nresult = callback()\n",
            addons={"callback": callback},
        )
        created = root._host.create_vfs()
        self.assertEqual(created.status, 0)
        workspace = VFSHandle(engine, root._host, root._host._last_handle())
        self.assertEqual(root.run(), "")
        self.assertEqual(errors, ["runtime_error"] * 4)
        self.assertFalse(workspace.disposed)
        workspace.dispose()
        root.dispose()

    def test_dispose_running_target_stops_after_current_instruction(self):
        root = SericiteEngine().create_root(
            "target = None\n"
            "def kill():\n"
            "    target.dispose()\n"
            "    return 1\n"
            "target_source = 'from __addon__ import kill\\n"
            'print("before")\\n'
            "x = kill()\\n"
            'print("after", x)\'\n'
            "target = VM(target_source, addons={'kill': kill})\n"
            "print(target.run(), end='')\n"
        )
        self.assertEqual(root.run(), "before\n")
        self.assertEqual(root.state, "done")
        root.dispose()

    def test_values_captured_from_a_disposed_child_remain_valid(self):
        for expression in ("[1, 2, 3]", "'child text'", "10 ** 100"):
            with self.subTest(expression=expression):
                root = SericiteEngine().create_root(
                    "held = []\n"
                    "def capture(value):\n"
                    "    held.append(value)\n"
                    "    return 1\n"
                    'child_source = "from __addon__ import capture\\n'
                    f'capture({expression})"\n'
                    "child = VM(child_source, addons={'capture': capture})\n"
                    "child.run()\n"
                    "child.dispose()\n"
                    "print(held)\n"
                )
                root.run()
                snapshot = root.snapshot()
                self.assertNotIn("internal_error", repr(snapshot))
                self.assertEqual(snapshot["state"], "done")
                root.dispose()

    def test_sibling_grant_cannot_relax_definer_limits(self):
        root = SericiteEngine().create_root(
            "held = []\n"
            "def capture(value):\n"
            "    held.append(value)\n"
            "    return 1\n"
            "source = 'from __addon__ import capture\\n"
            "def make_child():\\n"
            '    return VM("i = 0\\\\nwhile i < 3000:\\\\n    i += 1", max_work=-1)\\n'
            "capture(make_child)'\n"
            "definer = VM(source, addons={'capture': capture}, max_work=1000)\n"
            "definer.run()\n"
            "caller_source = 'from __addon__ import make_child\\n"
            "try:\\n"
            "    child = make_child()\\n"
            "    child.run()\\n"
            "except resource_exhausted:\\n"
            '    print("limited")\'\n'
            "caller = VM(caller_source, addons={'make_child': held[0]}, max_work=100000)\n"
            "print(caller.run(), end='')"
        )
        self.assertEqual(root.run(), "limited\n")
        root.dispose()

    def test_take_fs_does_not_replay_committed_events(self):
        engine = SericiteEngine()
        events = []
        observation = engine.observe(events.append)
        root = engine.create_root("child = VM('x = 1')\n", argv=["entry"])
        root.run()
        before = list(events)
        fs = root.take_fs()
        self.assertEqual(events, before)
        self.assertEqual([event.kind for event in events].count("vm.created"), 2)
        fs.dispose()
        observation.close()
        root.dispose()

    def test_take_fs_requires_a_terminal_state(self):
        engine = SericiteEngine()
        vm = engine.create_root("x = 1\n")
        with self.assertRaises(SericiteError):
            vm.take_fs()


class HostWorkspaceTests(unittest.TestCase):
    def test_output_writer_failure_preserves_fs_and_allows_retry(self):
        engine = SericiteEngine()
        events = []
        observation = engine.observe(events.append)
        fs = engine.create_vfs()
        fs.write_file("/a.txt", "hi")
        with self.assertRaises(SericiteError) as caught:
            engine.create_root(
                "print(1)\n",
                fs=fs,
                limits=SericiteLimits(max_work=20),
                output_writer=lambda text: None,
            )
        self.assertEqual(caught.exception.kind, "resource_exhausted")
        self.assertFalse(fs.disposed)
        self.assertEqual(events, [])

        root = engine.create_root("print(read_file('/a.txt'))\n", fs=fs)
        self.assertTrue(fs.disposed)
        self.assertEqual(root.run(), "hi\n")
        self.assertEqual(
            [event.kind for event in events],
            ["vm.created", "vm.output", "vm.state_changed"],
        )
        observation.close()
        root.dispose()

    def test_wasm32_rejects_truncated_workspace_handles(self):
        fs = SericiteEngine().create_vfs()
        fs.write_file("/data", "payload")
        host = fs._host
        invalid = (fs._index + 2**32, fs._generation)
        operations = (
            lambda: host.read_file(invalid, "/data"),
            lambda: host.open_root(
                "",
                limits=SericiteLimits().to_abi(),
                compile_limits=CompileLimits().to_abi(),
                workspace=invalid,
            ),
            lambda: host.dispose_vfs(invalid),
        )
        for operation in operations:
            result = operation()
            self.assertNotEqual(result.status, 0, result)
            self.assertEqual(SericiteError.from_result(result).kind, "type_error")
            self.assertEqual(fs.read_file("/data"), "payload")
        fs.dispose()
        self.assertTrue(fs.disposed)

    def test_detached_workspace_moves_only_after_success(self):
        engine = SericiteEngine()
        fs = engine.create_vfs()
        fs.write_file("/main.sericite", "print(read_file('/data'))\n")
        fs.write_file("/data", "payload")
        vm = engine.create_root(entry_file="/main.sericite", fs=fs)
        self.assertTrue(fs.disposed)
        self.assertEqual(vm.run(), "payload\n")
        with self.assertRaises(SericiteError):
            fs.read_file("/data")
        returned = vm.take_fs()
        self.assertEqual(returned.read_file("/data"), "payload")
        returned.dispose()

    def test_taken_workspace_survives_vm_disposal(self):
        engine = SericiteEngine()
        vm = engine.create_root("write_file('/result.txt', 'payload')\n")
        vm.run()
        fs = vm.take_fs()
        vm.dispose()

        self.assertEqual(fs.read_file("/result.txt"), "payload")
        self.assertTrue(fs.path_exists("/result.txt"))
        fs.write_file("/tree/a", "A")
        fs.copy_file("/tree/a", "/tree/b")
        fs.rename_file("/tree/b", "/tree/c")
        self.assertEqual(fs.list_dir("/tree"), ["a", "c"])
        fs.copy_dir("/tree", "/copy")
        fs.rename_dir("/copy", "/moved")
        self.assertEqual(fs.read_file("/moved/c"), "A")
        fs.delete_file("/tree/c")
        fs.delete_dir("/moved")
        self.assertFalse(fs.path_exists("/moved/c"))
        fs.dispose()
        self.assertTrue(fs.disposed)

    def test_taken_workspace_survives_vm_collection(self):
        engine = SericiteEngine()
        vm = engine.create_root("write_file('/result.txt', 'payload')\n")
        vm.run()
        fs = vm.take_fs()
        del vm
        gc.collect()

        self.assertEqual(fs.read_file("/result.txt"), "payload")
        fs.dispose()

    def test_host_file_management_ignores_workspace_limits(self):
        limits = SericiteLimits(
            max_workspace_files=0,
            max_workspace_file_octets=0,
            max_workspace_octets=0,
        )
        engine = SericiteEngine(limits=limits)
        fs = engine.create_vfs()
        fs.write_file("/one.txt", "1")
        fs.write_file("/two.txt", "22")

        vm = engine.create_root(
            "try:\n"
            "    write_file('/script.txt', 'x')\n"
            "except file_limit_error:\n"
            "    print('limited')\n"
            "print(read_file('/one.txt'))\n",
            fs=fs,
            limits=limits,
        )
        vm.write_file("/host.txt", "host")
        self.assertEqual(vm.run(), "limited\n1\n")

        returned = vm.take_fs()
        returned.write_file("/after.txt", "after")
        self.assertEqual(returned.read_file("/after.txt"), "after")

    def test_root_file_preset_ignores_workspace_limits(self):
        vm = SericiteEngine().create_root(
            "",
            files={"/one.txt": "1", "/two.txt": "22"},
            limits=SericiteLimits(
                max_workspace_files=0,
                max_workspace_file_octets=0,
                max_workspace_octets=0,
            ),
        )
        self.assertEqual(vm.read_file("/one.txt"), "1")
        self.assertEqual(vm.read_file("/two.txt"), "22")

    def test_failed_creation_preserves_detached_workspace(self):
        engine = SericiteEngine()
        fs = engine.create_vfs()
        fs.write_file("/main.sericite", "print(read_file('/data'))\n")
        fs.write_file("/data", "kept")
        with self.assertRaises(SericiteError):
            engine.create_root(entry_file="/missing.sericite", fs=fs)
        self.assertFalse(fs.disposed)
        self.assertEqual(fs.read_file("/data"), "kept")
        vm = engine.create_root(entry_file="/main.sericite", fs=fs)
        self.assertEqual(vm.run(), "kept\n")

    def test_file_and_directory_methods_cover_transfer_and_listing(self):
        engine = SericiteEngine()
        fs = engine.create_vfs()
        fs.make_dir("/tree/nested")
        fs.write_file("/tree/a", "A")
        fs.write_file("/tree/nested/b", "B")
        self.assertTrue(fs.path_exists("/tree/a"))
        self.assertEqual(fs.read_file("/tree/a"), "A")
        self.assertEqual(fs.list_dir("/tree"), ["a", "nested"])
        fs.rename_file("/tree/a", "/tree/c")
        fs.copy_file("/tree/c", "/tree/d")
        self.assertEqual(fs.read_file("/tree/d"), "A")
        fs.copy_dir("/tree/nested", "/copy")
        self.assertEqual(fs.read_file("/copy/b"), "B")
        fs.rename_dir("/copy", "/moved")
        self.assertEqual(fs.list_dir("/moved"), ["b"])
        fs.delete_file("/tree/d")
        fs.delete_dir("/moved")
        self.assertFalse(fs.path_exists("/moved/b"))
        fs.dispose()


class HostIoTests(unittest.TestCase):
    def test_input_provider_waits_and_accepts_later_input(self):
        for signal in ("none", "eof", "stop"):
            with self.subTest(signal=signal):
                if signal == "none":

                    def provider():
                        return None

                elif signal == "eof":

                    def provider():
                        raise EOFError

                else:

                    def provider():
                        raise StopIteration

                vm = SericiteEngine().create_root(
                    "print(input())\n", input_provider=provider
                )
                self.assertEqual(vm.run(), "")
                self.assertEqual(vm.state, "waiting_input")
                vm.feed_input("ready")
                self.assertEqual(vm.run(), "ready\n")
                self.assertEqual(vm.state, "done")

    def test_input_provider_error_is_catchable(self):
        def close_input():
            raise SericiteError("closed by host", kind="input_error")

        vm = SericiteEngine().create_root(
            "try:\n"
            "    input()\n"
            "except input_error as error:\n"
            "    print(error.kind, error.message)\n",
            input_provider=close_input,
        )
        self.assertEqual(vm.run(), "input_error closed by host\n")
        self.assertEqual(vm.state, "done")

    def test_input_provider_sericite_error_uses_script_exception_path(self):
        def fail():
            raise SericiteError("expected failure", kind="runtime_error")

        vm = SericiteEngine().create_root(
            "try:\n"
            "    input()\n"
            "except runtime_error as error:\n"
            "    print(error.message)\n",
            input_provider=fail,
        )
        self.assertEqual(vm.run(), "expected failure\n")

    def test_input_provider_unexpected_failures_are_internal_error(self):
        def raise_value_error():
            raise ValueError("secret host text")

        for provider in (lambda: 42, raise_value_error):
            with self.subTest(provider=provider):
                vm = SericiteEngine().create_root(
                    "try:\n    input()\nexcept:\n    print('caught')\n",
                    input_provider=provider,
                )
                with self.assertRaises(SericiteError) as caught:
                    vm.run()
                self.assertEqual(caught.exception.kind, "internal_error")
                self.assertEqual(caught.exception.message, "internal runtime error")
                self.assertEqual(vm.state, "error")
                self.assertEqual(vm.stdout(), "")
                self.assertNotIn("secret host text", str(caught.exception))

    def test_output_writer_receives_complete_root_chunks_only(self):
        chunks = []
        engine = SericiteEngine()
        vm = engine.create_root(
            "print('one', end='')\n"
            "print('two')\n"
            "child = VM(\"print('child')\")\n"
            "child.run()\n",
            output_writer=chunks.append,
        )
        self.assertEqual(vm.run(), "onetwo\n")
        self.assertEqual(chunks, ["one", "two\n"])
        self.assertEqual(vm.exec("print('three')\n"), "three\n")
        self.assertEqual(chunks, ["one", "two\n", "three\n"])

    def test_output_writer_return_value_is_ignored(self):
        def writer(_text):
            return object()

        vm = SericiteEngine().create_root("print('x')\n", output_writer=writer)
        self.assertEqual(vm.run(), "x\n")
        self.assertEqual(vm.state, "done")

    def test_output_writer_sericite_error_is_catchable(self):
        def writer(text):
            if text == "first\n":
                raise SericiteError("writer failed", kind="runtime_error")

        vm = SericiteEngine().create_root(
            "try:\n"
            "    print('first')\n"
            "except runtime_error as error:\n"
            "    print(error.message)\n"
            "print('second')\n",
            output_writer=writer,
        )
        self.assertEqual(vm.run(), "first\nwriter failed\nsecond\n")
        self.assertEqual(vm.state, "done")

    def test_output_writer_failure_is_internal_error_and_stops_at_print(self):
        def fail(_text):
            raise RuntimeError("secret host text")

        vm = SericiteEngine().create_root(
            "try:\n    print('first')\nexcept:\n    print('caught')\nprint('second')\n",
            output_writer=fail,
        )
        with self.assertRaises(SericiteError) as caught:
            vm.run()
        self.assertEqual(caught.exception.kind, "internal_error")
        self.assertEqual(caught.exception.message, "internal runtime error")
        self.assertEqual(caught.exception.frames[-1].line, 2)
        self.assertEqual(vm.state, "error")
        self.assertEqual(vm.stdout(), "first\n")
        self.assertNotIn("secret host text", str(caught.exception))


if __name__ == "__main__":
    unittest.main()
