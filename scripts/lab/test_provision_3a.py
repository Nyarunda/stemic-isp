"""Offline fixture tests; no actual namespaces, netlink, mounts or VM."""
import copy
import struct
import unittest
from unittest.mock import patch

import closed_only_3a as lab
import launcher_3a as launcher
import provision_3a as provision


def bootstrap():
    a = {key: True for key in provision.ATTESTATIONS}
    a.update({key: "a" * 64 for key in provision.DIGEST_KEYS})
    a.update({key: "a" * 64 for _, key in launcher.UNIT_FILES})
    a.update(scope="3A_DOWN_ONLY_PROVISION", provision_authorized=True,
             reviewed_commit="b" * 40, machine_id="synthetic", boot_id="synthetic",
             host_user_ns=[1, 1], host_net_ns=[1, 2],
             roles={r: {"uid": i, "gid": i + 10,
                        "host_uid": i + 100, "host_gid": i + 110}
                    for i, r in enumerate(lab.ROLES, 100)})
    return a


def sample():
    identities = {"resource.net": [1, 3], "left.net": [1, 4], "right.net": [1, 5]}
    nsids = {("resource.net", "left.net"): 0, ("left.net", "resource.net"): 0,
             ("resource.net", "right.net"): 1, ("right.net", "resource.net"): 0}

    def loopback():
        return {"ifname": "lo", "ifindex": 1, "link_type": "loopback", "flags": []}

    def veth(name, index, other, nsid):
        return {"ifname": name, "ifindex": index, "link_index": other,
                "link_netnsid": nsid, "flags": [],
                "linkinfo": {"info_kind": "veth"}}

    inventories = {
        "resource.net": [loopback(), veth("sl3a_left", 2, 2, 0),
                         veth("sl3a_right", 3, 2, 1)],
        "left.net": [loopback(), veth("sl3a_lp", 2, 2, 0)],
        "right.net": [loopback(), veth("sl3a_rp", 2, 3, 0)],
    }
    return inventories, nsids, identities


class ProvisionPolicyTests(unittest.TestCase):
    def test_bootstrap_separate_from_worker_approval(self):
        a = bootstrap()
        provision.validate_bootstrap(a)
        for field in ("provision_authorized", *provision.ATTESTATIONS):
            b = copy.deepcopy(a)
            b[field] = False
            with self.subTest(field=field), self.assertRaises(lab.Blocked):
                provision.validate_bootstrap(b)
        for field in ("run_authorized", "resource_net_ns", "links"):
            b = dict(a, **{field: None})
            with self.assertRaises(lab.Blocked):
                provision.validate_bootstrap(b)

    def test_exact_singleton_maps(self):
        a = bootstrap()
        for kind in ("uid", "gid"):
            expected = [(0, 0)] + [(a["roles"][r][kind], a["roles"][r]["host_" + kind])
                                   for r in lab.ROLES]
            self.assertTrue(launcher.mapping_matches(provision.map_text(a["roles"], kind),
                                                     expected))
        a["roles"]["observer"]["host_uid"] = a["roles"]["readback"]["host_uid"]
        with self.assertRaises(lab.Blocked):
            provision.validate_bootstrap(a)

    def test_reciprocal_peer_binding_including_namespace_local_index_reuse(self):
        inventory, nsids, identities = sample()
        links, peers = provision.peer_manifest(inventory, nsids, identities)
        self.assertEqual(set(links), lab.LINKS)
        self.assertEqual(links["sl3a_right"]["peer_ifindex"], 2)
        self.assertEqual(peers["sl3a_right"]["resource_ifindex"], 3)
        self.assertEqual(peers["sl3a_right"]["namespace"], identities["right.net"])

    def test_refuse_wrong_peer_namespace_or_link_index(self):
        for field, value in (("link_netnsid", 7), ("link_index", 7),
                             ("flags", ["UP"]), ("master", 9)):
            inventory, nsids, identities = sample()
            inventory["right.net"][1][field] = value
            with self.subTest(field=field), self.assertRaises(lab.Blocked):
                provision.peer_manifest(inventory, nsids, identities)
        inventory, nsids, identities = sample()
        nsids[("resource.net", "right.net")] = 0
        with self.assertRaises(lab.Blocked):
            provision.peer_manifest(inventory, nsids, identities)

    def test_refuse_extra_interface_or_overlapping_namespace(self):
        inventory, nsids, identities = sample()
        inventory["left.net"].append({"ifname": "eth0"})
        with self.assertRaises(lab.Blocked):
            provision.peer_manifest(inventory, nsids, identities)
        inventory, nsids, identities = sample()
        identities["right.net"] = identities["left.net"]
        with self.assertRaises(lab.Blocked):
            provision.peer_manifest(inventory, nsids, identities)

    def test_fd_nsid_parser_refuses_truncation_errors_and_negative_id(self):
        def message(value, kind=provision.RTM_NEWNSID, seq=1, flags=0):
            return (struct.pack("=IHHII", 28, kind, flags, seq, 0) + b"\0" * 4
                    + struct.pack("=HHi", 8, provision.NETNSA_NSID, value))
        self.assertEqual(provision.nsid_response(message(0), 1), 0)
        for bad in (message(-1), message(0, kind=2), message(0, seq=2),
                    message(0, flags=2), message(0)[:-1], message(0) + b"\0"):
            with self.assertRaises(lab.Blocked):
                provision.nsid_response(bad, 1)

    def test_candidate_cannot_authorize_a_worker(self):
        a = bootstrap()
        inv, ids, identities = sample()
        links, peers = provision.peer_manifest(inv, ids, identities)
        candidate = provision.approval_candidate(a, identities, [1, 6], links, peers)
        for key in ("run_authorized", "topology_reviewed", "containment_ready",
                    "launcher_reviewed", "peer_pins_reviewed", "local_install_reviewed",
                    "ipv6_fixture_authorized"):
            self.assertIs(candidate[key], False)
        self.assertNotIn("provision_authorized", candidate)
        with self.assertRaises(lab.Blocked):
            lab.validate_approval(candidate, "enforcer")
        with self.assertRaises(lab.Blocked):
            launcher.validate_mapping(candidate)

    def test_interlock_before_bootstrap_or_any_os_action(self):
        with patch.object(provision, "read_bootstrap") as read, \
                patch.object(provision, "verify_context") as context, \
                patch.object(provision, "start_holder") as holder, \
                patch.object(provision.os, "mkdir") as mkdir, \
                patch.object(provision, "fixed_command") as command, \
                self.assertRaisesRegex(lab.Blocked, "preparation_only_execution_blocked"):
            provision.provision()
        for mock in (read, context, holder, mkdir, command):
            mock.assert_not_called()


if __name__ == "__main__":
    unittest.main()
