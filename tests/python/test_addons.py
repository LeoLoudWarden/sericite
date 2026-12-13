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

        vm = engine.create_root(
            f"from __addon__ import double\nprint(double({1 << 200}))\n",
            addons={"double": lambda value: value * 2},
        )
        self.assertEqual(vm.run(), f"{1 << 201}\n")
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

        vm = engine.create_root(
            "from __addon__ import fail\nfail()\n", addons={"fail": fail_host}
        )
        with self.assertRaises(SericiteError) as caught:
            vm.run()
        self.assertEqual(caught.exception.kind, "host_error")
        self.assertNotIn("secret host text", caught.exception.message)
        vm.dispose()

        vm = engine.create_root(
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
        vm.dispose()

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
        second = engine.create_root(
            "from __addon__ import value\nprint(value())\n", addons={"value": lambda: 2}
        )
        self.assertEqual(first.run(), "1\n")
        self.assertEqual(second.run(), "2\n")
        first.dispose()
        second.dispose()

        with self.assertRaises(SericiteError):
            engine.create_root("print(1)\n", addons={"__private": lambda: None})
        with self.assertRaises(SericiteError):
            engine.create_root("print(1)\n", addons={"value": 42})


if __name__ == "__main__":
    unittest.main()
