from __future__ import annotations

import copy
import unittest
from pathlib import Path
from types import SimpleNamespace

from case_format import CaseError
from run_next import actual_from_result, execute, validate_support

CASES = [
    (Path("one.json"), {"name": "one"}),
    (Path("two.json"), {"name": "two"}),
]
VALID_SUPPORT = {
    "format": 1,
    "supported": ["one"],
    "unsupported": {"two": "missing_modules"},
}


class SupportManifestTests(unittest.TestCase):
    def test_exact_classification_is_accepted(self) -> None:
        self.assertEqual(validate_support(VALID_SUPPORT, CASES), {"one"})

    def test_unknown_unsupported_reason_is_rejected(self) -> None:
        document = copy.deepcopy(VALID_SUPPORT)
        document["unsupported"]["two"] = "missing_feature"
        with self.assertRaisesRegex(CaseError, "unknown reason code"):
            validate_support(document, CASES)

    def test_incomplete_or_ambiguous_classification_is_rejected(self) -> None:
        invalid_documents = []

        duplicate = copy.deepcopy(VALID_SUPPORT)
        duplicate["supported"] = ["one", "one"]
        invalid_documents.append(duplicate)

        overlap = copy.deepcopy(VALID_SUPPORT)
        overlap["unsupported"]["one"] = "missing_modules"
        invalid_documents.append(overlap)

        unknown = copy.deepcopy(VALID_SUPPORT)
        unknown["unsupported"]["missing"] = "missing_modules"
        invalid_documents.append(unknown)

        unclassified = copy.deepcopy(VALID_SUPPORT)
        del unclassified["unsupported"]["two"]
        invalid_documents.append(unclassified)

        empty_reason = copy.deepcopy(VALID_SUPPORT)
        empty_reason["unsupported"]["two"] = ""
        invalid_documents.append(empty_reason)

        for document in invalid_documents:
            with self.subTest(document=document), self.assertRaises(CaseError):
                validate_support(document, CASES)


class ExecutionRequestTests(unittest.TestCase):
    def test_entry_file_files_and_inputs_are_forwarded_to_the_host(self) -> None:
        class RecordingHost:
            def __init__(self) -> None:
                self.arguments = None

            def execute(self, *args, **kwargs):
                self.arguments = (args, kwargs)
                return SimpleNamespace(status=0, stdout="done\n", text="")

        host = RecordingHost()
        actual = execute(
            {
                "entry_file": "/main.sericite",
                "files": {"/main.sericite": "print('done')\n"},
                "inputs": ["input\n"],
            },
            host,
        )
        self.assertEqual(actual["state"], "done")
        self.assertEqual(actual["stdout"], "done\n")
        args, kwargs = host.arguments
        self.assertEqual(args, (None,))
        self.assertEqual(kwargs["entry_file"], "/main.sericite")
        self.assertEqual(kwargs["files"], {"/main.sericite": "print('done')\n"})
        self.assertEqual(kwargs["inputs"], ["input\n"])


class ResultMappingTests(unittest.TestCase):
    def test_success_maps_to_done_without_an_error(self) -> None:
        result = SimpleNamespace(status=0, stdout="42\n", text="")
        self.assertEqual(
            actual_from_result(result),
            {
                "state": "done",
                "stdout": "42\n",
                "error_kind": None,
                "error_message": None,
            },
        )

    def test_compile_and_runtime_errors_have_distinct_states(self) -> None:
        compile_error = SimpleNamespace(status=5, stdout="", text="syntax")
        runtime_error = SimpleNamespace(status=1, stdout="prefix", text="limit")
        type_error = SimpleNamespace(status=7, stdout="", text="type")
        zero_division = SimpleNamespace(status=9, stdout="", text="zero")
        index_error = SimpleNamespace(status=10, stdout="", text="index")
        value_error = SimpleNamespace(status=11, stdout="", text="value")
        nested_syntax = SimpleNamespace(
            status=5, stdout="", text="syntax", compile_work=10
        )
        self.assertIsNone(actual_from_result(compile_error)["state"])
        self.assertEqual(actual_from_result(nested_syntax)["state"], "error")
        self.assertEqual(
            actual_from_result(compile_error)["error_kind"], "syntax_error"
        )
        self.assertEqual(actual_from_result(runtime_error)["state"], "error")
        self.assertEqual(
            actual_from_result(runtime_error)["error_kind"], "resource_exhausted"
        )
        self.assertEqual(actual_from_result(type_error)["state"], "error")
        self.assertEqual(actual_from_result(type_error)["error_kind"], "type_error")
        self.assertEqual(
            actual_from_result(zero_division)["error_kind"], "zero_division"
        )
        self.assertEqual(actual_from_result(index_error)["error_kind"], "index_error")
        self.assertEqual(actual_from_result(value_error)["error_kind"], "value_error")

    def test_unknown_status_is_not_silently_mapped(self) -> None:
        with self.assertRaises(ValueError):
            actual_from_result(SimpleNamespace(status=99, stdout="", text=""))


if __name__ == "__main__":
    unittest.main()
