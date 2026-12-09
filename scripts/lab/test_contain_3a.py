"""Offline close-only supervision tests; no OS actuator or VM access."""
import copy
import json
import struct
import unittest
from unittest.mock import patch

import closed_only_3a as lab
import contain_3a as c
import provision_3a as provision
from test_provision_3a import bootstrap, sample


def manifest():
    inventory, nsids, identities = sample()
    links, peers = provision.peer_manifest(inventory, nsids, identities)
    return provision.approval_candidate(bootstrap(), identities, [1, 6], links, peers)


def attribute(kind, data):
    size = 4 + len(data)
    return struct.pack("=HH", size, kind) + data + b"\0" * ((-size) % 4)


def link_reply(spec, up=False, seq=1):
    values = (attribute(c.IFLA_IFNAME, spec["name"].encode() + b"\0")
              + attribute(c.IFLA_LINK, struct.pack("=i", spec["other_index"]))
              + attribute(c.IFLA_LINK_NETNSID, struct.pack("=i", spec["other_nsid"]))
              + attribute(c.IFLA_LINKINFO, attribute(c.IFLA_INFO_KIND, b"veth\0")))
    info = struct.pack("=BBHiII", 0, 0, 0, spec["index"], int(up), 0)
    return struct.pack("=IHHII", 16 + len(info) + len(values),
                       c.RTM_NEWLINK, 0, seq, 0) + info + values


class ContainmentTests(unittest.TestCase):
    def test_manifest_only_fixed_distinct_peers(self):
        a = manifest()
        specs = c.peer_specs(a)
        self.assertEqual([x["name"] for x in specs], ["sl3a_lp", "sl3a_rp"])
        for change in ("name", "namespace", "index"):
            bad = copy.deepcopy(a)
            p = bad["peers"]["sl3a_left"]
            if change == "name":
                p["ifname"] = "eth0"
            elif change == "namespace":
                p["namespace"] = bad["host_net_ns"]
            else:
                p["ifindex"] += 1
            with self.assertRaises(lab.Blocked):
                c.peer_specs(bad)

    def test_close_message_only_clears_admin_up(self):
        data = c.link_request(7, 42, True)
        self.assertEqual(struct.unpack_from("=IHHII", data), (32, c.RTM_NEWLINK, 5, 7, 0))
        self.assertEqual(struct.unpack_from("=BBHiII", data, 16), (0, 0, 0, 42, 0, 1))
        self.assertEqual(struct.unpack_from("=BBHiII", c.link_request(8, 42), 16)[-1], 0)

    def test_readback_rejects_replacement_and_malformed_reply(self):
        spec = c.peer_specs(manifest())[0]
        self.assertTrue(c.verify_link_reply(link_reply(spec), 1, spec))
        self.assertFalse(c.verify_link_reply(link_reply(spec, up=True), 1, spec))
        for bad in (link_reply(dict(spec, name="eth0")),
                    link_reply(dict(spec, other_index=99)),
                    link_reply(dict(spec, other_nsid=99)),
                    link_reply(spec, seq=2), link_reply(spec)[:-1]):
            with self.assertRaises(lab.Blocked):
                c.verify_link_reply(bad, 1, spec)

    def test_ack_is_not_readback(self):
        request = c.link_request(2, 42, True)
        data = struct.pack("=IHHIIi", 36, c.NLMSG_ERROR, 0, 2, 0, 0) + request[:16]
        c.verify_ack(data, 2, 42)
        for bad in (data[:-1], data[:16] + struct.pack("=i", -1) + data[20:]):
            with self.assertRaises(lab.Blocked):
                c.verify_ack(bad, 2, 42)

    def test_watch_deadlines_and_fault_dominance(self):
        self.assertIsNone(c.decision(0, 0, {}, False, False))
        self.assertEqual(c.decision(c.STARTUP_MS, 0, {}, False, False), "startup_timeout")
        last = dict.fromkeys(c.WATCH_ROLES, 100)
        self.assertIsNone(c.decision(101, 0, last, False, False))
        self.assertEqual(c.decision(100 + c.HEARTBEAT_MS, 0, last, False, False),
                         "heartbeat_timeout")
        self.assertEqual(c.decision(101, 0, last, True, False), "watched_process_exit")
        self.assertEqual(c.decision(101, 0, last, False, True), "reported_or_latched_fault")

    def test_heartbeat_not_proof_and_replay_rejected(self):
        last = {}
        event = {"event": "observer_heartbeat_not_proof", "owner_self_review": True,
                 "monotonic_ns": 100}
        self.assertFalse(c.accept_event("observer", json.dumps(event).encode(), last, 101, 0))
        with self.assertRaises(lab.Blocked):
            c.accept_event("observer", json.dumps(event).encode(), last, 102, 0)
        with self.assertRaises(lab.Blocked):
            c.accept_event("enforcer", json.dumps(event).encode(), {}, 102, 0)
        event.update(event="containment_required", monotonic_ns=103, reason="test")
        self.assertTrue(c.accept_event("observer", json.dumps(event).encode(), last, 104, 0))

    def test_both_peers_attempted_after_first_failure(self):
        a = manifest()
        pins = [(spec, i) for i, spec in enumerate(c.peer_specs(a))]
        with patch.object(c, "record_latch", side_effect=OSError), \
                patch.object(provision, "query_peer_nsid", side_effect=[0, 0]), \
                patch.object(c, "child_operation", side_effect=[False, True, True, True]) as op, \
                patch.object(lab, "emit") as emit:
            self.assertFalse(c.close_all(a, pins, "test"))
        self.assertEqual(op.call_count, 4)
        self.assertEqual([x.args[-1] for x in op.call_args_list], [True, False, True, False])
        # Only one independently verified peer, no aggregate success.
        self.assertEqual(emit.call_args.kwargs["peers_verified"], 1)

    def test_interlock_precedes_os_action(self):
        with patch.object(lab, "read_approval") as read, \
                patch.object(c, "context") as context, \
                patch.object(c, "child_operation") as child, \
                self.assertRaisesRegex(lab.Blocked, "preparation_only_execution_blocked"):
            c.supervise()
        for mocked in (read, context, child):
            mocked.assert_not_called()


if __name__ == "__main__":
    unittest.main()
