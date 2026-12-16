from __future__ import annotations

import importlib.util
import os
import subprocess
import sys
import threading
import unittest
from pathlib import Path

PROJECT_ROOT = Path(__file__).resolve().parent.parent.parent
DEMO_ROOT = PROJECT_ROOT / "demos"


def run_cli(
    *args: object, stdin: str = "", env: dict[str, str] | None = None, timeout: int = 90
):
    return subprocess.run(
        [sys.executable, "-X", "utf8", "-m", "sericite", *(str(arg) for arg in args)],
        input=stdin,
        capture_output=True,
        text=True,
        encoding="utf-8",
        cwd=PROJECT_ROOT,
        env=env,
        timeout=timeout,
        check=False,
    )


class SortingArenaTests(unittest.TestCase):
    def test_correct_entries_rank_by_work_and_every_attack_isolated(self):
        result = run_cli(DEMO_ROOT / "sorting-arena" / "arena.sericite")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.count("→ qualified"), 3)
        self.assertIn("RANK  CONTESTANT", result.stdout)
        self.assertIn("work total", result.stdout)
        for name in (
            "wrong-answer",
            "answer-thief",
            "output-flood",
            "infinite-loop",
            "vm-spawner",
            "input",
        ):
            self.assertIn(f"DQ    {name}", result.stdout)
        self.assertIn("The arena survived every submission.", result.stdout)


class DebuggerDemoTests(unittest.TestCase):
    def test_watchpoint_step_continue_and_run(self):
        result = run_cli(
            DEMO_ROOT / "sericite-debugger" / "debugger.sericite",
            "x = 1\nx += 2\nprint(x)",
            stdin="w x\ni\nc\nr\n",
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("◆ watchpoint hit · x", result.stdout)
        self.assertIn("after:  1", result.stdout)
        self.assertIn("x = 3", result.stdout)
        self.assertIn("CHILD STDOUT", result.stdout)
        self.assertIn("session ended · done", result.stdout)

    def test_debugger_can_debug_itself(self):
        debugger = (DEMO_ROOT / "sericite-debugger" / "debugger.sericite").read_text(
            encoding="utf-8"
        )
        result = run_cli(
            DEMO_ROOT / "sericite-debugger" / "debugger.sericite",
            debugger,
            "r\n",
            'name = input()\nprint("hello", name)',
            "Sericite\n",
            stdin="r\n",
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("hello Sericite", result.stdout)
        self.assertIn("session ended · done", result.stdout)
        self.assertNotIn("resource_exhausted", result.stdout)


class RootAgentDemoTests(unittest.TestCase):
    def setUp(self):
        path = DEMO_ROOT / "root-agent" / "mock_server.py"
        spec = importlib.util.spec_from_file_location("sericite_demo_mock_server", path)
        self.mock = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(self.mock)
        self.server = self.mock.make_server(0)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def tearDown(self):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=5)

    def run_agent(self, *args: str):
        env = os.environ.copy()
        env.update(
            API_URL=f"http://127.0.0.1:{self.server.server_port}/v1/chat/completions",
            API_KEY="mock",
            API_MODEL="mock",
        )
        return run_cli(
            DEMO_ROOT / "root-agent" / "agent.sericite", *args, env=env, timeout=120
        )

    def test_complete_offline_nested_agent_chain(self):
        result = self.run_agent()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(
            "ROOT    │ file_read /sericite手册/README.zh-CN.md", result.stdout
        )
        self.assertIn("VM 1    │ 外层练习: fib", result.stdout)
        self.assertIn("准备触发失败", result.stdout)
        self.assertIn("ROOT    │ file_read /failure_note.txt", result.stdout)
        self.assertEqual(result.stdout.count("module v1"), 1)
        self.assertEqual(result.stdout.count("module v2"), 1)
        self.assertIn("来自最内层 VM 的笔记", result.stdout)
        self.assertIn("inner module", result.stdout)
        self.assertIn("内层最终回答: 内层练习完成", result.stdout)
        self.assertIn("FINAL   │ 外层收尾", result.stdout)
        self.assertEqual(self.mock.Handler.outer_turn, 8)
        self.assertEqual(self.mock.Handler.inner_turn, 3)

    def test_large_live_output_is_folded_and_result_is_truncated(self):
        payload = "\n".join(f"line {i}: " + "x" * 300 for i in range(40))
        self.mock.PRACTICE_CODE = f'print("""{payload}""")'
        result = self.run_agent()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(
            f"display folded · {len(payload) + 1} chars / 40 lines total", result.stdout
        )
        self.assertIn("ROOT    │ ↳ output truncated · ", result.stdout)
        self.assertIn("suggested file_write + file_read", result.stdout)
        self.assertIn("VM 1    │ line 0:", result.stdout)
        self.assertIn("VM 1    │ line 39:", result.stdout)
        self.assertNotIn("VM 1    │ line 25:", result.stdout)

    def test_verbose_and_final_response_are_not_folded(self):
        payload = "\n".join(f"line {i}: " + "x" * 300 for i in range(40))
        self.mock.PRACTICE_CODE = f'print("""{payload}""")'
        payload = "\n".join(f"final line {i}: " + "x" * 300 for i in range(40))
        self.mock.OUTER_FINAL = payload
        result = self.run_agent("--verbose")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn("display folded", result.stdout)
        self.assertIn("VM 1    │ line 25:", result.stdout)
        self.assertIn("ROOT    │ arg content = ", result.stdout)
        self.assertIn(
            "FINAL   │ final line 39:", result.stdout, repr(result.stdout[-1000:])
        )


if __name__ == "__main__":
    unittest.main()
