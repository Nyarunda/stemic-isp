"""Offline unit, digest and post-containment retention regressions."""
import configparser
from pathlib import Path
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

import closed_only_3a as lab
import launcher_3a as launcher
import provision_3a as provision
import systemd_lifecycle_3a as systemd
import evidence_retention_3a as retention
import runtime_owner_3a as runtime
from test_provision_3a import bootstrap, sample
from test_witness_3a import sample as reader_sample

SOURCE = Path(__file__).resolve().parents[2] / "deploy/lab/3a/systemd"


class UnitTests(unittest.TestCase):
    def test_exact_unit_contract_and_reverse_stop_order(self):
        units = {}
        for name, _ in launcher.UNIT_FILES:
            parser = configparser.ConfigParser(interpolation=None)
            parser.read_string((SOURCE / name).read_text())
            self.assertNotIn("Install", parser)
            service = parser["Service"]
            for key, value in (("User", "root"), ("Group", "root"),
                               ("Restart", "no"), ("Delegate", "no"),
                               ("KillMode", "control-group"), ("Slice", "system.slice")):
                self.assertEqual(service[key], value)
            units[name] = parser
        fixture, guard, stop = (units[name] for name in
                                (systemd.FIXTURE, systemd.GUARD, systemd.STOP))
        self.assertEqual(fixture["Unit"]["Before"], systemd.GUARD)
        self.assertEqual(fixture["Unit"]["Wants"], systemd.GUARD)
        for key in ("After", "BindsTo", "PartOf"):
            self.assertEqual(guard["Unit"][key], systemd.FIXTURE)
        self.assertEqual(fixture["Unit"]["OnFailure"], systemd.STOP)
        self.assertEqual(guard["Unit"]["OnFailure"], systemd.STOP)
        self.assertNotIn("Wants", stop["Unit"])
        self.assertNotIn("Requires", stop["Unit"])
        self.assertTrue(fixture["Service"]["ExecStart"].endswith(" anchor"))
        self.assertTrue(guard["Service"]["ExecStart"].endswith(" arm"))
        self.assertTrue(guard["Service"]["ExecStop"].endswith(" close-only"))
        self.assertTrue(stop["Service"]["ExecStart"].endswith(" close-only"))
        self.assertNotEqual(systemd.STOP_GROUP, systemd.ext.CGROUP_RELATIVE)
        self.assertNotEqual(systemd.GUARD_GROUP, systemd.ext.CGROUP_RELATIVE)
        owner = units[systemd.OWNER]
        for key in ("BindsTo", "PartOf", "After"):
            self.assertEqual(set(owner["Unit"][key].split()), {systemd.FIXTURE, systemd.GUARD})
        self.assertEqual(owner["Unit"]["OnFailure"], systemd.STOP)
        self.assertEqual(owner["Service"]["Type"], "notify")
        self.assertEqual(owner["Service"]["NotifyAccess"], "main")
        self.assertEqual(owner["Service"]["WatchdogSec"], "8s")
        self.assertEqual(owner["Service"]["WatchdogSignal"], "SIGKILL")
        self.assertTrue(owner["Service"]["ExecStart"].endswith(" owner"))
        self.assertTrue(owner["Service"]["ExecStopPost"].endswith(" close-only"))
        self.assertNotEqual(systemd.OWNER_GROUP, systemd.ext.CGROUP_RELATIVE)

    def test_unit_fields_required_and_carried_to_candidate(self):
        blobs = {name: (SOURCE / name).read_bytes() for name, _ in launcher.UNIT_FILES}
        fields = launcher.review_unit_digest_fields(blobs)
        a = bootstrap()
        a.update(fields)
        provision.validate_bootstrap(a)
        for key in fields:
            for bad in (None, "x" * 64):
                b = dict(a, **{key: bad})
                with self.assertRaises(lab.Blocked):
                    provision.validate_bootstrap(b)
        inv, nsids, identities = sample()
        links, peers = provision.peer_manifest(inv, nsids, identities)
        candidate = provision.approval_candidate(a, identities, [1, 6], links, peers)
        self.assertEqual({key: candidate[key] for key in fields}, fields)
        self.assertIs(candidate["systemd_stop_reviewed"], False)
        self.assertIs(candidate["systemd_owner_reviewed"], False)
        self.assertIs(candidate["run_authorized"], False)

    def test_guard_required_and_readback_exact(self):
        expected = dict(systemd.guard_contract(), After=systemd.FIXTURE)
        for properties in (expected, dict(expected, ActiveState="inactive"),
                           dict(expected, After=""),
                           dict(expected, Restart="always"),
                           dict(expected, NeedDaemonReload="yes")):
            with patch.object(systemd, "gate"), \
                    patch.object(launcher, "verify_unit_files"), \
                    patch.object(systemd, "unit_properties", return_value=dict(properties)):
                if properties == expected:
                    systemd.verify_guard({"systemd_stop_reviewed": True})
                else:
                    with self.assertRaises(lab.Blocked):
                        systemd.verify_guard({"systemd_stop_reviewed": True})

    def test_stop_only_calls_fixed_close_never_claims_drain(self):
        for closed in (True, False):
            with patch.object(systemd, "context", return_value={}), \
                    patch.object(systemd.ext, "close_fixed_peers", return_value=closed) as close, \
                    patch.object(lab, "emit") as emit:
                self.assertEqual(systemd.close_only(), 0 if closed else 1)
                close.assert_called_once_with({}, "owner_stop")
                emit.assert_called_once_with("close_only_candidate_not_drain_proof" if closed
                                             else "isolation_unverified_console_required")

    def test_main_dispatches_all_reviewed_roles_after_gate(self):
        # Mock only the gate and handlers; exercise the real role validation
        # and dispatch table without any service or OS operation.
        handlers = {"anchor": "anchor", "arm": "arm",
                    "close-only": "close_only", "owner": "owner_service"}
        for role, handler in handlers.items():
            with self.subTest(role=role), patch.object(systemd, "gate") as gate, \
                    patch.object(systemd, handler, return_value=1) as run:
                self.assertEqual(systemd.main(role), 1)
                gate.assert_called_once_with()
                run.assert_called_once_with()
        with patch.object(systemd, "gate"), \
                patch.object(systemd, "owner_service") as owner, \
                self.assertRaisesRegex(lab.Blocked, "invalid_service_role"):
            systemd.main("unknown")
        owner.assert_not_called()

    def test_hard_gate_before_any_access(self):
        with patch.object(lab, "read_approval") as read, \
                patch.object(systemd.subprocess, "run") as command, \
                patch.object(systemd.ext, "close_fixed_peers") as close:
            for role in ("anchor", "arm", "close-only", "owner"):
                with self.assertRaisesRegex(lab.Blocked, "preparation_only_execution_blocked"):
                    systemd.main(role)
            read.assert_not_called()
            command.assert_not_called()
            close.assert_not_called()


class OwnerMonitorTests(unittest.TestCase):
    def test_loaded_owner_contract_rejects_reload_and_wrong_process(self):
        deps = systemd.FIXTURE + " " + systemd.GUARD
        fields = dict(systemd.owner_contract(), MainPID="123", ActiveState="activating",
                      BindsTo=deps, PartOf=deps, After=deps)
        for changes in ({}, {"NeedDaemonReload": "yes"}, {"MainPID": "124"},
                        {"OnFailure": ""}, {"After": systemd.FIXTURE},
                        {"BindsTo": systemd.FIXTURE}):
            with patch.object(systemd, "gate"), \
                    patch.object(systemd.os, "getpid", return_value=123), \
                    patch.object(systemd, "unit_properties",
                                 return_value=dict(fields, **changes)):
                if changes:
                    with self.assertRaises(lab.Blocked):
                        systemd.verify_owner_unit()
                else:
                    systemd.verify_owner_unit()

    def test_guard_rechecked_at_interval_and_fault_latches(self):
        monitor = systemd.ServiceMonitor.__new__(systemd.ServiceMonitor)
        monitor.a = {}
        monitor.last_check = 10
        monitor.failed = False
        with patch.object(systemd, "gate"), \
                patch.object(systemd.time, "monotonic_ns",
                             side_effect=[11, 10 + systemd.GUARD_INTERVAL_NS]), \
                patch.object(systemd, "verify_guard",
                             side_effect=lab.Blocked("stop_guard_not_armed")) as guard:
            monitor.check()
            guard.assert_not_called()
            with self.assertRaises(lab.Blocked):
                monitor.check()
            guard.assert_called_once_with({})
            self.assertTrue(monitor.failed)
            with self.assertRaises(lab.Blocked):
                monitor.check()
            guard.assert_called_once()

    def test_watchdog_ready_requires_fresh_real_progress(self):
        monitor = systemd.ServiceMonitor.__new__(systemd.ServiceMonitor)
        monitor.ready = False
        monitor.failed = False
        monitor.lib = Mock()
        monitor.lib.sd_notify.return_value = 1
        owner = SimpleNamespace(latched=False)
        heartbeat = SimpleNamespace(seen=False, failed=False, last=10)
        supervisor = SimpleNamespace(frames=SimpleNamespace(heartbeat=heartbeat))
        reader = Mock()
        reader.stream.tick.return_value = "waiting_for_independent_readback"
        with patch.object(systemd, "gate"), patch.object(monitor, "check") as check, \
                patch.object(systemd.time, "monotonic_ns", return_value=11):
            monitor.progress(owner, supervisor, reader, 1, 1)
            monitor.lib.sd_notify.assert_not_called()
            heartbeat.seen = True
            reader.stream.tick.return_value = "fresh_readback_not_permission"
            monitor.progress(owner, supervisor, reader, 1, 1)
            monitor.lib.sd_notify.assert_called_once_with(0, b"READY=1\nWATCHDOG=1")
            monitor.progress(owner, supervisor, reader, 1, 1)
            self.assertEqual(monitor.lib.sd_notify.call_args.args, (0, b"WATCHDOG=1"))
            self.assertTrue(monitor.ready)
            reader.stream.tick.return_value = "containment_required"
            with self.assertRaises(lab.Blocked):
                monitor.progress(owner, supervisor, reader, 1, 1)
            self.assertEqual(monitor.lib.sd_notify.call_count, 2)
            self.assertEqual(check.call_count, 4)

    def test_guard_loss_in_running_loop_dispatches_containment(self):
        a = {"boot_id": "a" * 32}
        close = Mock(return_value=True)
        drain = Mock(return_value=True)
        owner = systemd.ext.Owner(close, drain, lambda: False)
        children = Mock(spec=retention.owned.OwnedChildren)
        reader = SimpleNamespace(stream=SimpleNamespace(samples=[]))
        children.bind_readers.return_value = (Mock(), reader)
        sink = Mock(spec=retention.LocalSink)
        sink.boot, sink.generation, sink.failed = a["boot_id"], 1, False
        monitor = Mock(spec=systemd.ServiceMonitor)
        monitor.a = a
        monitor.check.side_effect = [None, lab.Blocked("stop_guard_not_armed")]
        with patch.object(retention, "gate"), \
                patch.object(retention.owned, "bind", return_value=owner), \
                patch.object(retention.owned.runtime, "owner_step"), \
                patch.object(retention, "retain", return_value=True), \
                patch.object(retention.time, "sleep"):
            result = retention.drive(a, None, (), children, sink, 1,
                                     lambda: ("idle", None), lambda: False,
                                     monitor=monitor)
        self.assertEqual(result, "isolation_unverified_console_required")
        close.assert_called_once_with("uncertain")
        drain.assert_called_once()
        monitor.progress.assert_called_once()
        sink.accept.assert_not_called()
        self.assertTrue(owner.latched)


class FlushTests(unittest.TestCase):
    def test_final_flush_keeps_originals_even_on_success(self):
        sample = reader_sample(phase="down")
        stream = SimpleNamespace(samples=[sample], failed=True)
        reader = SimpleNamespace(stream=stream)
        for accepted in (True, False):
            owner = SimpleNamespace(latched=True, containment_returned=True,
                                    final_flush_attempted=False,
                                    result="isolation_unverified_console_required")
            sink = Mock()
            sink.failed = False
            sink.accept.return_value = accepted
            with patch.object(retention, "gate"):
                self.assertEqual(retention.final_flush(owner, reader, sink), accepted)
                self.assertFalse(retention.final_flush(owner, reader, sink))
            sink.accept.assert_called_once_with([sample])
            self.assertEqual(stream.samples, [sample])
            self.assertTrue(stream.failed)
            self.assertTrue(owner.latched)
            self.assertEqual(owner.result, "isolation_unverified_console_required")

    def test_no_flush_before_latch_or_after_sink_failure(self):
        reader = SimpleNamespace(stream=SimpleNamespace(samples=[reader_sample(phase="down")]))
        sink = Mock()
        with patch.object(retention, "gate"):
            sink.failed = False
            self.assertFalse(retention.final_flush(SimpleNamespace(latched=False), reader, sink))
            sink.failed = True
            self.assertFalse(retention.final_flush(SimpleNamespace(latched=True,
                containment_returned=True, final_flush_attempted=False), reader, sink))
            sink.failed = False
            self.assertFalse(retention.final_flush(SimpleNamespace(latched=True,
                containment_returned=False, final_flush_attempted=False), reader, sink))
        sink.accept.assert_not_called()

    def test_drive_close_and_drain_before_final_flush(self):
        calls = []
        def close(reason):
            calls.append("close")
            return True
        def drain():
            calls.append("drain")
            return True
        owner = systemd.ext.Owner(close, drain, lambda: False)
        children = Mock(spec=retention.owned.OwnedChildren)
        reader = SimpleNamespace(stream=SimpleNamespace(samples=[reader_sample(phase="down")]))
        children.bind_readers.return_value = (Mock(), reader)
        sink = Mock(spec=retention.LocalSink)
        sink.boot = "a" * 32
        sink.generation = 1
        sink.failed = False
        sink.accept.side_effect = lambda samples: calls.append("flush") is None
        monitor = Mock(spec=systemd.ServiceMonitor)
        monitor.a = {"boot_id": sink.boot}
        with patch.object(retention, "gate"), \
                patch.object(retention.owned, "bind", return_value=owner):
            result = retention.drive({"boot_id": sink.boot}, None, (), children,
                                     sink, 1, lambda: ("idle", None), lambda: True, monitor=monitor)
        self.assertEqual(calls, ["close", "drain", "flush"])
        self.assertEqual(result, "isolation_unverified_console_required")
        self.assertEqual(len(reader.stream.samples), 1)

    def test_drain_remains_false(self):
        inspector = runtime.DrainInspector.__new__(runtime.DrainInspector)
        with patch.object(inspector, "inspect",
                          return_value="visible_drain_candidate_not_complete_proof"):
            self.assertFalse(inspector.verify())


if __name__ == "__main__":
    unittest.main()
