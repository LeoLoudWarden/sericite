from __future__ import annotations

import gc
import unittest
from dataclasses import FrozenInstanceError
from unittest.mock import patch

from sericite import (
    SericiteEngine,
    SericiteError,
    SericiteEvent,
    SericiteLimits,
    SericiteObservation,
)


class ObservationSessionTests(unittest.TestCase):
    def test_registration_close_context_and_no_historical_replay(self):
        engine = SericiteEngine()
        with self.assertRaises(SericiteError) as caught:
            engine.observe(None)
        self.assertEqual(caught.exception.kind, "type_error")

        root = engine.create_root("print('live')")
        events = []
        observation = engine.observe(events.append)
        self.assertIsInstance(observation, SericiteObservation)
        self.assertEqual(root.run(), "live\n")
        self.assertEqual(
            [event.kind for event in events], ["vm.output", "vm.state_changed"]
        )
        self.assertIsInstance(events[0], SericiteEvent)
        with self.assertRaises(FrozenInstanceError):
            events[0].kind = "forged"
        observation.close()
        observation.close()
        observation.poll()
        self.assertTrue(observation.closed)

        with engine.observe(events.append) as second:
            root.run()
        self.assertTrue(second.closed)
        self.assertEqual(len(events), 2)
        root.dispose()

    def test_sink_failure_is_isolated_and_event_data_is_independent(self):
        engine = SericiteEngine()
        good_events = []
        calls = []

        def bad_sink(event):
            calls.append(event)
            if event.kind == "vm.created":
                event.data["addons"] = ("forged",)
            if event.kind == "vm.output":
                event.data["text"] = "forged"
                raise RuntimeError("sink failed")

        bad = engine.observe(bad_sink)
        good = engine.observe(good_events.append)
        root = engine.create_root("print('real')", addons={"addon": lambda: None})
        self.assertEqual(root.run(), "real\n")
        self.assertEqual(root.state, "done")
        self.assertTrue(bad.closed)
        self.assertTrue(bad.failed)
        self.assertEqual(bad.failure, "RuntimeError: sink failed")
        self.assertEqual(len(calls), 2)
        self.assertEqual(
            [event.kind for event in good_events],
            ["vm.created", "vm.output", "vm.state_changed"],
        )
        self.assertEqual(good_events[0].data["addons"], ("addon",))
        self.assertEqual(good_events[1].data["text"], "real\n")
        self.assertIsNot(calls[0].data, good_events[0].data)
        good.close()
        root.dispose()

    def test_unprintable_failure_uses_only_exception_class(self):
        class UnprintableError(RuntimeError):
            def __str__(self):
                raise ValueError("cannot format")

        engine = SericiteEngine()
        observation = engine.observe(
            lambda event: (_ for _ in ()).throw(UnprintableError())
        )
        root = engine.create_root("x = 1\n")
        self.assertTrue(observation.closed)
        self.assertTrue(observation.failed)
        self.assertEqual(observation.failure, "UnprintableError")
        self.assertEqual(root.run(), "")
        root.dispose()

    def test_closing_another_observer_stops_current_delivery(self):
        engine = SericiteEngine()
        first_events = []
        second_events = []
        second = None

        def close_second(event):
            first_events.append(event)
            second.close()

        first = engine.observe(close_second)
        second = engine.observe(second_events.append)
        root = engine.create_root("print('x')")
        self.assertTrue(second.closed)
        self.assertEqual(second_events, [])
        self.assertEqual([event.kind for event in first_events], ["vm.created"])
        first.close()
        root.dispose()

    def test_base_exception_propagates_and_driver_can_continue(self):
        engine = SericiteEngine()

        def interrupt(event):
            if event.kind == "vm.output":
                raise KeyboardInterrupt

        observation = engine.observe(interrupt)
        root = engine.create_root("print('x')")
        with self.assertRaises(KeyboardInterrupt):
            root.run()
        observation.close()
        self.assertEqual(root.run(), "x\n")
        self.assertEqual(root.state, "done")
        root.dispose()

    def test_base_exception_preserves_other_observers_and_pending_facts(self):
        engine = SericiteEngine()
        good_events = []
        interrupted = []

        def interrupt(event):
            if event.kind == "vm.output":
                interrupted.append(event)
                raise KeyboardInterrupt

        engine.observe(interrupt)
        good = engine.observe(good_events.append)
        root = engine.create_root("print('x')")
        with self.assertRaises(KeyboardInterrupt):
            root.run()
        self.assertEqual(
            [event.kind for event in good_events], ["vm.created", "vm.output"]
        )
        root.run()
        self.assertEqual(len(interrupted), 1)
        self.assertEqual(
            [event.kind for event in good_events],
            ["vm.created", "vm.output", "vm.state_changed"],
        )
        sequences = [event.sequence for event in good_events]
        self.assertEqual(sequences, sorted(set(sequences)))
        good.close()
        root.dispose()

    def test_reentry_is_rejected_but_close_and_readonly_snapshot_work(self):
        engine = SericiteEngine()
        errors = []
        scenes = []
        observation = None
        root = None
        workspace = engine.create_vfs()

        def sink(event):
            if event.kind != "vm.output":
                return
            scenes.append(observation.snapshot(event.vm_id))
            operations = (
                lambda: root.run(),
                lambda: root.dispose(),
                lambda: root.feed_input("x"),
                lambda: root.snapshot(),
                lambda: engine.create_root(""),
                lambda: engine.create_vfs(),
                lambda: workspace.read_file("/missing"),
                lambda: workspace.dispose(),
                lambda: engine.observe(lambda event: None),
                lambda: observation.poll(),
            )
            for operation in operations:
                try:
                    operation()
                except SericiteError as error:
                    errors.append(error.kind)
            observation.close()

        observation = engine.observe(sink)
        root = engine.create_root("print('x')")
        self.assertEqual(root.run(), "x\n")
        self.assertEqual(errors, ["runtime_error"] * 10)
        self.assertFalse(workspace.disposed)
        workspace.write_file("/kept", "yes")
        self.assertEqual(workspace.read_file("/kept"), "yes")
        workspace.dispose()
        self.assertEqual(scenes[0]["state"], "ready")
        self.assertEqual(scenes[0]["stdout"], "x\n")
        self.assertTrue(observation.closed)
        self.assertEqual(root.state, "done")
        root.dispose()

    def test_breakpoint_callback_snapshot_matches_event(self):
        engine = SericiteEngine()
        scenes = []
        observation = None

        def sink(event):
            if event.data.get("new_state") == "paused":
                snapshot = observation.snapshot(event.vm_id)
                scenes.append((event.data["breakpoint"], snapshot))

        observation = engine.observe(sink)
        root = engine.create_root("x = 1\nx = 2\n")
        root.add_breakpoint(2)
        root.run()
        self.assertEqual(len(scenes), 1)
        event_breakpoint, snapshot = scenes[0]
        self.assertEqual(event_breakpoint, {"line": 2, "path": None})
        self.assertEqual(snapshot["state"], "paused")
        self.assertEqual(snapshot["breakpoint"], event_breakpoint)
        self.assertEqual(snapshot["locals"]["x"], 1)
        observation.close()
        root.run()
        root.dispose()

    def test_gc_poll_filters_closed_and_late_observers(self):
        engine = SericiteEngine()
        first_events = []
        first = engine.observe(first_events.append)
        root = engine.create_root("x = 1\n")
        del root
        gc.collect()
        self.assertEqual([event.kind for event in first_events], ["vm.created"])

        second_events = []
        second = engine.observe(second_events.append)
        first.poll()
        self.assertEqual(
            [event.kind for event in first_events], ["vm.created", "vm.disposed"]
        )
        self.assertEqual(second_events, [])
        second.poll()
        self.assertEqual(second_events, [])

        third_events = []
        third = engine.observe(third_events.append)
        third.close()
        first.poll()
        self.assertEqual(third_events, [])
        first.close()
        second.close()

    def test_gc_queue_overflow_fails_observers_instead_of_growing_history(self):
        engine = SericiteEngine()
        observation = engine.observe(lambda event: None)
        root = engine.create_root("child = VM('x = 1')")
        root.run()
        with patch("sericite._api.MAX_PENDING_GC_EVENTS", 1):
            del root
            gc.collect()
        self.assertTrue(observation.closed)
        self.assertTrue(observation.failed)
        self.assertEqual(observation.failure, "observation event queue overflow")
        self.assertEqual(engine._delivery_queue, [])

    def test_observation_does_not_change_execution_work(self):
        source = "child = VM('x = 1\\nprint(x)')\nchild.run()\n"
        plain_engine = SericiteEngine()
        plain = plain_engine.create_root(source)
        plain.run()
        plain_root_work = plain.snapshot()["work"]
        plain_child_work = plain_engine._snapshot(1)["work"]
        plain.dispose()

        observed_engine = SericiteEngine()
        with observed_engine.observe(lambda event: None) as observation:
            observed = observed_engine.create_root(source)
            observed.run()
            self.assertEqual(observed.snapshot()["work"], plain_root_work)
            self.assertEqual(observation.snapshot(1)["work"], plain_child_work)
            observed.dispose()

    def test_observation_is_neutral_at_the_exact_work_limit(self):
        engine = SericiteEngine(SericiteLimits(max_work=15))
        root = engine.create_root("x = 1\nprint(x)\n")
        self.assertEqual(root.run(), "1\n")
        self.assertEqual(root.view().work, 15)
        observation = engine.observe(lambda event: None)
        snapshot = observation.snapshot(0)
        self.assertEqual(snapshot["work"], 15)
        self.assertEqual(root.view().work, 15)
        self.assertEqual(root.state, "done")
        observation.close()
        root.dispose()

    def test_snapshot_inside_output_sink_does_not_consume_target_work(self):
        engine = SericiteEngine(SericiteLimits(max_work=24))
        scenes = []
        observation = None

        def sink(event):
            if event.kind == "vm.output":
                scenes.append(observation.snapshot(event.vm_id))

        observation = engine.observe(sink)
        root = engine.create_root("x = 1\nprint(x)\n")
        self.assertEqual(root.run(), "1\n")
        self.assertEqual(root.state, "done")
        self.assertEqual(len(scenes), 1)
        observation.close()
        root.dispose()

    def test_opening_resource_failure_is_consistent_in_observation(self):
        engine = SericiteEngine(SericiteLimits(max_work=1))
        events = []
        observation = engine.observe(events.append)
        root = engine.create_root("print(42)\n")
        self.assertEqual(events, [])
        self.assertEqual(engine._registry.records[0].state, "resource_exhausted")

        before = observation.snapshot(0)
        self.assertEqual(before["state"], "resource_exhausted")
        self.assertEqual(before["error"]["kind"], "resource_exhausted")
        self.assertEqual(before["error"]["message"], "work limit exceeded")
        with self.assertRaises(SericiteError) as caught:
            root.run()
        self.assertEqual(caught.exception.kind, "resource_exhausted")
        self.assertEqual(observation.snapshot(0), before)
        self.assertEqual(events, [])
        observation.close()
        root.dispose()

    def test_public_snapshot_validation_and_closed_session(self):
        engine = SericiteEngine()
        observation = engine.observe(lambda event: None)
        root = engine.create_root("")
        for vm_id in (True, -1, 1.0, "0", None):
            with self.subTest(vm_id=vm_id), self.assertRaises(SericiteError) as caught:
                observation.snapshot(vm_id)
            self.assertEqual(caught.exception.kind, "type_error")
        with self.assertRaises(SericiteError) as caught:
            observation.snapshot(99)
        self.assertEqual(caught.exception.kind, "runtime_error")
        root.dispose()
        with self.assertRaises(SericiteError):
            observation.snapshot(0)
        observation.close()
        with self.assertRaises(SericiteError) as caught:
            observation.snapshot(0)
        self.assertEqual(caught.exception.kind, "runtime_error")


if __name__ == "__main__":
    unittest.main()
