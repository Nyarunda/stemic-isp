"""PR 5A: bounded external owner loop and conservative drain inspection.

Preparation only. No standalone process creation, link-up, reboot, unit
installation or teardown. All OS-facing entrypoints require hard gates.
"""
import hashlib
import os
from pathlib import Path
import re
import select
import stat
import time

import closed_only_3a as lab
import contain_3a as contain
import external_containment_3a as ext
import fixture_network_3a as network
import provision_3a as provision
import readback_stream_3a as stream
import trace_writer_3a as writer_model
import tracee_lifecycle_3a as lifecycle_model
import watchdog_3a as watchdog_model
import confinement_plan_3a as plan_model
import phase_handoff_3a as handoff_model

EXECUTION_READY = False
BASE = {"event", "monotonic_ns", "owner_self_review"}
HEARTBEAT = "supervisor_heartbeat_not_proof"
TERMINAL = {
    "peer_links_down_readback_not_traffic_proof",
    "isolation_unverified_console_required",
    "direct_workers_reaped_not_descendant_drain_proof",
    "worker_drain_unverified_console_required",
    "containment_required",
}
MAX_FRAME = contain.MAX_EVENT_BYTES
MAX_BATCH = contain.MAX_EVENTS_PER_READ
MAX_TASKS = 4096
MAX_FDS = 65536
SCAN_NS = 3_000_000_000


def require(condition, reason):
    lab.require(condition, reason)


def gate():
    require(EXECUTION_READY, "preparation_only_execution_blocked")
    ext.gate()


class SupervisorFrames:
    """Classify the actual supervisor protocol, not just heartbeats.

    Terminal diagnostics are valid messages but always demand containment.
    They never advance heartbeat freshness or assert verified drain.
    """
    def __init__(self, started_ns):
        self.heartbeat = ext.SupervisorHeartbeat(started_ns)
        self.last = started_ns
        self.pending = b""
        self.failed = False
        self.terminal = False
        self.diagnostics = []

    def feed(self, data, now_ns):
        if self.failed:
            return "containment_required"
        try:
            require(isinstance(data, bytes) and 0 < len(data) <= MAX_FRAME
                    and lab.integer(now_ns), "invalid_supervisor_chunk")
            lines = (self.pending + data).split(b"\n")
            self.pending = lines.pop()
            require(len(self.pending) <= MAX_FRAME and len(lines) <= MAX_BATCH,
                    "supervisor_frame_overflow")
            for raw in lines:
                require(0 < len(raw) <= MAX_FRAME, "supervisor_frame_overflow")
                event = lab.parse_json(raw)
                require(isinstance(event, dict) and event.get("owner_self_review") is True
                        and lab.integer(event.get("monotonic_ns"))
                        and self.last < event["monotonic_ns"] <= now_ns
                        and now_ns - event["monotonic_ns"] < ext.SUPERVISOR_TIMEOUT_NS,
                        "invalid_supervisor_event_clock")
                kind = event.get("event")
                if kind == HEARTBEAT:
                    require(not self.terminal and set(event) == BASE
                            and now_ns - self.heartbeat.last < ext.SUPERVISOR_TIMEOUT_NS
                            and self.heartbeat.accept(raw, now_ns),
                            "heartbeat_after_fault_or_invalid")
                elif kind in TERMINAL:
                    if kind in ("peer_links_down_readback_not_traffic_proof",
                                "isolation_unverified_console_required"):
                        require(set(event) == BASE | {"latch_recorded", "peers_verified"}
                                and type(event["latch_recorded"]) is bool
                                and lab.integer(event["peers_verified"])
                                and event["peers_verified"] <= 2
                                and (event["peers_verified"] == 2) ==
                                (kind == "peer_links_down_readback_not_traffic_proof"),
                                "invalid_peer_diagnostic")
                    elif kind == "containment_required":
                        require(set(event) == BASE | {"reason"}
                                and isinstance(event["reason"], str)
                                and re.fullmatch(r"[a-z0-9_]{1,96}", event["reason"]),
                                "invalid_fault_diagnostic")
                    else:
                        require(set(event) == BASE, "invalid_drain_diagnostic")
                    require(len(self.diagnostics) < 8, "too_many_terminal_diagnostics")
                    self.terminal = True
                    # Retain bounded redacted event names, no arbitrary payload.
                    self.diagnostics.append(kind)
                else:
                    raise lab.Blocked("unexpected_supervisor_event")
                self.last = event["monotonic_ns"]
            return "containment_required" if self.terminal else "observing_not_permission"
        except Exception:
            self.failed = True
            self.heartbeat.failed = True
            return "containment_required"


class SupervisorPipe:
    """Nonblocking bounded reader for an externally authenticated child.

    Caller must retain the original pidfd and sole-writer pipe from
    trusted creation; this class cannot establish their provenance.
    """
    def __init__(self, pipe_fd, pidfd, started_ns):
        gate()
        require(all(lab.integer(fd) and fd > 2 for fd in (pipe_fd, pidfd))
                and pipe_fd != pidfd, "invalid_supervisor_descriptors")
        info = os.fstat(pipe_fd)
        require(stat.S_ISFIFO(info.st_mode) and not os.get_blocking(pipe_fd),
                "supervisor_pipe_not_nonblocking")
        self.pipe_fd, self.pidfd = pipe_fd, pidfd
        self.identity = lab.identity(info)
        self.frames = SupervisorFrames(started_ns)
        self.poller = select.poll()
        self.poller.register(pipe_fd, select.POLLIN | select.POLLHUP | select.POLLERR)
        self.poller.register(pidfd, select.POLLIN)

    def poll_once(self):
        gate()
        try:
            require(lab.identity(os.fstat(self.pipe_fd)) == self.identity,
                    "supervisor_pipe_changed")
            for fd, flags in self.poller.poll(0):
                if fd == self.pidfd:
                    return "supervisor_exit"
                if fd != self.pipe_fd or flags & (
                        select.POLLHUP | select.POLLERR | select.POLLNVAL):
                    return "containment_required"
                if flags & select.POLLIN:
                    chunk = os.read(fd, MAX_FRAME)
                    if not chunk or self.frames.feed(chunk, time.monotonic_ns()) == "containment_required":
                        return "containment_required"
            return "observing_not_permission"
        except Exception:
            return "containment_required"


def owner_step(owner, supervisor, reader, boot, generation, witness_status,
               witness_deadline_ns=None):
    """Feed supervisor stdout before evaluating the heartbeat deadline."""
    gate()
    require(isinstance(owner, ext.Owner), "invalid_owner")
    if owner.latched:
        return owner.result
    try:
        require(isinstance(supervisor, SupervisorPipe)
                and isinstance(reader, stream.BoundReader), "invalid_owner_bindings")
        status = supervisor.poll_once()
        if status == "supervisor_exit":
            return owner.contain("supervisor_exit")
        if status != "observing_not_permission":
            return owner.contain("uncertain")
        return ext.poll_step(owner, supervisor.pidfd, supervisor.frames.heartbeat,
                             reader, boot, generation, witness_status, witness_deadline_ns)
    except Exception:
        return owner.contain("uncertain")


def owner_loop(owner, supervisor, reader, boot, generation, witness_state, stopping):
    """Candidate fixed poll loop; no launch, restart or admission authority.

    witness_state and stopping are local owner adapters, not RPC input.
    The final lifecycle must prove they are bounded and authentic.
    """
    gate()
    require(isinstance(owner, ext.Owner), "invalid_owner")
    try:
        while not owner.latched:
            if stopping():
                return owner.contain("owner_stop")
            status, deadline = witness_state()
            owner_step(owner, supervisor, reader, boot, generation, status, deadline)
            if not owner.latched:
                time.sleep(contain.POLL_MS / 1000)
        return owner.result
    except Exception:
        return owner.contain("uncertain")


def fixture_identities(a):
    """All five network pins and the child user namespace, not host."""
    entries = network.validate_manifest(a)
    ids = {tuple(e["namespace"]) for e in entries.values()}
    require(len(ids) == 5 and provision.exact_id(a["resource_user_ns"])
            and a["resource_user_ns"] != a["host_user_ns"]
            and tuple(a["host_net_ns"]) not in ids, "invalid_drain_namespace_set")
    ids.add(tuple(a["resource_user_ns"]))
    require(len(ids) == 6, "overlapping_drain_identities")
    return frozenset(ids)


def assess_inventory(rows, identities, allowed):
    """Inspect synthetic or actual task rows; only exact retained owner FDs.

    Namespace membership is never allowed, including for the owner.
    No PID or path is used as a signal or mutation target.
    """
    seen = set()
    retained = set()
    for task, namespaces, handles in rows:
        require(task not in seen, "duplicate_task_inventory")
        seen.add(task)
        require(not identities.intersection(namespaces), "fixture_task_remaining")
        for fd, identity in handles:
            if identity in identities:
                binding = (task, fd, identity)
                require(binding in allowed and binding not in retained, "unexpected_fixture_handle")
                retained.add(binding)
    require(retained == allowed, "retained_handle_missing")
    return True


def scan_tasks(identities):
    """Read-only host procfs candidate; bounded, fail on ambiguous access.

    Scans each visible thread's user/net membership and namespace FDs.
    A procfs race, denied access or scan limit is inconclusive. This is
    not a complete inventory of kernel-held namespace references.
    """
    gate()
    require(os.getresuid() == (0, 0, 0), "root_owner_required")
    for kind in ("pid", "user", "net"):
        require(lab.identity(os.stat("/proc/self/ns/" + kind))
                == lab.identity(os.stat("/proc/1/ns/" + kind)), "wrong_drain_host_context")
    deadline = time.monotonic_ns() + SCAN_NS
    rows = []
    count = 0

    def budget():
        require(time.monotonic_ns() < deadline, "drain_scan_timeout")

    for process in sorted(n for n in os.listdir("/proc") if n.isdecimal()):
        budget()
        for tid in sorted(n for n in os.listdir("/proc/" + process + "/task")
                          if n.isdecimal()):
            budget()
            require(len(rows) < MAX_TASKS, "drain_task_limit")
            base = Path("/proc") / process / "task" / tid
            namespaces = frozenset(tuple(lab.identity(os.stat(base / "ns" / kind)))
                                   for kind in ("net", "user"))
            handles = []
            # Keep the directory iterator alive while inspecting its
            # entries, including the scanner's own directory descriptor.
            with os.scandir(base / "fd") as descriptors:
                for entry in descriptors:
                    budget()
                    count += 1
                    fd = entry.name
                    require(count <= MAX_FDS and fd.isdecimal(), "drain_descriptor_limit")
                    identity = tuple(lab.identity(os.stat(base / "fd" / fd)))
                    if identity in identities:
                        handles.append((int(fd), identity))
            rows.append(((int(process), int(tid)), namespaces, tuple(handles)))
    return rows


class DrainInspector:
    """Real read-only checks, deliberately not sufficient for final drain.

    External owner must seal admissions and supply its exact tracked
    operation and reaping state. Unknown handles, task membership,
    nonempty group or uncertainty fail. Kernel-retained socket/mount
    references and complete process provenance are additional blockers.
    """
    def __init__(self, a, group, allowed, operation_state):
        gate()
        require(isinstance(group, ext.FixedGroup), "invalid_drain_group")
        self.identities = fixture_identities(a)
        self.group = group
        self.allowed = frozenset(allowed)
        self.operation_state = operation_state
        # Only the single-threaded external owner can retain exact pins.
        owner = os.getpid()
        require(all(task == (owner, owner) and lab.integer(fd) and fd > 2
                    and identity in self.identities
                    and tuple(lab.identity(os.fstat(fd))) == identity
                    for task, fd, identity in self.allowed), "invalid_retained_handle")

    def inspect(self):
        gate()
        try:
            for _ in range(2):
                require(self.operation_state() == ("sealed", 0, 0),
                        "operations_or_unreaped_children_remaining")
                require(not self.group.is_populated(), "fixture_group_populated")
                assess_inventory(scan_tasks(self.identities), self.identities, self.allowed)
                require(not self.group.is_populated(), "fixture_group_repopulated")
            require(self.operation_state() == ("sealed", 0, 0),
                    "operation_state_changed")
            return "visible_drain_candidate_not_complete_proof"
        except Exception:
            return "drain_unverified_console_required"

    def verify(self):
        self.inspect()
        # No full proof until independently verified kernel reference,
        # reaping and exclusive ownership adapters are integrated.
        # Never promote visible /proc absence to verified whole-tree drain.
        return False


def require_trace_contracts():
    """Additional unconditional admission barriers; no model can waive them."""
    # Lazy import: owned_witness reaches this module through owned_process.
    import confined_trace_3a as trace

    trace.require_phase_handoff()
    trace.require_kernel_confinement()
    trace.require_exclusive_writer()
    handoff_model.require_phase_handoff()


def review_trace_contracts(*, writer, descriptors, lifecycle, transitions,
                           watchdog, plan, handoff, frames):
    """Owner-side contract composition, reachable only behind all refusals.

    Inputs are offline model instances and injected observations, never
    authenticated kernel evidence. Tests may substitute the gates solely
    to exercise this otherwise unreachable composition. No OS action is
    implemented here, and even a clean result cannot authorize start.
    """
    require_trace_contracts()
    gate()
    require(type(writer) is writer_model.TraceWriter
            and type(lifecycle) is lifecycle_model.TraceeLifecycle
            and type(watchdog) is watchdog_model.Watchdog
            and type(plan) is plan_model.Plan
            and type(handoff) is handoff_model.HandoffLedger,
            "invalid_owner_contract_types")
    require(plan.writer == writer, "owner_contract_writer_mismatch")
    require(writer.audit(descriptors) == (), "owner_writer_audit_failed")
    require(plan_model.validate_plan(plan) == (), "owner_confinement_plan_failed")
    # This is a bounded offline transcript, not a runtime process adapter.
    require(type(transitions) is tuple and len(transitions) <= 6
            and type(frames) is tuple and len(frames) == len(handoff_model.PHASES),
            "invalid_owner_contract_transcript")
    require(lifecycle.state is lifecycle_model.State.SPAWNED
            and handoff.sequence == 0 and not handoff.failed,
            "owner_contract_already_used")
    for target, observed in transitions:
        lifecycle.transition(target, observed=observed)
    require(lifecycle.state is lifecycle_model.State.RUNNING,
            "owner_tracee_not_running_candidate")
    require(watchdog.tick() == "ok", "owner_watchdog_not_pending")
    for frame, tag in frames:
        require(handoff.accept(frame, tag) == "offline_handoff_candidate_not_permission",
                "owner_handoff_failed")
    require(handoff.sequence == len(handoff_model.PHASES) and not handoff.failed,
            "owner_handoff_incomplete")
    return "offline_owner_contracts_not_permission"


def start_trace_owner(contracts):
    """Future trace-owner admission path; never starts an actual process."""
    require_trace_contracts()
    gate()
    require(type(contracts) is dict, "invalid_owner_contracts")
    review_trace_contracts(**contracts)
    # Even a clean model transcript cannot create runtime authority.
    require_trace_contracts()
    raise lab.Blocked("owner_trace_runtime_not_proven")


def bind_runtime_owner(a, group, allowed, operation_state):
    """Bind the actual read-only inspector, not an arbitrary pass callback.

    Still cannot certify full drain: verify deliberately returns False
    pending kernel-reference and operation provenance integration.
    """
    gate()
    require_trace_contracts()
    contain.context(a)
    path = Path(__file__)
    info = path.lstat()
    require(path.resolve() == ext.launcher.INSTALL / "runtime_owner_3a.py"
            and lab.root_owned(info, stat.S_ISREG) and info.st_nlink == 1
            and hashlib.sha256(path.read_bytes()).hexdigest() == a["runtime_owner_sha256"],
            "runtime_owner_digest_mismatch")
    inspector = DrainInspector(a, group, allowed, operation_state)
    return ext.bind_owner(a, group, inspector.verify)


def run():
    gate()
    require_trace_contracts()
    raise lab.Blocked("preparation_only_execution_blocked")


if __name__ == "__main__":
    run()
