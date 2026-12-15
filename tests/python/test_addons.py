from __future__ import annotations

import unittest

from sericite import SericiteEngine, SericiteError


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


if __name__ == "__main__":
    unittest.main()
