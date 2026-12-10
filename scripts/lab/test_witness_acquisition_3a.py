"""Offline synthetic capture/trace contract tests; no real socket or tracing."""
import copy
import socket
import unittest
from unittest.mock import Mock, patch

import closed_only_3a as lab
import launcher_3a as launcher
import probe_udp_3a as probe
import witness_acquisition_3a as acquisition
import witness_3a as witness
from test_inventory_collector_3a import approved
from test_witness_3a import trace_fixture


def approval():
    a, _ = approved()
    a.update(acquisition_identities={
        name: {field: 5000 + 100 * i + j for j, field in enumerate(probe.ID_FIELDS)}
        for i, name in enumerate(("inventory", "packet_witness"))},
        witness_acquisition_reviewed=True, witness_reviewed=True,
        linkup_authorized=True, probe_topology_reviewed=True, run_authorized=True)
    return a


class AcquisitionTests(unittest.TestCase):
    def test_separate_mapped_roles_and_overlap_refusal(self):
        a = approval()
        roles = launcher.all_roles(a)
        self.assertEqual(roles["inventory"], a["acquisition_identities"]["inventory"])
        self.assertEqual(roles["packet_witness"], a["acquisition_identities"]["packet_witness"])
        for field in probe.ID_FIELDS:
            bad = copy.deepcopy(a)
            bad["acquisition_identities"]["packet_witness"][field] = bad["roles"]["observer"][field]
            with self.assertRaises(lab.Blocked):
                launcher.all_roles(bad)

    def test_only_approved_fixed_target_and_mode(self):
        a = approval()
        p = acquisition.prepare(a, "v4-input-left", "denied", "a" * 32, "ingress")
        self.assertEqual(p["pin"], "resource.net")
        self.assertNotEqual(p["namespace"], a["host_net_ns"])
        for flag in ("witness_acquisition_reviewed", "linkup_authorized",
                     "witness_reviewed", "probe_topology_reviewed", "run_authorized"):
            with self.assertRaises(lab.Blocked):
                acquisition.prepare(dict(a, **{flag: False}), "v4-input-left", "denied",
                                    "a" * 32, "ingress")
        with self.assertRaises(lab.Blocked):
            acquisition.prepare(a, "v4-output-left", "denied", "a" * 32, "ingress")

    def test_capture_filter_no_transmit_or_descriptor_transfer(self):
        rules = launcher.capture_sandbox_spec(3, 4)
        names = {name for name, _ in rules}
        self.assertFalse(names & {"socket", "socketpair", "send", "sendto", "sendmsg",
                                  "sendmmsg", "setsockopt", "bind", "connect", "execve",
                                  "execveat", "fork", "clone", "ptrace", "setns",
                                  "unshare", "capset", "dup", "dup2", "dup3", "fcntl",
                                  "splice", "io_uring_setup"})
        for name in ("write", "writev"):
            self.assertEqual({cmps[0][2] for n, cmps in rules if n == name}, {1, 2})
        self.assertEqual([cmps for n, cmps in rules if n == "recvmsg"], [((0, 4, 3, 0),)])
        self.assertEqual([cmps for n, cmps in rules if n == "ioctl"],
                         [((0, 4, 4, 0), (1, 4, 0x8933, 0))])
        for fds in ((3, 3), (1, 4), (3, True)):
            with self.assertRaises(lab.Blocked):
                launcher.capture_sandbox_spec(*fds)

    def test_actual_acquisition_gate_before_socket_namespace_and_approval(self):
        with patch.object(acquisition.socket, "socket") as sock, \
                patch.object(launcher, "enter_network") as enter, \
                patch.object(lab, "read_approval") as read:
            with self.assertRaisesRegex(lab.Blocked, "preparation_only_execution_blocked"):
                acquisition.acquire_ingress({}, "v4-input-left", "denied", "a" * 32, Mock())
            sock.assert_not_called()
            enter.assert_not_called()
            read.assert_not_called()
        for flag in (False, True):
            with patch.object(acquisition, "EXECUTION_READY", flag), self.assertRaises(lab.Blocked):
                acquisition.run()

    def test_trace_contract_fixed_binary_and_no_attach(self):
        a = approval()
        for case in ("v4-output-left", "v6-output-right"):
            contract = acquisition.fixed_trace_contract(a, case, "denied", "a" * 32)
            self.assertEqual(contract["argv"][0], "/usr/bin/strace")
            self.assertNotIn("-p", contract["argv"])
            self.assertEqual(contract["result"], "direct_child_trace_contract_not_authority")
            raw, _ = trace_fixture(contract["plan"])
            attempts = [{"sequence": n, "result": "local_permission_denied"} for n in range(1, 4)]
            reviewed = acquisition.review_trace_result(a, case, "denied", "a" * 32,
                                                       raw, attempts, 10, 20)
            self.assertEqual(reviewed, {"result": "unbound_trace_review_not_evidence",
                                       "observed": [1, 2, 3]})
            for bad in (raw.replace(b"bind(3", b"bind(1"),
                        raw.replace(b"sendto(3", b"sendto(4"), raw[:-1]):
                with self.assertRaises(lab.Blocked):
                    acquisition.review_trace_result(a, case, "denied", "a" * 32,
                                                    bad, attempts, 10, 20)
        with self.assertRaises(lab.Blocked):
            acquisition.fixed_trace_contract(a, "v4-input-left", "denied", "a" * 32)


if __name__ == "__main__":
    unittest.main()
