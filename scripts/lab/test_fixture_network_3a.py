"""Offline R03-R05 fixtures; no OS commands, sockets, or VM access."""
import copy
import unittest
from unittest.mock import patch

import closed_only_3a as lab
import fixture_network_3a as net
import probe_udp_3a as probe
import provision_3a as provision
from test_probe_launcher_3a import approval
from test_provision_3a import sample


def fixture():
    a = approval()
    inventories, nsids, identities = sample()
    left, right = net.CONTROL_PINS
    identities.update({left: [1, 20], right: [1, 21]})
    for pin, name in ((left, "sl3a_cl"), (right, "sl3a_cr")):
        inventories[pin] = [
            {"ifname": "lo", "ifindex": 1, "link_type": "loopback", "flags": []},
            {"ifname": name, "ifindex": 2, "link_index": 2, "link_netnsid": 0,
             "flags": [], "linkinfo": {"info_kind": "veth"}},
        ]
    counter = 0
    for links in inventories.values():
        for link in links:
            if link["ifname"] != "lo":
                counter += 1
                link["address"] = ":".join(f"{n:02x}" for n in (2, 0, 0, 0, 0, counter))
    control_nsids = {(left, right): 0, (right, left): 0}
    a["control_links"] = provision.control_manifest(inventories, identities, control_nsids)
    indexed = {pin: provision.checked_inventory(links, net.LINK_NAMES[pin])
               for pin, links in inventories.items()}
    a["probe_endpoints"] = net.endpoint_manifest(a, identities, indexed)
    return a, inventories, identities, control_nsids


def readiness():
    reader = frozenset((
        "all_fixture_links_down", "exact_closed_policy", "all_pins_verified",
        "static_neighbors_verified", "dad_off_verified", "routes_verified",
        "forwarding_verified", "no_management_path", "role_privileges_verified",
    ))
    return {source: {"source": source, "boot": 1, "generation": 1,
                     "captured_ns": 10, "facts": facts}
            for source, facts in (("independent_reader", reader),
                ("external_lifecycle_owner", net.READY_FACTS - reader))}


class NetworkTests(unittest.TestCase):
    def test_control_pair_is_unrelated_and_reciprocal(self):
        a, inventories, identities, nsids = fixture()
        left, right = net.CONTROL_PINS
        controls = provision.control_manifest(inventories, identities, nsids)
        self.assertEqual(controls[left]["peer_pin"], right)
        self.assertEqual(controls[right]["peer_pin"], left)
        self.assertEqual(len({tuple(v) for v in identities.values()}), 5)
        self.assertFalse(set(net.CONTROL_PINS) & set(provision.NET_PINS))
        self.assertEqual(len(a["probe_endpoints"]), 6)

    def test_control_pair_rejects_wrong_peer_and_extra_link(self):
        for bad in ("peer_index", "peer_nsid", "extra", "overlap", "up"):
            _, inventories, identities, nsids = fixture()
            left, right = net.CONTROL_PINS
            if bad == "peer_index":
                inventories[right][1]["link_index"] = 7
            elif bad == "peer_nsid":
                nsids[(left, right)] = 8
            elif bad == "extra":
                inventories[left].append({"ifname": "foreign"})
            elif bad == "overlap":
                identities[right] = identities["resource.net"]
            else:
                inventories[left][1]["flags"] = ["UP"]
            with self.subTest(bad=bad), self.assertRaises(lab.Blocked):
                provision.control_manifest(inventories, identities, nsids)

    def test_fixed_dual_stack_addresses_and_permanent_neighbors(self):
        a, _, _, _ = fixture()
        plan = net.configuration_plan(a)
        self.assertEqual(len(plan["addresses"]), 12)
        self.assertEqual(len(plan["neighbors"]), 12)
        for left, right in net.PAIRS:
            for source, target in ((left, right), (right, left)):
                src, dst = (a["probe_endpoints"][n] for n in (source, target))
                for family in net.FAMILIES:
                    self.assertIn((src["pin"], src["ifname"], family,
                                   dst["addresses"][str(family)], dst["mac"], "permanent"),
                                  plan["neighbors"])
        self.assertTrue(all(row[-1] == (row[2] == 6) for row in plan["addresses"]))

    def test_forwarding_only_resource_and_dad_off_all_six_links(self):
        a, _, _, _ = fixture()
        plan = net.configuration_plan(a)
        settings = {(pin, key): value for pin, key, value in plan["settings"]}
        for pin in net.LINK_NAMES:
            for key in ("net.ipv4.ip_forward", "net.ipv6.conf.all.forwarding"):
                self.assertEqual(settings[(pin, key)], int(pin == "resource.net"))
        for endpoint in a["probe_endpoints"].values():
            prefix = "net.ipv6.conf." + endpoint["ifname"] + "."
            for key in ("accept_dad", "dad_transmits", "accept_ra", "autoconf"):
                self.assertEqual(settings[(endpoint["pin"], prefix + key)], 0)
        self.assertTrue(all(pin in net.LINK_NAMES for pin, _ in settings))

    def test_only_opposite_peer_host_routes(self):
        a, _, _, _ = fixture()
        routes = net.configuration_plan(a)["routes"]
        self.assertEqual(len(routes), 4)
        for source, target, gateway in (("left", "right", "resource_left"),
                                        ("right", "left", "resource_right")):
            src, dst, via = (a["probe_endpoints"][n] for n in (source, target, gateway))
            for family in net.FAMILIES:
                self.assertIn((src["pin"], src["ifname"], family,
                               dst["addresses"][str(family)], 32 if family == 4 else 128,
                               via["addresses"][str(family)], "onlink"), routes)

    def test_reject_changed_address_mac_or_control_binding(self):
        for bad in ("address", "mac", "pin"):
            a, _, _, _ = fixture()
            if bad == "address":
                a["probe_endpoints"]["left"]["addresses"]["6"] = str(
                    net.networks("left")[6].network_address + 3)
            elif bad == "mac":
                a["probe_endpoints"]["right"]["mac"] = a["probe_endpoints"]["left"]["mac"]
            else:
                a["probe_endpoints"]["control_left"]["pin"] = "resource.net"
            with self.subTest(bad=bad), self.assertRaises(lab.Blocked):
                net.configuration_plan(a)

    def test_exact_normalized_readback_no_missing_or_extra_entries(self):
        a, _, _, _ = fixture()
        plan = net.configuration_plan(a)
        net.verify_configured(plan, plan)
        for key in plan:
            for replacement in (plan[key][:-1], plan[key] + (plan[key][0],)):
                observed = dict(plan, **{key: replacement})
                with self.subTest(key=key), self.assertRaises(lab.Blocked):
                    net.verify_configured(plan, observed)

    def test_linkup_review_is_not_execution(self):
        self.assertEqual(net.review_linkup(11, 1, 1, readiness()),
                         "linkup_review_candidate_not_permission")
        for fact in net.READY_FACTS:
            data = readiness()
            for obs in data.values():
                obs["facts"] = obs["facts"] - {fact}
            with self.subTest(fact=fact), self.assertRaises(lab.Blocked):
                net.review_linkup(11, 1, 1, data)

    def test_linkup_rejects_old_boot_stale_generation_and_wrong_sources(self):
        for bad in ("boot", "generation", "stale", "future", "wrong_source", "missing"):
            data = readiness()
            reader = data["independent_reader"]
            if bad == "boot":
                reader["boot"] = 2
            elif bad == "generation":
                reader["generation"] = 2
            elif bad == "stale":
                reader["captured_ns"] = 0
            elif bad == "future":
                reader["captured_ns"] = net.MAX_READINESS_AGE_NS + 1
            elif bad == "wrong_source":
                reader["source"] = "enforcer"
            else:
                del data["external_lifecycle_owner"]
            now = net.MAX_READINESS_AGE_NS if bad == "stale" else 11
            with self.subTest(bad=bad), self.assertRaises(lab.Blocked):
                net.review_linkup(now, 1, 1, data)

    def test_down_configuration_gate_before_command(self):
        with patch.object(provision, "fixed_command") as cmd, \
                patch.object(provision, "host_context") as host, \
                self.assertRaisesRegex(lab.Blocked, "preparation_only_execution_blocked"):
            provision.configure_down_candidate({}, {}, {})
        cmd.assert_not_called()
        host.assert_not_called()

    def test_no_network_runtime_and_provision_interlock(self):
        for value in (False, True):
            with patch.object(net, "EXECUTION_READY", value), self.assertRaisesRegex(
                    lab.Blocked, "preparation_only_execution_blocked"):
                net.run()
        with patch.object(provision, "read_bootstrap") as read, \
                patch.object(provision, "fixed_command") as cmd, \
                self.assertRaisesRegex(lab.Blocked, "preparation_only_execution_blocked"):
            provision.provision()
        read.assert_not_called()
        cmd.assert_not_called()


if __name__ == "__main__":
    unittest.main()
