"""Offline lifecycle regressions; no process, OS, or VM operations."""
import unittest
from unittest.mock import patch

import closed_only_3a as lab
import contain_3a as contain
import fault_lifecycle_3a as m
import provision_3a as provision
from test_contain_3a import manifest


class Scenario:
    def __init__(self):
        self.state = m.new(1)

    def add(self, kind, *facts, detail="", source=None, boot=None, at=None):
        state = self.state
        event = m.Event(state.seq + 1, state.boot if boot is None else boot,
                        state.at + 1 if at is None else at,
                        kind, m.SOURCES[kind] if source is None else source,
                        detail, frozenset(facts))
        self.state = m.apply(state, event)
        return self.state.phase

    def ready(self):
        self.add("baseline", "all_links_down", "exact_drop_policy",
                 "pinned_topology", "fresh_independent_readback")
        self.add("watching", "supervisor_alive", "external_owner_alive",
                 "all_roles_tracked", "reader_stream_live", "no_latch")
        self.add("fixture_ready", "static_neighbors", "dad_off", "isolated_routes",
                 "no_management_path", "all_links_down", "role_privileges_verified")
        return self.add("controls", "unrelated_delivery", "management_usable")

    def fault(self, fault):
        return self.add("fault", "fault_independently_observed", detail=fault)

    def attempt(self, side):
        return self.add("close_attempt", "fixed_peer_attempted", "no_reopen", detail=side)

    def observe(self, side):
        self.add("peer_down", "pinned_peer_identity", "administratively_down",
                 "close_outcome_known", "independent_readback", detail=side)
        return self.add("carrier_lost", "resource_identity", "carrier_down",
                        "independent_readback", detail=side)

    def contained(self):
        self.ready()
        self.fault("supervisor_exit")
        for side in ("left", "right"):
            self.attempt(side)
            self.observe(side)
        return self.state.phase

    def drain(self):
        return self.add("drain", "fixture_cgroup_empty", "direct_children_reaped",
                        "descendants_absent", "no_outstanding_operations",
                        "external_owner_still_alive")

    def revoke(self):
        return self.add("revoke", "bootstrap_revoked", "active_approval_revoked",
                        "no_restart_authority", "local_evidence_preserved")

    def release(self):
        return self.add("release_pins", "only_verified_fixture_targets",
                        "fixture_links_removed", "owned_pins_unmounted",
                        "owned_descriptors_closed")

    def absent(self):
        return self.add("absent", "fixture_namespaces_absent", "fixture_mounts_absent",
                        "fixture_cgroup_absent", "fixture_links_absent",
                        "fixture_handles_absent", "active_approval_absent")

    def post_controls(self):
        return self.add("post_controls", "unrelated_delivery",
                        "management_usable", "host_unchanged")


class LifecycleTests(unittest.TestCase):
    def test_every_fault_requires_both_attempts_and_independent_readback(self):
        for fault in m.FAULTS:
            with self.subTest(fault=fault):
                s = Scenario()
                self.assertEqual(s.ready(), m.Phase.READY)
                self.assertEqual(s.fault(fault), m.Phase.FAULT)
                s.attempt("left")
                self.assertEqual(s.observe("left"), m.Phase.FAULT)
                s.attempt("right")
                self.assertEqual(s.observe("right"), m.Phase.CONTAINED)

    def test_first_peer_uncertain_still_records_second_attempt_never_passes(self):
        s = Scenario()
        s.ready()
        s.fault("first_peer_close_error")
        s.attempt("left")
        self.assertEqual(s.add("peer_uncertain", "close_or_readback_uncertain",
                               detail="left"), m.Phase.FAULT)
        s.attempt("right")
        self.assertEqual(s.add("peer_down", "pinned_peer_identity",
                               "administratively_down", "close_outcome_known",
                               "independent_readback", detail="right"), m.Phase.BLOCKED)
        self.assertEqual(s.state.attempted, m.PEERS)
        self.assertEqual(s.state.uncertain_peers, {"left"})

    def test_no_ready_checkpoint_without_independent_policy(self):
        s = Scenario()
        self.assertEqual(s.add("baseline", "all_links_down", "exact_drop_policy",
                               "pinned_topology"), m.Phase.BLOCKED)
        s = Scenario()
        self.assertEqual(s.add("baseline", "all_links_down", "exact_drop_policy",
                               "pinned_topology", "fresh_independent_readback",
                               source="enforcer"), m.Phase.BLOCKED)

    def test_supervisor_cannot_report_its_own_external_death(self):
        s = Scenario()
        s.ready()
        self.assertEqual(s.add("fault", "fault_independently_observed",
                               detail="supervisor_exit", source="supervisor"),
                         m.Phase.BLOCKED)

    def test_full_teardown_requires_whole_tree_and_absence(self):
        s = Scenario()
        self.assertEqual(s.contained(), m.Phase.CONTAINED)
        self.assertEqual(s.drain(), m.Phase.DRAINED)
        self.assertEqual(s.revoke(), m.Phase.REVOKED)
        self.assertEqual(s.release(), m.Phase.RELEASED)
        self.assertEqual(s.absent(), m.Phase.ABSENT)
        self.assertEqual(s.post_controls(), m.Phase.FINISHED)

    def test_direct_children_only_is_not_drain(self):
        s = Scenario()
        s.contained()
        self.assertEqual(s.add("drain", "direct_children_reaped"), m.Phase.BLOCKED)
        self.assertEqual(s.release(), m.Phase.BLOCKED)

    def test_teardown_order_and_missing_evidence_block(self):
        s = Scenario()
        s.contained()
        self.assertEqual(s.release(), m.Phase.BLOCKED)
        s = Scenario()
        s.contained()
        s.drain()
        s.revoke()
        s.release()
        self.assertEqual(s.add("absent", "fixture_links_absent"), m.Phase.BLOCKED)
        s = Scenario()
        s.contained()
        s.drain()
        s.revoke()
        s.release()
        s.absent()
        self.assertEqual(s.add("post_controls", "management_usable"), m.Phase.BLOCKED)

    def test_reboot_discards_readiness_and_requires_fresh_authority(self):
        s = Scenario()
        s.ready()
        self.assertEqual(s.add("boot_changed", "external_boot_change",
                               boot=2, at=0), m.Phase.REBOOT)
        self.assertFalse(s.state.baseline or s.state.watching or s.state.fixture_ready)
        s.add("boot_closed", "no_autostart", "no_fixture_links_up",
              "no_retained_workers", "no_restored_open_policy",
              "management_unchanged", "boot_order_independently_observed")
        s.post_controls()
        self.assertEqual(s.state.phase, m.Phase.REBOOT)
        self.assertEqual(s.add("old_approval_refused", "old_boot_authority_refused",
                               "fresh_owner_approval_required"), m.Phase.REBOOT_CHECKED)
        self.assertEqual(s.ready(), m.Phase.BLOCKED)

    def test_reboot_with_same_identity_or_old_boot_events_refused(self):
        s = Scenario()
        s.ready()
        self.assertEqual(s.add("boot_changed", "external_boot_change", boot=1),
                         m.Phase.BLOCKED)
        s = Scenario()
        s.ready()
        s.add("boot_changed", "external_boot_change", boot=2, at=0)
        self.assertEqual(s.add("old_approval_refused", "old_boot_authority_refused",
                               "fresh_owner_approval_required", boot=1), m.Phase.BLOCKED)

    def test_replay_clock_rollback_and_latched_uncertainty(self):
        s = Scenario()
        s.ready()
        old = m.Event(s.state.seq, 1, s.state.at, "fault", m.SOURCES["fault"],
                      "observer_exit", frozenset({"fault_independently_observed"}))
        self.assertEqual(m.apply(s.state, old).phase, m.Phase.BLOCKED)
        self.assertEqual(s.add("fault", "fault_independently_observed",
                               detail="observer_exit", at=0), m.Phase.BLOCKED)
        self.assertEqual(s.ready(), m.Phase.BLOCKED)

    def test_surprise_peer_and_latch_errors_do_not_skip_other_peer(self):
        a = manifest()
        pins = [(spec, i) for i, spec in enumerate(contain.peer_specs(a))]
        with patch.object(contain, "record_latch", side_effect=RuntimeError), \
                patch.object(provision, "query_peer_nsid", side_effect=[0, 0]), \
                patch.object(contain, "child_operation",
                             side_effect=[RuntimeError, True, True, True]) as op, \
                patch.object(lab, "emit") as emit:
            self.assertFalse(contain.close_all(a, pins, "test"))
        self.assertEqual(op.call_count, 4)
        self.assertEqual([x.args[-1] for x in op.call_args_list], [True, False, True, False])
        self.assertEqual(emit.call_args.kwargs["peers_verified"], 1)

    def test_unexpected_peer_query_error_still_attempts_other_peer(self):
        a = manifest()
        pins = [(spec, i) for i, spec in enumerate(contain.peer_specs(a))]
        with patch.object(contain, "record_latch"), \
                patch.object(provision, "query_peer_nsid", side_effect=[AssertionError, 0]), \
                patch.object(contain, "child_operation", side_effect=[True, True]) as op, \
                patch.object(lab, "emit"):
            self.assertFalse(contain.close_all(a, pins, "test"))
        self.assertEqual(op.call_count, 2)
        self.assertTrue(all(x.args[1]["name"] == "sl3a_rp" for x in op.call_args_list))

    def test_no_runtime_dispatch_even_if_interlock_changed(self):
        self.assertFalse(m.EXECUTION_READY)
        with self.assertRaisesRegex(RuntimeError, "preparation_only_execution_blocked"):
            m.run()
        with patch.object(m, "EXECUTION_READY", True), \
                self.assertRaisesRegex(RuntimeError, "preparation_only_execution_blocked"):
            m.run()


if __name__ == "__main__":
    unittest.main()
