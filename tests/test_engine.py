import gc
import unittest
import weakref
from dataclasses import replace
from unittest.mock import patch

from sericite import (
    SericiteEngine,
    SericiteError,
    SericiteFrame,
    SericiteLimits,
    VMHandle,
)

ADD_PROGRAM = """\
a = input()
b = input()
c = a + b
print(c)
"""

SUB_VM_PROGRAM = """\
vm_code = \"\"\"
a = input()
b = input()
c = a + b
print(c)
\"\"\"
sub = VM(vm_code)
sub_output = sub.run(["2", "3"])
print(sub_output)
"""


class RootVMTests(unittest.TestCase):
    def test_run(self):
        engine = SericiteEngine()
        vm = engine.create_root(ADD_PROGRAM)
        output = vm.run(["2", "3"])
        self.assertEqual(output, "23\n")
        self.assertEqual(vm.snapshot()["state"], "done")

    def test_step_by_step(self):
        engine = SericiteEngine()
        vm = engine.create_root(ADD_PROGRAM, inputs=["2", "3"])

        snap = vm.step()
        self.assertEqual(snap["state"], "ready")
        self.assertEqual(snap["locals"], {"argv": [], "a": "2"})
        self.assertEqual(snap["last_line"], 1)
        self.assertEqual(snap["next_line"], 2)

        snap = vm.step()
        self.assertEqual(snap["locals"], {"argv": [], "a": "2", "b": "3"})

        snap = vm.step()
        self.assertEqual(snap["locals"]["c"], "23")

        snap = vm.step()
        self.assertEqual(snap["state"], "done")
        self.assertEqual(snap["stdout"], "23\n")

        snap = vm.step()
        self.assertEqual(snap["state"], "done")

    def test_waiting_input_and_resume(self):
        engine = SericiteEngine()
        vm = engine.create_root(ADD_PROGRAM)

        snap = vm.step()
        self.assertEqual(snap["state"], "waiting_input")
        self.assertEqual(snap["locals"], {"argv": []})

        vm.feed_input("2")
        snap = vm.step()
        self.assertEqual(snap["state"], "ready")
        self.assertEqual(snap["locals"], {"argv": [], "a": "2"})

        vm.feed_input("3")
        output = vm.run()
        self.assertEqual(output, "23\n")

    def test_input_provider_may_signal_catchable_input_error(self):
        def closed():
            raise SericiteError("input required", kind="input_error")

        vm = SericiteEngine().create_root(
            "try:\n"
            "    input()\n"
            "except input_error as e:\n"
            "    print(e.kind, e.frames[-1].line)",
            input_provider=closed,
        )
        self.assertEqual(vm.run(), "input_error 2\n")

    def test_input_provider_decode_failure_remains_an_internal_error(self):
        def undecodable():
            raise UnicodeDecodeError("utf-8", b"\xff", 0, 1, "invalid start byte")

        vm = SericiteEngine().create_root(
            "try:\n    input()\nexcept ...:\n    print('caught')",
            input_provider=undecodable,
        )
        with self.assertRaises(SericiteError) as ctx:
            vm.run()
        self.assertEqual(ctx.exception.kind, "internal_error")
        self.assertEqual(vm.snapshot()["state"], "error")
        self.assertEqual(vm.stdout(), "")

    def test_input_provider_none_still_suspends_and_resumes(self):
        vm = SericiteEngine().create_root(ADD_PROGRAM, input_provider=lambda: None)
        self.assertEqual(vm.run(), "")
        self.assertEqual(vm.snapshot()["state"], "waiting_input")
        vm.feed_input("2")
        vm.feed_input("3")
        self.assertEqual(vm.run(), "23\n")

    def test_surrogate_file_and_output_encoding_errors_are_catchable(self):
        vm = SericiteEngine().create_root(
            "try:\n"
            "    write_file('/x', f'{55296:c}')\n"
            "except conversion_error as e:\n"
            "    print(e.kind)\n"
            "print(path_exists('/x'))"
        )
        self.assertEqual(vm.run(), "conversion_error\nFalse\n")

        chunks = []
        vm = SericiteEngine().create_root(
            "try:\n"
            "    print(f'{55296:c}')\n"
            "except conversion_error as e:\n"
            "    print(e.kind)",
            output_writer=chunks.append,
        )
        self.assertEqual(vm.run(), "conversion_error\n")
        self.assertEqual(chunks, ["conversion_error\n"])

    def test_host_surrogate_write_is_a_conversion_error_without_mutation(self):
        vm = SericiteEngine().create_root("")
        with self.assertRaises(SericiteError) as ctx:
            vm.write_file("/x", "\ud800")
        self.assertEqual(ctx.exception.kind, "conversion_error")
        self.assertFalse(vm.path_exists("/x"))

    def test_empty_program_is_done(self):
        engine = SericiteEngine()
        vm = engine.create_root("")
        self.assertEqual(vm.snapshot()["state"], "done")
        self.assertEqual(vm.run(), "")

    def test_root_argv_defaults_to_empty_list(self):
        vm = SericiteEngine().create_root("print(argv)")
        self.assertEqual(vm.run(), "[]\n")

    def test_root_argv_is_copied_and_persists_across_exec(self):
        host_argv = ["app.sericite", "first"]
        vm = SericiteEngine().create_root("", argv=host_argv)
        host_argv.append("host-only")
        self.assertEqual(vm.exec("argv.append('second')"), "")
        self.assertEqual(
            vm.exec("print(argv)"), "['app.sericite', 'first', 'second']\n"
        )

    def test_root_argv_is_not_inherited_by_child_vms(self):
        vm = SericiteEngine().create_root(
            "sub = VM('print(argv)')\n"
            "try:\n"
            "    sub.run()\n"
            "except name_error:\n"
            "    print('isolated')",
            argv=["root-only"],
        )
        self.assertEqual(vm.run(), "isolated\n")

    def test_root_argv_rejects_non_string_values(self):
        engine = SericiteEngine()
        for value in ("app", 42, ["app", 1]):
            with self.subTest(value=value), self.assertRaises(SericiteError) as ctx:
                engine.create_root("", argv=value)
            self.assertEqual(ctx.exception.kind, "type_error")

    def test_root_argv_can_be_an_addon_with_an_import_alias(self):
        vm = SericiteEngine().create_root(
            "from __addon__ import argv as host_argv\nprint(host_argv('ab'))",
            addons={"argv": list},
        )
        self.assertEqual(vm.run(), "['a', 'b']\n")

    def test_engine_and_root_limits_require_sericite_limits(self):
        for value in (1, {}):
            with self.subTest(value=value):
                with self.assertRaises(SericiteError) as engine_error:
                    SericiteEngine(limits=value)
                self.assertEqual(engine_error.exception.kind, "type_error")
                self.assertIn("limits", engine_error.exception.message)

                engine = SericiteEngine()
                with self.assertRaises(SericiteError) as root_error:
                    engine.create_root("", limits=value)
                self.assertEqual(root_error.exception.kind, "type_error")
                self.assertIn("limits", root_error.exception.message)

    def test_root_source_requires_a_string(self):
        for value in (None, 1):
            with self.subTest(value=value):
                with self.assertRaises(SericiteError) as raised:
                    SericiteEngine().create_root(value)
                self.assertEqual(raised.exception.kind, "type_error")
                self.assertIn("source", raised.exception.message)

    def test_surrogate_source_is_a_syntax_error(self):
        with self.assertRaises(SericiteError) as root_error:
            SericiteEngine().create_root("\ud800")
        self.assertEqual(root_error.exception.kind, "syntax_error")
        self.assertEqual(
            root_error.exception.message, "source cannot be encoded as UTF-8"
        )

        vm = SericiteEngine().create_root("")
        with self.assertRaises(SericiteError) as exec_error:
            vm.exec("\ud800")
        self.assertEqual(exec_error.exception.kind, "syntax_error")

    def test_root_addons_require_a_dict(self):
        for value in ([1], 1):
            with self.subTest(value=value):
                with self.assertRaises(SericiteError) as raised:
                    SericiteEngine().create_root("", addons=value)
                self.assertEqual(raised.exception.kind, "type_error")
                self.assertIn("addons", raised.exception.message)

    def test_old_functions_root_option_is_removed(self):
        with self.assertRaises(TypeError):
            SericiteEngine().create_root("", functions={})

    def test_root_io_callbacks_must_be_callable(self):
        for parameter in ("input_provider", "output_writer"):
            with self.subTest(parameter=parameter):
                with self.assertRaises(SericiteError) as raised:
                    SericiteEngine().create_root("", **{parameter: 1})
                self.assertEqual(raised.exception.kind, "type_error")
                self.assertIn(parameter, raised.exception.message)

    def test_root_inputs_accept_any_iterable_of_strings(self):
        inputs = (value for value in ("2", "3"))
        vm = SericiteEngine().create_root(ADD_PROGRAM, inputs=inputs)
        self.assertEqual(vm.run(), "23\n")

        for value in (1, ["2", 3]):
            with self.subTest(value=value):
                with self.assertRaises(SericiteError) as raised:
                    SericiteEngine().create_root("", inputs=value)
                self.assertEqual(raised.exception.kind, "type_error")
                self.assertIn("inputs", raised.exception.message)

    def test_invalid_root_arguments_do_not_register_a_vm(self):
        cases = (
            {"source": None},
            {"limits": 1},
            {"addons": [1]},
            {"addons": {"f": 42}},
            {"inputs": 1},
            {"input_provider": 1},
            {"output_writer": 1},
            {"argv": 1},
            {"buffer_output": 1},
            {"source": None, "entry_file": 1},
            {"entry_file": "/main.sericite"},
        )
        for kwargs in cases:
            with self.subTest(kwargs=kwargs):
                engine = SericiteEngine()
                source = kwargs.pop("source", "")
                with self.assertRaises(SericiteError) as raised:
                    engine.create_root(source, **kwargs)
                self.assertEqual(raised.exception.kind, "type_error")
                self.assertEqual(engine._contexts, {})
                self.assertEqual(engine._next_vm_id, 0)


class SubVMTests(unittest.TestCase):
    def test_sub_vm_io_isolated(self):
        engine = SericiteEngine()
        vm = engine.create_root(SUB_VM_PROGRAM)
        output = vm.run()
        self.assertEqual(output, "23\n\n")

    def test_child_input_exhaustion_suspends_and_resumes(self):
        child_source = "a = input()\nb = input()\nprint(a + b)"
        vm = SericiteEngine().create_root(
            f"box = VM({child_source!r})\n"
            'box.run(["x"])\n'
            'print(box.snapshot()["state"])\n'
            'box.feed_input("y")\n'
            'print(box.run(), end="")'
        )
        self.assertEqual(vm.run(), "waiting_input\nxy\n")

    def test_handle_repr_shows_state_without_engine_counter(self):
        engine = SericiteEngine()
        vm = engine.create_root(SUB_VM_PROGRAM)
        vm.step()
        vm.step()
        sub = vm.snapshot()["locals"]["sub"]
        self.assertEqual(sub, "<VM state=ready>")
        self.assertNotIn("id=", sub)

    def test_nested_vm_creation(self):
        mid_src = "inner = VM(\"print('deep')\")\nprint(inner.run())\n"
        engine = SericiteEngine()
        vm = engine.create_root(f"sub = VM({mid_src!r})\nprint(sub.run())\n")
        self.assertEqual(vm.run(), "deep\n\n\n")

    def test_debug_sub_vm_from_root(self):
        engine = SericiteEngine()
        vm = engine.create_root(
            'sub = VM("a = input()\\nprint(a)")\n'
            "first = sub.step()\n"
            'sub.feed_input("hi")\n'
            "sub.step()\n"
            "last = sub.step()\n"
            "print(sub.stdout())\n"
        )
        output = vm.run()
        self.assertEqual(output, "hi\n\n")

    def test_layer1_can_create_vm(self):
        mid_src = 'inner = VM("x = 1")\nprint(inner.snapshot())\n'
        engine = SericiteEngine()
        vm = engine.create_root(f"sub = VM({mid_src!r})\nprint(sub.run())\n")
        output = vm.run()
        self.assertIn("'state': 'ready'", output)

    def test_child_vm_stdout_does_not_leak_to_parent(self):
        engine = SericiteEngine()
        vm = engine.create_root(
            'sub = VM("print(\\"inner\\")")\nsub.run()\nprint("outer")\n'
        )
        output = vm.run()
        self.assertEqual(output, "outer\n")

    def test_child_surrogate_write_is_catchable_by_parent(self):
        vm = SericiteEngine().create_root(
            'v = VM(\'write_file("/x.txt", f"{55296:c}")\')\n'
            "try:\n"
            "    v.run()\n"
            "except ... as e:\n"
            "    print('caught:', e.kind)\n"
            "print('parent survived')"
        )
        self.assertEqual(vm.run(), "caught: conversion_error\nparent survived\n")
        self.assertEqual(vm.snapshot()["state"], "done")

    def test_child_surrogate_source_is_a_catchable_syntax_error(self):
        vm = SericiteEngine().create_root(
            "try:\n"
            "    v = VM(f'{55296:c}')\n"
            "except syntax_error as e:\n"
            "    print(e.kind)\n"
            "print('parent survived')"
        )
        self.assertEqual(vm.run(), "syntax_error\nparent survived\n")


class SnapshotViewTests(unittest.TestCase):
    def test_host_snapshot_includes_diagnostics(self):
        engine = SericiteEngine()
        vm = engine.create_root('sub = VM("inner = VM(\\"x = 1\\")")\nsub.run()\n')
        vm.run()
        root = vm.snapshot()
        self.assertEqual(root["vm_id"], 0)
        self.assertIsNone(root["parent_id"])
        self.assertEqual(root["depth"], 0)
        self.assertEqual(root["child_count"], 1)
        sub = VMHandle(engine, 1).snapshot()
        self.assertEqual(sub["vm_id"], 1)
        self.assertEqual(sub["parent_id"], 0)
        self.assertEqual(sub["depth"], 1)
        self.assertEqual(sub["child_count"], 1)
        inner = VMHandle(engine, 2).snapshot()
        self.assertEqual(inner["parent_id"], 1)
        self.assertEqual(inner["depth"], 2)
        self.assertEqual(inner["child_count"], 0)

    def test_host_step_and_step_instruction_include_diagnostics(self):
        engine = SericiteEngine()
        vm = engine.create_root("x = 1\n")
        for snap in (vm.step(), vm.step_instruction()):
            self.assertEqual(snap["vm_id"], 0)
            self.assertEqual(snap["depth"], 0)
            self.assertEqual(snap["child_count"], 0)

    def test_script_snapshot_never_includes_diagnostics(self):
        engine = SericiteEngine()
        source = (
            'sub = VM("x = 1")\n'
            "snap = sub.snapshot()\n"
            "print(len(snap))\n"
            'print("vm_id" in snap)\n'
            'print("parent_id" in snap)\n'
            'print("depth" in snap)\n'
            'print("child_count" in snap)\n'
            "after_step = sub.step()\n"
            "print(len(after_step))\n"
            'print("vm_id" in after_step)\n'
            'print("state" in after_step)\n'
        )
        output = engine.create_root(source).run()
        self.assertEqual(
            output,
            "8\nFalse\nFalse\nFalse\nFalse\n8\nFalse\nTrue\n",
        )

    def test_vm_repr_hides_engine_counter(self):
        engine = SericiteEngine()
        vm = engine.create_root(
            'sub = VM("x = 1")\nprint(sub)\nprint(sub.snapshot())\n'
        )
        output = vm.run()
        lines = output.splitlines()
        self.assertEqual(lines[0], "<VM state=ready>")
        self.assertNotIn("vm_id", output)
        self.assertEqual(repr(VMHandle(engine, 1)), "<VM state=ready>")

    def test_child_count_counts_created_children_not_attempts(self):
        engine = SericiteEngine()
        source = (
            "i = 0\n"
            "while i < 5:\n"
            "    try:\n"
            '        VM("def broken(:")\n'
            "    except syntax_error:\n"
            "        pass\n"
            "    i += 1\n"
            'sub = VM("x = 1")\n'
        )
        vm = engine.create_root(source)
        vm.run()
        self.assertEqual(vm.snapshot()["child_count"], 1)
        self.assertEqual(len(engine._contexts), 2)

    def test_failed_child_creation_does_not_consume_descendant_quota(self):
        engine = SericiteEngine()
        vm = engine.create_root(
            "try:\n"
            '    VM("def broken(:")\n'
            "except syntax_error:\n"
            "    pass\n"
            'sub = VM("print(1)")\n'
            "print(sub.run())\n",
            limits=SericiteLimits(max_descendant_vms=1),
        )
        self.assertEqual(vm.run(), "1\n\n")

    def test_total_vm_limit_is_rejected_as_unknown_option(self):
        with self.assertRaises(TypeError):
            SericiteLimits(max_total_vms=2)
        vm = SericiteEngine().create_root('sub = VM("", max_total_vms=2)')
        with self.assertRaises(SericiteError) as ctx:
            vm.run()
        self.assertEqual(ctx.exception.kind, "type_error")

    def test_unrelated_root_does_not_consume_descendant_quota(self):
        engine = SericiteEngine(SericiteLimits(max_descendant_vms=1))
        root = engine.create_root('sub = VM("")\nprint("created")')
        unrelated = engine.create_root("")
        self.assertEqual(root.run(), "created\n")
        self.assertEqual(root.snapshot()["child_count"], 1)
        unrelated.dispose()

    def test_failed_const_allocation_leaves_no_orphan_context(self):
        engine = SericiteEngine()
        source = (
            's = "a"\n'
            "i = 0\n"
            "while i < 12:\n"
            "    s = s + s\n"
            "    i += 1\n"
            'src = "x = \\"" + s + "\\""\n'
            "try:\n"
            "    sub = VM(src, max_total_bytes=2048)\n"
            "except resource_exhausted:\n"
            '    print("must not happen")\n'
        )
        vm = engine.create_root(source)
        with self.assertRaises(SericiteError) as ctx:
            vm.run()
        self.assertEqual(ctx.exception.kind, "resource_exhausted")
        self.assertNotIn("must not happen", vm.stdout())
        self.assertEqual(len(engine._contexts), 1)
        self.assertEqual(vm.snapshot()["child_count"], 0)
        second = engine.create_root("print(1)\n")
        self.assertEqual(second.snapshot()["vm_id"], 1)

    def test_error_views_never_expose_engine_filename(self):
        engine = SericiteEngine()
        source = (
            "try:\n"
            '    VM("def broken(:")\n'
            "except syntax_error as e:\n"
            '    print("compile:", e.message)\n'
            'sub = VM("raise \\"boom\\"")\n'
            "try:\n"
            "    sub.run()\n"
            "except raise_error as e:\n"
            '    print("runtime:", e.message)\n'
        )
        output = engine.create_root(source).run()
        self.assertEqual(output, "compile: invalid syntax\nruntime: boom\n")
        self.assertNotIn("sericite", output)
        error = VMHandle(engine, 1).snapshot()["error"]
        self.assertEqual(
            set(error.keys()), {"kind", "message", "line", "column", "frames"}
        )
        self.assertNotIn("sericite", error["message"])
        self.assertNotIn("sericite:vm", repr(error["frames"]))

    def test_uncaught_error_frames_survive_unwinding(self):
        engine = SericiteEngine()
        vm = engine.create_root(
            "def inner():\n"
            "    return missing + 1\n\n"
            "def outer():\n"
            "    return inner()\n\n"
            "outer()\n"
        )
        with self.assertRaises(SericiteError) as ctx:
            vm.run()
        expected = [("<module>", 7), ("outer", 5), ("inner", 2)]
        self.assertEqual(
            [(frame.function, frame.line) for frame in ctx.exception.frames],
            expected,
        )
        self.assertEqual(
            vm.snapshot()["error"]["frames"],
            [{"function": function, "line": line} for function, line in expected],
        )
        self.assertTrue(
            all(isinstance(frame, SericiteFrame) for frame in ctx.exception.frames)
        )

    def test_traceback_uses_call_line_in_multiline_expressions(self):
        cases = {
            "assignment": (
                ("def f():\n    return 1 / 0\n\nx = (\n    f()\n)\n"),
                5,
            ),
            "print_argument": (
                ('def f():\n    return 1 / 0\n\nprint(\n    "before",\n    f(),\n)\n'),
                6,
            ),
        }
        for name, (source, call_line) in cases.items():
            with self.subTest(name=name):
                vm = SericiteEngine().create_root(source)
                with self.assertRaises(SericiteError) as ctx:
                    vm.run()
                self.assertEqual(ctx.exception.line, 2)
                self.assertEqual(
                    [(frame.function, frame.line) for frame in ctx.exception.frames],
                    [("<module>", call_line), ("f", 2)],
                )

    def test_traceback_uses_each_call_line_across_nested_calls(self):
        vm = SericiteEngine().create_root(
            "def inner():\n"
            "    return 1 / 0\n\n"
            "def middle():\n"
            "    return inner()\n\n"
            "def outer():\n"
            "    return middle(\n"
            "    )\n\n"
            "result = outer(\n"
            ")\n"
        )
        with self.assertRaises(SericiteError) as ctx:
            vm.run()
        self.assertEqual(ctx.exception.line, 2)
        self.assertEqual(
            [(frame.function, frame.line) for frame in ctx.exception.frames],
            [("<module>", 11), ("outer", 8), ("middle", 5), ("inner", 2)],
        )

    def test_native_and_host_errors_keep_the_call_site_line(self):
        def boom():
            raise ValueError("secret")

        cases = {
            "native": (
                SericiteEngine().create_root("value = len(\n    1,\n)\n"),
                None,
                1,
            ),
            "host": (
                SericiteEngine().create_root(
                    "from __addon__ import boom\nvalue = boom(\n)\n",
                    addons={"boom": boom},
                ),
                "host_error",
                2,
            ),
        }
        for name, (vm, kind, expected_line) in cases.items():
            with self.subTest(name=name):
                with self.assertRaises(SericiteError) as ctx:
                    vm.run()
                if kind is not None:
                    self.assertEqual(ctx.exception.kind, kind)
                self.assertEqual(ctx.exception.line, expected_line)
                self.assertEqual(
                    [(frame.function, frame.line) for frame in ctx.exception.frames],
                    [("<module>", expected_line)],
                )

    def test_native_argument_errors_remain_catchable(self):
        cases = (
            ("", "len()"),
            ("", "len(1, 2)"),
            ("", "len(value=1)"),
            ("", "read_file()"),
            ("", "write_file('/x')"),
            ("sub = VM('')\n", "sub.stdout(1)"),
            ("sub = VM('')\n", "sub.terminate(value=1)"),
            ("sub = VM('')\n", "sub.snapshot(1)"),
            ("fs = VFS()\n", "fs.read_file()"),
            ("fs = VFS()\n", "fs.path_exists('/', ignored=1)"),
        )
        for setup, call in cases:
            with self.subTest(call=call):
                vm = SericiteEngine().create_root(
                    setup
                    + "try:\n"
                    + f"    {call}\n"
                    + "except type_error as e:\n"
                    + "    print(e.kind)\n"
                )
                self.assertEqual(vm.run(), "type_error\n")

    def test_native_argument_binding_is_charged_on_failure(self):
        for arguments, expected in (("", 6), ("1, 2", 10)):
            with self.subTest(arguments=arguments):
                vm = SericiteEngine().create_root(f"len({arguments})")
                with self.assertRaises(SericiteError) as ctx:
                    vm.run()
                self.assertEqual(ctx.exception.kind, "type_error")
                self.assertEqual(vm.snapshot()["instruction_count"], expected)

    def test_native_argument_binding_requires_budget_before_validation(self):
        cases = ((4, "resource_exhausted", 3), (6, "type_error", 6))
        for limit, expected_kind, expected_count in cases:
            with self.subTest(limit=limit):
                vm = SericiteEngine(SericiteLimits(max_instructions=limit)).create_root(
                    "len()"
                )
                with self.assertRaises(SericiteError) as ctx:
                    vm.run()
                self.assertEqual(ctx.exception.kind, expected_kind)
                self.assertEqual(vm.snapshot()["instruction_count"], expected_count)

    def test_native_public_signatures_exclude_internal_call(self):
        engine = SericiteEngine()
        vm = engine.create_root("")
        context = engine._context(vm)
        for name, public_names in (
            ("str", ["value"]),
            ("repr", ["value"]),
            ("print", ["values", "sep", "end"]),
            ("write_file", ["path", "text"]),
        ):
            with self.subTest(name=name):
                native = engine._builtin(context, name)
                execute_signature = native._signatures[-1]
                self.assertEqual(
                    list(execute_signature.parameters),
                    public_names,
                )

    def test_native_callbacks_require_internal_call_parameter(self):
        engine = SericiteEngine()
        vm = engine.create_root("")
        native = engine._builtin(engine._context(vm), "len")
        invalid_callbacks = (
            lambda: None,
            lambda value: value,
            lambda call=None: call,
        )
        for callback in invalid_callbacks:
            with (
                self.subTest(callback=callback),
                self.assertRaises(TypeError),
            ):
                replace(native, execute=callback)

    def test_former_internal_keywords_are_not_native_parameters(self):
        sources = (
            "str(_caller_context=1)",
            "str(1, _caller_meter=2)",
            "repr(1, _caller_context=2)",
            "write_file('/x', 'y', _allocation_permit=1)",
            "VFS(_allocation_permit=1)",
            "vm = VM('')\nvm.stdout(_caller_context=1)",
            "fs = VFS()\nfs.path_exists('/', _caller_meter=1)",
        )
        for source in sources:
            with self.subTest(source=source):
                vm = SericiteEngine().create_root(source)
                with self.assertRaises(SericiteError) as ctx:
                    vm.run()
                self.assertEqual(ctx.exception.kind, "type_error")

    def test_native_internal_type_errors_are_uncatchable_internal_errors(self):
        def fail():
            raise TypeError("internal bug")

        callbacks = {
            "work": lambda _call, *args, **kwargs: fail(),
            "allocation": lambda _call, *args, **kwargs: fail(),
            "execute": lambda _call, value: fail(),
        }
        for stage, callback in callbacks.items():
            with self.subTest(stage=stage):
                engine = SericiteEngine()
                vm = engine.create_root(
                    "try:\n    len(1)\nexcept ...:\n    print('caught')\n"
                )
                native = engine._builtin(engine._context(vm), "len")
                faulty = replace(native, **{stage: callback})
                with (
                    patch.object(engine, "_builtin", return_value=faulty),
                    self.assertRaises(SericiteError) as ctx,
                ):
                    vm.run()
                self.assertEqual(ctx.exception.kind, "internal_error")
                self.assertEqual(ctx.exception.message, "internal runtime error")
                self.assertEqual(vm.snapshot()["state"], "error")
                self.assertEqual(vm.stdout(), "")

    def test_trace_capture_preserves_internal_error_on_quota_failure(self):
        engine = SericiteEngine(limits=SericiteLimits(max_total_bytes=0))
        engine.create_root("pass\n")
        error = SericiteError("internal bug", kind="internal_error")
        engine._capture_error(engine._contexts[0], error, 1)
        self.assertEqual(error.kind, "internal_error")
        self.assertEqual(error.frames, ())

    def test_trace_capture_tolerates_invalid_caller_pc(self):
        engine = SericiteEngine()
        engine.create_root("pass\n")
        context = engine._contexts[0]
        context.frames.append(replace(context.frames[0]))
        context.frames[0].pc = len(context.frames[0].code.instrs)
        error = SericiteError("damaged frame", kind="internal_error")
        engine._capture_error(context, error, 1)
        self.assertIsNone(error.frames[0].line)
        self.assertEqual(error.frames[1].line, 1)


class ValidationTests(unittest.TestCase):
    def test_syntax_error(self):
        engine = SericiteEngine()
        with self.assertRaises(SericiteError) as ctx:
            engine.create_root("a = = 1\n")
        self.assertEqual(ctx.exception.kind, "syntax_error")

    def test_unsupported_syntax_rejected(self):
        engine = SericiteEngine()
        for source in ("del x\n",):
            with self.assertRaises(SericiteError, msg=source):
                engine.create_root(source)

    def test_unsupported_operators_have_expression_locations_and_messages(self):
        from sericite.compiler import compile_source

        cases = {
            "1 is 1": "`is` is not supported",
            "1 is not 2": "`is not` is not supported",
            "1 @ 2": "`@` is not supported",
            "~1": "`~` is not supported",
            "+1": "unary `+` is not supported",
            "1 << 2": "`<<` is not supported",
            "1 >> 2": "`>>` is not supported",
            "1 & 2": "`&` is not supported",
            "1 | 2": "`|` is not supported",
            "1 ^ 2": "`^` is not supported",
        }
        for expression, message in cases.items():
            with self.subTest(expression=expression):
                source = f"value = {expression}\n"
                with self.assertRaises(SericiteError) as ctx:
                    compile_source(source, "operators.sericite")
                error = ctx.exception
                self.assertEqual(error.kind, "syntax_error")
                self.assertEqual(error.message, message)
                self.assertEqual(error.filename, "operators.sericite")
                self.assertEqual(error.line, 1)
                self.assertEqual(error.column, source.index(expression) + 1)

    def test_unsupported_syntax_uses_user_facing_messages(self):
        from sericite.compiler import compile_source

        cases = {
            "{x for x in [1]}": "set comprehensions are not supported",
            "(x for x in [1])": "generator expressions are not supported",
            "with x:\n    pass": "`with` statements are not supported",
            "lambda: 1": "lambda expressions are not supported",
            "assert True": "`assert` statements are not supported",
            "match x:\n    case 1:\n        pass": "`match` statements are not supported",
            "async def f():\n    pass": "async functions are not supported",
            "async def f():\n    await g()": "async functions are not supported",
        }
        for source, message in cases.items():
            with self.subTest(source=source):
                with self.assertRaises(SericiteError) as ctx:
                    compile_source(source, "syntax.sericite")
                error = ctx.exception
                self.assertEqual(error.kind, "syntax_error")
                self.assertEqual(error.message, message)
                self.assertEqual(error.filename, "syntax.sericite")
                self.assertEqual(error.line, 1)
                self.assertIsNotNone(error.column)

    def test_dunder_names_rejected(self):
        engine = SericiteEngine()
        with self.assertRaises(SericiteError):
            engine.create_root("x = __builtins__\n")
        with self.assertRaises(SericiteError):
            engine.create_root('sub = VM("x = 1")\nsub.__class__()\n')

    def test_dunder_parameters_and_exception_aliases_rejected(self):
        cases = (
            ("def f(__value):\n    pass\n", "__value"),
            ("def f(*__args):\n    pass\n", "__args"),
            ("def f(**__kwargs):\n    pass\n", "__kwargs"),
            (
                "try:\n    1 / 0\nexcept zero_division as __error:\n    pass\n",
                "__error",
            ),
        )
        for source, name in cases:
            with self.subTest(name=name):
                with self.assertRaises(SericiteError) as ctx:
                    SericiteEngine().create_root(source)
                error = ctx.exception
                expected_line = next(
                    index
                    for index, line in enumerate(source.splitlines(), start=1)
                    if name in line
                )
                self.assertEqual(error.kind, "syntax_error")
                self.assertEqual(error.message, "dunder names are not available")
                self.assertEqual(error.line, expected_line)
                expected_column = (
                    1
                    if name == "__error"
                    else source.splitlines()[expected_line - 1].index(name) + 1
                )
                self.assertEqual(error.column, expected_column)

    def test_dunder_keyword_labels_and_data_keys_allowed(self):
        source = (
            "def collect(**kwargs):\n"
            "    return kwargs\n"
            "values = collect(__hidden=1, **{'__expanded': 2})\n"
            "print(values)\n"
            "print({'__dict_key': 3}['__dict_key'])\n"
            "print('__string__')\n"
        )
        vm = SericiteEngine().create_root(source)
        self.assertEqual(
            vm.run(),
            "{'__hidden': 1, '__expanded': 2}\n3\n__string__\n",
        )

    def test_old_ffi_error_kind_is_rejected(self):
        with self.assertRaises(SericiteError) as ctx:
            SericiteEngine().create_root(
                "try:\n    pass\nexcept ffi_error:\n    pass\n"
            )
        self.assertEqual(ctx.exception.kind, "syntax_error")

    def test_reserved_names_call_only(self):
        engine = SericiteEngine()
        with self.assertRaises(SericiteError):
            engine.create_root("f = input\n")
        with self.assertRaises(SericiteError):
            engine.create_root("x = VM\n")

    def test_unsupported_attribute_rejected(self):
        engine = SericiteEngine()
        vm = engine.create_root('sub = VM("x = 1")\nsub.evil()\n')
        with self.assertRaises(SericiteError) as ctx:
            vm.run()
        self.assertEqual(ctx.exception.kind, "attribute_error")

    def test_duplicate_parameters_rejected_at_compile_time(self):
        cases = {
            "simple": ("def f(x, x):\n    return x\n", 1),
            "default": ("def f(x, x=1):\n    return x\n", 1),
            "nested": (
                "def outer():\n    def inner(x, y, x):\n        return x\n",
                2,
            ),
        }
        for name, (source, line) in cases.items():
            with self.subTest(name=name):
                with self.assertRaises(SericiteError) as ctx:
                    SericiteEngine().create_root(source)
                error = ctx.exception
                self.assertEqual(error.kind, "syntax_error")
                self.assertIn("duplicate parameter 'x'", error.message)
                self.assertEqual(error.line, line)
                self.assertEqual(
                    error.column, source.splitlines()[line - 1].rindex("x") + 1
                )

    def test_duplicate_keywords_rejected_for_functions_and_records(self):
        cases = {
            "function": (
                "def f(x):\n    return x\nf(x=1, x=2)\n",
                3,
                "x=2",
            ),
            "record": ("class P:\n    x: int\nP(x=1, x=2)\n", 3, "x=2"),
        }
        for name, (source, line, marker) in cases.items():
            with self.subTest(name=name):
                with self.assertRaises(SericiteError) as ctx:
                    SericiteEngine().create_root(source)
                error = ctx.exception
                self.assertEqual(error.kind, "syntax_error")
                self.assertIn("duplicate keyword argument 'x'", error.message)
                self.assertEqual(error.line, line)
                self.assertEqual(
                    error.column, source.splitlines()[line - 1].index(marker) + 1
                )

    def test_explicit_none_annotations_rejected_at_compile_time(self):
        cases = {
            "parameter": ("def f(x: None):\n    return x\n", 1),
            "return": ("def f() -> None:\n    return 1\n", 1),
            "field": ("class P:\n    x: None\n", 2),
            "assignment": ("x: None = 1\n", 1),
        }
        for name, (source, line) in cases.items():
            with self.subTest(name=name):
                with self.assertRaises(SericiteError) as ctx:
                    SericiteEngine().create_root(source)
                error = ctx.exception
                self.assertEqual(error.kind, "syntax_error")
                self.assertEqual(
                    error.message, "None is not a contract; omit the annotation"
                )
                self.assertEqual(error.line, line)
                self.assertEqual(
                    error.column, source.splitlines()[line - 1].index("None") + 1
                )

    def test_none_values_and_omitted_annotations_remain_valid(self):
        output = (
            SericiteEngine()
            .create_root(
                "def identity(x):\n"
                "    return x\n"
                "def default(x=None):\n"
                "    return x\n"
                "def nothing():\n"
                "    return None\n"
                "class P:\n"
                "    x\n"
                "print(identity(1), identity(None), default(), nothing(), P(None).x)\n"
            )
            .run()
        )
        self.assertEqual(output, "1 None None None None\n")

    def test_runtime_error_reported(self):
        engine = SericiteEngine()
        vm = engine.create_root("x = missing\n")
        with self.assertRaises(SericiteError) as ctx:
            vm.run()
        self.assertIn("missing", ctx.exception.message)
        self.assertEqual(vm.snapshot()["state"], "error")
        self.assertIsNotNone(vm.snapshot()["error"])

    def test_bad_add_operands(self):
        engine = SericiteEngine()
        vm = engine.create_root('x = "a" + 1\n')
        with self.assertRaises(SericiteError):
            vm.run()


class ExecSourceTests(unittest.TestCase):
    def test_module_scope_persists_across_exec(self):
        engine = SericiteEngine()
        vm = engine.create_root("x = 41")
        vm.run()
        self.assertEqual(vm.exec("x += 1\ndef answer():\n    return x"), "")
        self.assertEqual(vm.exec("print(answer())"), "42\n")

    def test_old_functions_see_new_module_bindings(self):
        engine = SericiteEngine()
        vm = engine.create_root("def get():\n    return later")
        vm.run()
        self.assertEqual(vm.exec("later = 7\nprint(get())"), "7\n")

    def test_vfs_persists_across_exec(self):
        engine = SericiteEngine()
        vm = engine.create_root("")
        vm.exec("write_file('/note.txt', 'hello')")
        self.assertEqual(vm.exec("print(read_file('/note.txt'))"), "hello\n")

    def test_exec_returns_only_new_output(self):
        engine = SericiteEngine()
        vm = engine.create_root("print('first')")
        self.assertEqual(vm.run(), "first\n")
        self.assertEqual(vm.exec("print('second')"), "second\n")
        self.assertEqual(vm.stdout(), "first\nsecond\n")

    def test_exec_recovers_from_runtime_error(self):
        engine = SericiteEngine()
        vm = engine.create_root("x = 5")
        vm.run()
        with self.assertRaises(SericiteError) as ctx:
            vm.exec('raise "boom"')
        self.assertEqual(ctx.exception.kind, "raise_error")
        self.assertEqual(vm.snapshot()["state"], "error")
        self.assertEqual(vm.exec("print(x)"), "5\n")
        self.assertEqual(vm.snapshot()["state"], "done")

    def test_exec_compile_failure_leaves_vm_untouched(self):
        engine = SericiteEngine()
        vm = engine.create_root("x = 9")
        vm.run()
        with self.assertRaises(SericiteError) as ctx:
            vm.exec("def broken(:")
        self.assertEqual(ctx.exception.kind, "syntax_error")
        self.assertEqual(vm.snapshot()["state"], "done")
        self.assertEqual(vm.exec("print(x)"), "9\n")

    def test_exec_validation_failure_is_syntax_error_and_leaves_vm_untouched(self):
        engine = SericiteEngine()
        vm = engine.create_root("x = 9")
        vm.run()
        with self.assertRaises(SericiteError) as ctx:
            vm.exec("x = __class__")
        self.assertEqual(ctx.exception.kind, "syntax_error")
        self.assertEqual(vm.snapshot()["state"], "done")
        self.assertEqual(vm.exec("print(x)"), "9\n")

    def test_exec_rejects_terminated_vm(self):
        engine = SericiteEngine()
        vm = engine.create_root("x = 1")
        vm.terminate()
        with self.assertRaises(SericiteError) as ctx:
            vm.exec("print(1)")
        self.assertEqual(ctx.exception.kind, "runtime_error")

    def test_exec_rejects_non_string_source(self):
        engine = SericiteEngine()
        vm = engine.create_root("")
        with self.assertRaises(SericiteError) as ctx:
            vm.exec(42)
        self.assertEqual(ctx.exception.kind, "type_error")

    def test_exec_replaces_pending_program(self):
        engine = SericiteEngine()
        vm = engine.create_root("print('never ran')\nx = 1")
        self.assertEqual(vm.exec("print('replacement')"), "replacement\n")
        with self.assertRaises(SericiteError) as ctx:
            vm.exec("print(x)")
        self.assertEqual(ctx.exception.kind, "name_error")
        self.assertEqual(vm.stdout(), "replacement\n")

    def test_script_level_exec_keeps_child_alive(self):
        engine = SericiteEngine()
        vm = engine.create_root(
            'sub = VM("")\n'
            'print(sub.exec("y = 10"))\n'
            'print(sub.exec("y += 5\\nprint(y)"))\n'
            "try:\n"
            '    sub.exec("raise \\"x\\"")\n'
            "except:\n"
            '    print("recovered")\n'
            'print(sub.exec("print(y + 1)"))\n'
        )
        self.assertEqual(vm.run(), "\n15\n\nrecovered\n16\n\n")

    def test_script_level_exec_keeps_vfs_with_execution_session(self):
        engine = SericiteEngine()
        vm = engine.create_root(
            "fs = VFS()\n"
            'fs.write_file("/seed.txt", "seed")\n'
            'sub = VM("", fs=fs)\n'
            "print(sub.exec(\"write_file('/made.txt', read_file('/seed.txt'))\"))\n"
            "fs = sub.take_fs()\n"
            'print(fs.read_file("/made.txt"))\n'
        )
        self.assertEqual(vm.run(), "\nseed\n")

    def test_exec_counts_against_vm_quotas(self):
        engine = SericiteEngine()
        vm = engine.create_root("", limits=None)
        before = vm.snapshot()["instruction_count"]
        vm.exec("print('metered')")
        after = vm.snapshot()["instruction_count"]
        self.assertGreater(after, before)


UNLIMITED_OPTIONS = {
    "max_instructions",
    "max_output_bytes",
    "max_total_bytes",
}
STRUCTURAL_OPTIONS = {
    "max_frames",
    "max_descendant_vms",
    "max_list_size",
    "max_dict_size",
    "max_string_bytes",
    "max_int_bits",
    "max_vm_depth",
    "max_fs_files",
    "max_fs_file_bytes",
    "max_fs_storage_bytes",
}


def unlimited_limits():
    return SericiteLimits(**{name: -1 for name in UNLIMITED_OPTIONS})


class UnlimitedLimitTests(unittest.TestCase):
    def test_host_limit_validation(self):
        for name in UNLIMITED_OPTIONS:
            with self.subTest(name=name):
                self.assertEqual(
                    getattr(SericiteLimits(**{name: -1}), name),
                    -1,
                )
        for name in UNLIMITED_OPTIONS | STRUCTURAL_OPTIONS:
            for value in (-2, True, 1.5, "1"):
                with self.subTest(name=name, value=value):
                    with self.assertRaises(SericiteError) as ctx:
                        SericiteLimits(**{name: value})
                    self.assertEqual(ctx.exception.kind, "type_error")
        for name in STRUCTURAL_OPTIONS:
            with self.subTest(name=name, value=-1):
                with self.assertRaises(SericiteError) as ctx:
                    SericiteLimits(**{name: -1})
                self.assertEqual(ctx.exception.kind, "type_error")

    def test_script_limit_validation(self):
        engine = SericiteEngine(unlimited_limits())
        options = ", ".join(f"{name}=-1" for name in sorted(UNLIMITED_OPTIONS))
        vm = engine.create_root(f'sub = VM("", {options})\nsub.dispose()')
        self.assertEqual(vm.run(), "")
        for name in STRUCTURAL_OPTIONS:
            with self.subTest(name=name):
                vm = SericiteEngine().create_root(f'sub = VM("", {name}=-1)')
                with self.assertRaises(SericiteError) as ctx:
                    vm.run()
                self.assertEqual(ctx.exception.kind, "type_error")
        for value in ("-2", "True", "1.5"):
            with self.subTest(value=value):
                vm = SericiteEngine().create_root(
                    f'sub = VM("", max_instructions={value})'
                )
                with self.assertRaises(SericiteError) as ctx:
                    vm.run()
                self.assertEqual(ctx.exception.kind, "type_error")

    def test_unlimited_limits_still_accumulate_ledgers(self):
        engine = SericiteEngine(unlimited_limits())
        vm = engine.create_root(
            "values = range(2)\ni = 0\nwhile i < 20:\n    i += 1\nprint(i)"
        )
        self.assertEqual(vm.run(), "20\n")
        self.assertGreater(vm.snapshot()["instruction_count"], 20)
        self.assertGreater(engine._contexts[0].alloc_bytes, 0)
        self.assertIsNone(engine._contexts[0].io.remaining_output_bytes)

    def test_unlimited_child_cannot_bypass_finite_parent(self):
        engine = SericiteEngine(SericiteLimits(max_instructions=100))
        vm = engine.create_root(
            'sub = VM("while True:\\n    pass", max_instructions=-1)\nsub.run()'
        )
        with self.assertRaises(SericiteError) as ctx:
            vm.run()
        self.assertEqual(ctx.exception.kind, "resource_exhausted")

    def test_finite_child_still_bounded_under_unlimited_parent(self):
        engine = SericiteEngine(unlimited_limits())
        vm = engine.create_root(
            'sub = VM("while True:\\n    pass", max_instructions=50)\nsub.run()'
        )
        with self.assertRaises(SericiteError) as ctx:
            vm.run()
        self.assertEqual(ctx.exception.kind, "resource_exhausted")
        self.assertLessEqual(engine._contexts[1].instruction_count, 51)

    def test_granted_spawn_preserves_finite_caller_ceiling(self):
        engine = SericiteEngine(unlimited_limits())
        vm = engine.create_root(
            "def spawn():\n"
            "    return VM('', max_instructions=-1)\n"
            "sub = VM('from __addon__ import spawn\\ngrandchild = spawn()', addons={'spawn': spawn}, "
            "max_instructions=100)\n"
            "sub.run()"
        )
        vm.run()
        self.assertEqual(engine._contexts[2].limits.max_instructions, 100)

    def test_unlimited_vm_creation_with_dispose(self):
        engine = SericiteEngine(unlimited_limits())
        vm = engine.create_root(
            'for i in range(1001):\n    sub = VM("")\n    sub.dispose()'
        )
        vm.run()
        self.assertEqual(vm.snapshot()["child_count"], 1001)
        self.assertEqual(engine._next_vm_id, 1002)
        self.assertEqual(set(engine._contexts), {0})


class DisposeTests(unittest.TestCase):
    def test_host_dispose_is_idempotent_and_invalidates_handle(self):
        engine = SericiteEngine()
        vm = engine.create_root("")
        vm.dispose()
        vm.dispose()
        self.assertEqual(repr(vm), "<VM state=disposed>")
        self.assertEqual(engine._contexts, {})
        calls = (
            lambda: vm.run(),
            lambda: vm.exec("pass"),
            lambda: vm.snapshot(),
            lambda: vm.stdout(),
            lambda: vm.terminate(),
            lambda: vm.read_file("/x"),
        )
        for call in calls:
            with self.subTest(call=call):
                with self.assertRaises(SericiteError) as ctx:
                    call()
                self.assertEqual(ctx.exception.kind, "runtime_error")

    def test_script_dispose_is_idempotent_and_stale_methods_fail(self):
        engine = SericiteEngine()
        vm = engine.create_root(
            'sub = VM("x = 1")\n'
            "sub.run()\n"
            "sub.dispose()\n"
            "sub.dispose()\n"
            "print(sub)\n"
            "try:\n"
            "    sub.snapshot()\n"
            "except runtime_error:\n"
            '    print("stale rejected")'
        )
        self.assertEqual(
            vm.run(),
            "<VM state=disposed>\nstale rejected\n",
        )
        self.assertEqual(vm.snapshot()["child_count"], 1)
        self.assertEqual(set(engine._contexts), {0})

    def test_dispose_accepts_nonterminal_and_terminal_states(self):
        engine = SericiteEngine()
        ready = engine.create_root("x = 1")
        ready.dispose()
        self.assertEqual(repr(ready), "<VM state=disposed>")

        waiting = engine.create_root("input()")
        waiting.step()
        self.assertEqual(waiting.snapshot()["state"], "waiting_input")
        waiting.dispose()
        self.assertEqual(repr(waiting), "<VM state=disposed>")

        failed = engine.create_root("1 / 0")
        with self.assertRaises(SericiteError):
            failed.run()
        self.assertEqual(failed.snapshot()["state"], "error")
        failed.dispose()

        exhausted = engine.create_root(
            "while True:\n    pass",
            limits=SericiteLimits(max_instructions=10),
        )
        with self.assertRaises(SericiteError):
            exhausted.run()
        self.assertEqual(exhausted.snapshot()["state"], "resource_exhausted")
        exhausted.dispose()
        self.assertEqual(engine._contexts, {})

    def test_dispose_cascades_to_live_descendants(self):
        engine = SericiteEngine()
        root = engine.create_root('sub = VM("inner = VM(\\"\\")")\nsub.run()')
        root.run()
        self.assertEqual(engine._contexts[0].live_descendant_count, 2)
        self.assertEqual(engine._contexts[1].live_descendant_count, 1)
        child = VMHandle(engine, 1)
        grandchild = VMHandle(engine, 2)
        child.dispose()
        self.assertEqual(set(engine._contexts), {0})
        self.assertEqual(engine._contexts[0].child_ids, set())
        self.assertEqual(engine._contexts[0].live_descendant_count, 0)
        self.assertEqual(repr(child), "<VM state=disposed>")
        self.assertEqual(repr(grandchild), "<VM state=disposed>")
        root.dispose()
        self.assertEqual(engine._contexts, {})

    def test_running_vm_can_dispose_itself_without_running_finally(self):
        engine = SericiteEngine()
        root = engine.create_root(
            "def get_vm():\n"
            "    return sub\n"
            "sub = VM(\n"
            "    'from __addon__ import get_vm\\n'\n"
            "    'me = get_vm()\\n'\n"
            "    'try:\\n'\n"
            "    '    me.dispose()\\n'\n"
            "    'finally:\\n'\n"
            "    '    print(\"finally\")\\n',\n"
            "    addons={'get_vm': get_vm},\n"
            ")\n"
            "sub.run()\n"
            "print(sub)"
        )
        self.assertEqual(root.run(), "<VM state=disposed>\n")
        self.assertEqual(set(engine._contexts), {0})

    def test_unreachable_vms_and_self_cycles_are_collected(self):
        engine = SericiteEngine()
        root = engine.create_root(
            "def make():\n    sub = VM('')\nfor i in range(3):\n    make()"
        )
        root.run()
        gc.collect()
        self.assertEqual(set(engine._contexts), {0})
        self.assertEqual(engine._contexts[0].child_ids, set())
        self.assertEqual(engine._contexts[0].live_descendant_count, 0)
        root.dispose()

        root = engine.create_root(
            "def get_vm():\n"
            "    return vm_a\n"
            "vm_a = VM('from __addon__ import get_vm\\nself = get_vm()', addons={'get_vm': get_vm})\n"
            "vm_a.run()"
        )
        root.run()
        root_id = root.snapshot()["vm_id"]
        root_ref = weakref.ref(engine._contexts[root_id])
        child_ref = weakref.ref(engine._contexts[root_id + 1])
        self.assertEqual(set(engine._contexts), {root_id, root_id + 1})
        del root
        gc.collect()
        self.assertIsNone(root_ref())
        self.assertIsNone(child_ref())
        self.assertEqual(engine._contexts, {})

    def test_cross_vm_handle_cycle_is_collected(self):
        engine = SericiteEngine()
        root = engine.create_root(
            "def get_a():\n"
            "    return a\n"
            "def get_b():\n"
            "    return b\n"
            "a = VM('from __addon__ import get_b\\nb = get_b()', addons={'get_b': get_b})\n"
            "b = VM('from __addon__ import get_a\\na = get_a()', addons={'get_a': get_a})\n"
            "a.run()\n"
            "b.run()"
        )
        root.run()
        refs = [weakref.ref(engine._contexts[vm_id]) for vm_id in engine._contexts]
        self.assertEqual(len(refs), 3)
        del root
        gc.collect()
        self.assertTrue(all(ref() is None for ref in refs))
        self.assertEqual(engine._contexts, {})

    def test_gc_of_unreachable_subtree_refunds_surviving_ancestor(self):
        engine = SericiteEngine()
        root = engine.create_root(
            "def make():\n"
            "    def get_middle():\n"
            "        return middle\n"
            "    middle = VM(\n"
            "        'from __addon__ import get_middle\\nself = get_middle()\\nchild = VM(\"\")',\n"
            "        addons={'get_middle': get_middle},\n"
            "    )\n"
            "    middle.run()\n"
            "make()"
        )
        root.run()
        self.assertEqual(engine._contexts[0].live_descendant_count, 2)
        gc.collect()
        self.assertEqual(set(engine._contexts), {0})
        self.assertEqual(engine._contexts[0].live_descendant_count, 0)

    def test_running_descendant_can_dispose_its_ancestor(self):
        inner_source = "from __addon__ import get_parent\nparent = get_parent()\nparent.dispose()\nprint('inner after')"
        middle_source = (
            "from __addon__ import get_middle\n"
            "middle_handle = get_middle()\n"
            "def get_parent():\n"
            "    return middle_handle\n"
            f"inner = VM({inner_source!r}, addons={{'get_parent': get_parent}})\n"
            "inner.run()\n"
            "print('middle after')"
        )
        engine = SericiteEngine()
        root = engine.create_root(
            "def get_middle():\n"
            "    return middle\n"
            f"middle = VM({middle_source!r}, addons={{'get_middle': get_middle}})\n"
            "middle.run()\n"
            "print(middle)\n"
            "print('outer after')"
        )
        self.assertEqual(root.run(), "<VM state=disposed>\nouter after\n")
        self.assertEqual(set(engine._contexts), {0})

    def test_handle_aliases_and_live_descendants_retain_contexts(self):
        engine = SericiteEngine()
        root = engine.create_root('sub = VM("")')
        root.run()
        alias = VMHandle(engine, 0)
        child = VMHandle(engine, 1)
        del root
        gc.collect()
        self.assertEqual(alias.snapshot()["state"], "done")
        self.assertEqual(set(engine._contexts), {0, 1})
        del alias
        gc.collect()
        self.assertEqual(set(engine._contexts), {0, 1})
        child.dispose()
        gc.collect()
        self.assertEqual(engine._contexts, {})

    def test_live_descendant_quota_is_refunded_by_gc_and_dispose(self):
        engine = SericiteEngine(SericiteLimits(max_descendant_vms=1))
        root = engine.create_root("def make():\n    sub = VM('')")
        root.run()
        for _ in range(3):
            root.exec("make()")
            gc.collect()
            self.assertEqual(set(engine._contexts), {0})

        root.exec('sub = VM("")')
        with self.assertRaises(SericiteError) as ctx:
            root.exec("make()")
        self.assertEqual(ctx.exception.kind, "resource_exhausted")
        root.exec("sub.dispose()")
        root.exec("make()")
        gc.collect()
        self.assertEqual(set(engine._contexts), {0})
        self.assertEqual(root.snapshot()["child_count"], 5)
        self.assertEqual(engine._next_vm_id, 6)
        self.assertGreater(engine._contexts[0].instruction_count, 0)
        self.assertGreater(engine._contexts[0].alloc_bytes, 0)

        root.dispose()
        replacement = engine.create_root("")
        self.assertEqual(replacement.snapshot()["vm_id"], 6)

    def test_escaped_function_with_disposed_home_fails_cleanly(self):
        child_source = (
            "from __addon__ import capture\ndef f():\n    print('from f')\ncapture(f)"
        )
        parent_source = (
            "from __addon__ import capture\n"
            f"child = VM({child_source!r}, addons={{'capture': capture}})\n"
            "child.run()"
        )
        root_source = f"""
box = []
def capture(value):
    box.append(value)
parent = VM({parent_source!r}, addons={{"capture": capture}})
parent.run()
parent.dispose()
other = VM("from __addon__ import f\\nf()", addons={{"f": box[0]}})
try:
    other.run()
except runtime_error as e:
    print(e.message)
print("root alive")
"""
        engine = SericiteEngine()
        root = engine.create_root(root_source)
        self.assertEqual(root.run(), "VM home has been disposed\nroot alive\n")
        self.assertEqual(root.snapshot()["state"], "done")

    def test_missing_accounting_ancestor_is_an_explicit_internal_error(self):
        engine = SericiteEngine()
        with self.assertRaises(SericiteError) as ctx:
            engine._resolve_account(999)
        self.assertEqual(ctx.exception.kind, "internal_error")

    def test_child_vm_quota_is_removed(self):
        with self.assertRaises(TypeError):
            SericiteLimits(max_child_vms=1)
        root = SericiteEngine().create_root('sub = VM("", max_child_vms=1)')
        with self.assertRaises(SericiteError) as ctx:
            root.run()
        self.assertEqual(ctx.exception.kind, "type_error")


if __name__ == "__main__":
    unittest.main()
