"""Offline ownership, operation, retention and unit contract regressions."""
import hashlib
import json
import unittest
from types import SimpleNamespace
from unittest.mock import Mock, patch

import closed_only_3a as lab
import evidence_retention_3a as retention
import launcher_3a as launcher
import owned_process_3a as owned
import provision_3a as provision
import runtime_owner_3a as runtime
import review_digests_3a as digests
from test_provision_3a import bootstrap, sample
from test_witness_3a import sample as reader_sample


class AccountingTests(unittest.TestCase):
    def test_admission_once_and_absorbing_seal(self):
        a = owned.Accounting()
        a.claim_role("supervisor")
        token = a.begin("supervisor_start")
        self.assertEqual(a.state(), ("open", 1, 0))
        a.finish(token, True)
        with self.assertRaises(lab.Blocked):
            a.claim_role("supervisor")
        a.seal()
        with self.assertRaises(lab.Blocked):
            a.claim_role("reader")
        with self.assertRaises(lab.Blocked):
            a.begin("reader_start")
        token = a.begin("close_peers")
        a.finish(token, True)
        self.assertEqual(a.state(), ("sealed", 0, 0))

    def test_uncertain_operation_remains_outstanding(self):
        a = owned.Accounting()
        token = a.begin("supervisor_start")
        a.finish(token, False)
        other = a.begin("terminate_group")
        a.finish(other, True)
        self.assertEqual(a.state(), ("uncertain", 1, 0))
        with self.assertRaises(lab.Blocked):
            a.finish(token, True)
        self.assertEqual(a.state(), ("uncertain", 1, 0))
        with self.assertRaises(lab.Blocked):
            a.claim_role("reader")

    def test_exact_direct_child_reaping(self):
        children = owned.OwnedChildren.__new__(owned.OwnedChildren)
        children.accounting = owned.Accounting()
        children.accounting.children["supervisor"] = {
            "pid": 100, "pidfd": 7, "pipe": 8, "reaped": False}
        children.seal()
        with patch.object(owned, "gate"), \
                patch.object(children, "check_owner"), \
                patch.object(owned.os, "waitpid", return_value=(100, 0)) as wait, \
                patch.object(owned.os, "close") as close:
            self.assertTrue(children.reap())
            wait.assert_called_once_with(100, owned.os.WNOHANG)
            self.assertEqual([c.args[0] for c in close.call_args_list], [7, 8])
        self.assertEqual(children.accounting.state(), ("sealed", 0, 0))

    def test_parent_admission_checks_membership_before_release(self):
        children = owned.OwnedChildren.__new__(owned.OwnedChildren)
        children.accounting = owned.Accounting()
        children.approval = {}
        children.group = Mock()
        children.group.fd = 20
        events = []
        def write(fd, value):
            events.append(("write", fd, value))
            return len(value)
        with patch.object(owned, "gate"), patch.object(children, "check_owner"), \
                patch.object(owned.ext.contain, "context"), \
                patch.object(owned, "verify_unit"), \
                patch.object(owned.os, "pipe2", side_effect=[(3, 4), (5, 6)]), \
                patch.object(owned.os, "fork", return_value=100), \
                patch.object(owned.os, "pidfd_open", return_value=7), \
                patch.object(owned.os, "close"), patch.object(owned.os, "set_blocking"), \
                patch.object(owned.os, "open", return_value=8), \
                patch.object(owned.os, "write", side_effect=write), \
                patch.object(owned, "Path") as path:
            def membership():
                events.append(("membership",))
                return "0::" + owned.ext.CGROUP_RELATIVE
            path.return_value.read_text.side_effect = membership
            self.assertEqual(children.start("supervisor"), "supervisor")
            self.assertEqual(events, [("write", 8, b"100"), ("membership",),
                                      ("write", 6, b"G")])
        self.assertEqual(children.accounting.state(), ("open", 0, 1))
        self.assertEqual(children.accounting.children["supervisor"]["pidfd"], 7)

    def test_timeout_never_removes_unreaped_child(self):
        children = owned.OwnedChildren.__new__(owned.OwnedChildren)
        children.accounting = owned.Accounting()
        children.accounting.children["reader"] = {
            "pid": 101, "pidfd": 9, "pipe": 10, "reaped": False}
        children.seal()
        with patch.object(owned, "gate"), \
                patch.object(children, "check_owner"), \
                patch.object(owned.os, "waitpid", return_value=(0, 0)), \
                patch.object(owned.time, "monotonic_ns", side_effect=[0, owned.REAP_NS]), \
                patch.object(owned.os, "close") as close:
            self.assertFalse(children.reap())
            close.assert_not_called()
        self.assertEqual(children.accounting.state(), ("uncertain", 0, 1))

    def test_tracking_never_suppresses_cleanup(self):
        children = owned.OwnedChildren.__new__(owned.OwnedChildren)
        children.accounting = owned.Accounting()
        children.seal()
        operation = Mock(return_value=True)
        with patch.object(owned, "gate"), patch.object(children, "check_owner"), \
                patch.object(children.accounting, "begin", side_effect=lab.Blocked("full")):
            self.assertFalse(children.tracked("terminate_group", operation))
        operation.assert_called_once()
        self.assertTrue(children.accounting.uncertain)


class DigestAndUnitTests(unittest.TestCase):
    def test_all_module_digests_in_bootstrap_and_candidate(self):
        a = bootstrap()
        required = {"runtime_owner_sha256", "external_containment_sha256",
                    "readback_stream_sha256", "witness_sha256", "fault_lifecycle_sha256",
                    "supervisor_sha256", "owned_process_sha256",
                    "evidence_retention_sha256"}
        self.assertTrue(required <= set(provision.DIGEST_KEYS))
        self.assertEqual(len(provision.DIGEST_KEYS), len(set(provision.DIGEST_KEYS)))
        self.assertEqual(len(provision.MODULES), len(set(provision.MODULES)))
        provision.validate_bootstrap(a)
        for key in provision.DIGEST_KEYS:
            invalid = dict(a)
            del invalid[key]
            with self.assertRaises(lab.Blocked):
                provision.validate_bootstrap(invalid)
        inv, ids, identities = sample()
        links, peers = provision.peer_manifest(inv, ids, identities)
        candidate = provision.approval_candidate(a, identities, [1, 6], links, peers)
        for key in provision.DIGEST_KEYS:
            self.assertEqual(candidate[key], a[key])
        for key in ("owned_process_reviewed", "retention_reviewed",
                    "systemd_fixture_reviewed", "run_authorized"):
            self.assertIs(candidate[key], False)

    def test_review_digest_producer_covers_every_module(self):
        commit = "a" * 40
        blobs = {name: name.encode() for name in provision.MODULES}
        unit_blobs = {name: name.encode() for name, _ in launcher.UNIT_FILES}
        results = [SimpleNamespace(stdout=blobs[name]) for name in provision.MODULES]
        results.extend(SimpleNamespace(stdout=unit_blobs[name]) for name, _ in launcher.UNIT_FILES)
        with patch.object(digests.subprocess, "run", side_effect=results) as git:
            fields = digests.reviewed_fields(commit)
        self.assertEqual(fields["reviewed_commit"], commit)
        self.assertEqual(set(fields) - {"reviewed_commit"}, set(provision.DIGEST_KEYS)
                         | {key for _, key in launcher.UNIT_FILES})
        for (name, key), call in zip(launcher.INSTALL_MODULES, git.call_args_list):
            self.assertEqual(fields[key], hashlib.sha256(blobs[name]).hexdigest())
            self.assertEqual(call.args[0], ["git", "show", commit + ":scripts/lab/" + name])
        launcher.validate_install_digests(fields)
        launcher.validate_unit_digests(fields)
        for name, key in launcher.UNIT_FILES:
            self.assertEqual(fields[key], hashlib.sha256(unit_blobs[name]).hexdigest())
        with self.assertRaises(lab.Blocked):
            launcher.review_digest_fields({})
        with patch.object(digests.subprocess, "run") as git, self.assertRaises(lab.Blocked):
            digests.reviewed_fields("main")
        git.assert_not_called()

    def test_fixed_unit_properties(self):
        text = "\n".join(f"{k}={v}" for k, v in owned.UNIT_PROPERTIES.items())
        owned.check_unit_properties(text)
        for bad in (text.replace("Restart=no", "Restart=always"),
                    text.replace("Delegate=no", "Delegate=yes"),
                    text.replace("KillMode=control-group", "KillMode=process"),
                    text + "\nId=other.service",
                    text.replace("DropInPaths=", "DropInPaths=unexpected")):
            with self.assertRaises(lab.Blocked):
                owned.check_unit_properties(bad)

    def test_fixed_plans_no_arbitrary_command(self):
        self.assertEqual(owned.fixed_plan("supervisor")[-1],
                         str(launcher.INSTALL / "contain_3a.py"))
        self.assertEqual(owned.fixed_plan("reader")[-1], "evidence-down")
        with self.assertRaises(lab.Blocked):
            owned.fixed_plan("arbitrary")


class RetentionTests(unittest.TestCase):
    def test_exact_batch_sequence_and_no_extra_fields(self):
        first = reader_sample(phase="down")
        second = reader_sample(2, 22, 30, "down")
        raw, last = retention.encode_batch([first, second], None, "down")
        self.assertEqual(json.loads(raw), [first, second])
        self.assertEqual(last["sequence"], 2)
        for invalid in ([second], [first, first], [dict(first, unexpected="x")]):
            with self.assertRaises(lab.Blocked):
                retention.encode_batch(invalid, None, "down")

    def test_ack_only_after_file_and_directory_sync(self):
        sink = retention.LocalSink.__new__(retention.LocalSink)
        sink.fd = 7
        sink.identity = [1, 2]
        sink.boot = "synthetic"
        sink.generation = 1
        sink.previous = None
        sink.total = 0
        sink.failed = False
        info = SimpleNamespace(st_dev=1, st_ino=2, st_uid=0, st_mode=0o40700)
        out = Mock()
        out.__enter__ = Mock(return_value=out)
        out.__exit__ = Mock(return_value=False)
        out.write.side_effect = len
        out.fileno.return_value = 8
        for fail in (False, True):
            sink.previous = None
            sink.total = 0
            sink.failed = False
            with patch.object(retention, "gate"), \
                    patch.object(retention.os, "fstat", return_value=info), \
                    patch.object(retention, "Path") as path, \
                    patch.object(retention.os, "open", return_value=8), \
                    patch.object(retention.os, "fdopen", return_value=out), \
                    patch.object(retention.os, "fsync",
                                 side_effect=[None, OSError()] if fail else [None, None]) as sync:
                path.return_value.read_text.return_value = "synthetic"
                self.assertEqual(sink.accept([reader_sample(phase="down")]), not fail)
                self.assertEqual([c.args[0] for c in sync.call_args_list], [8, 7])
                self.assertEqual(sink.total, 0 if fail else 1)
                self.assertEqual(sink.failed, fail)

    def test_failed_retention_keeps_stream_samples_and_latches(self):
        from readback_stream_3a import Stream
        reader = Stream("down", 1, 1, 0)
        first = reader_sample(phase="down")
        reader.feed(json.dumps(first).encode() + b"\n", 21, 1, 1)
        self.assertEqual(len(reader.samples), 1)
        with self.assertRaises(lab.Blocked):
            reader.retain_samples(lambda batch: False)
        self.assertTrue(reader.failed)
        self.assertEqual(reader.samples, [first])

    def test_hard_gates_before_os_calls(self):
        with patch.object(owned.os, "fork") as fork, \
                patch.object(owned.subprocess, "run") as command, \
                patch.object(retention.os, "open") as opened:
            for fn, args in ((owned.run, ()), (owned.OwnedChildren, ({}, None)),
                             (owned.verify_unit, ({}, None)), (retention.run, ()),
                             (retention.LocalSink, ({}, 1))):
                with self.assertRaisesRegex(lab.Blocked, "preparation_only_execution_blocked"):
                    fn(*args)
            fork.assert_not_called()
            command.assert_not_called()
            opened.assert_not_called()

    def test_complete_drain_remains_false(self):
        inspector = runtime.DrainInspector.__new__(runtime.DrainInspector)
        with patch.object(inspector, "inspect",
                          return_value="visible_drain_candidate_not_complete_proof"):
            self.assertFalse(inspector.verify())


if __name__ == "__main__":
    unittest.main()
