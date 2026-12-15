from __future__ import annotations

import json
import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
GOVERNANCE = Path(__file__).resolve().parent / "cases" / "governance"
EVIDENCE = Path(__file__).resolve().parent / "governance_evidence.json"


class GovernanceEvidenceTests(unittest.TestCase):
    def test_every_symbolic_governance_case_has_real_test_evidence(self) -> None:
        scenarios = set()
        for path in GOVERNANCE.glob("*.json"):
            document = json.loads(path.read_text(encoding="utf-8"))
            self.assertEqual(document["format"], 1)
            self.assertEqual(document["target"], "next")
            for case in document["cases"]:
                self.assertNotIn(case["name"], scenarios)
                scenarios.add(case["name"])
        self.assertEqual(len(scenarios), 13)

        evidence = json.loads(EVIDENCE.read_text(encoding="utf-8"))
        self.assertEqual(set(evidence), {"format", "evidence"})
        self.assertEqual(evidence["format"], 1)
        self.assertEqual(set(evidence["evidence"]), scenarios)

        references = 0
        for scenario, items in evidence["evidence"].items():
            self.assertIsInstance(items, list, scenario)
            self.assertTrue(items, scenario)
            seen = set()
            for item in items:
                self.assertEqual(set(item), {"suite", "file", "test"}, scenario)
                identity = (item["suite"], item["file"], item["test"])
                self.assertNotIn(identity, seen, scenario)
                seen.add(identity)
                path = ROOT / item["file"]
                self.assertTrue(path.is_file(), path)
                text = path.read_text(encoding="utf-8")
                if item["suite"] == "rust":
                    pattern = r"#\[test\]\s*fn\s+" + re.escape(item["test"]) + r"\s*\("
                    self.assertTrue(path.parts[-2] == "tests", path)
                elif item["suite"] == "python":
                    pattern = r"def\s+" + re.escape(item["test"]) + r"\s*\("
                    self.assertIn("tests", path.parts, path)
                else:
                    self.fail(f"unknown evidence suite: {item['suite']}")
                self.assertRegex(text, pattern, f"{scenario}: {identity}")
                references += 1
        self.assertGreaterEqual(references, len(scenarios) * 2)


if __name__ == "__main__":
    unittest.main()
