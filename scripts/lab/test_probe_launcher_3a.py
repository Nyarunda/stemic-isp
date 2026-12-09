"""Offline endpoint and launcher policy tests. No real socket or OS mutation."""
import copy
import hashlib
import ipaddress
import os
import socket
import stat
import struct
from types import SimpleNamespace
import unittest
from unittest.mock import patch, MagicMock

import closed_only_3a as lab
import launcher_3a as launcher
import probe_evidence_3a as evidence
import probe_udp_3a as probe
import provision_3a as provision
from test_contain_3a import manifest


def approval():
    a = manifest()
    a.update(probe_role_reviewed=True, probe_topology_reviewed=True,
             evidence_readback_authorized=True, ipv6_fixture_authorized=True,
             probe_sha256=hashlib.sha256(b"fixture").hexdigest())
    identities = {}
    endpoints = {}
    for i, name in enumerate(probe.ENDPOINTS, 1):
        identities[name] = {"uid": 1000 + i, "gid": 2000 + i,
                            "host_uid": 3000 + i, "host_gid": 4000 + i}
        side = name.split("_")[-1]
        if name.startswith("resource_"):
            ifname = "sl3a_" + side
            ns, index = a["resource_net_ns"], a["links"][ifname]["ifindex"]
        elif name.startswith("control_"):
            ifname = probe.CONTROL_LINKS[name]
            ns, index = [1, 20 + i], 2
        else:
            peer = a["peers"]["sl3a_" + name]
            ifname, ns, index = peer["ifname"], peer["namespace"], peer["ifindex"]
        # Derive synthetic addresses from existing reviewed test prefixes.
        # No new literal address values or actual host identifiers.
        prefix_side = "left" if name.startswith("control_") else side
        offset = 2 if name.startswith("resource_") or name == "control_right" else 1
        addresses = {}
        for network in map(ipaddress.ip_network, lab.NETWORKS["sl3a_" + prefix_side]):
            addresses[str(network.version)] = str(network.network_address + offset)
        endpoints[name] = {**identities[name], "namespace": ns, "ifname": ifname,
                           "ifindex": index, "pin": probe.ENDPOINT_PINS[name],
                           "addresses": addresses}
    a.update(probe_identities=identities, probe_endpoints=endpoints)
    return a


class EndpointTests(unittest.TestCase):
    def test_distinct_controls_and_all_case_pairs(self):
        a = approval()
        self.assertEqual(probe.CONTROL_LINKS,
                         {"control_left": "sl3a_cl", "control_right": "sl3a_cr"})
        for case in evidence.CASE_IDS:
            for phase in probe.PHASES:
                with self.subTest(case=case, phase=phase):
                    plan, sender, receiver, bindings = probe.endpoint_pair(a, case, phase)
                    self.assertNotEqual(bindings[sender][1], bindings[receiver][1])
                    key = "" if phase == "denied" else "control_"
                    self.assertEqual(sender, plan[key + "sender"])
                    self.assertEqual(receiver, plan[key + "receiver"])

    def test_reject_old_control_bug_and_wrong_peer(self):
        for name, field, value in (
            ("control_left", "ifname", "sl3a_ct"),
            ("control_right", "ifname", "sl3a_cl"),
            ("left", "pin", "right.net"),
            ("right", "ifindex", 999),
        ):
            a = approval()
            a["probe_endpoints"][name][field] = value
            with self.subTest(name=name, field=field), self.assertRaises(lab.Blocked):
                probe.endpoint_pair(a, "v4-input-left", "denied")

    def test_reject_host_or_overlapping_namespace(self):
        for source in ("host", "left", "control_left"):
            a = approval()
            a["probe_endpoints"]["control_right"]["namespace"] = (
                a["host_net_ns"] if source == "host"
                else a["probe_endpoints"][source]["namespace"])
            with self.assertRaises(lab.Blocked):
                probe.endpoint_pair(a, "v6-forward-left", "control_before")

    def test_reject_identity_overlap_and_mismatched_host_mapping(self):
        for field in probe.ID_FIELDS:
            a = approval()
            a["probe_identities"]["left"][field] = a["probe_identities"]["right"][field]
            with self.assertRaises(lab.Blocked):
                probe.endpoint_pair(a, "v4-input-left", "denied")
        a = approval()
        a["probe_endpoints"]["left"]["host_uid"] += 1
        with self.assertRaises(lab.Blocked):
            probe.endpoint_pair(a, "v4-input-left", "denied")

    def test_both_families_validated_even_when_not_selected(self):
        a = approval()
        a["probe_endpoints"]["left"]["addresses"]["6"] = a["probe_endpoints"]["left"]["addresses"]["4"]
        with self.assertRaises(lab.Blocked):
            probe.endpoint_pair(a, "v4-input-left", "denied")
        a = approval()
        a["probe_endpoints"]["left"]["addresses"] = copy.deepcopy(
            a["probe_endpoints"]["resource_left"]["addresses"])
        with self.assertRaises(lab.Blocked):
            probe.endpoint_pair(a, "v6-output-right", "denied")

    def test_source_binding_and_non_host_address(self):
        a = approval()
        for family in ("4", "6"):
            sender = a["probe_endpoints"]["left"]["addresses"][family]
            wrong = a["probe_endpoints"]["resource_left"]["addresses"][family]
            probe.validate_source((sender, probe.SOURCE_PORT), sender)
            with self.assertRaises(lab.Blocked):
                probe.validate_source((wrong, probe.SOURCE_PORT), sender)
            with self.assertRaises(lab.Blocked):
                probe.validate_source((sender, probe.PORT), sender)
        net = next(n for n in map(ipaddress.ip_network, lab.NETWORKS["sl3a_left"])
                   if n.version == 4)
        for value in (net.network_address, net.broadcast_address):
            with self.assertRaises(lab.Blocked):
                probe.address("left", 4, str(value))

    def test_extended_plan_no_arbitrary_target_or_argv(self):
        a = approval()
        for case in evidence.CASE_IDS:
            for phase in probe.PHASES:
                _, sender, receiver, _ = probe.endpoint_pair(a, case, phase)
                for action, endpoint in (("send", sender), ("receive", receiver)):
                    role, cap, pin, identity, argv = launcher.extended_plan(
                        a, "probe-" + action, case, phase, "a" * 32)
                    self.assertEqual((role, cap, pin), (endpoint, None, probe.ENDPOINT_PINS[endpoint]))
                    self.assertEqual(identity, a["probe_endpoints"][endpoint]["namespace"])
                    self.assertEqual(argv[-4:], (case, phase, "a" * 32, action))
        for task in ("evidence-down", "evidence-up"):
            role, cap, pin, identity, argv = launcher.extended_plan(a, task)
            self.assertEqual((role, cap, pin), ("readback", 12, "resource.net"))
            self.assertEqual(argv[-1], task.split("-")[1])
        for task, case, phase, nonce in (
            ("shell", None, None, None), ("evidence-up", "x", None, None),
            ("probe-send", "arbitrary", "denied", "a" * 32),
            ("probe-send", "v4-input-left", "denied", "bad"),
        ):
            with self.assertRaises(lab.Blocked):
                launcher.extended_plan(a, task, case, phase, nonce)

    def test_extended_exact_mapping(self):
        a = approval()
        roles = launcher.all_roles(a)
        self.assertEqual(len(roles), 9)
        for kind in ("uid", "gid"):
            expected = [(0, 0)] + [(r[kind], r["host_" + kind]) for r in roles.values()]
            text = provision.map_text(roles, kind)
            self.assertTrue(launcher.mapping_matches(text, expected))
            self.assertFalse(launcher.mapping_matches(text, expected[:-1]))

    def test_probe_sandbox_socket_allowlist_and_no_spawn(self):
        rules = launcher.probe_sandbox_spec()
        socket_rules = [cmps for name, cmps in rules if name == "socket"]
        self.assertEqual(len(socket_rules), 16)
        for cmps in socket_rules:
            self.assertEqual([x[:2] for x in cmps], [(0, 4), (1, 4), (2, 4)])
            self.assertIn(cmps[0][2], (socket.AF_INET, socket.AF_INET6))
            self.assertEqual(cmps[1][2] & 0xf, socket.SOCK_DGRAM)
            self.assertIn(cmps[2][2], (0, socket.IPPROTO_UDP))
        names = {name for name, _ in rules}
        self.assertFalse(names & {"clone", "clone3", "fork", "vfork", "setns", "unshare",
                                  "socketpair", "ptrace", "capset", "bpf", "mount", "open"})
        self.assertIn(("socket", 1, ((0, 1, socket.AF_NETLINK, 0),)),
                      launcher.sandbox_spec())

    def test_extension_gate_before_access(self):
        for task in launcher.EXT_TASKS:
            with patch.object(lab, "read_approval") as read, \
                    patch.object(launcher, "verified_directory") as directory, \
                    patch.object(launcher, "enter_network") as enter, \
                    self.assertRaisesRegex(lab.Blocked, "preparation_only_execution_blocked"):
                launcher.launch_extended(task)
            for mock in (read, directory, enter):
                mock.assert_not_called()


class ContextTests(unittest.TestCase):
    def context(self, *, bad=None):
        a = approval()
        role = a["probe_endpoints"]["left"]
        roles = launcher.all_roles(a)
        status = "\n".join(f"{k}: 0" for k in
                           ("CapInh", "CapPrm", "CapEff", "CapBnd", "CapAmb"))
        status += "\nNoNewPrivs: 1\nSeccomp: 2\n"
        if bad == "cap":
            status = status.replace("CapEff: 0", "CapEff: 1000")
        if bad == "seccomp":
            status = status.replace("Seccomp: 2", "Seccomp: 0")
        if bad == "digest":
            a["probe_sha256"] = "x" * 64
        text = {
            "/etc/machine-id": a["machine_id"], "/proc/sys/kernel/random/boot_id": a["boot_id"],
            "/etc/os-release": 'VERSION_ID="24.04"\nID=ubuntu\n',
            "/proc/self/status": status,
            "/proc/self/uid_map": provision.map_text(roles, "uid"),
            "/proc/self/gid_map": provision.map_text(roles, "gid"),
        }
        if bad == "boot":
            text["/proc/sys/kernel/random/boot_id"] = "other"
        if bad == "map":
            text["/proc/self/uid_map"] = "0 0 1\n"
        if bad == "os":
            text["/etc/os-release"] = "ID=other\n"
        def info(identity, mode=stat.S_IFIFO):
            return SimpleNamespace(st_dev=identity[0], st_ino=identity[1],
                                   st_mode=mode, st_rdev=0)
        fdinfo = {8: info(a["host_net_ns"] if bad == "net" else role["namespace"]),
                  9: info(a["host_user_ns"] if bad == "owner" else a["resource_user_ns"]),
                  0: info([1, 1]), 1: info([1, 2]), 2: info([1, 3]), 7: info([1, 7])}
        def ioctl(fd, request, *args):
            if request == lab.NS_GET_USERNS:
                return 9
            if request == 0x8933:
                return struct.pack("16si20x", role["ifname"].encode(),
                                   role["ifindex"] + (bad == "ifindex"))
            raise AssertionError("unexpected ioctl")
        query = MagicMock()
        query.__enter__.return_value.fileno.return_value = 6
        paths = MagicMock()
        paths.side_effect = lambda path: SimpleNamespace(
            read_text=lambda: text[str(path)], read_bytes=lambda: b"fixture")
        with patch.object(lab, "validate_approval"), \
                patch.object(probe, "Path", paths), \
                patch.dict(os.environ, {"CI": "1"} if bad == "ci" else {}, clear=True), \
                patch.object(os, "uname", return_value=SimpleNamespace(release=lab.KERNEL)), \
                patch.object(os, "getresuid", return_value=(role["uid"],) * 3
                             if bad != "uid" else (0, 0, 0)), \
                patch.object(os, "getresgid", return_value=(role["gid"],) * 3), \
                patch.object(os, "getgroups", return_value=[1] if bad == "group" else []), \
                patch.object(os, "stat", return_value=info(a["host_user_ns"]
                             if bad == "user" else a["resource_user_ns"])), \
                patch.object(os, "open", return_value=8), \
                patch.object(os, "fstat", side_effect=lambda fd: fdinfo[fd]), \
                patch.object(os, "close"), \
                patch.object(os, "listdir", return_value=["0", "1", "2", "7"]
                             if bad == "fd" else ["0", "1", "2"]), \
                patch.object(probe.fcntl, "ioctl", side_effect=ioctl), \
                patch.object(probe.socket, "socket", return_value=query) as sock:
            if bad is None:
                probe.check_context(a, "left")
                sock.assert_called_once_with(socket.AF_INET, socket.SOCK_DGRAM)
            else:
                with self.assertRaises(lab.Blocked):
                    probe.check_context(a, "left")

    def test_context_accepts_only_mocked_correct_role(self):
        self.context()

    def test_context_rejects_wrong_host_role_privilege_map_and_descriptor(self):
        for bad in ("ci", "digest", "boot", "os", "map", "uid", "group",
                    "cap", "seccomp", "user", "net", "owner", "fd", "ifindex"):
            with self.subTest(bad=bad):
                self.context(bad=bad)


if __name__ == "__main__":
    unittest.main()
