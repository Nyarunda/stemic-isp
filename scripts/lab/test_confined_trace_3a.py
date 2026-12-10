import copy
import json
import os
import signal
import time
import unittest
from types import SimpleNamespace
from unittest.mock import Mock, patch

import closed_only_3a as lab
import confined_trace_3a as trace
import owned_process_3a as owned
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


    def test_real_pidfd_type_and_identity(self):
        fd = os.pidfd_open(os.getpid())
        try:
            self.assertEqual(trace.verify_pidfd(fd, os.getpid()), lab.identity(os.fstat(fd)))
            with self.assertRaises(lab.Blocked):
                trace.verify_pidfd(fd, os.getpid() + 1)
        finally:
            os.close(fd)
        r, w = os.pipe2(os.O_CLOEXEC)
        try:
            with self.assertRaisesRegex(lab.Blocked, "wrong_trace_pidfd_type"):
                trace.verify_pidfd(r, os.getpid())
        finally:
            os.close(r)
            os.close(w)

    def test_deadline_without_stream_activity(self):
        _, ledger = self.ledger()
        self.assertEqual(ledger.deadline_ns(), 10 + trace.STARTUP_NS)
        self.ready(ledger)
        self.assertEqual(ledger.deadline_ns(), 11 + trace.evidence.MAX_CASE_NS)
        ledger.feed(b"x", 12)
        ledger.end(13)
        self.assertEqual(ledger.deadline_ns(), 13 + trace.EXIT_NS)


    def test_isolation_snapshot_is_never_authority(self):
        sample = {
            "host_pid_ns": [1, 1], "trace_pid_ns": [1, 2],
            "host_mount_ns": [1, 3], "trace_mount_ns": [1, 4],
            "procfs_pid_ns": [1, 2], "trace_writer": [2, 1],
            "sender_writer": [2, 2],
            "tasks": {role: {"pid": pid, "parent": parent, "caps": [0]*5,
                             "no_new_privs": True, "seccomp": 2}
                      for role, pid, parent in (("init", 1, 0), ("tracer", 2, 1),
                                                ("sender", 3, 2))},
            "fds": {"init": [], "tracer": [{"channel": "trace",
                     "identity": [2, 1], "mode": "write"}],
                    "sender": [{"channel": "sender",
                     "identity": [2, 2], "mode": "write"}]},
        }
        self.assertEqual(trace.review_isolation_snapshot(sample),
                         "offline_isolation_snapshot_not_kernel_proof")
        for mutate in (
            lambda a: a.update(trace_pid_ns=a["host_pid_ns"]),
            lambda a: a.update(procfs_pid_ns=a["host_pid_ns"]),
            lambda a: a["tasks"]["sender"].update(parent=1),
            lambda a: a["tasks"]["sender"].update(caps=[1,0,0,0,0]),
            lambda a: a["fds"]["sender"].append(a["fds"]["tracer"][0]),
            lambda a: a["fds"]["sender"][0].update(identity=a["trace_writer"]),
        ):
            altered = copy.deepcopy(sample)
            mutate(altered)
            with self.assertRaises(lab.Blocked):
                trace.review_isolation_snapshot(altered)
        with self.assertRaises(lab.Blocked):
            trace.require_kernel_confinement()
        with self.assertRaises(lab.Blocked):
            trace.require_exclusive_writer()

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


class OwnedTraceTransportTests(unittest.TestCase):
    """Ordinary anonymous pipes and synthetic wait results only.

    No actual subprocess, trace, namespace change or network activity.
    Both admission interlocks are independently exercised.
    """

    def setUp(self):
        self.children = owned.OwnedChildren.__new__(owned.OwnedChildren)
        self.children.accounting = owned.Accounting()
        self.children.approval = approval()
        self.children.approval["confined_trace_reviewed"] = True
        self.children.check_owner = Mock()
        self.close_peers = Mock(return_value=True)
        self.terminate_group = Mock(return_value=True)
        self.children.runtime_owner = owned.ext.Owner(
            self.close_peers, self.terminate_group, Mock(return_value=False))
        self.extra_fds = []
        self.transport = None
        self.case = "v4-output-left"
        self.nonce = "a" * 32

    def tearDown(self):
        if self.transport is not None and self.transport.result is None:
            self.transport.abort()
        for fd in self.extra_fds:
            try:
                os.close(fd)
            except OSError:
                pass

    def mock_writer(self):
        return patch.object(trace, "require_exclusive_writer")

    def prepare(self):
        with patch.object(trace, "gate"), patch.object(trace, "require_phase_handoff"), \
                patch.object(trace, "require_kernel_confinement"), self.mock_writer():
            self.transport = trace.OwnedTracePipes(self.children, self.case, self.nonce)
        return self.transport

    def test_unconditional_handoff_and_confinement_before_reservation(self):
        with patch.object(trace, "gate"), patch.object(trace.os, "pipe2") as pipe:
            with self.assertRaisesRegex(lab.Blocked, "trace_phase_handoff_not_implemented"):
                trace.OwnedTracePipes(self.children, self.case, self.nonce)
            with patch.object(trace, "require_phase_handoff"):
                with self.assertRaisesRegex(lab.Blocked, "trace_kernel_confinement_not_implemented"):
                    trace.OwnedTracePipes(self.children, self.case, self.nonce)
            pipe.assert_not_called()
        with patch.object(owned, "gate"), patch.object(trace.os, "pipe2") as pipe:
            with self.assertRaisesRegex(lab.Blocked, "trace_phase_handoff_not_implemented"):
                self.children.prepare_trace(self.case, self.nonce)
            pipe.assert_not_called()
        self.assertEqual(self.children.accounting.state(), ("open", 0, 0))


    def test_exclusive_writer_refuses_before_pipes(self):
        with patch.object(trace, "gate"), patch.object(trace, "require_phase_handoff"), \
                patch.object(trace, "require_kernel_confinement"), patch.object(trace.os, "pipe2") as pipe:
            with self.assertRaisesRegex(lab.Blocked, "trace_exclusive_writer_not_proven"):
                trace.OwnedTracePipes(self.children, self.case, self.nonce)
            pipe.assert_not_called()

    def test_timer_fault_without_polling(self):
        t = self.prepare()
        t.ledger = Mock()
        t.ledger.deadline_ns.return_value = time.monotonic_ns() + 30_000_000
        def blocked_operation(timer):
            time.sleep(2)
            self.fail("timer did not interrupt the idle operation")
        with patch.object(trace, "gate"), patch.object(trace, "require_phase_handoff"), \
                patch.object(trace, "require_kernel_confinement"), self.mock_writer(), \
                patch.object(t, "poll_once") as poll:
            result = trace.run_with_owner_deadline(t, blocked_operation)
        self.assertEqual(result, "isolation_unverified_console_required")
        poll.assert_not_called()
        self.assertTrue(self.children.accounting.uncertain)
        self.close_peers.assert_called_once_with("uncertain")
        self.terminate_group.assert_called_once()
        self.assertEqual(signal.getitimer(signal.ITIMER_REAL), (0.0, 0.0))
        self.assertEqual(signal.getsignal(signal.SIGALRM), signal.SIG_DFL)

    def test_timer_refuses_existing_handler(self):
        old = signal.signal(signal.SIGALRM, lambda *args: None)
        try:
            with patch.object(trace, "gate"), patch.object(trace, "require_phase_handoff"), \
                    patch.object(trace, "require_kernel_confinement"), self.mock_writer():
                with self.assertRaisesRegex(lab.Blocked, "trace_timer_not_exclusive"):
                    trace.OwnerDeadline()
        finally:
            signal.signal(signal.SIGALRM, old)

    def test_shared_role_nonce_and_window_reservations(self):
        a = self.children.accounting
        role = "trace:" + self.case
        token = a.reserve_trace(role, self.nonce)
        with self.assertRaises(lab.Blocked):
            a.reserve_window(owned.WINDOW_ROLES[0], "b" * 32)
        with self.assertRaises(lab.Blocked):
            a.reserve_trace(trace.TRACE_ROLES[-1], "b" * 32)
        a.finish(token, True)
        with self.assertRaises(lab.Blocked):
            a.reserve_window(owned.WINDOW_ROLES[0], self.nonce)
        with self.assertRaises(lab.Blocked):
            a.reserve_trace(role, "b" * 32)
        with self.assertRaises(lab.Blocked):
            a.claim_role(trace.TRACE_ROLES[-1])
        window = a.reserve_window(owned.WINDOW_ROLES[0], "c" * 32)
        with self.assertRaises(lab.Blocked):
            a.reserve_trace(trace.TRACE_ROLES[-1], "d" * 32)
        a.finish(window, True)
        with self.assertRaises(lab.Blocked):
            a.reserve_trace(trace.TRACE_ROLES[-1], "c" * 32)
        a.seal()
        with self.assertRaises(lab.Blocked):
            a.reserve_trace(trace.TRACE_ROLES[-1], "d" * 32)

    def test_owner_created_distinct_noninheritable_pipes_and_abort(self):
        t = self.prepare()
        fds = [v["fd"] for v in t.ends.values()]
        self.assertEqual(len(fds), 6)
        self.assertEqual(len(set(fds)), 6)
        self.assertEqual(len({tuple(t.ends[c, "r"]["identity"]) for c in trace.CHANNELS}), 3)
        for c in trace.CHANNELS:
            self.assertEqual(t.ends[c, "r"]["identity"], t.ends[c, "w"]["identity"])
            self.assertFalse(os.get_blocking(t._fd(c, "r")))
            self.assertFalse(os.get_inheritable(t._fd(c, "w")))
        self.assertFalse(t.abort())
        for fd in fds:
            with self.assertRaises(OSError):
                os.fstat(fd)
        self.assertIsNone(self.children.accounting.trace_transport)
        self.assertIn(t.token, self.children.accounting.unknown)
        self.assertTrue(self.children.accounting.uncertain)

    def test_partial_pipe_allocation_failure_closes_and_contains(self):
        first = os.pipe2(os.O_CLOEXEC)
        with patch.object(trace, "gate"), patch.object(trace, "require_phase_handoff"), \
                patch.object(trace, "require_kernel_confinement"), self.mock_writer(), patch.object(
                    trace.os, "pipe2", side_effect=[first, OSError("synthetic failure")]):
            with self.assertRaises(OSError):
                trace.OwnedTracePipes(self.children, self.case, self.nonce)
        for fd in first:
            with self.assertRaises(OSError):
                os.fstat(fd)
        self.assertTrue(self.children.accounting.uncertain)
        self.assertTrue(self.children.runtime_owner.latched)
        self.close_peers.assert_called_once_with("uncertain")
        self.terminate_group.assert_called_once()

    def bind_synthetic_child(self):
        t = self.prepare()
        # Simulate inherited write ends and a pidfd readiness notification.
        # No process is started; waitid is always patched in these tests.
        writers = {c: os.dup(t._fd(c, "w")) for c in trace.CHANNELS}
        self.extra_fds.extend(writers.values())
        pidfd, notify = os.pipe2(os.O_CLOEXEC)
        self.extra_fds.extend((pidfd, notify))
        record = {"pid": 123, "pidfd": pidfd, "pipe": None,
                  "started_ns": time.monotonic_ns(), "reaped": False,
                  "trace_nonce": self.nonce, "trace_transport": t}
        self.children.accounting.children[t.role] = record
        with patch.object(trace, "gate"), patch.object(trace, "require_phase_handoff"), \
                patch.object(trace, "require_kernel_confinement"), self.mock_writer(), patch.object(
                    trace, "verify_pidfd", side_effect=lambda fd, pid, **kw: lab.identity(os.fstat(fd))):
            t.bind_child()
        return t, record, writers, notify

    def write_stream(self, t, writers, notify, *, bad_binding=False):
        ready = {"event": "tracer_ready", "binding": copy.deepcopy(t.ledger.binding),
                 "payload": time.monotonic_ns()}
        if bad_binding:
            ready["binding"]["nonce"] = "b" * 32
        sender = {"event": "sender_complete", "binding": t.ledger.binding,
                  "payload": {"monotonic_ns": time.monotonic_ns(), "attempts": attempts()}}
        raw, _ = trace_fixture(t.ledger.contract["plan"])
        values = {"ready": json.dumps(ready).encode() + b"\n", "trace": raw,
                  "sender": json.dumps(sender).encode() + b"\n"}
        for c in trace.CHANNELS:
            self.assertEqual(os.write(writers[c], values[c]), len(values[c]))
            os.close(writers[c])
            self.extra_fds.remove(writers[c])
        os.write(notify, b"1")

    def poll(self, t, status):
        with patch.object(trace, "gate"), patch.object(trace, "require_phase_handoff"), \
                patch.object(trace, "require_kernel_confinement"), self.mock_writer(), patch.object(
                    trace, "verify_pidfd", side_effect=lambda fd, pid, **kw: lab.identity(os.fstat(fd))), \
                patch.object(trace.os, "waitid", return_value=status) as wait:
            result = None
            for _ in range(8):
                result = t.poll_once()
                if result != "trace_transport_pending_not_permission":
                    break
            return result, wait

    def test_exact_pidfd_reap_and_candidate_only(self):
        t, record, writers, notify = self.bind_synthetic_child()
        read_fds = list(t.readers.values())
        pidfd = record["pidfd"]
        self.write_stream(t, writers, notify)
        result, wait = self.poll(t, SimpleNamespace(si_pid=123, si_code=os.CLD_EXITED,
                                                    si_status=0))
        self.assertEqual(result, "owned_transport_candidate_not_evidence")
        wait.assert_called_once_with(os.P_PIDFD, pidfd, os.WEXITED | os.WNOHANG)
        self.extra_fds.remove(pidfd)
        self.assertTrue(record["reaped"])
        self.assertEqual(t.result["result"], "unbound_trace_review_not_evidence")
        self.assertEqual(self.children.accounting.state(), ("open", 0, 0))
        self.assertIsNone(self.children.accounting.trace_transport)
        for fd in (*read_fds, pidfd):
            with self.assertRaises(OSError):
                os.fstat(fd)
        self.close_peers.assert_not_called()

    def test_wrong_ready_binding_demands_containment_without_reap(self):
        t, record, writers, notify = self.bind_synthetic_child()
        self.write_stream(t, writers, notify, bad_binding=True)
        result, wait = self.poll(t, SimpleNamespace(si_pid=123, si_code=os.CLD_EXITED,
                                                    si_status=0))
        self.assertEqual(result, "containment_required")
        wait.assert_not_called()
        self.assertFalse(record["reaped"])
        self.assertIsNone(t.result)
        self.assertTrue(self.children.accounting.uncertain)
        self.close_peers.assert_called_once_with("uncertain")
        self.terminate_group.assert_called_once()

    def test_wrong_pidfd_wait_result_never_completes(self):
        t, record, writers, notify = self.bind_synthetic_child()
        self.write_stream(t, writers, notify)
        result, wait = self.poll(t, SimpleNamespace(si_pid=456, si_code=os.CLD_EXITED,
                                                    si_status=0))
        self.assertEqual(result, "containment_required")
        wait.assert_called_once()
        self.assertFalse(record["reaped"])
        self.assertIsNone(t.result)
        self.assertIn(t.token, self.children.accounting.unknown)
        self.close_peers.assert_called_once_with("uncertain")

    def test_descriptor_replacement_is_not_closed_as_owned(self):
        t = self.prepare()
        original = t._fd("trace", "r")
        other_r, other_w = os.pipe2(os.O_CLOEXEC)
        self.extra_fds.extend((other_r, other_w))
        os.close(original)
        os.dup2(other_r, original, inheritable=False)
        self.extra_fds.append(original)
        t.abort()
        self.assertTrue(t.close_uncertain)
        self.assertIs(self.children.accounting.trace_transport, t)
        # Do not close a replacement merely because its number matches.
        self.assertEqual(lab.identity(os.fstat(original)), lab.identity(os.fstat(other_r)))


    def test_containment_reaps_exact_trace_pidfd(self):
        t, record, writers, notify = self.bind_synthetic_child()
        fd = record["pidfd"]
        self.children.seal()
        with patch.object(owned, "gate"), patch.object(trace, "verify_pidfd",
                side_effect=lambda fd, pid, **kw: lab.identity(os.fstat(fd))), \
                patch.object(owned.os, "waitid", return_value=SimpleNamespace(si_pid=123)) as wait, \
                patch.object(owned.os, "waitpid") as numeric:
            self.children.reap()
        wait.assert_called_once_with(os.P_PIDFD, fd, os.WEXITED | os.WNOHANG)
        numeric.assert_not_called()
        self.extra_fds.remove(fd)
        self.assertTrue(record["reaped"])
        self.assertNotIn(t.role, self.children.accounting.children)

    def test_containment_rejects_changed_pidfd_identity(self):
        t, record, writers, notify = self.bind_synthetic_child()
        self.children.seal()
        with patch.object(owned, "gate"), patch.object(trace, "verify_pidfd",
                return_value=[999, 999]), patch.object(owned.os, "waitid") as wait:
            self.assertFalse(self.children.reap())
        wait.assert_not_called()
        self.assertIn(t.role, self.children.accounting.children)
        self.assertTrue(self.children.accounting.uncertain)

    def test_owner_containment_aborts_unstarted_transport(self):
        t = self.prepare()
        fds = [v["fd"] for v in t.ends.values()]
        self.children.seal()
        with patch.object(owned, "gate"):
            self.assertFalse(self.children.reap())
        self.assertIsNone(self.children.accounting.trace_transport)
        self.assertIn(t.token, self.children.accounting.unknown)
        for fd in fds:
            with self.assertRaises(OSError):
                os.fstat(fd)


if __name__ == "__main__":
    unittest.main()
