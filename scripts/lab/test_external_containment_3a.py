"""Offline external-owner and scoped actuator regression tests."""
import json
import socket
import unittest
from unittest.mock import Mock, patch

import closed_only_3a as lab
import contain_3a as contain
import external_containment_3a as ext
import launcher_3a as launcher
from test_contain_3a import manifest


class OwnerTests(unittest.TestCase):
    def test_every_demand_dispatches_close_before_group_drain(self):
        for reason in ext.DEMANDS:
            with self.subTest(reason=reason):
                calls = Mock()
                calls.close.return_value = True
                calls.terminate.return_value = True
                calls.verify.return_value = True
                owner = ext.Owner(calls.close, calls.terminate, calls.verify)
                self.assertEqual(owner.contain(reason),
                                 "close_and_drain_candidate_not_traffic_proof")
                self.assertEqual([x[0] for x in calls.mock_calls],
                                 ["close", "terminate", "verify"])
                self.assertEqual(owner.contain("uncertain"), owner.result)
                self.assertEqual(len(calls.mock_calls), 3)

    def test_demands_on_dead_stalled_reader_or_witness(self):
        baseline = (True, 10, 11, "fresh_readback_not_permission", "idle")
        for change, reason in (
            ({0: False}, "supervisor_exit"),
            ({2: 10 + ext.SUPERVISOR_TIMEOUT_NS}, "supervisor_stall"),
            ({3: "containment_required"}, "readback_fault"),
            ({4: "containment_required"}, "witness_fault"),
        ):
            args = list(baseline)
            for index, value in change.items():
                args[index] = value
            closer = Mock(return_value=True)
            drain = Mock(return_value=True)
            owner = ext.Owner(closer, drain, Mock(return_value=True))
            self.assertEqual(owner.tick(*args), "close_and_drain_candidate_not_traffic_proof")
            closer.assert_called_once_with(reason)
            drain.assert_called_once()
            self.assertEqual(owner.tick(*baseline), owner.result)
        self.assertIsNone(ext.demand(*baseline))

    def test_supervisor_heartbeat_replay_and_wrong_event_latch(self):
        def event(stamp, kind="supervisor_heartbeat_not_proof"):
            return json.dumps({"event": kind, "monotonic_ns": stamp,
                               "owner_self_review": True}).encode()
        h = ext.SupervisorHeartbeat(10)
        self.assertTrue(h.accept(event(11), 12))
        self.assertFalse(h.accept(event(11), 13))
        self.assertFalse(h.accept(event(14), 14))
        h = ext.SupervisorHeartbeat(10)
        self.assertFalse(h.accept(event(11, "observer_heartbeat_not_proof"), 12))

    def test_poll_step_actually_dispatches_reader_and_witness_failures(self):
        for failure in ("reader", "witness", "supervisor", "timeout"):
            with self.subTest(failure=failure):
                closer = Mock(return_value=True)
                terminate = Mock(return_value=True)
                owner = ext.Owner(closer, terminate, Mock(return_value=True))
                reader = Mock(spec=ext.stream.BoundReader)
                reader.poll_once.return_value = ("containment_required" if failure == "reader"
                                                 else "fresh_readback_not_permission")
                heartbeat = ext.SupervisorHeartbeat(10)
                poll = Mock()
                poll.poll.return_value = [(7, 1)] if failure == "supervisor" else []
                with patch.object(ext, "gate"), \
                        patch.object(ext.select, "poll", return_value=poll), \
                        patch.object(ext.time, "monotonic_ns", return_value=12):
                    result = ext.poll_step(owner, 7, heartbeat, reader, 1, 1,
                                           "containment_required" if failure == "witness"
                                           else "pending" if failure == "timeout" else "idle",
                                           12 if failure == "timeout" else None)
                self.assertEqual(result, "close_and_drain_candidate_not_traffic_proof")
                closer.assert_called_once()
                terminate.assert_called_once()
                reader.poll_once.assert_called_once_with(1, 1)

    def test_close_or_drain_uncertainty_never_passes(self):
        for failed in ("close", "terminate", "verify"):
            calls = Mock()
            for name in ("close", "terminate", "verify"):
                getattr(calls, name).return_value = True
            getattr(calls, failed).side_effect = RuntimeError("synthetic")
            owner = ext.Owner(calls.close, calls.terminate, calls.verify)
            self.assertEqual(owner.contain("witness_fault"),
                             "isolation_unverified_console_required")
            calls.terminate.assert_called_once()
            self.assertTrue(owner.latched)

    def test_first_pin_refused_other_verified_peer_still_closed(self):
        a = manifest()
        specs = contain.peer_specs(a)
        with patch.object(ext, "gate"), \
                patch.object(contain, "context"), \
                patch.object(launcher, "open_pin", side_effect=[lab.Blocked("bad"), 7]), \
                patch.object(contain, "verify_peer_pin"), \
                patch.object(contain, "close_all", return_value=True) as close, \
                patch.object(ext.os, "close"):
            self.assertFalse(ext.close_fixed_peers(a, "supervisor_exit"))
            close.assert_called_once_with(a, [(specs[1], 7)], "supervisor_exit")

    def test_populated_requires_exact_field_and_rejects_duplicates(self):
        self.assertTrue(ext.populated("populated 1\nfrozen 0\n"))
        self.assertFalse(ext.populated("populated 0\nfrozen 0\n"))
        for bad in ("", "frozen 0\n", "populated 2\n",
                    "populated 0\npopulated 1\n", "populated 0 extra\n"):
            with self.subTest(bad=bad), self.assertRaises(lab.Blocked):
                ext.populated(bad)

    def test_unconditional_standalone_refusal_and_gates(self):
        with patch.object(ext.os, "open") as opened, \
                patch.object(contain, "context") as context, \
                patch.object(ext.select, "poll") as poll:
            for fn, args in (
                (ext.run, ()), (ext.FixedGroup, ([1, 2],)),
                (ext.close_fixed_peers, ({}, "supervisor_exit")),
                (ext.bind_owner, ({}, None, None)),
                (ext.stop_hook, ({}, None, None)),
                (ext.poll_step, (None, 3, 0, None, 1, 1, "idle")),
            ):
                with self.assertRaisesRegex(lab.Blocked, "preparation_only_execution_blocked"):
                    fn(*args)
            opened.assert_not_called()
            context.assert_not_called()
            poll.assert_not_called()

    def test_scoped_actuator_profile_no_exec_or_spawn(self):
        rules = launcher.actuator_sandbox_spec()
        names = {name for name, _ in rules}
        self.assertFalse(names & {"execve", "execveat", "fork", "vfork", "clone",
                                  "clone3", "setns", "unshare", "capset", "ptrace",
                                  "mount", "socketpair", "ioctl"})
        sockets = [cmps for name, cmps in rules if name == "socket"]
        self.assertEqual(len(sockets), 4)
        for cmps in sockets:
            self.assertEqual(cmps[0], (0, 4, socket.AF_NETLINK, 0))
            self.assertEqual(cmps[2], (2, 4, 0, 0))
            self.assertEqual(cmps[1][2] & 0xf, socket.SOCK_RAW)


if __name__ == "__main__":
    unittest.main()
