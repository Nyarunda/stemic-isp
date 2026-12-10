import copy
import unittest
from unittest.mock import patch

import closed_only_3a as lab
import confined_trace_3a as trace
from test_witness_acquisition_3a import approval
from test_witness_3a import trace_fixture


def attempts():
    return [{"sequence": n, "result": "local_permission_denied"} for n in range(1, 4)]


class TraceTests(unittest.TestCase):
    def ledger(self, case="v4-output-left", nonce="a" * 32):
        a = approval()
        ledger = trace.OfflineTraceLedger(a, case, nonce, 10)
        return a, ledger

    def frame(self, ledger):
        return {"event": "tracer_ready", "binding": copy.deepcopy(ledger.binding),
                "payload": 11}

    def ready(self, ledger):
        ledger.ready(self.frame(ledger), 11)

    def test_roles_and_refusal(self):
        self.assertEqual(len(trace.TRACE_ROLES), 4)
        self.assertIs(trace.TRACE_ROLES, trace.owned_window.TRACE_ROLES)
        self.assertFalse(trace.EXECUTION_READY)
        with self.assertRaises(lab.Blocked):
            trace.gate()
        with patch.object(trace, "EXECUTION_READY", True), patch.object(
                trace.acquisition, "gate") as gate:
            trace.gate()
            gate.assert_called_once()
            with self.assertRaises(lab.Blocked):
                trace.admit()
        with self.assertRaises(lab.Blocked):
            self.ledger("v4-input-left")

    def test_real_round_trip(self):
        for role in trace.TRACE_ROLES:
            a, ledger = self.ledger(role.split(":")[1])
            self.ready(ledger)
            raw, _ = trace_fixture(ledger.contract["plan"])
            ledger.feed(raw[:20], 12)
            ledger.feed(raw[20:], 13)
            ledger.end(14)
            self.assertEqual(ledger.finish(a, attempts(), 15),
                             {"result": "unbound_trace_review_not_evidence",
                              "observed": [1, 2, 3]})
            with self.assertRaises(lab.Blocked):
                ledger.finish(a, attempts(), 16)

    def test_ready_binding(self):
        for key, value in (("case", "v6-output-right"), ("nonce", "b" * 32),
                           ("namespace", [1, 999]), ("boot", "other"),
                           ("generation", True), ("approval_sha256", "b" * 64),
                           ("ifname", "wrong"), ("ifindex", -1)):
            _, ledger = self.ledger()
            frame = self.frame(ledger)
            frame["binding"][key] = value
            with self.subTest(key=key), self.assertRaises(lab.Blocked):
                ledger.ready(frame, 11)
            self.assertTrue(ledger.failed)

    def test_bad_bytes_and_sender_mismatch(self):
        for fault in ("case", "nonce", "replay", "sender"):
            a, ledger = self.ledger()
            self.ready(ledger)
            raw, _ = trace_fixture(ledger.contract["plan"])
            sender = attempts()
            if fault == "case":
                _, other = self.ledger("v6-output-right")
                raw, _ = trace_fixture(other.contract["plan"])
            elif fault == "nonce":
                _, other = self.ledger(nonce="b" * 32)
                raw, _ = trace_fixture(other.contract["plan"])
            elif fault == "replay":
                raw += raw
            else:
                sender[0]["result"] = "sent"
            ledger.feed(raw, 12)
            ledger.end(13)
            with self.subTest(fault=fault), self.assertRaises(lab.Blocked):
                ledger.finish(a, sender, 14)
            self.assertTrue(ledger.failed)

    def test_bounds_and_latch(self):
        for chunk, now in ((b"", 12), (b"x" * 8193, 12), (b"x", 9),
                           (b"x", 12 + trace.evidence.MAX_CASE_NS)):
            _, ledger = self.ledger()
            self.ready(ledger)
            with self.assertRaises(lab.Blocked):
                ledger.feed(chunk, now)
            self.assertTrue(ledger.failed)
            with self.assertRaises(lab.Blocked):
                ledger.feed(b"x", 12)

    def test_deadlines_and_order(self):
        _, ledger = self.ledger()
        with self.assertRaises(lab.Blocked):
            ledger.ready(self.frame(ledger), 11 + trace.STARTUP_NS)
        _, ledger = self.ledger()
        with self.assertRaises(lab.Blocked):
            ledger.feed(b"x", 11)
        _, ledger = self.ledger()
        self.ready(ledger)
        with self.assertRaises(lab.Blocked):
            ledger.ready(self.frame(ledger), 12)
        a, ledger = self.ledger()
        self.ready(ledger)
        raw, _ = trace_fixture(ledger.contract["plan"])
        ledger.feed(raw, 12)
        ledger.end(13)
        with self.assertRaises(lab.Blocked):
            ledger.finish(a, attempts(), 14 + trace.EXIT_NS)

    def test_changed_approval_fails(self):
        a, ledger = self.ledger()
        self.ready(ledger)
        raw, _ = trace_fixture(ledger.contract["plan"])
        ledger.feed(raw, 12)
        ledger.end(13)
        a["lifecycle_generation"] += 1
        with self.assertRaises(lab.Blocked):
            ledger.finish(a, attempts(), 14)
        self.assertTrue(ledger.failed)


if __name__ == "__main__":
    unittest.main()
