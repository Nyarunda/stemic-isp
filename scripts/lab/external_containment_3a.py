"""Preparation-only independent close/drain owner.

No standalone live owner or unit installation. The later reviewed
harness must supply authentic process/pipe bindings and exclusively
own the fixture lifecycle. No recovery, restart, or link-up operation.
"""
import os
import stat
import time

import closed_only_3a as lab
import contain_3a as contain
import fixture_network_3a as network
import launcher_3a as launcher
import probe_evidence_3a as evidence
import probe_udp_3a as probe
import provision_3a as provision
import readback_stream_3a as stream
import witness_3a as witness
import ipv6_linklocal_3a as ipv6
import fault_lifecycle_3a as lifecycle

EXECUTION_READY = False
CGROUP = "/sys/fs/cgroup/system.slice/stemic-3a-fixture.service"
CGROUP_RELATIVE = "/system.slice/stemic-3a-fixture.service"
SUPERVISOR_TIMEOUT_NS = 8_000_000_000
DRAIN_NS = 10_000_000_000
DEMANDS = frozenset(("supervisor_exit", "supervisor_stall", "readback_fault",
                     "witness_fault", "owner_stop", "uncertain"))


def require(condition, reason):
    lab.require(condition, reason)


def gate():
    require(all(module.EXECUTION_READY for module in (
        lab, contain, network, launcher, evidence, probe, provision,
        stream, witness, ipv6, lifecycle)) and EXECUTION_READY,
        "preparation_only_execution_blocked")


def demand(supervisor_alive, last_heartbeat_ns, now_ns, reader_status, witness_status):
    """A waiting witness/reader is not evidence of readiness."""
    if supervisor_alive is not True:
        return "supervisor_exit"
    if (not lab.integer(now_ns) or not lab.integer(last_heartbeat_ns)
            or last_heartbeat_ns > now_ns
            or now_ns - last_heartbeat_ns >= SUPERVISOR_TIMEOUT_NS):
        return "supervisor_stall"
    if reader_status not in ("waiting_for_independent_readback",
                             "fresh_readback_not_permission"):
        return "readback_fault"
    if witness_status not in ("idle", "pending", "completed_candidate"):
        return "witness_fault"
    return None


def close_fixed_peers(a, reason):
    """Independent fixed target fallback, no reliance on supervisor PID.

    Attempt each verified target even if the other pin fails. Never act
    on a guessed target; retain any uncertainty and request console.
    """
    gate()
    require(reason in DEMANDS, "invalid_containment_demand")
    contain.context(a)
    specs = contain.peer_specs(a)
    pins = []
    acquired = True
    for spec in specs:
        fd = None
        try:
            fd = launcher.open_pin(spec["pin"], spec["namespace"])
            contain.verify_peer_pin(a, spec, fd)
            pins.append((spec, fd))
            fd = None
        except Exception:
            acquired = False
        finally:
            if fd is not None:
                try:
                    os.close(fd)
                except OSError:
                    acquired = False
    try:
        # Existing latch or uncertain acknowledgement never becomes proof.
        result = contain.close_all(a, pins, reason)
        return acquired and result is True
    finally:
        for _, fd in pins:
            try:
                os.close(fd)
            except OSError:
                pass


def populated(text):
    """Exact cgroup v2 populated field; reject malformed/unknown state."""
    fields = {}
    for line in text.splitlines():
        parts = line.split()
        require(len(parts) == 2 and parts[0] not in fields
                and parts[1] in ("0", "1"), "invalid_cgroup_events")
        fields[parts[0]] = parts[1]
    require("populated" in fields, "missing_cgroup_population")
    return fields["populated"] == "1"


class FixedGroup:
    """Candidate cgroup-v2 descendant termination, fixed unit only.

    The expected dev/inode comes from the independently verified unit
    binding, not a caller path. The owner remains outside this subtree.
    """
    def __init__(self, expected):
        gate()
        require(os.getresuid() == (0, 0, 0), "root_owner_required")
        membership = open("/proc/self/cgroup", encoding="ascii").read().splitlines()
        require(len(membership) == 1 and membership[0].startswith("0::/"),
                "cgroup_v2_required")
        current = membership[0][3:]
        require(current != CGROUP_RELATIVE and not current.startswith(CGROUP_RELATIVE + "/"),
                "owner_inside_worker_group")
        require(provision.exact_id(expected), "invalid_group_identity")
        # All ancestors must be protected real directories; no alias.
        launcher.verified_directory(launcher.Path(CGROUP))
        self.fd = os.open(CGROUP, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC)
        self.expected = expected
        try:
            self.verify()
        except BaseException:
            os.close(self.fd)
            raise

    def verify(self):
        info = os.fstat(self.fd)
        require(stat.S_ISDIR(info.st_mode) and info.st_uid == 0
                and not info.st_mode & 0o022
                and lab.identity(info) == self.expected
                and lab.identity(os.stat(CGROUP, follow_symlinks=False)) == self.expected,
                "fixture_group_identity_changed")

    def is_populated(self):
        self.verify()
        fd = os.open("cgroup.events", os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC,
                     dir_fd=self.fd)
        try:
            raw = os.read(fd, 4097)
            require(0 < len(raw) <= 4096, "invalid_cgroup_events")
            return populated(raw.decode("ascii"))
        finally:
            os.close(fd)

    def terminate(self):
        gate()
        self.verify()
        if not self.is_populated():
            return True
        fd = os.open("cgroup.kill", os.O_WRONLY | os.O_NOFOLLOW | os.O_CLOEXEC,
                     dir_fd=self.fd)
        try:
            require(os.write(fd, b"1") == 1, "uncertain_group_kill")
        finally:
            os.close(fd)
        deadline = time.monotonic_ns() + DRAIN_NS
        while time.monotonic_ns() < deadline:
            if not self.is_populated():
                return True
            time.sleep(0.05)
        return False

    def close(self):
        os.close(self.fd)


class Owner:
    """Connect independent demands to actual close/drain callbacks.

    Single owner, one lifecycle, absorbing fault. The supplied adapters
    must be bound by the reviewed runtime harness; not external inputs.
    No successful result grants permission, even with mocked callbacks.
    """
    def __init__(self, close_peers, terminate_group, verify_drain):
        self.close_peers = close_peers
        self.terminate_group = terminate_group
        self.verify_drain = verify_drain
        self.latched = False
        self.result = None

    def contain(self, reason):
        if self.latched:
            return self.result
        self.latched = True
        self.result = "isolation_unverified_console_required"
        try:
            closed = self.close_peers(reason) is True
        except Exception:
            closed = False
        # Still stop descendant activity even if isolation is uncertain.
        # Never release pins or report successful teardown on failure.
        try:
            empty = self.terminate_group() is True
        except Exception:
            empty = False
        try:
            drained = empty and self.verify_drain() is True
        except Exception:
            drained = False
        if closed and drained:
            self.result = "close_and_drain_candidate_not_traffic_proof"
        return self.result

    def tick(self, supervisor_alive, heartbeat_ns, now_ns, reader_status, witness_status):
        if self.latched:
            return self.result
        reason = demand(supervisor_alive, heartbeat_ns, now_ns, reader_status, witness_status)
        return self.contain(reason) if reason else "observing_not_permission"


def dispatch(a, group, verify_drain, supervisor_alive, heartbeat_ns,
             now_ns, reader_status, witness_status, owner):
    """Gated owner step; actual poll loop and provenance remain open.

    The harness constructs one Owner with fixed close_fixed_peers and
    FixedGroup.terminate bindings and keeps it for the whole lifecycle.
    This helper rejects the wrong owner type; it never constructs an
    owner from untrusted messages or grants an admission lease.
    """
    gate()
    require(isinstance(group, FixedGroup) and isinstance(owner, Owner),
            "invalid_external_owner_binding")
    # The future runtime must authenticate the callbacks and bind them
    # to the exact local approval/group. No live dispatch entrypoint.
    return owner.tick(supervisor_alive, heartbeat_ns, now_ns, reader_status, witness_status)


def run():
    # No unit may execute this before the real owner adapter is reviewed.
    raise lab.Blocked("preparation_only_execution_blocked")


if __name__ == "__main__":
    run()
