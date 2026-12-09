"""Offline synthetic fixtures only; never invoke a lab worker or OS command."""
import copy
import unittest
from unittest.mock import patch

import closed_only_3a as lab


def baseline():
    items = [{"metainfo": {"json_schema_version": 1}},
             {"table": {"family": "inet", "name": lab.TABLE, "handle": 1}}]
    for hook in lab.HOOKS:
        items.append({"chain": {"family": "inet", "table": lab.TABLE,
                                "name": hook, "type": "filter", "hook": hook,
                                "prio": 0, "policy": "drop", "handle": 2}})
        items.append({"rule": {"family": "inet", "table": lab.TABLE,
                               "chain": hook, "handle": 3,
                               "expr": [{"counter": {"packets": 2, "bytes": 80}},
                                        {"drop": None}]}})
    return {"nftables": items}


def topology():
    links = [{"ifname": "lo", "ifindex": 1, "link_type": "loopback", "flags": []}]
    expected = {"lo": {"ifindex": 1}}
    for index, name in enumerate(("sl3a_left", "sl3a_right"), 2):
        links.append({"ifname": name, "ifindex": index, "flags": [],
                      "linkinfo": {"info_kind": "veth"}, "link_index": index + 10,
                      "link_netnsid": index + 20})
        expected[name] = {"ifindex": index, "peer_ifindex": index + 10,
                          "peer_netnsid": index + 20}
    addresses = [{"ifname": link["ifname"], "ifindex": link["ifindex"],
                  "addr_info": []} for link in links]
    routes = [{"dst": "192.0.2.0/30", "dev": "sl3a_left"},
              {"dst": "2001:db8:2::/64", "dev": "sl3a_right"}]
    return links, addresses, routes, expected


def approval():
    return {
        "scope": "3A_CLOSED_ONLY", "run_authorized": True,
        "owner_self_review": True, "provider_ssh_restricted": True,
        "key_only_ssh": True, "console_available": True,
        "vnc_disabled_outside_use": True, "snapshots_and_backups_off": True,
        "no_snapshot_restore": True, "management_only_eth0": True,
        "topology_reviewed": True, "containment_ready": True,
        "launcher_reviewed": True, "reviewed_commit": "a" * 40,
        "worker_sha256": "b" * 64,
        "host_user_ns": [1, 10], "host_net_ns": [1, 11],
        "resource_user_ns": [1, 12], "resource_net_ns": [1, 13],
        "roles": {role: {"uid": index, "gid": index, "host_uid": index + 10000}
                  for index, role in enumerate(lab.ROLES, 100)},
        "links": topology()[3],
    }


class ClosedPolicyTests(unittest.TestCase):
    def test_exact_closed_inventory(self):
        self.assertEqual(set(lab.check_closed_rules(baseline())), set(lab.HOOKS))
        self.assertTrue(lab.empty_rules({"nftables": []}))
        self.assertFalse(lab.empty_rules(baseline()))
        self.assertNotIn("accept", lab.BASELINE.lower())
        self.assertEqual(lab.BASELINE.count("policy drop; counter drop;"), 3)

    def test_reject_permissive_or_incomplete_inventory(self):
        changes = [
            lambda x: x.pop(),
            lambda x: x.append({"table": {"family": "ip", "name": "other"}}),
            lambda x: x[2]["chain"].update(policy="accept"),
            lambda x: x[3]["rule"]["expr"].__setitem__(1, {"accept": None}),
            lambda x: x[3]["rule"]["expr"].insert(0, {"match": {}}),
            lambda x: x[3]["rule"]["expr"][0]["counter"].update(packets=-1),
            lambda x: x.append(copy.deepcopy(x[3])),
            lambda x: x.append({"flowtable": {}}),
            lambda x: x[2]["chain"].update(prio=10),
        ]
        for change in changes:
            data = baseline()
            change(data["nftables"])
            with self.subTest(data=data), self.assertRaises(lab.Blocked):
                lab.check_closed_rules(data)

    def test_duplicate_json_key_rejected(self):
        with self.assertRaises(lab.Blocked):
            lab.parse_json('{"policy":"drop","policy":"accept"}')


class TopologyTests(unittest.TestCase):
    def test_fixed_topology(self):
        observed = lab.check_topology(*topology(), down=True)
        self.assertEqual(len(observed["links"]), 3)

    def test_unexpected_interface_peer_or_up_link(self):
        for change in (
            lambda links: links.append({"ifname": "eth0"}),
            lambda links: links[1].update(link_index=99),
            lambda links: links[1].update(link_netnsid=99),
            lambda links: links[1].update(master="bridge"),
            lambda links: links[1].update(xdp={"attached": "drv"}),
            lambda links: links[1].update(flags=["UP"]),
            lambda links: links[0].update(flags=["UP"]),
        ):
            links, addresses, routes, expected = topology()
            change(links)
            with self.assertRaises(lab.Blocked):
                lab.check_topology(links, addresses, routes, expected, down=True)

    def test_reject_management_and_default_routes(self):
        for route in (
            {"dst": "default", "dev": "sl3a_left"},
            {"dst": "192.0.2.0/30", "dev": "eth0"},
            {"dst": "192.0.2.0/30", "dev": "sl3a_left", "gateway": "192.0.2.2"},
            {"dst": "8.8.8.8", "dev": "sl3a_left"},
        ):
            links, addresses, routes, expected = topology()
            routes.append(route)
            with self.assertRaises(lab.Blocked):
                lab.check_topology(links, addresses, routes, expected)
        links, addresses, routes, expected = topology()
        addresses[1]["addr_info"].append({"local": "203.0.113.1", "prefixlen": 24})
        with self.assertRaises(lab.Blocked):
            lab.check_topology(links, addresses, routes, expected)


class AuthorizationTests(unittest.TestCase):
    def test_complete_synthetic_approval_shape(self):
        lab.validate_approval(approval(), "enforcer")

    def test_no_authorization_no_overlap_no_host_namespace(self):
        a = approval()
        for field, value in a.items():
            if value is True:
                candidate = copy.deepcopy(a)
                candidate[field] = False
                with self.subTest(field=field), self.assertRaises(lab.Blocked):
                    lab.validate_approval(candidate, "enforcer")
        a["resource_net_ns"] = a["host_net_ns"]
        with self.assertRaises(lab.Blocked):
            lab.validate_approval(a, "enforcer")
        a = approval()
        a["roles"]["observer"]["host_uid"] = a["roles"]["enforcer"]["host_uid"]
        with self.assertRaises(lab.Blocked):
            lab.validate_approval(a, "observer")

    def test_preparation_interlock_precedes_all_os_access(self):
        for role in lab.ROLES:
            with patch.object(lab, "read_approval") as read, \
                    patch.object(lab, "command") as command, \
                    self.assertRaisesRegex(lab.Blocked, "preparation_only_execution_blocked"):
                lab.run(role)
            read.assert_not_called()
            command.assert_not_called()


if __name__ == "__main__":
    unittest.main()
