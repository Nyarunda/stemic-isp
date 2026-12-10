"""Persistent independently owned down-inventory streams; preparation only.

One child per fixed namespace for the lifecycle. No synchronous wait
for a collection in the owner loop, no respawn, and no link-up authority.
"""
import os
import select
import stat
import time

import closed_only_3a as lab
import fixture_network_3a as net
import inventory_collector_3a as collector
import network_readback_3a as readback
import owned_process_3a as owned

EXECUTION_READY = False
READ_BYTES = 65536
MAX_FRAMES_PER_TICK = 4
STARTUP_NS = 10_000_000_000
GAP_NS = 6_000_000_000


def require(condition, reason):
    lab.require(condition, reason)


def gate():
    require(EXECUTION_READY, "preparation_only_execution_blocked")
    collector.gate()
    owned.gate()


class Ledger:
    """Bounded latest observations, no reset of sequence or failure."""

    def __init__(self, a, pin, child_started, bound_at):
        require(pin in net.LINK_NAMES and lab.integer(child_started)
                and lab.integer(bound_at) and child_started <= bound_at,
                "invalid_inventory_stream_binding")
        self.a = a
        self.pin = pin
        self.child_started = child_started
        self.bound_at = bound_at
        self.last_now = bound_at
        self.last = None
        self.summary = None
        self.pending = b""
        self.failed = False

    def feed(self, data, now):
        try:
            require(not self.failed and lab.integer(now) and now >= self.last_now
                    and isinstance(data, bytes) and 0 < len(data) <= READ_BYTES,
                    "invalid_inventory_chunk")
            require(self.status(now) != "containment_required",
                    "inventory_deadline_already_elapsed")
            lines = (self.pending + data).split(b"\n")
            self.pending = lines.pop()
            require(len(self.pending) < collector.MAX_FRAME_BYTES
                    and len(lines) <= MAX_FRAMES_PER_TICK,
                    "inventory_stream_overflow")
            for raw in lines:
                require(0 < len(raw) < collector.MAX_FRAME_BYTES,
                        "inventory_stream_frame_limit")
                frame = lab.parse_json(raw)
                value = collector.validate_frame(self.a, self.pin, frame,
                                                 self.child_started, now)
                previous = self.last
                require(frame["sequence"] == (1 if previous is None
                                              else previous["sequence"] + 1),
                        "inventory_sequence_gap_or_replay")
                if previous is not None:
                    require(previous["finished_ns"] <= frame["started_ns"]
                            and frame["finished_ns"] - previous["finished_ns"] < GAP_NS,
                            "inventory_collection_discontinuity")
                # Validate even stale data: an unsafe observation is never
                # discarded merely because it is too old for readiness.
                self.summary = readback.validate_down_pin(self.a, self.pin, value)
                self.last = {key: frame[key] for key in
                             ("sequence", "started_ns", "finished_ns")}
            return True
        except Exception:
            self.failed = True
            return False

    def status(self, now):
        if self.failed or not lab.integer(now) or now < self.last_now:
            self.failed = True
            return "containment_required"
        self.last_now = now
        if self.last is None:
            if now - self.bound_at < STARTUP_NS:
                return "not_ready"
        elif now - self.last["finished_ns"] < GAP_NS:
            if now - self.last["started_ns"] < net.MAX_READINESS_AGE_NS:
                return "fresh_candidate"
            return "not_ready"
        self.failed = True
        return "containment_required"


class OwnedInventory:
    """Consume the exact once-admitted children, never adopt a PID/FD.

    Only zero-time polls and a bounded read per child in each owner
    iteration. Child exit, EOF, wrong pipe or timeout is a fault; the
    owner retains process records for containment and reaping.
    """

    def __init__(self, a, children):
        gate()
        require(isinstance(children, owned.OwnedChildren)
                and children.approval == a
                and a.get("inventory_stream_reviewed") is True,
                "wrong_inventory_stream_owner")
        children.check_owner()
        require(set(children.accounting.children) ==
                set(owned.ROLES + owned.INVENTORY_ROLES)
                and not children.accounting.sealed
                and not children.accounting.uncertain,
                "incomplete_inventory_children")
        self.children = children
        self.bindings = {}
        self.failed = False
        now = time.monotonic_ns()
        for role in owned.INVENTORY_ROLES:
            pin = role.split(":", 1)[1]
            record = children.accounting.children[role]
            pipe, pidfd = record["pipe"], record["pidfd"]
            require(all(lab.integer(fd) and fd > 2 for fd in (pipe, pidfd))
                    and pipe != pidfd and not record["reaped"],
                    "invalid_inventory_child_descriptors")
            info = os.fstat(pipe)
            require(stat.S_ISFIFO(info.st_mode) and not os.get_blocking(pipe),
                    "inventory_pipe_not_nonblocking")
            poller = select.poll()
            poller.register(pipe, select.POLLIN | select.POLLHUP | select.POLLERR)
            poller.register(pidfd, select.POLLIN)
            self.bindings[role] = (record, pipe, pidfd, lab.identity(info), poller,
                                   Ledger(a, pin, record["started_ns"], now))
        descriptors = [fd for _, pipe, pidfd, _, _, _ in self.bindings.values()
                       for fd in (pipe, pidfd)]
        require(len(descriptors) == len(set(descriptors)), "inventory_descriptor_alias")

    def poll_once(self, owner):
        gate()
        require(isinstance(owner, owned.ext.Owner), "wrong_inventory_containment_owner")
        if owner.latched:
            return "containment_required"
        try:
            require(not self.failed and not self.children.accounting.sealed
                    and not self.children.accounting.uncertain,
                    "inventory_owner_sealed")
            self.children.check_owner()
            for role, (record, pipe, pidfd, identity, poller, ledger) in self.bindings.items():
                require(self.children.accounting.children.get(role) is record
                        and record["pipe"] == pipe and record["pidfd"] == pidfd
                        and not record["reaped"]
                        and lab.identity(os.fstat(pipe)) == identity
                        and not os.get_blocking(pipe), "inventory_child_binding_changed")
                events = poller.poll(0)
                for fd, flags in events:
                    require(fd == pipe and not flags & (select.POLLHUP | select.POLLERR |
                                                        select.POLLNVAL)
                            and flags & select.POLLIN, "inventory_child_exit_or_pipe_fault")
                    try:
                        chunk = os.read(pipe, READ_BYTES)
                    except BlockingIOError:
                        continue
                    require(chunk and ledger.feed(chunk, time.monotonic_ns()),
                            "inventory_frame_invalid")
            return self.status(owner, time.monotonic_ns())
        except Exception:
            return self.fail(owner)

    def fail(self, owner):
        self.failed = True
        self.children.accounting.fail()
        owner.contain("uncertain")
        return "containment_required"

    def status(self, owner, now):
        """No lease, no mutation. Future serialized transition must fail closed.

        This is only the ordinary down-phase observation path. There is
        no active-transition setter or link action in this module.
        """
        if owner.latched:
            return "containment_required"
        statuses = [ledger.status(now) for _, _, _, _, _, ledger in self.bindings.values()]
        if self.failed or "containment_required" in statuses:
            return self.fail(owner)
        if all(status == "fresh_candidate" for status in statuses):
            return "independent_down_inventory_candidate_not_authority"
        return "not_ready"

    def require_transition_freshness(self, owner, now):
        """Future transition checkpoint, not permission to start a transition.

        From the first possible link mutation until independently
        verified closure or completion of the entire transition, stale
        evidence must contain. No transition implementation here.
        """
        gate()
        result = self.status(owner, now)
        if result != "independent_down_inventory_candidate_not_authority":
            if not owner.latched:
                self.fail(owner)
            return "containment_required"
        return result


def run():
    raise lab.Blocked("preparation_only_execution_blocked")


if __name__ == "__main__":
    run()
