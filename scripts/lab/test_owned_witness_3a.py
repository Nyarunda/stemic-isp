"""Offline witness admission/pipe protocol and exact reaping tests."""
import copy
import json
import select
import stat
import unittest
from types import SimpleNamespace
from unittest.mock import Mock, patch

import closed_only_3a as lab
import owned_process_3a as owned
import owned_witness_3a as window
import witness_3a as witness
from test_witness_acquisition_3a import approval


CASE = "v4-input-left"
PHASE = "denied"
NONCE = "a" * 32


def fixture():
    a = approval()
    a["owned_witness_reviewed"] = True
    return a


def frames(a):
    ledger = window.WindowLedger(a, CASE, PHASE, NONCE, 0)
    start = 10
    finish = start + witness.CAPTURE_NS
    result = witness.witness_frame(ledger.plan, start, finish, [1, 2, 3])
    ready = {"event": "ready", "binding": ledger.binding, "payload": start}
    complete = {"event": "complete", "binding": ledger.binding, "payload": result}
    return ledger, ready, complete


def encode(frame):
    return json.dumps(frame).encode() + b"\n"


class LedgerTests(unittest.TestCase):
    def test_fixed_roles_and_nonces_are_never_reused(self):
        a = fixture()
        role, argv = window.fixed_argv(a, CASE, PHASE, NONCE)
        self.assertEqual(window.WINDOW_ROLES, owned.WINDOW_ROLES)
        self.assertEqual(len(window.WINDOW_ROLES), 32)
        self.assertEqual(argv[-3:], (CASE, PHASE, NONCE))
        account = owned.Accounting()
        token = account.reserve_window(role, NONCE)
        with self.assertRaises(lab.Blocked):
            account.reserve_window(window.WINDOW_ROLES[-1], "b" * 32)
        account.finish(token, True)
        for r, n in ((role, "b" * 32), (window.WINDOW_ROLES[-1], NONCE)):
            with self.assertRaises(lab.Blocked):
                account.reserve_window(r, n)
        token = account.reserve_window(window.WINDOW_ROLES[-1], "b" * 32)
        account.finish(token, False)
        self.assertIn(token, account.unknown)
        with self.assertRaises(lab.Blocked):
            account.finish(token, True)

    def test_output_denied_cannot_use_packet_witness_role(self):
        with self.assertRaises(lab.Blocked):
            window.fixed_argv(fixture(), "v4-output-left", PHASE, NONCE)

    def test_partial_frames_and_complete_only_after_successful_exit(self):
        ledger, ready, complete = frames(fixture())
        raw = encode(ready)
        self.assertTrue(ledger.feed(raw[:10], 11))
        self.assertIsNone(ledger.ready)
        self.assertTrue(ledger.feed(raw[10:], 12))
        self.assertEqual(ledger.ready, 10)
        finish = complete["payload"]["monotonic_ns"]
        self.assertTrue(ledger.feed(encode(complete), finish))
        self.assertEqual(ledger.finish(0, finish + 1), complete["payload"])

    def test_binding_order_deadline_and_duplicate_faults_latch(self):
        for fault in ("wrong_binding", "complete_first", "duplicate_ready",
                      "short_window", "late_ready", "late_exit", "bad_exit"):
            ledger, ready, complete = frames(fixture())
            finish = complete["payload"]["monotonic_ns"]
            if fault == "wrong_binding":
                bad = copy.deepcopy(ready)
                bad["binding"]["generation"] += 1
                self.assertFalse(ledger.feed(encode(bad), 11))
            elif fault == "complete_first":
                self.assertFalse(ledger.feed(encode(complete), 11))
            elif fault == "late_ready":
                self.assertFalse(ledger.feed(encode(ready), window.STARTUP_NS))
            else:
                self.assertTrue(ledger.feed(encode(ready), 11))
                if fault == "duplicate_ready":
                    self.assertFalse(ledger.feed(encode(ready), 12))
                elif fault == "short_window":
                    complete["payload"]["monotonic_ns"] -= 1
                    self.assertFalse(ledger.feed(encode(complete), finish))
                else:
                    self.assertTrue(ledger.feed(encode(complete), finish))
                    with self.assertRaises(lab.Blocked):
                        ledger.finish(256 if fault == "bad_exit" else 0,
                                      finish + window.EXIT_NS if fault == "late_exit" else finish)
            self.assertTrue(ledger.failed)
            self.assertFalse(ledger.feed(encode(ready), finish + window.EXIT_NS))

    def test_no_live_phase_handoff_even_if_outer_gate_is_mocked(self):
        with patch.object(window, "gate"), patch.object(lab, "read_approval") as read:
            with self.assertRaisesRegex(lab.Blocked, "witness_phase_handoff_not_implemented"):
                window.child_main(CASE, PHASE, NONCE)
            read.assert_not_called()
        with patch.object(window, "gate"), patch.object(owned, "gate"), \
                patch.object(owned.ext.contain, "context"), patch.object(owned.os, "fork") as fork:
            children = owned.OwnedChildren.__new__(owned.OwnedChildren)
            children.approval = fixture()
            children.accounting = owned.Accounting()
            children.check_owner = Mock()
            role, _ = window.fixed_argv(children.approval, CASE, PHASE, NONCE)
            with self.assertRaisesRegex(lab.Blocked, "witness_phase_handoff_not_implemented"):
                children.start(role, window=(CASE, PHASE, NONCE))
            fork.assert_not_called()
            self.assertEqual(children.accounting.state(), ("open", 0, 0))


class OwnedPipeTests(unittest.TestCase):
    def test_exact_child_result_and_reaping(self):
        a = fixture()
        children = Mock(spec=owned.OwnedChildren)
        children.approval = a
        children.accounting = owned.Accounting()
        role, _ = window.fixed_argv(a, CASE, PHASE, NONCE)
        token = children.accounting.reserve_window(role, NONCE)
        children.accounting.children[role] = {
            "pid": 123, "pipe": 7, "pidfd": 8, "started_ns": 0, "reaped": False,
            "window_nonce": NONCE, "window_token": token}
        _, ready, complete = frames(a)
        finish = complete["payload"]["monotonic_ns"]
        owner = Mock()
        owner.latched = False
        info = SimpleNamespace(st_mode=stat.S_IFIFO, st_dev=1, st_ino=2)
        poller = Mock()
        poller.poll.side_effect = [[(7, select.POLLIN)], [(7, select.POLLIN)],
                                   [(7, select.POLLHUP), (8, select.POLLIN)]]
        with patch.object(window, "gate"), patch.object(window.os, "fstat", return_value=info), \
                patch.object(window.os, "get_blocking", return_value=False), \
                patch.object(window.select, "poll", return_value=poller), \
                patch.object(window.os, "read", side_effect=[encode(ready), encode(complete), b""]), \
                patch.object(window.os, "waitpid", return_value=(123, 0)) as reap, \
                patch.object(window.os, "close"), \
                patch.object(window.time, "monotonic_ns", side_effect=[11, 11, finish, finish, finish+1, finish+1]):
            w = window.OwnedWindow(children, CASE, PHASE, NONCE)
            with self.assertRaises(lab.Blocked):
                window.OwnedWindow(children, CASE, PHASE, NONCE)
            self.assertEqual(w.poll_once(owner), "window_ready_candidate")
            self.assertEqual(w.poll_once(owner), "waiting_for_exit")
            self.assertEqual(w.poll_once(owner), "owned_witness_complete_candidate")
        reap.assert_called_once_with(123, window.os.WNOHANG)
        self.assertEqual(w.result, complete["payload"])
        self.assertEqual(children.accounting.state(), ("open", 0, 0))
        owner.contain.assert_not_called()


if __name__ == "__main__":
    unittest.main()
