"""Offline persistent collector scheduling and ownership regressions."""
import json
import select
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

import closed_only_3a as lab
import inventory_stream_3a as stream
import inventory_collector_3a as collector
import fixture_network_3a as net
import owned_process_3a as owned
import evidence_retention_3a as retention
import systemd_lifecycle_3a as systemd
from test_inventory_collector_3a import approved, frame


def encode(value):
    return json.dumps(value).encode() + b"\n"


class LedgerTests(unittest.TestCase):
    def test_persistent_rounds_and_partial_frame(self):
        a, data = approved()
        pin = "left.net"
        ledger = stream.Ledger(a, pin, 0, 0)
        first = encode(frame(a, data, pin))
        self.assertTrue(ledger.feed(first[:20], 21))
        self.assertEqual(ledger.status(21), "not_ready")
        self.assertTrue(ledger.feed(first[20:], 22))
        self.assertEqual(ledger.status(22), "fresh_candidate")
        second = dict(frame(a, data, pin), sequence=2, started_ns=30, finished_ns=40)
        self.assertTrue(ledger.feed(encode(second), 41))
        self.assertEqual(ledger.last["sequence"], 2)
        self.assertEqual(ledger.status(41), "fresh_candidate")

    def test_ordinary_expiry_is_not_ready_then_gap_is_fault(self):
        a, data = approved()
        ledger = stream.Ledger(a, "left.net", 0, 0)
        self.assertTrue(ledger.feed(encode(frame(a, data, "left.net")), 21))
        now = 10 + net.MAX_READINESS_AGE_NS
        self.assertEqual(ledger.status(now), "not_ready")
        self.assertFalse(ledger.failed)
        second = dict(frame(a, data, "left.net"), sequence=2,
                      started_ns=now, finished_ns=now + 1)
        self.assertTrue(ledger.feed(encode(second), now + 2))
        self.assertEqual(ledger.status(now + 2), "fresh_candidate")
        self.assertEqual(ledger.status(now + 1 + stream.GAP_NS), "containment_required")
        self.assertFalse(ledger.feed(encode(second), now + 2 + stream.GAP_NS))

    def test_replay_wrong_approval_or_overlap_is_absorbing(self):
        a, data = approved()
        value = frame(a, data, "left.net")
        for changes in ({"sequence": 1}, {"sequence": 3},
                        {"sequence": 2, "started_ns": 19},
                        {"sequence": 2, "started_ns": 30, "finished_ns": 40,
                         "approval_sha256": "b" * 64}):
            ledger = stream.Ledger(a, "left.net", 0, 0)
            self.assertTrue(ledger.feed(encode(value), 21))
            self.assertFalse(ledger.feed(encode(dict(value, **changes)), 41))
            self.assertEqual(ledger.status(42), "containment_required")

    def test_invalid_old_inventory_is_still_fault(self):
        a, data = approved()
        value = frame(a, data, "left.net")
        value["data"]["network"]["routes"]["4"].clear()
        ledger = stream.Ledger(a, "left.net", 0, 0)
        self.assertFalse(ledger.feed(encode(value), net.MAX_READINESS_AGE_NS + 21))
        self.assertTrue(ledger.failed)

    def test_late_frame_cannot_recover_expired_startup_or_gap(self):
        a, data = approved()
        pin = "left.net"
        ledger = stream.Ledger(a, pin, 0, 0)
        late = dict(frame(a, data, pin), started_ns=stream.STARTUP_NS - 2,
                    finished_ns=stream.STARTUP_NS - 1)
        self.assertFalse(ledger.feed(encode(late), stream.STARTUP_NS))
        ledger = stream.Ledger(a, pin, 0, 0)
        self.assertTrue(ledger.feed(encode(frame(a, data, pin)), 21))
        now = 20 + stream.GAP_NS
        late = dict(frame(a, data, pin), sequence=2, started_ns=now - 2,
                    finished_ns=now - 1)
        self.assertFalse(ledger.feed(encode(late), now))
        self.assertTrue(ledger.failed)

    def test_startup_deadline_and_oversize_frame(self):
        a, _ = approved()
        ledger = stream.Ledger(a, "left.net", 0, 0)
        self.assertEqual(ledger.status(stream.STARTUP_NS - 1), "not_ready")
        self.assertEqual(ledger.status(stream.STARTUP_NS), "containment_required")
        ledger = stream.Ledger(a, "left.net", 0, 0)
        self.assertFalse(ledger.feed(b"x" * (stream.READ_BYTES + 1), 1))


def owned_fixture():
    a, data = approved()
    a["inventory_stream_reviewed"] = True
    children = Mock(spec=owned.OwnedChildren)
    children.approval = a
    children.accounting = owned.Accounting()
    for i, role in enumerate(owned.ROLES + owned.INVENTORY_ROLES):
        children.accounting.claim_role(role)
        children.accounting.children[role] = {
            "pid": 100 + i, "pipe": 20 + 2 * i, "pidfd": 21 + 2 * i,
            "started_ns": 0, "reaped": False}
    obj = stream.OwnedInventory.__new__(stream.OwnedInventory)
    obj.children = children
    obj.bindings = {}
    obj.failed = False
    frames = {}
    for role in owned.INVENTORY_ROLES:
        record = children.accounting.children[role]
        pin = role.split(":", 1)[1]
        poller = Mock()
        poller.poll.return_value = [(record["pipe"], select.POLLIN)]
        obj.bindings[role] = (record, record["pipe"], record["pidfd"], [1, 2],
                              poller, stream.Ledger(a, pin, 0, 0))
        frames[record["pipe"]] = encode(frame(a, data, pin))
    owner = systemd.ext.Owner(Mock(return_value=True), Mock(return_value=True), lambda: False)
    return obj, owner, frames


class OwnedTests(unittest.TestCase):
    def test_bounded_nonblocking_poll_and_second_observation(self):
        obj, owner, frames = owned_fixture()
        with patch.object(stream, "gate"), \
                patch.object(stream.os, "fstat", return_value=SimpleNamespace(st_dev=1, st_ino=2)), \
                patch.object(stream.os, "get_blocking", return_value=False), \
                patch.object(stream.os, "read", side_effect=lambda fd, size: frames[fd]) as read, \
                patch.object(stream.time, "monotonic_ns", return_value=21):
            self.assertEqual(obj.poll_once(owner), "independent_down_inventory_candidate_not_authority")
            self.assertEqual(read.call_count, 5)
            for call in read.call_args_list:
                self.assertEqual(call.args[1], stream.READ_BYTES)
        for _, _, _, _, poller, _ in obj.bindings.values():
            poller.poll.assert_called_once_with(0)
        self.assertEqual(obj.status(owner, 10 + net.MAX_READINESS_AGE_NS), "not_ready")
        self.assertFalse(owner.latched)
        with patch.object(stream, "gate"):
            self.assertEqual(obj.require_transition_freshness(
                owner, 10 + net.MAX_READINESS_AGE_NS), "containment_required")
        self.assertTrue(owner.latched)
        self.assertTrue(obj.children.accounting.uncertain)

    def test_child_death_latches_and_keeps_owned_records(self):
        obj, owner, frames = owned_fixture()
        role = owned.INVENTORY_ROLES[0]
        record, _, pidfd, _, poller, _ = obj.bindings[role]
        poller.poll.return_value = [(pidfd, select.POLLIN)]
        with patch.object(stream, "gate"), \
                patch.object(stream.os, "fstat", return_value=SimpleNamespace(st_dev=1, st_ino=2)), \
                patch.object(stream.os, "get_blocking", return_value=False), \
                patch.object(stream.os, "read") as read:
            self.assertEqual(obj.poll_once(owner), "containment_required")
            read.assert_not_called()
        self.assertIs(obj.children.accounting.children[role], record)
        self.assertTrue(obj.children.accounting.sealed)
        owner.close_peers.assert_called_once_with("uncertain")

    def test_hard_gate(self):
        with patch.object(stream.os, "fstat") as fstat:
            with self.assertRaisesRegex(lab.Blocked, "preparation_only_execution_blocked"):
                stream.OwnedInventory({}, None)
            fstat.assert_not_called()


class LoopTests(unittest.TestCase):
    def test_owner_polls_inventory_before_retention_and_watchdog(self):
        calls = []
        a = {"boot_id": "a" * 32, "inventory_stream_reviewed": True}
        children = Mock(spec=owned.OwnedChildren)
        reader = SimpleNamespace(stream=SimpleNamespace(samples=[]))
        children.bind_readers.return_value = (Mock(), reader)
        sink = Mock(spec=retention.LocalSink)
        sink.boot, sink.generation, sink.failed = a["boot_id"], 1, False
        monitor = Mock(spec=systemd.ServiceMonitor)
        monitor.a = a
        monitor.progress.side_effect = lambda *args: calls.append("watchdog")
        owner = systemd.ext.Owner(lambda reason: calls.append("close") is None,
                                 lambda: True, lambda: False)
        inventory = Mock()
        inventory.poll_once.side_effect = lambda owner: calls.append("inventory") or "not_ready"
        with patch.object(retention, "gate"), \
                patch.object(owned, "bind", return_value=owner), \
                patch.object(owned.runtime, "owner_step",
                             side_effect=lambda *args: calls.append("health")), \
                patch.object(stream, "OwnedInventory", return_value=inventory), \
                patch.object(retention, "retain",
                             side_effect=lambda *args: calls.append("retain") is None), \
                patch.object(retention.time, "sleep"):
            stop = Mock(side_effect=[False, True])
            retention.drive(a, None, (), children, sink, 1,
                            lambda: ("idle", None), stop, monitor=monitor)
        self.assertEqual(calls, ["health", "inventory", "retain", "watchdog", "close"])


if __name__ == "__main__":
    unittest.main()
