import unittest
from unittest.mock import patch

import closed_only_3a as lab
import confined_trace_3a as trace


class TraceTests(unittest.TestCase):
    def ledger(self):
        plan = {"case": trace.TRACE_ROLES[0].split(":")[1], "phase": "denied",
                "nonce": "a" * 32}
        with patch.object(trace.acquisition, "fixed_trace_contract",
                          return_value={"plan": plan}), patch.object(
                              trace.owned_window, "binding", return_value={"generation": 1}):
            return trace.OfflineTraceLedger({}, plan["case"], plan["nonce"], 10)

    def test_roles_and_refusal(self):
        self.assertEqual(len(trace.TRACE_ROLES), 4)
        self.assertFalse(trace.EXECUTION_READY)
        with patch.object(trace, "EXECUTION_READY", True):
            with self.assertRaises(lab.Blocked):
                trace.admit()

    def test_bounds_and_latch(self):
        for chunk, now in ((b"", 10), (b"x" * 8193, 10), (b"x", 9),
                           (b"x", 11 + trace.evidence.MAX_CASE_NS)):
            ledger = self.ledger()
            with self.assertRaises(lab.Blocked):
                ledger.feed(chunk, now)
            self.assertTrue(ledger.failed)
            with self.assertRaises(lab.Blocked):
                ledger.feed(b"x", 10)

    def test_candidate_only_and_single_completion(self):
        ledger = self.ledger()
        ledger.feed(b"part", 11)
        ledger.feed(b"two", 12)
        candidate = {"result": "unbound_trace_review_not_evidence", "observed": []}
        with patch.object(trace.owned_window, "binding", return_value={"generation": 1}), \
                patch.object(trace.acquisition, "review_trace_result",
                             return_value=candidate) as review:
            self.assertEqual(ledger.finish({}, [], 13), candidate)
            self.assertEqual(review.call_args.args[4], b"parttwo")
            with self.assertRaises(lab.Blocked):
                ledger.finish({}, [], 14)

    def test_changed_binding_fails(self):
        ledger = self.ledger()
        ledger.feed(b"x", 11)
        with patch.object(trace.owned_window, "binding", return_value={"generation": 2}):
            with self.assertRaises(lab.Blocked):
                ledger.finish({}, [], 12)
        self.assertTrue(ledger.failed)


if __name__ == "__main__":
    unittest.main()
