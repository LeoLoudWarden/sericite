from __future__ import annotations

import struct
import unittest

from sericite import SericiteEngine, SericiteError, SericiteLimits
from sericite._wasm.host import WasmHost


class PythonAddonTests(unittest.TestCase):
    def test_nested_values_and_bigints(self) -> None:
        engine = SericiteEngine()

        def combine(data, scale):
            return {"answer": [sum(data["items"]) * scale, "绢"]}

        vm = engine.create_root(
            "from __addon__ import combine\nprint(combine({'items': [1, 2]}, scale=3))\n",
            addons={"combine": combine},
        )
        self.assertEqual(vm.run(), "{'answer': [9, '绢']}\n")
        vm.dispose()

        vm = SericiteEngine().create_root(
            f"from __addon__ import double\nprint(double({1 << 200}))\n",
            addons={"double": lambda value: value * 2},
        )
        self.assertEqual(vm.run(), f"{1 << 201}\n")
        vm.dispose()

    def test_returned_integer_bits_are_limited(self) -> None:
        cases = {
            "direct": 1024,
            "negative": -(1 << 5000),
            "nested": {"values": [1 << 5000]},
        }
        for name, returned in cases.items():
            with self.subTest(name=name):
                vm = SericiteEngine(
                    limits=SericiteLimits(max_work=None, max_integer_bits=8)
                ).create_root(
                    "from __addon__ import produce\nproduce()\n",
                    addons={"produce": lambda returned=returned: returned},
                )
                with self.assertRaises(SericiteError) as caught:
                    vm.run()
                self.assertEqual(caught.exception.kind, "resource_exhausted")
                self.assertEqual(
                    caught.exception.message, "integer size limit exceeded"
                )
                self.assertEqual(vm.state, "resource_exhausted")
                vm.dispose()

        vm = SericiteEngine(
            limits=SericiteLimits(max_work=None, max_integer_bits=8)
        ).create_root(
            "from __addon__ import produce\nprint(produce())\n",
            addons={"produce": lambda: [255, -255, 0]},
        )
        self.assertEqual(vm.run(), "[255, -255, 0]\n")
        vm.dispose()

    def test_returned_invalid_dict_keys_are_catchable_addon_errors(self) -> None:
        for returned in ({1.5: 1}, {float("nan"): 1}, {(1.0,): 1}):
            with self.subTest(returned=returned):
                vm = SericiteEngine().create_root(
                    "from __addon__ import produce\n"
                    "try:\n"
                    "    produce()\n"
                    "except addon_error:\n"
                    "    print('caught')\n",
                    addons={"produce": lambda returned=returned: returned},
                )
                self.assertEqual(vm.run(), "caught\n")
                vm.dispose()

    def test_tuple_dict_keys_round_trip_through_addons(self) -> None:
        vm = SericiteEngine().create_root(
            "from __addon__ import identity\n"
            "print(identity({(1, 'x'): [None, (True, 2)]}))\n",
            addons={"identity": lambda value: value},
        )
        self.assertEqual(vm.run(), "{(1, 'x'): [None, (True, 2)]}\n")
        vm.dispose()

    def test_float_decomposition_preserves_host_nan_payload(self) -> None:
        value = struct.unpack("<d", bytes.fromhex("010000000000f87f"))[0]
        vm = SericiteEngine().create_root(
            "from __addon__ import produce\nprint(tuple.from_float(produce()))\n",
            addons={"produce": lambda: value},
        )
        self.assertEqual(vm.run(), "(0, 2047, 2251799813685249)\n")
        vm.dispose()

    def test_python_key_collisions_do_not_invoke_the_addon(self) -> None:
        for expression in (
            "{1: 'integer', True: 'boolean'}",
            "{(1,): 'integer', (True,): 'boolean'}",
        ):
            with self.subTest(expression=expression):
                calls = []
                vm = SericiteEngine().create_root(
                    "from __addon__ import inspect\n"
                    "try:\n"
                    f"    inspect({expression})\n"
                    "except addon_error:\n"
                    "    print('caught')\n",
                    addons={"inspect": lambda value, calls=calls: calls.append(value)},
                )
                self.assertEqual(vm.run(), "caught\n")
                self.assertEqual(calls, [])
                vm.dispose()

    def test_unicode_addon_names_use_core_identifier_rules(self) -> None:
        engine = SericiteEngine()
        vm = engine.create_root(
            "from __addon__ import 加倍\nprint(加倍(21))\n",
            addons={"加倍": lambda value: value * 2},
        )
        self.assertEqual(vm.run(), "42\n")
        vm.dispose()

        for name in ("不是 名字", "__隐藏", "🙂"):
            with self.subTest(name=name), self.assertRaises(SericiteError) as caught:
                SericiteEngine().create_root("", addons={name: lambda: None})
            self.assertEqual(caught.exception.kind, "type_error")

    def test_unicode_addon_name_is_preserved_in_host_failure(self) -> None:
        def fail():
            raise ValueError("secret")

        vm = SericiteEngine().create_root(
            "from __addon__ import 加倍\n加倍()\n", addons={"加倍": fail}
        )
        with self.assertRaises(SericiteError) as caught:
            vm.run()
        self.assertEqual(caught.exception.kind, "host_error")
        self.assertIn("加倍", caught.exception.message)
        self.assertIn("ValueError", caught.exception.message)
        self.assertNotIn("secret", caught.exception.message)
        vm.dispose()

    def test_builtin_addon_name_can_be_imported_with_alias(self) -> None:
        engine = SericiteEngine()
        vm = engine.create_root(
            "from __addon__ import len as host_len\nprint(host_len([1, 2, 3]))\n",
            addons={"len": len},
        )
        self.assertEqual(vm.run(), "3\n")
        vm.dispose()

        with self.assertRaises(SericiteError) as caught:
            SericiteEngine().create_root(
                "from __addon__ import len\n", addons={"len": len}
            )
        self.assertEqual(caught.exception.kind, "syntax_error")

    def test_bound_vm_run_resumes_nested_host_calls(self) -> None:
        engine = SericiteEngine()
        source = (
            "from __addon__ import double\n"
            "child = VM(\"from __addon__ import double\\nprint(double(21))\", addons={'double': double})\n"
            "run = child.run\n"
            "print(run(), end='')\n"
        )
        vm = engine.create_root(source, addons={"double": lambda value: value * 2})
        self.assertEqual(vm.run(), "42\n")
        vm.dispose()

    def test_callback_arguments_are_independent_copies(self) -> None:
        engine = SericiteEngine()

        def mutate(data):
            data["items"].append(2)
            return data

        vm = engine.create_root(
            "from __addon__ import mutate\noriginal = {'items': [1]}\nresult = mutate(original)\nprint(original)\nprint(result)\n",
            addons={"mutate": mutate},
        )
        self.assertEqual(vm.run(), "{'items': [1]}\n{'items': [1, 2]}\n")
        vm.dispose()

    def test_addon_survives_regrant_and_exec(self) -> None:
        engine = SericiteEngine()
        source = (
            "from __addon__ import double\n"
            "child = VM(\"from __addon__ import double\\nprint(double(21))\", addons={'double': double})\n"
            "print(child.run(), end='')\n"
            "print(child.exec('print(double(42))'), end='')\n"
        )
        vm = engine.create_root(source, addons={"double": lambda value: value * 2})
        self.assertEqual(vm.run(), "42\n84\n")
        vm.dispose()

    def test_root_exec_resumes_host_addon_call(self) -> None:
        vm = SericiteEngine().create_root(
            "from __addon__ import cb\nx = 1\n", addons={"cb": lambda: 3}
        )
        self.assertEqual(vm.run(), "")
        self.assertEqual(vm.exec("print(cb())"), "3\n")
        vm.dispose()

    def test_script_addon_uses_definition_home_for_all_workspace_operations(
        self,
    ) -> None:
        source = '''write_file("/secret.txt", "parent secret")

def use_parent_workspace():
    make_dir("/tree/nested")
    write_file("/tree/nested/a.txt", "A")
    rename_file("/tree/nested/a.txt", "/tree/nested/b.txt")
    copy_file("/tree/nested/b.txt", "/tree/nested/c.txt")
    delete_file("/tree/nested/b.txt")
    copy_dir("/tree", "/copy")
    rename_dir("/copy", "/moved")
    delete_dir("/tree")
    write_file("/from-addon.txt", "written")
    return [read_file("/secret.txt"), path_exists("/from-addon.txt"), list_dir("/moved/nested"), read_file("/moved/nested/c.txt")]

child = VM("""
from __addon__ import use_parent_workspace
write_file("/secret.txt", "child secret")
print(use_parent_workspace())
print(read_file("/secret.txt"))
print(path_exists("/from-addon.txt"))
""", addons={"use_parent_workspace": use_parent_workspace})
print(child.run(), end="")
child.dispose()
print(read_file("/secret.txt"))
print(read_file("/from-addon.txt"))
print(read_file("/moved/nested/c.txt"))
print(path_exists("/tree"))
'''
        vm = SericiteEngine().create_root(source)
        self.assertEqual(
            vm.run(),
            "['parent secret', True, ['c.txt'], 'A']\n"
            "child secret\n"
            "False\n"
            "parent secret\n"
            "written\n"
            "A\n"
            "False\n",
        )
        vm.dispose()

    def test_regranted_script_addon_keeps_original_workspace(self) -> None:
        second_source = (
            "from __addon__ import read_parent_file\n"
            "write_file('/secret.txt', 'second secret')\n"
            "print(read_parent_file('/secret.txt'))\n"
            "print(read_file('/secret.txt'))\n"
        )
        first_source = (
            "from __addon__ import read_parent_file as granted\n"
            "write_file('/secret.txt', 'first secret')\n"
            f"second = VM({second_source!r}, "
            "addons={'read_parent_file': granted})\n"
            "print(second.run(), end='')\n"
            "second.dispose()\n"
        )
        source = (
            "write_file('/secret.txt', 'parent secret')\n"
            "def read_parent_file(path):\n"
            "    return read_file(path)\n"
            f"first = VM({first_source!r}, "
            "addons={'read_parent_file': read_parent_file})\n"
            "print(first.run(), end='')\n"
            "first.dispose()\n"
            "print(read_file('/secret.txt'))\n"
        )
        vm = SericiteEngine().create_root(source)
        self.assertEqual(vm.run(), "parent secret\nsecond secret\nparent secret\n")
        vm.dispose()

    def test_regranted_script_addon_cannot_use_detached_home_workspace(self) -> None:
        source = '''granted = None

def install(callable):
    global granted
    granted = callable

target = VM("""
write_file("/secret.txt", "target secret")
def read_target_file(path):
    return read_file(path)
from __addon__ import install
install(read_target_file)
""", addons={"install": install})
target.run()
workspace = target.take_fs()
print(workspace.read_file("/secret.txt"))
consumer = VM("""
from __addon__ import read_target_file
try:
    read_target_file("/secret.txt")
except runtime_error as error:
    print(error.kind)
print("consumer alive")
""", addons={"read_target_file": granted})
print(consumer.run(), end="")
'''
        vm = SericiteEngine().create_root(source)
        self.assertEqual(vm.run(), "target secret\nruntime_error\nconsumer alive\n")
        vm.dispose()

    def test_callback_error_contract(self) -> None:
        engine = SericiteEngine()

        def fail_contract():
            raise SericiteError("invalid", kind="conversion_error")

        vm = engine.create_root(
            "from __addon__ import fail\nfail()\n", addons={"fail": fail_contract}
        )
        with self.assertRaises(SericiteError) as caught:
            vm.run()
        self.assertEqual(caught.exception.kind, "conversion_error")
        vm.dispose()

        def fail_host():
            raise ValueError("secret host text")

        vm = SericiteEngine().create_root(
            "from __addon__ import fail\nfail()\n", addons={"fail": fail_host}
        )
        with self.assertRaises(SericiteError) as caught:
            vm.run()
        self.assertEqual(caught.exception.kind, "host_error")
        self.assertNotIn("secret host text", caught.exception.message)
        vm.dispose()

        vm = SericiteEngine().create_root(
            "from __addon__ import invalid\ninvalid()\n",
            addons={"invalid": lambda: object()},
        )
        with self.assertRaises(SericiteError) as caught:
            vm.run()
        self.assertEqual(caught.exception.kind, "addon_error")
        vm.dispose()

    def test_base_exception_propagates_and_session_can_dispose(self) -> None:
        class Interrupt(BaseException):
            pass

        engine = SericiteEngine()

        def interrupt():
            raise Interrupt()

        vm = engine.create_root(
            "from __addon__ import interrupt\ninterrupt()\n",
            addons={"interrupt": interrupt},
        )
        with self.assertRaises(Interrupt):
            vm.run()
        self.assertEqual(vm.state, "waiting_host_call")
        self.assertEqual(vm.view().state, "waiting_host_call")
        self.assertEqual(vm.state, "waiting_host_call")
        self.assertEqual(vm.snapshot()["state"], "waiting_host_call")
        self.assertEqual(vm.state, "waiting_host_call")
        vm.dispose()

    def test_resource_and_invalid_contract_kinds(self) -> None:
        engine = SericiteEngine()

        def exhausted():
            raise SericiteError("budget", kind="resource_exhausted")

        vm = engine.create_root(
            "from __addon__ import exhausted\nexhausted()\n",
            addons={"exhausted": exhausted},
        )
        with self.assertRaises(SericiteError) as caught:
            vm.run()
        self.assertEqual(caught.exception.kind, "resource_exhausted")
        self.assertEqual(vm.state, "resource_exhausted")
        vm.dispose()

        for kind in ("file_error", "compile_resource_exhausted", "unknown"):
            with self.subTest(kind=kind):

                def invalid_kind(kind=kind):
                    raise SericiteError("invalid", kind=kind)

                vm = SericiteEngine().create_root(
                    "from __addon__ import invalid\ninvalid()\n",
                    addons={"invalid": invalid_kind},
                )
                with self.assertRaises(SericiteError) as caught:
                    vm.run()
                self.assertEqual(caught.exception.kind, "host_error")
                vm.dispose()

    def test_host_error_names_addon_without_leaking_exception_text(self) -> None:
        engine = SericiteEngine()

        def fail():
            raise ValueError("secret host text")

        vm = engine.create_root(
            "from __addon__ import fail\nfail()\n", addons={"fail": fail}
        )
        with self.assertRaises(SericiteError) as caught:
            vm.run()
        self.assertIn("fail", caught.exception.message)
        self.assertIn("ValueError", caught.exception.message)
        self.assertNotIn("secret host text", caught.exception.message)
        vm.dispose()

    def test_other_root_can_run_during_callback(self) -> None:
        engine = SericiteEngine()
        other = SericiteEngine().create_root("print('other')\n")

        def call_other():
            return other.run()

        vm = engine.create_root(
            "from __addon__ import call_other\nprint(call_other())\n",
            addons={"call_other": call_other},
        )
        self.assertEqual(vm.run(), "other\n\n")
        vm.dispose()
        other.dispose()

    def test_same_vm_reentry_is_rejected(self) -> None:
        engine = SericiteEngine()
        holder = {}

        def reenter():
            try:
                holder["vm"].run()
            except SericiteError as error:
                return error.kind
            return "unexpected"

        vm = engine.create_root(
            "from __addon__ import reenter\nprint(reenter())\n",
            addons={"reenter": reenter},
        )
        holder["vm"] = vm
        self.assertEqual(vm.run(), "runtime_error\n")
        vm.dispose()

    def test_multiple_roots_and_registration_validation(self) -> None:
        engine = SericiteEngine()
        first = engine.create_root(
            "from __addon__ import value\nprint(value())\n", addons={"value": lambda: 1}
        )
        second = SericiteEngine().create_root(
            "from __addon__ import value\nprint(value())\n", addons={"value": lambda: 2}
        )
        self.assertEqual(first.run(), "1\n")
        self.assertEqual(second.run(), "2\n")
        first.dispose()
        second.dispose()

        with self.assertRaises(SericiteError):
            SericiteEngine().create_root(
                "print(1)\n", addons={"__private": lambda: None}
            )
        with self.assertRaises(SericiteError):
            SericiteEngine().create_root("print(1)\n", addons={"value": 42})


class AddonNameValidationTests(unittest.TestCase):
    def test_internal_validator_uses_the_core_identifier_rules(self) -> None:
        host = WasmHost()
        cases = (
            ("valid", True),
            ("_private", True),
            ("加倍", True),
            ("á", True),
            ("bad-name", False),
            ("__hidden", False),
            ("不是 名字", False),
            ("🙂", False),
            ("́", False),
            ("", False),
            ("\ud800", False),
        )
        for name, expected in cases:
            with self.subTest(name=name):
                self.assertEqual(host.is_valid_addon_name(name), expected)


if __name__ == "__main__":
    unittest.main()
