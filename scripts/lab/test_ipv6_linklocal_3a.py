"""Offline fixture validation only: no kernel or lab access."""
import copy
import unittest
from unittest.mock import patch

import closed_only_3a as lab
import ipv6_linklocal_3a as fixture
from test_closed_only_3a import topology


def sample(phase="up"):
    links, addresses, routes, expected = topology()
    routes = []
    settings = {name: dict.fromkeys(fixture.SETTINGS, 0) for name in fixture.VETH}
    if phase == "up":
        for index, name in enumerate(fixture.VETH, 1):
            links[index]["flags"] = ["UP"]
            ll = f"fe80::{index}"
            addresses[index]["addr_info"] = [
                {"family": "inet6", "local": ll, "prefixlen": 64, "scope": "link"},
                {"family": "inet6", "local": f"2001:db8:{index}::1",
                 "prefixlen": 64, "scope": "global"},
            ]
            routes += [
                {"dst": "fe80::/64", "dev": name, "protocol": "kernel"},
                {"dst": ll, "dev": name, "protocol": "kernel",
                 "type": "local", "table": "local"},
                {"dst": f"2001:db8:{index}::/64", "dev": name, "protocol": "kernel"},
            ]
    return links, addresses, routes, expected, settings, phase


class LinkLocalFixtureTests(unittest.TestCase):
    def test_down_and_up_samples(self):
        for phase, count in (("down", 0), ("up", 1)):
            result, _ = fixture.classify(*sample(phase))
            self.assertEqual(result["phase"], phase)
            for link in fixture.VETH:
                self.assertEqual(result["links"][link], {
                    "linklocal_addresses": count, "prefix_routes": count,
                    "local_routes": count,
                })

    def test_existing_worker_still_rejects_linklocal(self):
        links, addresses, routes, expected, _, _ = sample()
        with self.assertRaises(lab.Blocked):
            lab.check_topology(links, addresses, routes, expected)

    def test_reject_wrong_address_and_state(self):
        for changes in ({"local": "fe90::1"}, {"prefixlen": 10},
                        {"scope": "global"}, {"tentative": True},
                        {"dadfailed": True}, {"flags": ["temporary"]}):
            args = sample()
            args[1][1]["addr_info"][0].update(changes)
            with self.subTest(changes=changes), self.assertRaises(lab.Blocked):
                fixture.classify(*args)

    def test_reject_route_bypass_or_unbound_route(self):
        for changes in ({"gateway": "fe80::2"}, {"dev": "eth0"},
                        {"protocol": "ra"}, {"table": 100},
                        {"dst": "fe80::/10"}, {"dst": "fe80::/80"},
                        {"nexthops": []}, {"expires": 10}):
            args = sample()
            args[2][0].update(changes)
            with self.subTest(changes=changes), self.assertRaises(lab.Blocked):
                fixture.classify(*args)
        args = sample()
        args[2][1]["dst"] = "fe80::2"
        with self.assertRaises(lab.Blocked):
            fixture.classify(*args)
        args = sample()
        args[2].append({"dst": "default", "dev": "sl3a_left"})
        with self.assertRaises(lab.Blocked):
            fixture.classify(*args)

    def test_reject_missing_ipv6_or_excess_linklocal_routes(self):
        for change in ("no_ipv6", "duplicate", "missing_route", "unexpected_link"):
            args = sample()
            if change == "no_ipv6":
                args[1][1]["addr_info"].pop()
            elif change == "duplicate":
                args[2].append(copy.deepcopy(args[2][0]))
            elif change == "missing_route":
                args[2].pop(0)
            else:
                args[0].append({"ifname": "eth0"})
            with self.subTest(change=change), self.assertRaises(lab.Blocked):
                fixture.classify(*args)

    def test_reject_disabled_ipv6_and_router_autoconfiguration(self):
        for setting in fixture.SETTINGS:
            args = sample()
            args[4]["sl3a_left"][setting] = 1
            with self.subTest(setting=setting), self.assertRaises(lab.Blocked):
                fixture.classify(*args)

    def test_preparation_interlock_blocks_before_any_access(self):
        for phase in ("down", "up"):
            with patch.object(lab, "read_approval") as read, \
                    patch.object(fixture, "collect") as collect, \
                    self.assertRaisesRegex(lab.Blocked, "preparation_only_execution_blocked"):
                fixture.run(phase)
            read.assert_not_called()
            collect.assert_not_called()


if __name__ == "__main__":
    unittest.main()
