from __future__ import annotations

import unittest

from observation_helpers import capture_events

from sericite import SericiteEngine, SericiteError


class ObservationEventTests(unittest.TestCase):
    def test_breakpoint_resume_output_and_return_are_ordered(self):
        engine = SericiteEngine()
        events = capture_events(engine)
        vm = engine.create_root("x = 1\nx += 1\nprint(x)\n")
        vm.add_breakpoint(2)
        self.assertEqual(vm.run(), "")
        self.assertEqual(vm.run(), "2\n")

        self.assertEqual(
            [event.kind for event in events],
            [
                "vm.created",
                "vm.state_changed",
                "vm.state_changed",
                "vm.output",
                "vm.state_changed",
            ],
        )
        self.assertEqual(
            [event.sequence for event in events], list(range(1, len(events) + 1))
        )
        paused, resumed, returned = (
            events[1].data,
            events[2].data,
            events[4].data,
        )
        self.assertEqual(
            paused,
            {
                "old_state": "ready",
                "new_state": "paused",
                "reason": "breakpoint",
                "breakpoint": {"line": 2, "path": None},
            },
        )
        self.assertEqual(
            resumed,
            {"old_state": "paused", "new_state": "ready", "reason": "resume"},
        )
        self.assertEqual(events[3].data, {"text": "2\n"})
        self.assertEqual(
            returned,
            {"old_state": "ready", "new_state": "done", "reason": "return"},
        )
        self.assertEqual(engine._registry.records[0].state, "done")
        vm.dispose()

    def test_unbuffered_long_output_and_forwarding_belong_to_real_writers(self):
        engine = SericiteEngine()
        events = capture_events(engine)
        root = engine.create_root("print('x' * 100)\n", buffer_output=False)
        self.assertEqual(root.run(), "")
        output = next(event for event in events if event.kind == "vm.output")
        self.assertEqual(output.data, {"text": "x" * 100 + "\n"})
        root.dispose()

        engine = SericiteEngine()
        events = capture_events(engine)
        root = engine.create_root(
            "def forward(text):\n"
            "    print(text, end='')\n"
            "child = VM(\"print('child')\", output_writer=forward)\n"
            "child.run()\n"
        )
        root.run()
        relevant = [
            (event.kind, event.vm_id, event.data)
            for event in events
            if event.kind != "vm.created"
        ]
        self.assertEqual(
            relevant,
            [
                ("vm.output", 1, {"text": "child\n"}),
                ("vm.output", 0, {"text": "child\n"}),
                (
                    "vm.state_changed",
                    1,
                    {"old_state": "ready", "new_state": "done", "reason": "return"},
                ),
                (
                    "vm.state_changed",
                    0,
                    {"old_state": "ready", "new_state": "done", "reason": "return"},
                ),
            ],
        )
        root.dispose()

    def test_output_is_committed_before_writer_failure(self):
        engine = SericiteEngine()
        events = capture_events(engine)
        root = engine.create_root(
            "def writer(text):\n"
            "    raise 'failed'\n"
            "child = VM(\"print('committed')\", output_writer=writer)\n"
            "child.run()\n"
        )
        with self.assertRaises(SericiteError) as caught:
            root.run()
        self.assertEqual(caught.exception.kind, "raise_error")
        relevant = [
            (event.kind, event.vm_id, event.data)
            for event in events
            if event.kind != "vm.created"
        ]
        self.assertEqual(relevant[0], ("vm.output", 1, {"text": "committed\n"}))
        self.assertEqual(
            relevant[1:],
            [
                (
                    "vm.state_changed",
                    1,
                    {
                        "old_state": "ready",
                        "new_state": "error",
                        "reason": "error",
                        "error_kind": "raise_error",
                    },
                ),
                (
                    "vm.state_changed",
                    0,
                    {
                        "old_state": "ready",
                        "new_state": "error",
                        "reason": "error",
                        "error_kind": "raise_error",
                    },
                ),
            ],
        )
        root.dispose()

    def test_input_exec_terminate_and_readonly_snapshot_transitions(self):
        engine = SericiteEngine()
        events = capture_events(engine)
        root = engine.create_root("print(input())\n")
        self.assertEqual(root.run(), "")
        before = len(events)
        root.snapshot()
        self.assertEqual(len(events), before)
        root.feed_input("hello")
        self.assertEqual(root.run(), "hello\n")
        states = [event.data for event in events if event.kind == "vm.state_changed"]
        self.assertEqual(
            states,
            [
                {
                    "old_state": "ready",
                    "new_state": "waiting_input",
                    "reason": "input",
                },
                {"old_state": "waiting_input", "new_state": "ready", "reason": "input"},
                {"old_state": "ready", "new_state": "done", "reason": "return"},
            ],
        )
        root.dispose()

        engine = SericiteEngine()
        events = capture_events(engine)
        root = engine.create_root(
            "child = VM('x = 1')\n"
            "child.snapshot()\n"
            "child.run()\n"
            "child.exec(\"print('next')\")\n"
            "other = VM('x = 1')\n"
            "other.terminate()\n"
            "other.terminate()\n"
        )
        root.run()
        states = [
            (event.vm_id, event.data)
            for event in events
            if event.kind == "vm.state_changed"
        ]
        self.assertEqual(
            states,
            [
                (1, {"old_state": "ready", "new_state": "done", "reason": "return"}),
                (1, {"old_state": "done", "new_state": "ready", "reason": "exec"}),
                (1, {"old_state": "ready", "new_state": "done", "reason": "return"}),
                (
                    2,
                    {
                        "old_state": "ready",
                        "new_state": "terminated",
                        "reason": "terminate",
                    },
                ),
                (0, {"old_state": "ready", "new_state": "done", "reason": "return"}),
            ],
        )
        root.dispose()


if __name__ == "__main__":
    unittest.main()
