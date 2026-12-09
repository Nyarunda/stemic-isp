"""Offline-only 3A fault/reboot/teardown orchestration model.

This module consumes synthetic evidence from tests. It does not launch
a process, read a host file, send traffic, reboot, unmount, or make an
OS change. No adapter for real execution is provided or authorized.
"""
from dataclasses import dataclass, replace
from enum import Enum

EXECUTION_READY = False
PEERS = frozenset(("left", "right"))
FAULTS = frozenset((
    "observer_exit", "observer_stall", "enforcer_exit", "enforcer_stall",
    "reader_exit", "reader_stall", "stale_readback", "policy_mismatch",
    "unexpected_interface", "peer_identity_mismatch", "unknown_write",
    "partial_readback", "supervisor_exit", "supervisor_stall",
    "worker_descendant_stall", "first_peer_close_error", "latch_failure",
    "operator_stop",
))
# Role labels describe required independent acquisition by a future
# reviewed adapter. They are NOT authenticated provenance in this model.
SOURCES = {
    "baseline": "independent_reader",
    "watching": "external_lifecycle_owner",
    "fixture_ready": "independent_fixture_reader",
    "controls": "independent_control_witness",
    "fault": "fault_witness",
    "close_attempt": "close_only_owner",
    "peer_down": "independent_peer_reader",
    "peer_uncertain": "independent_peer_reader",
    "carrier_lost": "independent_resource_reader",
    "drain": "independent_process_reader",
    "revoke": "approval_custodian",
    "release_pins": "teardown_owner",
    "absent": "independent_teardown_reader",
    "post_controls": "independent_control_witness",
    "boot_changed": "external_boot_witness",
    "boot_closed": "independent_boot_reader",
    "old_approval_refused": "approval_custodian",
    "uncertain": "external_lifecycle_owner",
}


class Phase(Enum):
    DOWN = "down"
    READY = "ready_for_fixture_linkup_review"
    FAULT = "fault_latched"
    CONTAINED = "contained_candidate"
    DRAINED = "drained_candidate"
    REVOKED = "approval_revoked_candidate"
    RELEASED = "pins_released_candidate"
    ABSENT = "fixture_absent_candidate"
    FINISHED = "teardown_evidence_candidate"
    REBOOT = "rebooted_no_authority"
    REBOOT_CHECKED = "reboot_evidence_candidate"
    BLOCKED = "unverified_console_required"


@dataclass(frozen=True)
class Event:
    sequence: int
    boot: int
    at: int
    kind: str
    source: str
    detail: str = ""
    facts: frozenset = frozenset()


@dataclass(frozen=True)
class State:
    boot: int
    phase: Phase = Phase.DOWN
    seq: int = 0
    at: int = 0
    baseline: bool = False
    watching: bool = False
    fixture_ready: bool = False
    controls: bool = False
    fault: str = ""
    attempted: frozenset = frozenset()
    down: frozenset = frozenset()
    carrier_lost: frozenset = frozenset()
    uncertain_peers: frozenset = frozenset()
    boot_closed: bool = False
    old_approval_refused: bool = False
    reboot_post_controls: bool = False
    # No permission/grant field exists. READY is a review checkpoint,
    # not an instruction to raise links or a lease to use later.


def exact_facts(event, required):
    return event.facts == frozenset(required)


def blocked(state):
    return replace(state, phase=Phase.BLOCKED)


def new(boot):
    if type(boot) is not int or boot <= 0:
        raise ValueError("invalid synthetic boot identity")
    return State(boot=boot)


def apply(state, event):
    """Pure, conservative event reducer; exact sequence and boot binding.

    The adapter must independently collect every claim. A forged Event
    does not prove anything. BLOCKED is absorbing; no retry/recovery.
    """
    if state.phase is Phase.BLOCKED:
        return state
    if (not isinstance(event, Event) or type(event.sequence) is not int
            or event.sequence != state.seq + 1
            or type(event.boot) is not int or event.boot <= 0
            or type(event.at) is not int or event.at < 0
            or not isinstance(event.kind, str) or event.kind not in SOURCES
            or event.source != SOURCES[event.kind]
            or type(event.detail) is not str
            or not isinstance(event.facts, frozenset)):
        return blocked(state)
    if event.kind == "boot_changed":
        # New monotonic epoch: never compare timestamps across boots.
        # Prior authority and all samples are discarded, not inherited.
        if (event.boot == state.boot or state.phase not in {
                Phase.READY, Phase.FAULT, Phase.CONTAINED, Phase.DRAINED,
                Phase.REVOKED, Phase.RELEASED, Phase.ABSENT, Phase.FINISHED,
                Phase.DOWN}
                or event.detail or not exact_facts(event, ("external_boot_change",))):
            return blocked(state)
        return State(boot=event.boot, phase=Phase.REBOOT,
                     seq=event.sequence, at=event.at)
    if event.boot != state.boot or event.at < state.at:
        return blocked(state)
    s = replace(state, seq=event.sequence, at=event.at)
    k = event.kind
    if k == "uncertain":
        return blocked(s)

    if s.phase is Phase.DOWN:
        if k == "baseline" and not s.baseline and not event.detail and exact_facts(
                event, ("all_links_down", "exact_drop_policy", "pinned_topology",
                        "fresh_independent_readback")):
            s = replace(s, baseline=True)
        elif k == "watching" and not s.watching and not event.detail and exact_facts(
                event, ("supervisor_alive", "external_owner_alive",
                        "all_roles_tracked", "reader_stream_live", "no_latch")):
            s = replace(s, watching=True)
        elif k == "fixture_ready" and not s.fixture_ready and not event.detail and exact_facts(
                event, ("static_neighbors", "dad_off", "isolated_routes",
                        "no_management_path", "all_links_down", "role_privileges_verified")):
            s = replace(s, fixture_ready=True)
        elif k == "controls" and not s.controls and not event.detail and exact_facts(
                event, ("unrelated_delivery", "management_usable")):
            s = replace(s, controls=True)
        elif k == "fault" and event.detail in FAULTS and exact_facts(
                event, ("fault_independently_observed",)):
            return replace(s, phase=Phase.FAULT, fault=event.detail)
        else:
            return blocked(s)
        if s.baseline and s.watching and s.fixture_ready and s.controls:
            s = replace(s, phase=Phase.READY)
        return s

    if s.phase is Phase.READY:
        if k == "fault" and event.detail in FAULTS and exact_facts(
                event, ("fault_independently_observed",)):
            return replace(s, phase=Phase.FAULT, fault=event.detail)
        return blocked(s)

    if s.phase is Phase.FAULT:
        if k == "close_attempt" and event.detail in PEERS and event.detail not in s.attempted and exact_facts(
                event, ("fixed_peer_attempted", "no_reopen")):
            return replace(s, attempted=s.attempted | {event.detail})
        if k == "peer_uncertain" and event.detail in s.attempted and event.detail not in (s.down | s.uncertain_peers) and exact_facts(
                event, ("close_or_readback_uncertain",)):
            s = replace(s, uncertain_peers=s.uncertain_peers | {event.detail})
        elif k == "peer_down" and event.detail in s.attempted and event.detail not in (s.down | s.uncertain_peers) and exact_facts(
                event, ("pinned_peer_identity", "administratively_down",
                        "close_outcome_known", "independent_readback")):
            s = replace(s, down=s.down | {event.detail})
        elif k == "carrier_lost" and event.detail in s.down and event.detail not in s.carrier_lost and exact_facts(
                event, ("resource_identity", "carrier_down", "independent_readback")):
            s = replace(s, carrier_lost=s.carrier_lost | {event.detail})
        else:
            return blocked(s)
        if s.attempted == PEERS and (s.down | s.uncertain_peers) == PEERS and s.uncertain_peers:
            return blocked(s)
        if s.attempted == s.down == s.carrier_lost == PEERS:
            return replace(s, phase=Phase.CONTAINED)
        return s

    # Teardown is close -> whole-tree drain -> revoke -> release pins ->
    # independent absence -> positive controls. No phase can be skipped.
    if s.phase is Phase.CONTAINED and k == "drain" and not event.detail and exact_facts(
            event, ("fixture_cgroup_empty", "direct_children_reaped",
                    "descendants_absent", "no_outstanding_operations",
                    "external_owner_still_alive")):
        return replace(s, phase=Phase.DRAINED)
    if s.phase is Phase.DRAINED and k == "revoke" and not event.detail and exact_facts(
            event, ("bootstrap_revoked", "active_approval_revoked",
                    "no_restart_authority", "local_evidence_preserved")):
        return replace(s, phase=Phase.REVOKED)
    if s.phase is Phase.REVOKED and k == "release_pins" and not event.detail and exact_facts(
            event, ("only_verified_fixture_targets", "fixture_links_removed",
                    "owned_pins_unmounted", "owned_descriptors_closed")):
        return replace(s, phase=Phase.RELEASED)
    if s.phase is Phase.RELEASED and k == "absent" and not event.detail and exact_facts(
            event, ("fixture_namespaces_absent", "fixture_mounts_absent",
                    "fixture_cgroup_absent", "fixture_links_absent",
                    "fixture_handles_absent", "active_approval_absent")):
        return replace(s, phase=Phase.ABSENT)
    if s.phase is Phase.ABSENT and k == "post_controls" and not event.detail and exact_facts(
            event, ("unrelated_delivery", "management_usable", "host_unchanged")):
        return replace(s, phase=Phase.FINISHED)

    if s.phase is Phase.REBOOT:
        if k == "boot_closed" and not s.boot_closed and not event.detail and exact_facts(
                event, ("no_autostart", "no_fixture_links_up", "no_retained_workers",
                        "no_restored_open_policy", "management_unchanged",
                        "boot_order_independently_observed")):
            s = replace(s, boot_closed=True)
        elif k == "old_approval_refused" and not s.old_approval_refused and not event.detail and exact_facts(
                event, ("old_boot_authority_refused", "fresh_owner_approval_required")):
            s = replace(s, old_approval_refused=True)
        elif k == "post_controls" and not s.reboot_post_controls and not event.detail and exact_facts(
                event, ("unrelated_delivery", "management_usable", "host_unchanged")):
            s = replace(s, reboot_post_controls=True)
        else:
            return blocked(s)
        if s.boot_closed and s.old_approval_refused and s.reboot_post_controls:
            return replace(s, phase=Phase.REBOOT_CHECKED)
        return s
    return blocked(s)


def run_synthetic(boot, events):
    """Bounded offline model only; no runtime dispatch."""
    state = new(boot)
    for index, event in enumerate(events):
        if index >= 128:
            return blocked(state)
        state = apply(state, event)
        if state.phase is Phase.BLOCKED:
            break
    return state


def run():
    # Deliberately no runtime adapter, even if the constant is altered.
    raise RuntimeError("preparation_only_execution_blocked")


if __name__ == "__main__":
    run()
