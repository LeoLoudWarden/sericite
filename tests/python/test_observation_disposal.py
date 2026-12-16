from __future__ import annotations

import unittest

from observation_helpers import capture_events

from sericite import SericiteEngine, SericiteError


class ObservationDisposalTests(unittest.TestCase):
    def test_snapshot_by_id_is_readonly_and_does_not_drive_the_target(self):
        engine = SericiteEngine()
        events = capture_events(engine)
        root = engine.create_root("child = VM('x = 40\\nprint(x)')\n")
        root.run()
        before = len(events)

        snapshot = engine._snapshot(1)
        self.assertEqual(snapshot["state"], "ready")
        self.assertEqual(snapshot["next_line"], 1)
        self.assertEqual(snapshot["locals"], {})
        self.assertEqual(snapshot["stdout"], "")
        self.assertEqual(
            (snapshot["vm_id"], snapshot["parent_id"], snapshot["depth"]),
            (1, 0, 1),
        )
        self.assertEqual(snapshot["child_count"], 0)
        snapshot["locals"]["x"] = 99
        self.assertEqual(engine._snapshot(1)["locals"], {})
        self.assertEqual(len(events), before)

        root_snapshot = engine._snapshot(0)
        self.assertEqual(root_snapshot["state"], "done")
        self.assertEqual(root_snapshot["vm_id"], 0)
        self.assertIsNone(root_snapshot["parent_id"])
        for invalid in (True, -1, "1"):
            with (
                self.subTest(invalid=invalid),
                self.assertRaises(SericiteError) as caught,
            ):
                engine._snapshot(invalid)
            self.assertEqual(caught.exception.kind, "type_error")
        with self.assertRaises(SericiteError) as caught:
            engine._snapshot(99)
        self.assertEqual(caught.exception.kind, "runtime_error")
        root.dispose()

    def test_waiting_snapshot_does_not_change_state(self):
        engine = SericiteEngine()
        events = capture_events(engine)
        root = engine.create_root("child = VM('value = input()')\nchild.run()\n")
        root.run()
        before = len(events)
        snapshot = engine._snapshot(1)
        self.assertEqual(snapshot["state"], "waiting_input")
        self.assertIsNone(snapshot["error"])
        self.assertEqual(len(events), before)
        root.dispose()

    def test_explicit_dispose_is_idempotent_and_unregisters_before_notification(self):
        engine = SericiteEngine()
        events = capture_events(engine)
        root = engine.create_root(
            "child = VM('x = 1')\nchild.dispose()\nchild.dispose()\n"
        )
        root.run()
        child_events = [event for event in events if event.vm_id == 1]
        self.assertEqual(
            [(event.kind, event.data) for event in child_events[1:]],
            [
                (
                    "vm.state_changed",
                    {
                        "old_state": "ready",
                        "new_state": "terminated",
                        "reason": "dispose",
                    },
                ),
                ("vm.disposed", {"reason": "dispose", "state": "terminated"}),
            ],
        )
        self.assertNotIn(1, engine._registry.records)
        with self.assertRaises(SericiteError) as caught:
            engine._snapshot(1)
        self.assertEqual(caught.exception.kind, "runtime_error")
        root.dispose()
        self.assertEqual(engine._registry.records, {})

    def test_tree_disposal_notifies_descendants_before_ancestors(self):
        engine = SericiteEngine()
        events = capture_events(engine)
        root = engine.create_root(
            "child = VM(\"grandchild = VM('x = 1')\")\nchild.run()\n"
        )
        root.run()
        root.dispose()
        disposed = [event for event in events if event.kind == "vm.disposed"]
        self.assertEqual([event.vm_id for event in disposed], [2, 1, 0])
        self.assertTrue(
            all(
                event.data == {"reason": "dispose", "state": "terminated"}
                for event in disposed
            )
        )
        transitions = [
            event
            for event in events
            if event.kind == "vm.state_changed" and event.data["reason"] == "dispose"
        ]
        self.assertEqual([event.vm_id for event in transitions], [2])
        self.assertEqual(
            transitions[0].data,
            {"old_state": "ready", "new_state": "terminated", "reason": "dispose"},
        )
        self.assertEqual(engine._registry.records, {})

    def test_unrun_root_dispose_and_wasm_close_deliver_events_once(self):
        engine = SericiteEngine()
        events = capture_events(engine)
        root = engine.create_root("x = 1\n")
        root.dispose()
        root.dispose()
        self.assertEqual(
            [
                (event.kind, event.data)
                for event in events
                if event.kind != "vm.created"
            ],
            [
                (
                    "vm.state_changed",
                    {
                        "old_state": "ready",
                        "new_state": "terminated",
                        "reason": "dispose",
                    },
                ),
                ("vm.disposed", {"reason": "dispose", "state": "terminated"}),
            ],
        )


if __name__ == "__main__":
    unittest.main()
