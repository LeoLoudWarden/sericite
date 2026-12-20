from __future__ import annotations

import unittest
from concurrent.futures import ThreadPoolExecutor
from unittest.mock import patch

from wasmtime import WasmtimeError

from sericite import (
    CompileLimits,
    SericiteEngine,
    SericiteError,
    SericiteLimits,
)
from sericite._wasm.host import WASM, WasmModule


class SharedWasmModuleTests(unittest.TestCase):
    def test_default_module_is_shared_and_hosts_remain_independent(self) -> None:
        with WasmModule._shared_lock:
            previous = WasmModule._shared
            WasmModule._shared = None
        original_init = WasmModule.__init__
        initializations = 0

        def counted_init(module):
            nonlocal initializations
            initializations += 1
            original_init(module)

        try:
            with (
                patch.object(WasmModule, "__init__", counted_init),
                ThreadPoolExecutor(max_workers=4) as pool,
            ):
                engines = list(pool.map(lambda _: SericiteEngine(), range(4)))
                self.assertEqual(initializations, 1)
                self.assertTrue(
                    all(engine._module is engines[0]._module for engine in engines)
                )
                outputs = list(
                    pool.map(
                        lambda engine: engine.create_root("print('alive')").run(),
                        engines,
                    )
                )
                self.assertEqual(outputs, ["alive\n"] * 4)
        finally:
            with WasmModule._shared_lock:
                WasmModule._shared = previous

    def test_disk_cache_is_enabled_for_module_compilation(self) -> None:
        with (
            patch("sericite._wasm.host.Config") as config_type,
            patch("sericite._wasm.host.Engine") as engine_type,
            patch("sericite._wasm.host.Module.from_file") as load_module,
        ):
            module = WasmModule()
        config = config_type.return_value
        self.assertIs(config.cache, True)
        engine_type.assert_called_once_with(config)
        load_module.assert_called_once_with(engine_type.return_value, str(WASM))
        self.assertIs(module.module, load_module.return_value)

    def test_disk_cache_configuration_failure_falls_back_to_plain_engine(self) -> None:
        with (
            patch(
                "sericite._wasm.host.Config",
                side_effect=WasmtimeError("cache unavailable"),
            ),
            patch("sericite._wasm.host.Engine") as engine_type,
            patch("sericite._wasm.host.Module.from_file"),
        ):
            WasmModule()
        engine_type.assert_called_once_with()

    def test_uncached_module_uses_a_plain_engine(self) -> None:
        with (
            patch("sericite._wasm.host.Config") as config_type,
            patch("sericite._wasm.host.Engine") as engine_type,
            patch("sericite._wasm.host.Module.from_file"),
        ):
            WasmModule(cache=False)
        config_type.assert_not_called()
        engine_type.assert_called_once_with()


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

    def test_empty_root_starts_ready_and_finishes_on_run(self) -> None:
        vm = SericiteEngine().create_root("")
        self.assertEqual(vm.state, "ready")
        self.assertEqual(vm.view().state, "ready")
        self.assertEqual(vm.snapshot()["state"], "ready")
        self.assertEqual(vm.run(), "")
        self.assertEqual(vm.state, "done")
        self.assertEqual(vm.view().state, "done")
        self.assertEqual(vm.snapshot()["state"], "done")
        vm.dispose()

    def test_view_refreshes_work_after_host_vfs_operations(self) -> None:
        engine = SericiteEngine(limits=SericiteLimits(max_work=None))
        vm = engine.create_root("")
        initial_work = vm.view().work

        vm.write_file("/attached.txt", "attached")
        attached_work = vm.view().work
        self.assertGreater(attached_work, initial_work)

        vm.read_file("/attached.txt")
        read_work = vm.view().work
        self.assertGreater(read_work, attached_work)
        self.assertEqual(vm.view().work, read_work)
        vm.dispose()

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

    def test_opening_resource_failure_has_consistent_persistent_state(self) -> None:
        engine = SericiteEngine(SericiteLimits(max_work=1))
        vm = engine.create_root("print(42)\n")

        def assert_persistent_state() -> dict[str, object]:
            self.assertEqual(vm.state, "resource_exhausted")
            self.assertEqual(vm.view().state, "resource_exhausted")
            snapshot = vm.snapshot()
            self.assertEqual(snapshot["state"], "resource_exhausted")
            self.assertEqual(snapshot["error"]["kind"], "resource_exhausted")
            self.assertEqual(snapshot["error"]["message"], "work limit exceeded")
            return snapshot

        before = assert_persistent_state()
        with self.assertRaises(SericiteError) as caught:
            vm.run()
        self.assertEqual(caught.exception.kind, "resource_exhausted")
        self.assertEqual(assert_persistent_state(), before)

        with self.assertRaises(SericiteError) as second:
            vm.run()
        self.assertEqual(second.exception.kind, "runtime_error")
        self.assertEqual(assert_persistent_state(), before)
        vm.dispose()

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

    def test_host_surrogate_source_and_input_use_contract_errors(self) -> None:
        engine = SericiteEngine()
        for source in ("\ud800", 'x = "\ud800"'):
            with (
                self.subTest(source=source),
                self.assertRaises(SericiteError) as caught,
            ):
                engine.create_root(source)
            self.assertEqual(caught.exception.kind, "syntax_error")
            self.assertEqual(
                caught.exception.message, "source cannot be encoded as UTF-8"
            )

        vm = engine.create_root("")
        with self.assertRaises(SericiteError) as caught:
            vm.exec("\ud800")
        self.assertEqual(caught.exception.kind, "syntax_error")
        with self.assertRaises(SericiteError) as caught:
            vm.feed_input("\ud800")
        self.assertEqual(caught.exception.kind, "conversion_error")
        vm.dispose()

    def test_host_surrogate_writes_are_atomic(self) -> None:
        vm = SericiteEngine().create_root("")
        workspace = SericiteEngine().create_vfs()
        for handle in (vm, workspace):
            handle.write_file("/a.txt", "old")
            for path, text in (
                ("/a.txt", "\ud800"),
                ("/missing.txt", "\ud800"),
                ("/\ud800", "x"),
            ):
                with (
                    self.subTest(path=path, text=text),
                    self.assertRaises(SericiteError) as caught,
                ):
                    handle.write_file(path, text)
                self.assertEqual(caught.exception.kind, "conversion_error")
                self.assertEqual(handle.read_file("/a.txt"), "old")
                self.assertFalse(handle.path_exists("/missing.txt"))
            handle.dispose()

    def test_root_text_encoding_failures_allow_retry(self) -> None:
        operations = (
            lambda engine: engine.create_root(entry_file="/\ud800"),
            lambda engine: engine.create_root("", files={"/\ud800": "x"}),
            lambda engine: engine.create_root("", files={"/a.txt": "\ud800"}),
            lambda engine: engine.create_root("", argv=["\ud800"]),
            lambda engine: engine.create_root("", inputs=["\ud800"]),
            lambda engine: engine.create_root("", addons={"\ud800": lambda: None}),
        )
        for operation in operations:
            with self.subTest(operation=operation):
                engine = SericiteEngine()
                with self.assertRaises(SericiteError) as caught:
                    operation(engine)
                self.assertEqual(caught.exception.kind, "conversion_error")
                engine.create_root("").dispose()

        vm = SericiteEngine().create_root(
            "print(argv[0])\nprint(input())\n", argv=["🙂"], inputs=["绢"]
        )
        self.assertEqual(vm.run(), "🙂\n绢\n")
        vm.dispose()

    def test_root_text_encoding_failure_preserves_detached_vfs(self) -> None:
        for keyword in ("argv", "inputs"):
            with self.subTest(keyword=keyword):
                engine = SericiteEngine()
                workspace = engine.create_vfs()
                with self.assertRaises(SericiteError) as caught:
                    engine.create_root("", fs=workspace, **{keyword: ["\ud800"]})
                self.assertEqual(caught.exception.kind, "conversion_error")
                self.assertFalse(workspace.disposed)
                vm = engine.create_root("", fs=workspace)
                self.assertTrue(workspace.disposed)
                vm.dispose()

    def test_non_iterable_argv_uses_type_error(self) -> None:
        with self.assertRaises(SericiteError) as caught:
            SericiteEngine().create_root("", argv=42)
        self.assertEqual(caught.exception.kind, "type_error")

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
