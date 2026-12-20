from __future__ import annotations

import unittest
from types import SimpleNamespace

from run_syntax_conformance import differences, execute
from syntax_case_format import load_cases


class SyntaxCaseTests(unittest.TestCase):
    def test_repository_cases_load(self) -> None:
        cases = load_cases()
        self.assertGreaterEqual(len(cases), 6)
        self.assertEqual(len({case["name"] for _, case in cases}), len(cases))

    def test_analysis_result_is_compared_as_data(self) -> None:
        case = {
            "source": "x = 1\n",
            "tokens": [{"kind": "name"}],
            "diagnostics": [],
            "delimiter_depth": 0,
        }
        expected = {
            "tokens": [{"kind": "name"}],
            "diagnostics": [],
            "delimiter_depth": 0,
        }
        self.assertEqual(differences(case, expected), [])
        self.assertTrue(differences(case, {**expected, "delimiter_depth": 1}))


class SyntaxExecutionTests(unittest.TestCase):
    def test_source_is_forwarded_and_serialized(self) -> None:
        class RecordingHost:
            def __init__(self) -> None:
                self.source = None

            def analyze(self, source):
                self.source = source
                return SimpleNamespace(
                    to_dict=lambda: {
                        "tokens": [],
                        "diagnostics": [],
                        "delimiter_depth": 0,
                    }
                )

        host = RecordingHost()
        self.assertEqual(
            execute({"source": "x = 1\n"}, host),
            {"tokens": [], "diagnostics": [], "delimiter_depth": 0},
        )
        self.assertEqual(host.source, "x = 1\n")


if __name__ == "__main__":
    unittest.main()
