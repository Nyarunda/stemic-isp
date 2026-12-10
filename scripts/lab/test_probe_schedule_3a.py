import unittest
from unittest.mock import patch
import probe_schedule_3a as s
import closed_only_3a as lab


class ScheduleTests(unittest.TestCase):
    def setUp(self):
        self.binding = ("v4-input-left", "denied", "a" * 32)
        self.schedule = s.Schedule(*self.binding, 0)

    def ready(self):
        return self.schedule.event(self.binding, "receiver_ready", 10, 10)

    def test_normal(self):
        self.assertEqual(self.ready(), "sender_candidate_not_permission")
        self.schedule.event(self.binding, "sender_complete", 20, 20)
        t = 10 + s.RECEIVE_NS
        self.assertEqual(self.schedule.event(self.binding, "receiver_complete", t, t),
                         "offline_schedule_complete_not_evidence")

    def test_missing_receiver(self):
        with self.assertRaisesRegex(lab.Blocked, "receiver_deadline"):
            self.schedule.tick(s.START_NS)
        self.assertEqual(self.schedule.state, "failed")

    def test_late_sender(self):
        self.ready()
        with self.assertRaisesRegex(lab.Blocked, "sender_deadline"):
            self.schedule.tick(10 + s.SEND_NS)
        self.assertFalse(self.schedule.receiver_done)
        self.assertEqual(self.schedule.state, "failed")

    def test_receiver_only_expiry(self):
        self.ready()
        self.schedule.event(self.binding, "sender_complete", 20, 20)
        with self.assertRaisesRegex(lab.Blocked, "receiver_deadline"):
            self.schedule.tick(10 + s.RECEIVE_NS + s.EXIT_NS)
        self.assertTrue(self.schedule.sender_done)

    def test_skew(self):
        with self.assertRaises(lab.Blocked):
            self.schedule.event(self.binding, "receiver_ready", 0, s.SKEW_NS + 1)

    def test_wrong_order_and_replay(self):
        with self.assertRaises(lab.Blocked):
            self.schedule.event(self.binding, "sender_complete", 1, 1)
        with self.assertRaises(lab.Blocked):
            self.ready()

    def test_wrong_binding(self):
        with self.assertRaises(lab.Blocked):
            self.schedule.event(("v4-input-left", "denied", "b"*32),
                                "receiver_ready", 1, 1)

    def test_admission_refuses(self):
        with self.assertRaises(lab.Blocked):
            s.admit()
        with patch.object(s, "EXECUTION_READY", True), patch.object(s.witness, "require_phase_handoff"):
            with self.assertRaisesRegex(lab.Blocked, "scheduler_watchdog_not_proven"):
                s.admit()

    def test_sender_completion_at_deadline_rejected(self):
        self.ready()
        t = self.schedule.sender_deadline
        with self.assertRaisesRegex(lab.Blocked, "sender_deadline"):
            self.schedule.event(self.binding, "sender_complete", t, t)
        self.assertFalse(self.schedule.sender_done)
        self.assertEqual(self.schedule.state, "failed")

    def test_early_receiver_completion_rejected(self):
        self.ready()
        self.schedule.event(self.binding, "sender_complete", 20, 20)
        t = self.schedule.ready + s.RECEIVE_NS - 1
        with self.assertRaisesRegex(lab.Blocked, "unexpected_receiver_completion"):
            self.schedule.event(self.binding, "receiver_complete", t, t)
        self.assertFalse(self.schedule.receiver_done)
        self.assertEqual(self.schedule.state, "failed")

    def test_event_after_failure_rejected(self):
        with self.assertRaisesRegex(lab.Blocked, "receiver_deadline"):
            self.schedule.tick(s.START_NS)
        t = s.START_NS + 1
        with self.assertRaisesRegex(lab.Blocked, "schedule_clock_or_latch"):
            self.schedule.event(self.binding, "receiver_ready", t, t)
        self.assertIsNone(self.schedule.ready)
        self.assertFalse(self.schedule.sender_done)
        self.assertFalse(self.schedule.receiver_done)
        self.assertEqual(self.schedule.state, "failed")

    def test_backwards_clock_rejected(self):
        self.ready()
        with self.assertRaisesRegex(lab.Blocked, "schedule_clock_or_latch"):
            self.schedule.tick(9)
        self.assertEqual(self.schedule.last, 10)
        self.assertEqual(self.schedule.state, "failed")
        with self.assertRaisesRegex(lab.Blocked, "schedule_clock_or_latch"):
            self.schedule.tick(11)
