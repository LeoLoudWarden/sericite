from __future__ import annotations

import unittest

from sericite import (
    CompileLimits,
    SericiteEngine,
    SericiteError,
    SericiteLimits,
)


class PublicSessionTests(unittest.TestCase):
    def test_run_view_and_idempotent_dispose(self) -> None:
        engine = SericiteEngine()
        vm = engine.create_root("print(40 + 2)\n")
        self.assertEqual(vm.run(), "42\n")
        view = vm.view()
        self.assertEqual(view.state, "done")
        self.assertGreater(view.compile_work, 0)
        self.assertGreater(view.work, 0)
        self.assertGreater(view.retired, 0)
        vm.dispose()
        vm.dispose()
        self.assertTrue(vm.disposed)
        with self.assertRaises(SericiteError) as caught:
            vm.run()
        self.assertEqual(caught.exception.kind, "runtime_error")

    def test_multiple_roots_have_independent_sessions(self) -> None:
        engine = SericiteEngine()
        first = engine.create_root("value = input()\nprint(value)\n")
        second = SericiteEngine().create_root("print('second')\n")
        self.assertEqual(first.run(), "")
        self.assertEqual(first.state, "waiting_input")
        self.assertEqual(second.run(), "second\n")
        self.assertEqual(second.state, "done")
        first.feed_input("ready")
        self.assertEqual(first.run(), "ready\n")
        first.dispose()
        second.dispose()

    def test_large_source_and_stdout_use_dynamic_buffers(self) -> None:
        engine = SericiteEngine()
        source = "#" + "x" * 100_000 + "\nprint('large')\n"
        self.assertGreater(len(source.encode("utf-8")), 64 * 1024)
        self.assertEqual(engine.create_root(source).run(), "large\n")

        vm = SericiteEngine().create_root("print('x' * 70000)\n")
        output = vm.run()
        self.assertEqual(len(output.encode("utf-8")), 70_001)
        self.assertEqual(output, "x" * 70_000 + "\n")

    def test_limits_and_output_configuration_are_transmitted(self) -> None:
        limited = SericiteEngine(SericiteLimits(max_work=1))
        vm = limited.create_root("print(42)\n")
        with self.assertRaises(SericiteError) as caught:
            vm.run()
        self.assertEqual(caught.exception.kind, "resource_exhausted")
        self.assertEqual(vm.view().work, 1)
        self.assertEqual(vm.state, "resource_exhausted")

        engine = SericiteEngine()
        prefixed = engine.create_root(
            "print('abcde')\n", limits=SericiteLimits(max_output_octets=4)
        )
        with self.assertRaises(SericiteError):
            prefixed.run()
        self.assertEqual(prefixed.stdout(), "abcd")
        self.assertEqual(prefixed.view().output_octets, 4)

        unbuffered = SericiteEngine().create_root(
            "print('abcde')\n", buffer_output=False
        )
        self.assertEqual(unbuffered.run(), "")
        self.assertEqual(unbuffered.view().output_octets, 6)

    def test_entry_file_files_and_input_batches(self) -> None:
        engine = SericiteEngine()
        vm = engine.create_root(
            entry_file="/main.sericite",
            files={
                "/main.sericite": "print(read_file('/input.txt'))\nprint(input())\n",
                "/input.txt": "workspace",
            },
            inputs=["line"],
        )
        self.assertEqual(vm.run(), "workspace\nline\n")
        vm.dispose()

    def test_configuration_validation(self) -> None:
        with self.assertRaises(TypeError):
            SericiteLimits(max_work=-1)
        with self.assertRaises(TypeError):
            SericiteLimits(max_frames=True)
        with self.assertRaises(TypeError):
            CompileLimits(max_compile_work=-1)
        with self.assertRaises(TypeError):
            SericiteEngine(limits=object())
        engine = SericiteEngine()
        with self.assertRaises(SericiteError):
            engine.create_root("print(1)\n", entry_file="/main.sericite")
        with self.assertRaises(SericiteError):
            engine.create_root(files={"/main.sericite": "print(1)\n"})


if __name__ == "__main__":
    unittest.main()
