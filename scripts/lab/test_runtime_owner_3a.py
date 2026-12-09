"""Offline owner protocol and conservative drain tests."""
import contextlib
import io
import json
import unittest
from unittest.mock import Mock, patch

import closed_only_3a as lab
import external_containment_3a as ext
import runtime_owner_3a as runtime


def actual_frames(events):
    output = io.StringIO()
    with contextlib.redirect_stdout(output), patch.object(lab.time, "monotonic_ns",
                                                           side_effect=range(11, 11 + len(events))):
        for kind, fields in events:
            lab.emit(kind, **fields)
    return output.getvalue().encode()


class SupervisorTests(unittest.TestCase):
    def test_actual_supervisor_shutdown_event_sequence(self):
        frames = runtime.SupervisorFrames(10)
        heartbeat = actual_frames([(runtime.HEARTBEAT, {})])
        self.assertEqual(frames.feed(heartbeat[:10], 12), "observing_not_permission")
        self.assertEqual(frames.feed(heartbeat[10:], 12), "observing_not_permission")
        self.assertEqual(frames.heartbeat.last, 11)
        events = [
            ("peer_links_down_readback_not_traffic_proof",
             {"latch_recorded": True, "peers_verified": 2}),
            ("direct_workers_reaped_not_descendant_drain_proof", {}),
            ("containment_required", {"reason": "containment_or_drain_unverified"}),
        ]
        # Use the same emitter and exact terminal event schemas as contain_3a.
        raw = actual_frames([(runtime.HEARTBEAT, {})] + events).split(b"\n", 1)[1]
        self.assertEqual(frames.feed(raw, 20), "containment_required")
        self.assertFalse(frames.failed)
        self.assertTrue(frames.terminal)
        self.assertEqual(frames.diagnostics, [e[0] for e in events])
        self.assertEqual(frames.heartbeat.last, 11)

    def test_failure_diagnostics_are_not_healthy(self):
        raw = actual_frames([
            ("isolation_unverified_console_required",
             {"latch_recorded": False, "peers_verified": 1}),
            ("worker_drain_unverified_console_required", {}),
        ])
        frames = runtime.SupervisorFrames(10)
        self.assertEqual(frames.feed(raw, 20), "containment_required")
        self.assertTrue(frames.terminal)
        self.assertFalse(frames.failed)
        self.assertFalse(frames.heartbeat.seen)

    def test_replay_unknown_or_malformed_frame_latches(self):
        raw = actual_frames([(runtime.HEARTBEAT, {})])
        for bad in (b'{"event":"x"}\n', b'{"event":1,"event":2}\n',
                    b'x' * (runtime.MAX_FRAME + 1),
                    actual_frames([("observer_heartbeat_not_proof", {})])):
            frames = runtime.SupervisorFrames(10)
            self.assertEqual(frames.feed(bad, 12), "containment_required")
            self.assertTrue(frames.failed)
        frames = runtime.SupervisorFrames(10)
        frames.feed(raw, 12)
        self.assertEqual(frames.feed(raw, 13), "containment_required")

    def test_heartbeat_after_terminal_refused(self):
        frames = runtime.SupervisorFrames(10)
        raw = actual_frames([("containment_required", {"reason": "operator_stop_requested"}),
                             (runtime.HEARTBEAT, {})])
        self.assertEqual(frames.feed(raw, 20), "containment_required")
        self.assertTrue(frames.failed)

    def test_owner_step_feeds_before_evaluating_deadline(self):
        closer = Mock(return_value=True)
        owner = ext.Owner(closer, Mock(return_value=True), Mock(return_value=True))
        supervisor = Mock(spec=runtime.SupervisorPipe)
        supervisor.pidfd = 7
        supervisor.frames = runtime.SupervisorFrames(10)
        reader = Mock(spec=runtime.stream.BoundReader)
        reader.poll_once.return_value = "fresh_readback_not_permission"
        now = ext.SUPERVISOR_TIMEOUT_NS + 12
        def feed():
            raw = json.dumps({"event": runtime.HEARTBEAT, "monotonic_ns": now - 1,
                              "owner_self_review": True}).encode() + b"\n"
            return supervisor.frames.feed(raw, now)
        supervisor.poll_once.side_effect = feed
        poll = Mock()
        poll.poll.return_value = []
        with patch.object(runtime, "gate"), patch.object(ext, "gate"), \
                patch.object(ext.select, "poll", return_value=poll), \
                patch.object(ext.time, "monotonic_ns", return_value=now):
            self.assertEqual(runtime.owner_step(owner, supervisor, reader, 1, 1, "idle"),
                             "observing_not_permission")
        closer.assert_not_called()
        self.assertEqual(supervisor.frames.heartbeat.last, now - 1)
        reader.poll_once.assert_called_once_with(1, 1)

    def test_loop_stops_on_real_dispatch_candidate(self):
        closer = Mock(return_value=True)
        owner = ext.Owner(closer, Mock(return_value=True), Mock(return_value=True))
        supervisor = Mock(spec=runtime.SupervisorPipe)
        supervisor.poll_once.side_effect = ["supervisor_exit"]
        reader = Mock(spec=runtime.stream.BoundReader)
        with patch.object(runtime, "gate"), patch.object(runtime.time, "sleep") as sleep:
            result = runtime.owner_loop(owner, supervisor, reader, 1, 1,
                                        lambda: ("idle", None), lambda: False)
        self.assertEqual(result, "close_and_drain_candidate_not_traffic_proof")
        closer.assert_called_once_with("supervisor_exit")
        sleep.assert_not_called()


class DrainTests(unittest.TestCase):
    def test_only_exact_owner_retained_handles(self):
        ids = frozenset({(1, 2), (1, 3)})
        task = (9, 9)
        allowed = frozenset({(task, 7, (1, 2))})
        rows = [(task, frozenset({(1, 1)}), ((7, (1, 2)),))]
        self.assertTrue(runtime.assess_inventory(rows, ids, allowed))
        for bad in ([], rows + rows,
                    rows + [((8, 8), frozenset({(1, 3)}), ())],
                    rows + [((8, 8), frozenset(), ((7, (1, 2)),))],
                    [(task, frozenset(), ((8, (1, 2)),))]):
            with self.assertRaises(lab.Blocked):
                runtime.assess_inventory(bad, ids, allowed)

    def test_visible_absence_never_certifies_full_drain(self):
        inspector = runtime.DrainInspector.__new__(runtime.DrainInspector)
        inspector.identities = frozenset({(1, 2)})
        inspector.allowed = frozenset()
        inspector.group = Mock()
        inspector.group.is_populated.return_value = False
        inspector.operation_state = Mock(return_value=("sealed", 0, 0))
        with patch.object(runtime, "gate"), patch.object(runtime, "scan_tasks",
                                                       return_value=[]) as scan:
            self.assertEqual(inspector.inspect(), "visible_drain_candidate_not_complete_proof")
            self.assertEqual(scan.call_count, 2)
            self.assertFalse(inspector.verify())
            inspector.operation_state.return_value = ("sealed", 1, 0)
            self.assertEqual(inspector.inspect(), "drain_unverified_console_required")
            inspector.operation_state.return_value = ("sealed", 0, 1)
            self.assertEqual(inspector.inspect(), "drain_unverified_console_required")
            inspector.operation_state.return_value = ("sealed", 0, 0)
            inspector.group.is_populated.return_value = True
            self.assertEqual(inspector.inspect(), "drain_unverified_console_required")

    def test_gate_precedes_proc_or_pipe_access(self):
        with patch.object(runtime.os, "listdir") as listing, \
                patch.object(runtime.os, "fstat") as fstat:
            for call, args in ((runtime.run, ()), (runtime.scan_tasks, (frozenset(),)),
                               (runtime.SupervisorPipe, (3, 4, 0)),
                               (runtime.bind_runtime_owner, ({}, None, (), None))):
                with self.assertRaisesRegex(lab.Blocked, "preparation_only_execution_blocked"):
                    call(*args)
            listing.assert_not_called()
            fstat.assert_not_called()


if __name__ == "__main__":
    unittest.main()
