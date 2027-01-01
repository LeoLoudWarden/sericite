from __future__ import annotations

import unittest
from unittest.mock import patch

from sericite import SericiteEngine, SericiteError
from sericite._wasm.analysis import decode_analysis, decode_input_analysis
from sericite._wasm.host import WasmHost


def encoded_analysis(source: str) -> bytes:
    host = WasmHost()
    length = host._write_input(source)
    status = host.exports["sericite_analyze"](host.store, length)
    result = host._result(status, binary_output=True)
    if result.status != 0:
        raise SericiteError.from_result(result)
    return result.raw_output


class SyntaxAnalysisTests(unittest.TestCase):
    def test_analysis_preserves_unicode_spans_and_layout(self) -> None:
        source = 'if True:\n    变量 = f"{值}"\n'
        result = WasmHost().analyze(source)
        name = next(
            token
            for token in result.tokens
            if token.kind == "name"
            and source.encode("utf-8")[token.start : token.end] == "变量".encode()
        )
        self.assertEqual(source.encode("utf-8")[name.start : name.end], "变量".encode())
        self.assertTrue(any(token.kind == "indent" for token in result.tokens))
        self.assertTrue(any(token.kind == "fstring" for token in result.tokens))
        self.assertEqual(result.delimiter_depth, 0)

    def test_analysis_classifies_names_without_adapter_keyword_tables(self) -> None:
        result = WasmHost().analyze(
            "schema Point via make_point:\n    value: int\nprint(make_point(1), None)\n"
        )
        roles = {
            source_role
            for token in result.tokens
            if (source_role := token.role) is not None
        }
        self.assertEqual(roles, {"keyword", "builtin", "constant"})

    def test_analysis_marks_record_as_keyword_and_function_as_builtin(self) -> None:
        source = "schema Point:\n    value: int\nrecord(Point, {'value': 1})\ndef accept(value: function):\n    return value\n"
        result = WasmHost().analyze(source)
        for name, role in ((b"record", "keyword"), (b"function", "builtin")):
            token = next(
                token
                for token in result.tokens
                if source.encode("utf-8")[token.start : token.end] == name
            )
            self.assertEqual(token.role, role)

    def test_analysis_marks_type_keywords_and_new_members(self) -> None:
        names = (
            "bool",
            "int",
            "float",
            "str",
            "list",
            "tuple",
            "dict",
            "record",
            "VM",
            "VFS",
        )
        source = "".join(f"{name}.new()\n" for name in names)
        result = WasmHost().analyze(source)
        for name in names:
            token = next(
                token
                for token in result.tokens
                if source.encode("utf-8")[token.start : token.end] == name.encode()
            )
            self.assertEqual(token.role, "keyword")
        for token in result.tokens:
            if source.encode("utf-8")[token.start : token.end] == b"new":
                self.assertIsNone(token.role)

    def test_analysis_marks_type_query_as_builtin(self) -> None:
        source = "print(type(1))\n"
        result = WasmHost().analyze(source)
        token = next(
            token
            for token in result.tokens
            if source.encode("utf-8")[token.start : token.end] == b"type"
        )
        self.assertEqual(token.role, "builtin")

    def test_analysis_decodes_question_with_an_appended_token_code(self) -> None:
        source = "value: ?int = None\n"
        result = WasmHost().analyze(source)
        index = next(
            index
            for index, token in enumerate(result.tokens)
            if token.kind == "question"
        )
        self.assertEqual(encoded_analysis(source)[16 + index * 16], 47)

    def test_analysis_keeps_via_contextual(self) -> None:
        source = "schema Box via make_box:\n    value: int = 1\n"
        result = WasmHost().analyze(source)
        roles = {
            source.encode("utf-8")[token.start : token.end]: token.role
            for token in result.tokens
            if token.kind == "name"
        }
        self.assertEqual(roles[b"schema"], "keyword")
        self.assertIsNone(roles[b"via"])
        self.assertIsNone(roles[b"make_box"])

    def test_analysis_releases_wrap_and_unwrap_names(self) -> None:
        result = WasmHost().analyze("wrap = 1\nunwrap = 2\n")
        roles = [token.role for token in result.tokens if token.kind == "name"]
        self.assertEqual(roles, [None, None])

    def test_analysis_returns_diagnostics_for_incomplete_source(self) -> None:
        result = WasmHost().analyze("value = (1e+\n")
        self.assertEqual(result.delimiter_depth, 1)
        self.assertEqual(result.diagnostics[0].kind, "token_error")
        self.assertTrue(any(token.kind == "error" for token in result.tokens))

    def test_analysis_resource_exhaustion_is_not_recovered(self) -> None:
        with self.assertRaises(SericiteError) as caught:
            WasmHost().analyze("x" * (64 * 1024 + 1))
        self.assertEqual(caught.exception.kind, "compile_resource_exhausted")

    def test_analysis_requires_text(self) -> None:
        with self.assertRaises(TypeError):
            WasmHost().analyze(b"x = 1\n")  # type: ignore[arg-type]


class AnalysisProtocolTests(unittest.TestCase):
    def test_decoder_rejects_malformed_payloads(self) -> None:
        source = "x = 1\n"
        valid = encoded_analysis(source)
        invalid = [
            b"BAD!" + valid[4:],
            valid[:-1],
            valid + b"trailing",
            valid[:16] + b"\xff" + valid[17:],
            valid[:17] + b"\x01" + valid[18:],
            valid[:20] + b"\xff\xff\xff\xff" + valid[24:],
        ]
        for payload in invalid:
            with self.subTest(payload=payload[:24]), self.assertRaises(ValueError):
                decode_analysis(payload, source)

    def test_input_analysis_decoder_rejects_inconsistent_payloads(self) -> None:
        valid = bytearray(b"SCI1\x00\x00\x01\x00")
        self.assertTrue(decode_input_analysis(bytes(valid)).expression)
        invalid = [
            b"BAD!\x00\x00\x01\x00",
            b"SCI1\x00\x00\x01",
            b"SCI1\x03\x00\x00\x00",
            b"SCI1\x00\x01\x00\x00",
            b"SCI1\x01\x00\x00\x00",
            b"SCI1\x02\x00\x01\x00",
            b"SCI1\x00\x00\x01\x01",
        ]
        for payload in invalid:
            with self.subTest(payload=payload), self.assertRaises(ValueError):
                decode_input_analysis(payload)

    def test_input_analysis_decode_failure_is_internal_and_poisons_host(self) -> None:
        host = WasmHost()
        with (
            patch(
                "sericite._wasm.host.decode_input_analysis",
                side_effect=ValueError("secret"),
            ),
            self.assertRaises(SericiteError) as caught,
        ):
            host.analyze_input("x = 1\n")
        self.assertEqual(caught.exception.kind, "internal_error")
        self.assertNotIn("secret", caught.exception.message)
        self.assertTrue(host._poisoned)

    def test_public_decode_failure_is_internal_and_poisons_host(self) -> None:
        host = WasmHost()
        with (
            patch(
                "sericite._wasm.host.decode_analysis",
                side_effect=ValueError("secret"),
            ),
            self.assertRaises(SericiteError) as caught,
        ):
            host.analyze("x = 1\n")
        self.assertEqual(caught.exception.kind, "internal_error")
        self.assertNotIn("secret", caught.exception.message)
        self.assertTrue(host._poisoned)

        other = SericiteEngine().create_root("print('alive')")
        self.assertEqual(other.run(), "alive\n")


if __name__ == "__main__":
    unittest.main()
