from __future__ import annotations

import math
import struct
import unittest
from unittest.mock import Mock, patch

from wasmtime import Trap

from sericite import CompileLimits, SericiteEngine, SericiteError, SericiteLimits
from sericite._wasm.codec import (
    MAGIC,
    ContractFailure,
    HostCall,
    HostFailure,
    decode_host_call,
    decode_response,
    decode_text_list,
    decode_value,
    encode_contract_failure,
    encode_host_call,
    encode_host_failure,
    encode_response,
    encode_value,
)
from sericite._wasm.host import WasmHost


def nested_host_value(depth):
    value = None
    for _ in range(depth):
        value = [value]
    return value


class ValueCodecTests(unittest.TestCase):
    def test_scalar_container_and_bigint_round_trips(self) -> None:
        values = [
            None,
            False,
            True,
            0,
            42,
            -(1 << 200),
            1.5,
            "绢🙂",
            [1, (2, "x")],
            {"a": [1, 2], "nested": (None, True)},
        ]
        for value in values:
            with self.subTest(value=value):
                self.assertEqual(decode_value(encode_value(value)), value)

    def test_float_bits_are_preserved(self) -> None:
        value = struct.unpack("<d", bytes.fromhex("010000000000f87f"))[0]
        encoded = encode_value(value)
        decoded = decode_value(encoded)
        self.assertEqual(struct.pack("<d", decoded), struct.pack("<d", value))

    def test_depth_limit_counts_user_containers(self) -> None:
        for leaf, depth in ((None, 64), ([], 63)):
            with self.subTest(leaf=leaf):
                value = leaf
                for _ in range(depth):
                    value = [value]
                self.assertEqual(decode_value(encode_value(value)), value)
                with self.assertRaises(ValueError):
                    encode_value([value])

    def test_host_call_envelopes_do_not_consume_user_depth(self) -> None:
        value = None
        for _ in range(64):
            value = [value]
        call = HostCall(1, 2, "identity", [value], {"value": value})
        self.assertEqual(decode_host_call(encode_host_call(call)), call)
        with self.assertRaises(ValueError):
            encode_host_call(HostCall(1, 2, "identity", [[value]], {}))
        with self.assertRaises(ValueError):
            encode_host_call(HostCall(1, 2, "identity", [], {"value": [value]}))

    def test_dict_keys_follow_the_transfer_whitelist(self) -> None:
        for key in ((), (1, "x"), (None, (True, 2))):
            with self.subTest(key=key):
                self.assertEqual(decode_value(encode_value({key: 1})), {key: 1})
        for key in (1.5, math.nan, (1.0,), ((1,), float("nan"))):
            with self.subTest(key=key), self.assertRaises(ValueError):
                encode_value({key: 1})
        tuple_key = b"\x08\x01\x00\x00\x00\x07\x00\x00\x00\x00\x00"
        self.assertEqual(decode_value(tuple_key), {(): None})
        list_key = b"\x08\x01\x00\x00\x00\x06\x00\x00\x00\x00\x00"
        nan_key = b"\x08\x01\x00\x00\x00\x04\x01\x00\x00\x00\x00\xf8\x7f\x00"
        float_key = b"\x08\x01\x00\x00\x00" + encode_value(1.5) + encode_value(1)
        float_in_tuple_key = (
            b"\x08\x01\x00\x00\x00" + encode_value((1.0,)) + encode_value(1)
        )
        for payload in (list_key, nan_key, float_key, float_in_tuple_key):
            with self.subTest(payload=payload), self.assertRaises(ValueError):
                decode_value(payload)

    def test_host_decoding_marks_python_key_collisions(self) -> None:
        entries = (
            encode_value(1)
            + encode_value("integer")
            + encode_value(True)
            + encode_value("boolean")
        )
        payload = b"\x08\x02\x00\x00\x00" + entries
        with self.assertRaisesRegex(ValueError, "distinct Sericite keys"):
            decode_value(payload)
        name = b"inspect"
        request = (
            MAGIC
            + b"\x01"
            + struct.pack("<QQ", 1, 2)
            + len(name).to_bytes(4, "little")
            + name
            + b"\x06\x01\x00\x00\x00"
            + payload
            + b"\x08\x00\x00\x00\x00"
        )
        call = decode_host_call(request)
        self.assertEqual((call.call_id, call.callback_id, call.name), (1, 2, "inspect"))
        self.assertIsNotNone(call.representation_error)
        with self.assertRaises(ValueError):
            decode_host_call(request + b"trailing")

    def test_host_call_encoder_shares_one_node_budget(self) -> None:
        with patch("sericite._wasm.codec.MAX_NODES", 100):
            encode_host_call(HostCall(1, 2, "x", [None] * 60, {}))
            encode_host_call(
                HostCall(
                    1,
                    2,
                    "x",
                    [],
                    {str(index): None for index in range(20)},
                )
            )
            with self.assertRaises(ValueError):
                encode_host_call(
                    HostCall(
                        1,
                        2,
                        "x",
                        [None] * 60,
                        {str(index): None for index in range(20)},
                    )
                )

    def test_malformed_text_lists_are_rejected(self) -> None:
        for payload in (b"\x01", b"\x02\x00\x00\x00x", b"\x01\x00\x00\x00\xff"):
            with self.subTest(payload=payload), self.assertRaises(ValueError):
                decode_text_list(payload)

    def test_host_call_and_failure_shapes(self) -> None:
        call = HostCall(3, 7, "double", [21], {"scale": 2})
        self.assertEqual(decode_host_call(encode_host_call(call)), call)
        contract = ContractFailure("conversion_error", "invalid")
        self.assertEqual(decode_response(encode_contract_failure(contract)), contract)
        failure = HostFailure("ValueError")
        self.assertEqual(decode_response(encode_host_failure(failure)), failure)

    def test_malformed_values_are_rejected(self) -> None:
        with self.assertRaises(ValueError):
            decode_value(b"bad")
        with self.assertRaises(ValueError):
            decode_value(b"SCV1\x03")
        with self.assertRaises(ValueError):
            decode_value(encode_value(1) + b"trailing")
        with self.assertRaises(ValueError):
            decode_host_call(encode_host_call(HostCall(0, 0, "x", [], {})) + b"x")
        with self.assertRaises(ValueError):
            encode_value(object())


class MalformedCoreResponseTests(unittest.TestCase):
    def test_host_call_decode_failure_is_internal_and_poisons_host(self) -> None:
        vm = SericiteEngine().create_root(
            "from __addon__ import identity\nidentity(1)\n",
            addons={"identity": lambda value: value},
        )
        with (
            patch(
                "sericite._wasm.host.decode_host_call",
                side_effect=ValueError("secret"),
            ),
            self.assertRaises(SericiteError) as caught,
        ):
            vm.run()
        self.assertEqual(caught.exception.kind, "internal_error")
        self.assertNotIn("secret", caught.exception.message)
        self.assertTrue(vm._host._poisoned)

        other = SericiteEngine().create_root("print('alive')")
        self.assertEqual(other.run(), "alive\n")

    def test_text_list_decode_failures_are_internal_and_poison_host(self) -> None:
        for kind in ("vm", "vfs"):
            with self.subTest(kind=kind):
                engine = SericiteEngine()
                target = engine.create_root("") if kind == "vm" else engine.create_vfs()
                with (
                    patch(
                        "sericite._api.decode_text_list",
                        side_effect=ValueError("secret"),
                    ),
                    self.assertRaises(SericiteError) as caught,
                ):
                    target.list_dir("/")
                self.assertEqual(caught.exception.kind, "internal_error")
                self.assertNotIn("secret", caught.exception.message)
                self.assertTrue(target._host._poisoned)


class PoisonedPublicApiTests(unittest.TestCase):
    def test_vm_failure_is_stable_and_finally_dispose_is_local(self) -> None:
        vm = SericiteEngine().create_root("print('before')")
        vm._host._poison("WASM engine trapped")
        with self.assertRaises(SericiteError) as caught:
            vm.run()
        self.assertEqual(caught.exception.kind, "internal_error")
        self.assertEqual(caught.exception.message, "WASM engine trapped")
        self.assertNotIn("secret trap detail", str(caught.exception))
        for operation in (
            lambda: vm.state,
            vm.run,
            vm.view,
            vm.snapshot,
        ):
            with (
                self.subTest(operation=operation),
                self.assertRaises(SericiteError) as failed,
            ):
                operation()
            self.assertEqual(failed.exception.message, "WASM engine trapped")
        with self.assertRaises(SericiteError) as preserved:
            try:
                vm.run()
            finally:
                vm.dispose()
        self.assertEqual(preserved.exception.message, "WASM engine trapped")
        self.assertTrue(vm.disposed)
        vm.dispose()
        other = SericiteEngine().create_root("print('alive')")
        self.assertEqual(other.run(), "alive\n")
        other.dispose()

    def test_vfs_failure_allows_local_idempotent_dispose(self) -> None:
        vfs = SericiteEngine().create_vfs()
        vfs._host._poison("WASM engine trapped")
        with self.assertRaises(SericiteError) as caught:
            vfs.list_dir("/")
        self.assertEqual(caught.exception.message, "WASM engine trapped")
        with self.assertRaises(SericiteError):
            vfs.path_exists("/")
        vfs.dispose()
        self.assertTrue(vfs.disposed)
        vfs.dispose()


class HostCallDriverTests(unittest.TestCase):
    def open_host(
        self,
        source: str,
        addons: dict[str, int],
        debug: bool = False,
        max_work: int | None = 1_000_000,
    ) -> WasmHost:
        host = WasmHost()
        result = host.open_root(
            source,
            limits=SericiteLimits(max_work=max_work).to_abi(),
            compile_limits=CompileLimits().to_abi(),
            debug_result=debug,
            host_addons=addons,
        )
        self.assertEqual(result.status, 0, result)
        return host

    def test_numeric_request_response_and_wrong_id(self) -> None:
        host = self.open_host(
            "from __addon__ import double\nresult = double(21)\n", {"double": 7}, True
        )
        waiting = host.resume_session()
        self.assertEqual(waiting.status, 26, waiting)
        call = waiting.host_call
        self.assertEqual(call.args, [21])
        self.assertEqual(call.kwargs, {})
        wrong = host.complete_host_call(call.call_id + 1, encode_response(42))
        self.assertEqual(wrong.status, 8, wrong)
        self.assertEqual(
            host.complete_host_call(call.call_id, encode_response(42)).status, 0
        )
        resumed = host.resume_session()
        self.assertEqual(resumed.status, 0, resumed)
        self.assertEqual(resumed.text, "2a")
        self.assertTrue(resumed.done)
        self.assertEqual(host.close_session().status, 0)

    def test_host_call_node_budget_matches_both_protocol_endpoints(self) -> None:
        for count, accepted in ((99_998, True), (100_000, False)):
            with self.subTest(count=count):
                host = self.open_host(
                    "from __addon__ import identity\n"
                    "try:\n"
                    f"    print(identity(*[None] * {count}))\n"
                    "except addon_error:\n"
                    "    print('caught')\n",
                    {"identity": 1},
                    max_work=2_000_000,
                )
                result = host.resume_session()
                if accepted:
                    self.assertEqual(result.status, 26, result)
                    call = result.host_call
                    self.assertEqual(len(call.args), count)
                    completed = host.complete_host_call(
                        call.call_id, encode_response(None)
                    )
                    self.assertEqual(completed.status, 0, completed)
                    result = host.resume_session()
                self.assertEqual(result.status, 0, result)
                self.assertEqual(result.stdout, "None\n" if accepted else "caught\n")
                self.assertTrue(result.done)
                self.assertEqual(host.close_session().status, 0)

    def test_rust_argument_encoder_uses_the_user_depth_boundary(self) -> None:
        for depth, accepted in ((64, True), (65, False)):
            with self.subTest(depth=depth):
                host = self.open_host(
                    "from __addon__ import identity\n"
                    "def nest(value, depth):\n"
                    "    i = 0\n"
                    "    while i < depth:\n"
                    "        value = [value]\n"
                    "        i += 1\n"
                    "    return value\n"
                    "try:\n"
                    f"    print(identity(nest(None, {depth})) == nest(None, {depth}))\n"
                    "except addon_error:\n"
                    "    print('caught')\n",
                    {"identity": 1},
                )
                result = host.resume_session()
                if accepted:
                    self.assertEqual(result.status, 26, result)
                    call = result.host_call
                    self.assertEqual(call.args, [nested_host_value(depth)])
                    completed = host.complete_host_call(
                        call.call_id, encode_response(call.args[0])
                    )
                    self.assertEqual(completed.status, 0, completed)
                    result = host.resume_session()
                self.assertEqual(result.status, 0, result)
                self.assertEqual(result.stdout, "True\n" if accepted else "caught\n")
                self.assertTrue(result.done)
                self.assertEqual(host.close_session().status, 0)

    def test_rust_response_decoder_uses_the_user_depth_boundary(self) -> None:
        for depth, accepted in ((64, True), (65, False)):
            with self.subTest(depth=depth):
                host = self.open_host(
                    "from __addon__ import identity\n"
                    "try:\n"
                    "    result = identity(0)\n"
                    "    print(len(result))\n"
                    "except addon_error:\n"
                    "    print('caught')\n",
                    {"identity": 1},
                )
                call = host.resume_session().host_call
                payload = b"\x00"
                for _ in range(depth):
                    payload = b"\x06\x01\x00\x00\x00" + payload
                completed = host.complete_host_call(call.call_id, b"SCV1\x00" + payload)
                self.assertEqual(completed.status, 0, completed)
                result = host.resume_session()
                self.assertEqual(result.status, 0, result)
                self.assertEqual(result.stdout, "1\n" if accepted else "caught\n")
                self.assertTrue(result.done)
                self.assertEqual(host.close_session().status, 0)

    def test_nested_arguments_keywords_and_unicode_response(self) -> None:
        host = self.open_host(
            "from __addon__ import transform\nprint(transform({'items': [1, 2]}, scale=3))\n",
            {"transform": 7},
        )
        call = host.resume_session().host_call
        self.assertEqual(call.args, [{"items": [1, 2]}])
        self.assertEqual(call.kwargs, {"scale": 3})
        response = {"answer": [42, "绢"]}
        self.assertEqual(
            host.complete_host_call(call.call_id, encode_response(response)).status, 0
        )
        resumed = host.resume_session()
        self.assertEqual(resumed.status, 0, resumed)
        self.assertEqual(resumed.stdout, "{'answer': [42, '绢']}\n")
        self.assertEqual(host.close_session().status, 0)

    def test_large_argument_and_response_exceed_old_buffer(self) -> None:
        host = self.open_host(
            "from __addon__ import identity\nprint(identity('x' * 70000))\n",
            {"identity": 1},
        )
        call = host.resume_session().host_call
        self.assertEqual(call.args, ["x" * 70000])
        response = "y" * 70000
        self.assertEqual(
            host.complete_host_call(call.call_id, encode_response(response)).status, 0
        )
        resumed = host.resume_session()
        self.assertEqual(resumed.status, 0, resumed)
        self.assertEqual(resumed.stdout, response + "\n")
        self.assertEqual(host.close_session().status, 0)

    def test_nontransferable_argument_and_malformed_response(self) -> None:
        host = self.open_host(
            "from __addon__ import identity\nidentity(VM('x = 1'))\n", {"identity": 1}
        )
        rejected = host.resume_session()
        self.assertEqual(rejected.status, 24, rejected)
        self.assertEqual(host.close_session().status, 0)

        host = self.open_host(
            "from __addon__ import identity\nidentity(1)\n", {"identity": 1}
        )
        call = host.resume_session().host_call
        self.assertEqual(host.complete_host_call(call.call_id, b"invalid").status, 24)
        self.assertEqual(host.close_session().status, 0)

    def test_every_response_kind_requires_the_protocol_magic(self) -> None:
        responses = (
            encode_response(1),
            encode_contract_failure(ContractFailure("runtime_error", "failed")),
            encode_host_failure(HostFailure("ValueError")),
        )
        for response in responses:
            with self.subTest(response=response):
                host = self.open_host(
                    "from __addon__ import identity\nidentity(1)\n", {"identity": 1}
                )
                call = host.resume_session().host_call
                invalid = b"BAD!" + response[len(b"SCV1") :]
                completed = host.complete_host_call(call.call_id, invalid)
                self.assertEqual(completed.status, 24, completed)
                self.assertEqual(host.close_session().status, 0)

    def test_pending_call_closes_without_completing(self) -> None:
        host = self.open_host(
            "from __addon__ import identity\nidentity(1)\n", {"identity": 1}
        )
        self.assertEqual(host.resume_session().status, 26)
        self.assertEqual(host.close_session().status, 0)

    def test_malformed_pending_responses_are_addon_errors_and_closable(self) -> None:
        responses = [
            b"",
            b"SCV1\x00\x03\x00\x04",
            b"SCV1\x00\x05\x64\x00\x00\x00x",
            b"SCV1\x00\x08\x01\x00\x00\x80",
            encode_response(1) + b"trailing",
            b"SCV1\xffinvalid",
        ]
        for response in responses:
            with self.subTest(response=response):
                host = self.open_host(
                    "from __addon__ import identity\nidentity(1)\n", {"identity": 1}
                )
                call = host.resume_session().host_call
                completed = host.complete_host_call(call.call_id, response)
                failed = completed if completed.status != 0 else host.resume_session()
                self.assertEqual(failed.status, 24, failed)
                self.assertEqual(host.close_session().status, 0)

    def test_overflowing_argv_item_is_controlled_and_does_not_poison_host(self) -> None:
        host = self.open_host("", {})
        request = b"\xff\xff\xff\xff"
        input_pointer = host.exports["sericite_input_resize"](host.store, len(request))
        host.memory.write(host.store, request, input_pointer)

        result = host._result(host._call("sericite_session_install_argv", len(request)))
        self.assertEqual(result.status, 7, result)
        self.assertEqual(result.text, "text list item length overflow")
        self.assertFalse(host._poisoned)
        self.assertEqual(host.install_argv(["ok"]).status, 0)
        self.assertEqual(host.close_session().status, 0)

    def test_overflowing_fail_input_lengths_are_a_controlled_error(self) -> None:
        host = self.open_host("x = input()\n", {})
        host._write_input("x")
        result = host._result(host._call("sericite_session_fail_input", 0xFFFFFFFF, 2))
        self.assertEqual(result.status, 7, result)
        self.assertEqual(result.text, "host input lengths overflow")
        self.assertEqual(host.close_session().status, 0)

    def test_trap_is_sanitized_and_poisons_only_the_current_host(self) -> None:
        host = object.__new__(WasmHost)
        host.store = object()
        host._exports = {"probe": Mock(side_effect=Trap("secret trap detail"))}
        host._poisoned = False
        with self.assertRaises(SericiteError) as caught:
            host._call("probe")
        self.assertEqual(caught.exception.kind, "internal_error")
        self.assertNotIn("secret trap detail", caught.exception.message)
        with self.assertRaises(SericiteError):
            host._call("probe")

    def test_every_truncated_string_response_is_an_addon_error(self) -> None:
        response = encode_response("绢")
        for end in range(len(response)):
            with self.subTest(end=end):
                host = self.open_host(
                    "from __addon__ import identity\nidentity(1)\n",
                    {"identity": 1},
                )
                call = host.resume_session().host_call
                completed = host.complete_host_call(call.call_id, response[:end])
                failed = completed if completed.status != 0 else host.resume_session()
                self.assertEqual(failed.status, 24, failed)
                self.assertEqual(host.close_session().status, 0)

    def test_failed_command_does_not_replay_previous_events(self) -> None:
        host = self.open_host("x = 1\n", {})
        completed = host.resume_session()
        self.assertTrue(completed.events)
        status = host._call("sericite_session_add_breakpoint", 0, 0xFFFFFFFF)
        failed = host._result(status)
        self.assertEqual(failed.status, 7, failed)
        self.assertEqual(failed.events, [])
        self.assertEqual(host.close_session().status, 0)

    def test_host_value_structural_budget_is_enforced(self) -> None:
        value = 0
        for _ in range(65):
            value = [value]
        with self.assertRaises(ValueError):
            encode_value(value)
        with self.assertRaises(ValueError):
            decode_value(b"\x03\x02\x04\x00\x00\x00")


if __name__ == "__main__":
    unittest.main()
