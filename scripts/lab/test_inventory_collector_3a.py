"""Offline tests for scoped inventory and the MLD diagnostic."""
import copy
import hashlib
import ipaddress
import socket
import struct
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

import closed_only_3a as lab
import inventory_collector_3a as collector
import launcher_3a as launcher
import owned_process_3a as owned
import fixture_network_3a as net
import witness_3a as witness
from test_network_readback_3a import inventory
from test_witness_3a import plan, packet_address


def features(iface):
    return "Features for " + iface + ":\n" + "\n".join(
        key + ": off" for key in sorted(collector.OFF_REQUIRED))


def traffic(a, pin):
    qdisc = [{"kind": "noqueue", "handle": "0:", "dev": iface, "root": True}
             for iface in sorted(net.LINK_NAMES[pin])]
    filters = {iface: dict(root=[], ingress=[], egress=[]) for iface in net.LINK_NAMES[pin]}
    offload = {iface: features(iface) for iface in net.LINK_NAMES[pin]}
    return qdisc, filters, offload


def approved():
    a, data = inventory()
    a["boot_id"] = "synthetic"
    a["lifecycle_generation"] = 1
    a["inventory_tools"] = {name: {"sha256": "a" * 64, "version": "reviewed"}
                            for name in collector.TOOLS}
    a["inventory_offloads"] = {pin: {iface: collector.parse_offload(iface, features(iface))
                                    for iface in net.LINK_NAMES[pin]} for pin in net.LINK_NAMES}
    return a, data


def frame(a, data, pin):
    qdisc, filters, offload = traffic(a, pin)
    return {"event": "independent_down_inventory", "pin": pin,
            "namespace": collector.expected_identity(a, pin), "boot": a["boot_id"],
            "generation": 1, "approval_sha256": collector.approval_binding(a),
            "started_ns": 10, "finished_ns": 20,
            "data": {"network": data[pin], "qdisc": qdisc,
                     "filters": filters, "offload": offload}}


class TrafficTests(unittest.TestCase):
    def test_qdisc_filter_and_complete_offload_map(self):
        a, _ = approved()
        for pin in net.LINK_NAMES:
            qdisc, filters, offload = traffic(a, pin)
            collector.verify_traffic(a, pin, qdisc, filters, offload)
            for fault in ("qdisc", "filter", "offload", "feature", "missing"):
                q, f, o = copy.deepcopy((qdisc, filters, offload))
                iface = sorted(net.LINK_NAMES[pin] - {"lo"})[0]
                if fault == "qdisc":
                    q[0]["kind"] = "clsact"
                elif fault == "filter":
                    f[iface]["ingress"] = [{"kind": "matchall"}]
                elif fault == "offload":
                    o[iface] = o[iface].replace("generic-receive-offload: off",
                                                 "generic-receive-offload: on")
                elif fault == "feature":
                    o[iface] += "\nnew-feature: off"
                else:
                    del o[iface]
                with self.subTest(pin=pin, fault=fault), self.assertRaises(lab.Blocked):
                    collector.verify_traffic(a, pin, q, f, o)

    def test_tool_manifest_refuses_missing_or_extra_and_malformed(self):
        a, _ = approved()
        collector.validate_tool_manifest(a)
        for fault in ("missing", "extra", "digest", "version"):
            bad = copy.deepcopy(a)
            manifest = bad["inventory_tools"]
            name = "/usr/bin/strace"
            if fault == "missing":
                del manifest[name]
            elif fault == "extra":
                manifest["unknown"] = manifest[name]
            elif fault == "digest":
                manifest[name]["sha256"] = "bad"
            else:
                manifest[name]["version"] = "two\nlines"
            with self.assertRaises(lab.Blocked):
                collector.validate_tool_manifest(bad)

    def test_tool_digest_compares_actual_bytes(self):
        a, _ = approved()
        blob = b"synthetic tool"
        for entry in a["inventory_tools"].values():
            entry["sha256"] = hashlib.sha256(blob).hexdigest()
        info = SimpleNamespace(st_dev=1, st_ino=2, st_uid=0, st_mode=0o100755,
                               st_nlink=1, st_size=len(blob), st_mtime_ns=1, st_ctime_ns=1)
        with patch.object(launcher, "verified_directory"), \
                patch.object(collector, "Path") as path, \
                patch.object(collector.os, "open", return_value=7), \
                patch.object(collector.os, "fstat", return_value=info), \
                patch.object(collector.os, "close"), \
                patch.object(collector.os, "read",
                             side_effect=[blob, b""] * len(collector.TOOLS)):
            path.return_value.lstat.return_value = info
            collector.verify_tool_files(a)
        a["inventory_tools"][next(iter(collector.TOOLS))]["sha256"] = "b" * 64
        with patch.object(launcher, "verified_directory"), \
                patch.object(collector, "Path") as path, \
                patch.object(collector.os, "open", return_value=7), \
                patch.object(collector.os, "fstat", return_value=info), \
                patch.object(collector.os, "close"), \
                patch.object(collector.os, "read", side_effect=[blob, b""]), \
                self.assertRaisesRegex(lab.Blocked, "inventory_tool_digest_mismatch"):
            path.return_value.lstat.return_value = info
            collector.verify_tool_files(a)


class BindingTests(unittest.TestCase):
    def test_frame_bound_to_namespace_boot_generation_and_child_clock(self):
        a, data = approved()
        pin = "left.net"
        value = frame(a, data, pin)
        self.assertEqual(collector.validate_frame(a, pin, value, 9, 21), data[pin])
        for changed in ({"namespace": [1, 999]}, {"pin": "right.net"},
                        {"boot": "other"}, {"generation": 2}, {"approval_sha256": "b" * 64},
                        {"started_ns": 8}, {"finished_ns": 22}):
            with self.assertRaises(lab.Blocked):
                collector.validate_frame(a, pin, dict(value, **changed), 9, 21)

    def test_inventory_roles_once_only_and_no_admission_after_seal(self):
        account = owned.Accounting()
        role = owned.INVENTORY_ROLES[0]
        self.assertEqual(owned.fixed_plan(role)[-1], "resource.net")
        account.claim_role(role)
        with self.assertRaises(lab.Blocked):
            account.claim_role(role)
        account.seal()
        with self.assertRaises(lab.Blocked):
            account.begin(owned.INVENTORY_ROLES[1] + "_start")

    def test_stale_batch_dispatches_containment(self):
        a, data = approved()
        close = Mock(return_value=True)
        owner = collector.systemd.ext.Owner(close, Mock(return_value=True), lambda: False)
        with patch.object(collector, "gate"), \
                patch.object(collector, "receive_owned",
                             side_effect=lambda a, c, p: frame(a, data, p)), \
                patch.object(collector.time, "monotonic_ns",
                             return_value=10 + net.MAX_READINESS_AGE_NS):
            self.assertEqual(collector.collect_owned_batch(a, owner, None),
                             {"result": "containment_required"})
        close.assert_called_once_with("uncertain")

    def test_inventory_sandbox_has_no_namespace_or_packet_or_signal_authority(self):
        rules = launcher.inventory_sandbox_spec()
        names = {name for name, _ in rules}
        self.assertFalse(names & {"setns", "unshare", "ptrace", "capset", "mount", "kill"})
        sockets = [cmps for name, cmps in rules if name == "socket"]
        self.assertTrue(sockets)
        for cmps in sockets:
            self.assertNotEqual(cmps[0][2], socket.AF_PACKET)

    def test_hard_gate_before_any_actual_tool_or_namespace_access(self):
        with patch.object(collector.lab, "read_approval") as read, \
                patch.object(collector.subprocess, "Popen") as spawn, \
                patch.object(launcher, "enter_network") as enter:
            with self.assertRaisesRegex(lab.Blocked, "preparation_only_execution_blocked"):
                collector.collect("resource.net")
            read.assert_not_called()
            spawn.assert_not_called()
            enter.assert_not_called()


class NoiseTests(unittest.TestCase):
    def test_mld_with_bounded_hop_by_hop_header_is_only_diagnostic(self):
        p = plan("v6-input-left")
        src, dst = (ipaddress.ip_address(p[k]).packed for k in ("source", "destination"))
        payload = bytes((socket.IPPROTO_ICMPV6, 0, 0, 0, 0, 0, 0, 0,
                         143, 0, 0, 0, 0, 0, 0, 0))
        data = struct.pack("!IHBB", 6 << 28, len(payload), 0, 1) + src + dst + payload
        meta = packet_address(p)
        self.assertTrue(witness.ipv6_noise_hint(p, p["namespace"], p["ifindex"], meta, data))
        for bad in (data[:-1], data[:41] + b"\xff" + data[42:],
                    data[:40] + b"\x2c" + data[41:]):
            self.assertFalse(witness.ipv6_noise_hint(p, p["namespace"], p["ifindex"], meta, bad))
        with self.assertRaises(lab.Blocked):
            witness.accept_ingress(p, p["namespace"], p["ifindex"], meta, data)


if __name__ == "__main__":
    unittest.main()
