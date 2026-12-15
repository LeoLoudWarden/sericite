from __future__ import annotations

import gc
import unittest

from sericite import SericiteEngine


class ObservationGcTests(unittest.TestCase):
    def test_root_finalizer_enqueues_data_tombstone_and_poll_drains_it(self):
        engine = SericiteEngine()
        root = engine.create_root("x = 1\n")
        root.run()
        del root
        gc.collect()

        disposed = [
            event for event in engine._pending_events if event.kind == "vm.disposed"
        ]
        self.assertEqual(len(disposed), 1)
        self.assertEqual(disposed[0].sequence, 3)
        self.assertEqual(disposed[0].vm_id, 0)
        self.assertEqual(disposed[0].data, {"reason": "gc", "state": "done"})
        self.assertEqual(engine._registry.records, {})
        self.assertFalse(
            any(
                event.kind == "vm.state_changed"
                and event.data["reason"] in {"dispose", "gc"}
                for event in engine._pending_events
            )
        )

        polled = engine._poll_events()
        self.assertEqual([event.sequence for event in polled], [1, 2, 3])
        self.assertEqual(engine._poll_events(), [])

    def test_unrun_root_gc_preserves_ready_state(self):
        engine = SericiteEngine()
        root = engine.create_root("x = 1\n")
        del root
        gc.collect()
        disposed = engine._pending_events[-1]
        self.assertEqual(disposed.kind, "vm.disposed")
        self.assertEqual(disposed.data, {"reason": "gc", "state": "ready"})

    def test_explicit_dispose_does_not_enqueue_gc_duplicate(self):
        engine = SericiteEngine()
        root = engine.create_root("x = 1\n")
        root.dispose()
        before = list(engine._pending_events)
        del root
        gc.collect()
        self.assertEqual(engine._pending_events, before)
        self.assertEqual(
            [event.data["reason"] for event in before if event.kind == "vm.disposed"],
            ["dispose"],
        )

    def test_tree_collection_preserves_states_and_descendant_order(self):
        engine = SericiteEngine()
        root = engine.create_root(
            "child = VM(\"grandchild = VM('x = 1')\")\nchild.run()\n"
        )
        root.run()
        del root
        gc.collect()

        disposed = [
            event for event in engine._pending_events if event.kind == "vm.disposed"
        ]
        self.assertEqual([event.vm_id for event in disposed], [2, 1, 0])
        self.assertEqual(
            [event.data for event in disposed],
            [
                {"reason": "gc", "state": "ready"},
                {"reason": "gc", "state": "done"},
                {"reason": "gc", "state": "done"},
            ],
        )
        self.assertEqual(
            [event.sequence for event in engine._pending_events],
            list(range(1, len(engine._pending_events) + 1)),
        )
        self.assertEqual(engine._registry.records, {})


if __name__ == "__main__":
    unittest.main()
