"""Offline down-inventory and pre-link review fixtures only."""
import copy
import ipaddress
import socket
import struct
import unittest
from unittest.mock import Mock, patch

import closed_only_3a as lab
import fixture_network_3a as net
import network_readback_3a as readback
import systemd_lifecycle_3a as systemd
import witness_3a as witness
from test_fixture_network_3a import fixture, readiness
from test_witness_3a import sample, plan, packet_address


def inventory():
    a, links, _, _ = fixture()
    plan = net.configuration_plan(a)
    result = {}
    for pin in net.LINK_NAMES:
        value = {"links": links[pin], "addresses": [],
                 "settings": {key: v for p, key, v in plan["settings"] if p == pin},
                 "routes": {"4": [], "6": []}, "neighbors": {"4": [], "6": []},
                 "rules": {str(f): [{"priority": 0, "src": "all", "table": "local"},
                                   {"priority": 32766, "src": "all", "table": "main"}]
                           for f in (4, 6)}}
        for link in links[pin]:
            name = link["ifname"]
            addresses = [{"family": "inet" if f == 4 else "inet6",
                          "local": addr, "prefixlen": prefix, "scope": "global"}
                         for p, iface, f, addr, prefix, _ in plan["addresses"]
                         if p == pin and iface == name]
            value["addresses"].append({"ifname": name, "ifindex": link["ifindex"],
                                       "addr_info": addresses})
        for p, iface, f, dst, mac, _ in plan["neighbors"]:
            if p == pin:
                value["neighbors"][str(f)].append(
                    {"dev": iface, "dst": dst, "lladdr": mac, "state": ["PERMANENT"]})
        for p, iface, f, dst, prefix, gateway, _ in plan["routes"]:
            if p == pin:
                value["routes"][str(f)].append(
                    {"dev": iface, "dst": f"{dst}/{prefix}", "gateway": gateway,
                     "flags": ["onlink", "linkdown"]})
        result[pin] = value
    return a, result


class InventoryTests(unittest.TestCase):
    def test_all_five_namespaces_required_and_explicit_routes(self):
        a, data = inventory()
        summary = readback.validate_down_inventory(a, data)
        self.assertEqual(set(summary), set(net.LINK_NAMES))
        self.assertEqual(sum(x["required_explicit"] for p in summary.values()
                             for x in p.values()), 4)
        for pin in net.LINK_NAMES:
            incomplete = dict(data)
            del incomplete[pin]
            with self.assertRaises(lab.Blocked):
                readback.validate_down_inventory(a, incomplete)

    def test_missing_route_is_not_denial_or_linkup_readiness(self):
        a, data = inventory()
        for f in ("4", "6"):
            bad = copy.deepcopy(data)
            bad["left.net"]["routes"][f].clear()
            with self.assertRaisesRegex(lab.Blocked, "down_interface_explicit_route_missing"):
                readback.validate_down_inventory(a, bad)

    def test_unknown_policy_neighbor_route_and_address_fail_closed(self):
        a, data = inventory()
        for fault in ("rule", "neighbor", "default", "address", "dad", "link", "gateway"):
            bad = copy.deepcopy(data)
            left = bad["left.net"]
            if fault == "rule":
                left["rules"]["4"].append({"priority": 9, "src": "all", "table": "main"})
            elif fault == "neighbor":
                left["neighbors"]["6"][0]["state"] = ["STALE"]
            elif fault == "default":
                left["routes"]["4"][0]["dst"] = "default"
            elif fault == "address":
                left["addresses"][1]["addr_info"].clear()
            elif fault == "dad":
                key = next(k for k in left["settings"] if k.endswith(".accept_dad"))
                left["settings"][key] = 1
            elif fault == "link":
                left["links"][1]["flags"] = ["UP"]
            else:
                left["routes"]["4"][0]["gateway"] = net.planned_addresses("left")["4"]
            with self.subTest(fault=fault), self.assertRaises(lab.Blocked):
                readback.validate_down_inventory(a, bad)

    def test_query_catalogue_is_read_only(self):
        a, _ = inventory()
        queries = readback.read_plan(a)
        self.assertEqual(set(queries), set(net.LINK_NAMES))
        for commands in queries.values():
            for command in commands:
                self.assertFalse({"add", "replace", "delete", "set", "-w", "flush"}
                                 .intersection(command))
                self.assertTrue("show" in command or "-n" in command or "-k" in command)


class ReadinessTests(unittest.TestCase):
    def test_review_requires_fresh_guard_inventory_and_closed_down_sample(self):
        value = sample(1, 10, 20, "down")
        self.assertEqual(readback.review_prelink(21, 1, 1, readiness(), 20, value, 1, 20),
                         "prelink_review_candidate_not_authority")
        for fault in ("guard", "inventory", "reader", "owner"):
            observations = readiness()
            stamp, inventory_stamp = 20, 20
            frame = copy.deepcopy(value)
            if fault == "guard":
                stamp = 22
            elif fault == "inventory":
                inventory_stamp = 22
            elif fault == "reader":
                frame["carrier"]["sl3a_left"]["admin_up"] = True
            else:
                observations["external_lifecycle_owner"]["generation"] = 2
            with self.subTest(fault=fault), self.assertRaises(lab.Blocked):
                readback.review_prelink(21, 1, 1, observations, stamp, frame, 1,
                                        inventory_stamp)

    def test_live_dependency_fault_invokes_containment(self):
        close = Mock(return_value=True)
        owner = systemd.ext.Owner(close, Mock(return_value=True), lambda: False)
        monitor = Mock(spec=systemd.ServiceMonitor)
        monitor.a = {"network_readback_reviewed": True}
        monitor.ready = True
        monitor.failed = False
        monitor.check.side_effect = lab.Blocked("guard_lost")
        supervisor = Mock(spec=systemd.owned.runtime.SupervisorPipe)
        reader = Mock(spec=readback.stream.BoundReader)
        with patch.object(readback, "EXECUTION_READY", True), patch.object(systemd, "gate"):
            self.assertEqual(readback.review_live_dependencies(
                owner, monitor, supervisor, reader, 1, 1), "containment_required")
        monitor.check.assert_called_once_with(force=True)
        close.assert_called_once_with("uncertain")
        self.assertTrue(owner.latched)

    def test_hard_gate_and_no_linkup_entrypoint(self):
        with self.assertRaisesRegex(lab.Blocked, "preparation_only_execution_blocked"):
            readback.review_live_dependencies(None, None, None, None, 1, 1)
        for flag in (False, True):
            with patch.object(readback, "EXECUTION_READY", flag), \
                    self.assertRaisesRegex(lab.Blocked, "preparation_only_execution_blocked"):
                readback.run()


class NoiseTests(unittest.TestCase):
    def test_ipv6_control_hint_never_accepts_packet(self):
        p = plan("v6-input-left")
        src, dst = (ipaddress.ip_address(p[k]).packed for k in ("source", "destination"))
        icmp = bytes((135, 0, 0, 0, 0, 0, 0, 0))
        header = struct.pack("!IHBB", 6 << 28, len(icmp), socket.IPPROTO_ICMPV6, 255)
        data = header + src + dst + icmp
        meta = packet_address(p)
        self.assertTrue(witness.ipv6_noise_hint(p, p["namespace"], p["ifindex"], meta, data))
        self.assertFalse(witness.ipv6_noise_hint(p, [1, 99], p["ifindex"], meta, data))
        with self.assertRaises(lab.Blocked):
            witness.accept_ingress(p, p["namespace"], p["ifindex"], meta, data)


if __name__ == "__main__":
    unittest.main()
