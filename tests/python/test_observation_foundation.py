from __future__ import annotations

import unittest

from observation_helpers import capture_events

from sericite import SericiteEngine, SericiteError


class ObservationFoundationTests(unittest.TestCase):
    def test_root_creation_is_single_use_even_after_dispose(self):
        engine = SericiteEngine()
        vm = engine.create_root("x = 1\n")
        with self.assertRaises(SericiteError) as caught:
            engine.create_root("x = 2\n")
        self.assertEqual(caught.exception.kind, "runtime_error")
        vm.dispose()
        with self.assertRaises(SericiteError):
            engine.create_root("x = 3\n")

    def test_failed_first_creation_can_be_retried(self):
        engine = SericiteEngine()
        with self.assertRaises(SericiteError):
            engine.create_root("x = (\n")
        vm = engine.create_root("x = 1\n")
        self.assertEqual(vm.state, "ready")
        vm.dispose()

    def test_nested_creation_uses_account_identity_and_parent_links(self):
        engine = SericiteEngine()
        events = capture_events(engine)
        root = engine.create_root("child = VM('x = 1')\n")
        root.run()
        events = [event for event in events if event.kind == "vm.created"]
        self.assertEqual([event.kind for event in events], ["vm.created", "vm.created"])
        root_event, child_event = events
        self.assertEqual(
            (root_event.vm_id, root_event.parent_id, root_event.depth), (0, None, 0)
        )
        self.assertEqual(
            (child_event.vm_id, child_event.parent_id, child_event.depth),
            (1, 0, 1),
        )
        self.assertEqual(child_event.sequence, root_event.sequence + 1)
        self.assertEqual(engine._registry.records[0].child_count, 1)
        self.assertEqual(engine._registry.records[1].parent_id, 0)
        root.dispose()

    def test_created_event_addons_are_sorted(self):
        engine = SericiteEngine()
        events = capture_events(engine)
        root = engine.create_root(
            "from __addon__ import zeta, alpha, mid\n"
            "child = VM('', addons={'zeta': zeta, 'alpha': alpha, 'mid': mid})\n",
            addons={
                "zeta": lambda: None,
                "alpha": lambda: None,
                "mid": lambda: None,
            },
        )
        root.run()
        created = [event for event in events if event.kind == "vm.created"]
        self.assertEqual(len(created), 2)
        for event in created:
            with self.subTest(vm_id=event.vm_id):
                self.assertEqual(event.data["addons"], ("alpha", "mid", "zeta"))
        root.dispose()

    def test_failed_nested_creation_does_not_register_a_child(self):
        engine = SericiteEngine()
        events = capture_events(engine)
        root = engine.create_root("child = VM('x = (')\n")
        with self.assertRaises(SericiteError):
            root.run()
        created = [event for event in events if event.kind == "vm.created"]
        self.assertEqual(len(created), 1)
        self.assertEqual(events[-1].kind, "vm.state_changed")
        self.assertEqual(events[-1].data["new_state"], "error")
        self.assertEqual(set(engine._registry.records), {0})
        root.dispose()

    def test_grandchild_uses_incrementing_ids(self):
        engine = SericiteEngine()
        root = engine.create_root(
            "child = VM('grandchild = VM(\"x = 1\")')\nchild.run()\n"
        )
        root.run()
        self.assertEqual(set(engine._registry.records), {0, 1, 2})
        self.assertEqual(engine._registry.records[2].parent_id, 1)
        self.assertEqual(engine._registry.records[2].depth, 2)
        root.dispose()


if __name__ == "__main__":
    unittest.main()
