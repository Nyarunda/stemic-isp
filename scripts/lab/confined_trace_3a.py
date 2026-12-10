"""Bounded offline trace protocol and gated owned transport candidate.

No tracer launch, attach, kernel confinement claim or live evidence authority.
"""
import fcntl
import json
import os
import select
import stat
import signal
import threading
import time
from pathlib import Path

import closed_only_3a as lab
import witness_acquisition_3a as acquisition
import owned_witness_3a as owned_window
import probe_evidence_3a as evidence

EXECUTION_READY = False
MAX_BYTES = 8192
STARTUP_NS = 5_000_000_000
EXIT_NS = 2_000_000_000
TRACE_ROLES = owned_window.TRACE_ROLES


def gate():
    lab.require(EXECUTION_READY, "preparation_only_execution_blocked")
    acquisition.gate()


def require_phase_handoff():
    raise lab.Blocked("trace_phase_handoff_not_implemented")


def require_kernel_confinement():
    # Do not treat a private pipe, namespace claim or exit status as proof.
    raise lab.Blocked("trace_kernel_confinement_not_implemented")


def require_exclusive_writer():
    raise lab.Blocked("trace_exclusive_writer_not_proven")


def admit(*args, **kwargs):
    # No reservation, descriptor acquisition or process creation.
    require_phase_handoff()



def verify_pidfd(fd, pid, *, reaped=False):
    """Read-only Linux pidfd identity candidate, not launch authority."""
    lab.require(lab.integer(fd) and fd > 2 and lab.integer(pid) and pid > 0
                and type(reaped) is bool and not os.get_inheritable(fd),
                "invalid_trace_pidfd")
    lab.require(os.readlink("/proc/self/fd/" + str(fd)) in ("anon_inode:[pidfd]", "anon_inode:pidfd", "pidfd"),
                "wrong_trace_pidfd_type")
    with Path("/proc/self/fdinfo/" + str(fd)).open("r", encoding="ascii") as info:
        raw = info.read(8193)
    lab.require(len(raw) <= 8192, "trace_pidfd_info_overflow")
    fields = {}
    for line in raw.splitlines():
        key, sep, value = line.partition(":")
        lab.require(sep == ":" and key not in fields, "invalid_trace_pidfd_info")
        fields[key] = value.strip()
    expected = str(-1 if reaped else pid)
    lab.require(fields.get("Pid") == expected
                and fields.get("NSpid", "").split()[:1] == [expected],
                "trace_pidfd_target_mismatch")
    return lab.identity(os.fstat(fd))




def review_isolation_snapshot(snapshot):
    """Strict offline shape/consistency check, never a kernel attestation.

    The future launcher must obtain these observations independently from
    pinned procfs and owner-created handles, not from the tracee.
    """
    lab.require(type(snapshot) is dict and set(snapshot) == {
        "host_pid_ns", "trace_pid_ns", "host_mount_ns", "trace_mount_ns",
        "procfs_pid_ns", "tasks", "fds", "trace_writer", "sender_writer",
    }, "invalid_trace_isolation_snapshot")
    def identity(value):
        return (type(value) is list and len(value) == 2
                and all(type(n) is int and n > 0 for n in value))
    for key in ("host_pid_ns", "trace_pid_ns", "host_mount_ns", "trace_mount_ns",
                "procfs_pid_ns", "trace_writer", "sender_writer"):
        lab.require(identity(snapshot[key]), "invalid_trace_isolation_identity")
    lab.require(snapshot["host_pid_ns"] != snapshot["trace_pid_ns"]
                and snapshot["host_mount_ns"] != snapshot["trace_mount_ns"]
                and snapshot["procfs_pid_ns"] == snapshot["trace_pid_ns"]
                and snapshot["trace_writer"] != snapshot["sender_writer"],
                "trace_isolation_scope_mismatch")
    tasks = snapshot["tasks"]
    lab.require(type(tasks) is dict and set(tasks) == {"init", "tracer", "sender"},
                "unexpected_trace_tasks")
    pids = set()
    for role, task in tasks.items():
        lab.require(type(task) is dict and set(task) == {
            "pid", "parent", "caps", "no_new_privs", "seccomp",
        } and type(task["pid"]) is int and task["pid"] > 0
                    and type(task["parent"]) is int
                    and type(task["caps"]) is list and len(task["caps"]) == 5
                    and all(type(c) is int and c == 0 for c in task["caps"])
                    and task["no_new_privs"] is True
                    and type(task["seccomp"]) is int and task["seccomp"] == 2,
                    "invalid_trace_task_snapshot")
        lab.require(task["pid"] not in pids, "duplicate_trace_task")
        pids.add(task["pid"])
    lab.require(tasks["init"]["pid"] == 1 and tasks["init"]["parent"] == 0
                and tasks["tracer"]["parent"] == 1
                and tasks["sender"]["parent"] == tasks["tracer"]["pid"],
                "wrong_trace_task_lineage")
    fds = snapshot["fds"]
    lab.require(type(fds) is dict and set(fds) == set(tasks),
                "incomplete_trace_fd_snapshot")
    # Fixed candidate inventory, after bootstrap and before probe start.
    # Any extra descriptor, even a read end of the trace pipe, refuses.
    for role, expected in (("init", set()), ("tracer", {"trace"}),
                           ("sender", {"sender"})):
        rows = fds[role]
        lab.require(type(rows) is list and len(rows) == len(expected),
                    "unexpected_trace_descriptor")
        seen = set()
        for row in rows:
            lab.require(type(row) is dict and set(row) == {"channel", "identity", "mode"}
                        and row["channel"] in expected and row["channel"] not in seen
                        and row["mode"] == "write"
                        and row["identity"] == snapshot[row["channel"] + "_writer"],
                        "wrong_trace_writer_snapshot")
            seen.add(row["channel"])
    return "offline_isolation_snapshot_not_kernel_proof"


class OwnerDeadline:
    """Single-thread owner timer candidate, independent of stream polling.

    SIGALRM is reserved exclusively; a pre-existing handler or timer
    refuses admission. Expiry raises into the owner stack, so containment
    runs in the same owner thread. No asynchronous thread mutates state.
    A future external watchdog must cover a wedged owner or blocked
    native code; Python signal delivery alone does not prove that bound.
    """
    def __init__(self):
        gate()
        require_phase_handoff()
        require_kernel_confinement()
        require_exclusive_writer()
        lab.require(threading.current_thread() is threading.main_thread()
                    and signal.getsignal(signal.SIGALRM) == signal.SIG_DFL
                    and signal.getitimer(signal.ITIMER_REAL) == (0.0, 0.0),
                    "trace_timer_not_exclusive")
        self.closed = False
        self.deadline = None
        signal.signal(signal.SIGALRM, self._expire)

    def arm(self, deadline):
        lab.require(not self.closed and lab.integer(deadline),
                    "invalid_trace_timer_deadline")
        self.deadline = deadline
        remaining = deadline - time.monotonic_ns()
        if remaining <= 0:
            self._expire(None, None)
        signal.setitimer(signal.ITIMER_REAL, remaining / 1_000_000_000)

    def _expire(self, signum, frame):
        if self.closed:
            return
        # Raise rather than invoke arbitrary I/O inside an interrupted
        # descriptor/accounting mutation. The owner boundary catches it.
        raise TraceDeadlineExpired("trace_deadline_expired")

    def close(self):
        if self.closed:
            return
        self.closed = True
        signal.setitimer(signal.ITIMER_REAL, 0)
        signal.signal(signal.SIGALRM, signal.SIG_DFL)


class TraceDeadlineExpired(BaseException):
    """Never swallowed by ordinary Exception handlers."""


def run_with_owner_deadline(transport, operation):
    """Future owner-loop boundary; no launch or permission grant.

    The operation must be trusted owner code. This candidate is gated
    before installing a timer. An expired timer faults the owned
    transport and requests containment even if no stream is readable.
    """
    gate()
    require_phase_handoff()
    require_kernel_confinement()
    require_exclusive_writer()
    lab.require(isinstance(transport, OwnedTracePipes), "invalid_trace_timer_owner")
    transport._check_owner()
    timer = None
    try:
        timer = OwnerDeadline()
        timer.arm(transport.ledger.deadline_ns())
        return operation(timer)
    except BaseException:
        # Disarm before cleanup; a second alarm must not interrupt containment.
        if timer is not None:
            timer.close()
        transport._mark_failed()
        return transport.owner.contain("uncertain")
    finally:
        if timer is not None:
            timer.close()


class OfflineTraceLedger:
    """Synthetic bytes only; cannot attest process or pipe provenance."""

    def __init__(self, approval, case, nonce, started_ns):
        lab.require("trace:" + case in TRACE_ROLES, "invalid_trace_role")
        lab.require(lab.integer(started_ns) and started_ns >= 0, "invalid_trace_start")
        self.contract = acquisition.fixed_trace_contract(approval, case, "denied", nonce)
        self.binding = owned_window.binding(approval, self.contract["plan"])
        self.start = self.last = started_ns
        self.ready_ns = None
        self.end_ns = None
        self.raw = bytearray()
        self.failed = False
        self.finished = False

    def deadline_ns(self):
        return (self.start + STARTUP_NS if self.ready_ns is None else
                self.ready_ns + evidence.MAX_CASE_NS if self.end_ns is None else
                self.end_ns + EXIT_NS)

    def _time(self, now):
        lab.require(not self.failed and not self.finished and lab.integer(now)
                    and self.last <= now,
                    "trace_deadline_or_latch")
        lab.require(now <= self.deadline_ns(), "trace_deadline")
        self.last = now

    def ready(self, frame, now):
        try:
            self._time(now)
            lab.require(self.ready_ns is None and type(frame) is dict
                        and set(frame) == {"event", "binding", "payload"}
                        and frame["event"] == "tracer_ready"
                        and json.dumps(frame["binding"], sort_keys=True) ==
                        json.dumps(self.binding, sort_keys=True)
                        and lab.integer(frame["payload"])
                        and self.start <= frame["payload"] <= now,
                        "invalid_trace_ready")
            self.ready_ns = frame["payload"]
        except Exception:
            self.failed = True
            raise

    def end(self, now):
        try:
            self._time(now)
            lab.require(self.ready_ns is not None and self.end_ns is None
                        and now > self.ready_ns and bool(self.raw), "invalid_trace_end")
            self.end_ns = now
        except Exception:
            self.failed = True
            raise

    def feed(self, chunk, now):
        try:
            self._time(now)
            lab.require(self.ready_ns is not None and self.end_ns is None
                        and type(chunk) is bytes and 0 < len(chunk)
                        and len(self.raw) + len(chunk) <= MAX_BYTES,
                        "trace_buffer_limit")
            self.raw.extend(chunk)
        except Exception:
            self.failed = True
            raise

    def finish(self, approval, sender_attempts, now):
        try:
            self._time(now)
            p = self.contract["plan"]
            lab.require(self.end_ns is not None and owned_window.binding(approval, p) == self.binding,
                        "trace_binding_changed")
            candidate = acquisition.review_trace_result(
                approval, p["case"], p["phase"], p["nonce"], bytes(self.raw),
                sender_attempts, self.ready_ns, self.end_ns)
            self.finished = True
            return candidate
        except Exception:
            self.failed = True
            raise

CHANNELS = ("ready", "trace", "sender")


class OwnedTracePipes:
    """Owner-created transport; neither a launcher nor tracee provenance.

    The future namespace bootstrap must ensure that only the tracer can
    write the trace pipe and that only the tracee can write the sender
    pipe. No external descriptors or numeric PIDs may be supplied.
    All OS-facing admission is unconditionally blocked today.
    """

    def __init__(self, children, case, nonce):
        gate()
        require_phase_handoff()
        require_kernel_confinement()
        require_exclusive_writer()
        import owned_process_3a as owned
        lab.require(isinstance(children, owned.OwnedChildren), "wrong_trace_owner")
        children.check_owner()
        self.children = children
        self.account = children.accounting
        self.owner = children.runtime_owner
        lab.require(isinstance(self.owner, owned.ext.Owner) and not self.owner.latched
                    and children.approval.get("confined_trace_reviewed") is True,
                    "trace_owner_not_reviewed")
        self.role = "trace:" + case
        self.case, self.nonce = case, nonce
        # Validate the fixed case before reserving anything.
        acquisition.fixed_trace_contract(children.approval, case, "denied", nonce)
        self.prepared_ns = time.monotonic_ns()
        self.ends = {}
        self.close_uncertain = False
        self.record = None
        self.result = None
        self.failed = False
        self.token = self.account.reserve_trace(self.role, nonce)
        self.account.trace_transport = self
        try:
            for channel in CHANNELS:
                pair = os.pipe2(os.O_CLOEXEC)
                for side, fd in zip(("r", "w"), pair):
                    self.ends[channel, side] = {"fd": fd, "identity": None}
                lab.require(len(pair) == 2 and len(set(pair)) == 2
                            and all(lab.integer(fd) and fd > 2 for fd in pair),
                            "invalid_trace_pipe_pair")
                for side in ("r", "w"):
                    item = self.ends[channel, side]
                    info = os.fstat(item["fd"])
                    lab.require(stat.S_ISFIFO(info.st_mode), "invalid_trace_pipe_type")
                    item["identity"] = lab.identity(info)
                lab.require(self.ends[channel, "r"]["identity"] ==
                            self.ends[channel, "w"]["identity"],
                            "trace_pipe_pair_mismatch")
                os.set_blocking(pair[0], False)
                self._fd(channel, "r")
                self._fd(channel, "w")
            lab.require(len({tuple(self.ends[c, "r"]["identity"]) for c in CHANNELS})
                        == len(CHANNELS), "trace_pipes_not_distinct")
        except BaseException:
            self.abort()
            self.owner.contain("uncertain")
            raise

    def _fd(self, channel, side):
        item = self.ends[channel, side]
        fd = item["fd"]
        lab.require(lab.integer(fd) and fd > 2, "trace_descriptor_closed")
        info = os.fstat(fd)
        lab.require(stat.S_ISFIFO(info.st_mode)
                    and lab.identity(info) == item["identity"]
                    and not os.get_inheritable(fd)
                    and fcntl.fcntl(fd, fcntl.F_GETFL) & os.O_ACCMODE ==
                    (os.O_RDONLY if side == "r" else os.O_WRONLY)
                    and (side != "r" or not os.get_blocking(fd)),
                    "trace_descriptor_changed")
        return fd

    def _close(self, key):
        item = self.ends[key]
        fd = item["fd"]
        if fd is None:
            return
        # Never retry close on a numeric descriptor after an uncertain result:
        # it may already have been released and reused by the kernel.
        item["fd"] = None
        try:
            if item["identity"] is not None:
                info = os.fstat(fd)
                lab.require(stat.S_ISFIFO(info.st_mode)
                            and lab.identity(info) == item["identity"],
                            "trace_close_identity_changed")
            os.close(fd)
        except BaseException:
            self.close_uncertain = True
            self.account.fail()
            raise

    def _close_all(self):
        self.children.check_owner()
        for key in tuple(self.ends):
            try:
                self._close(key)
            except BaseException:
                # Attempt every independent owned descriptor, even on error.
                self.close_uncertain = True
        return not self.close_uncertain

    def _mark_failed(self):
        self.failed = True
        if self.token in self.account.active and self.token not in self.account.unknown:
            self.account.finish(self.token, False)
        self.account.fail()

    def abort(self):
        """Containment cleanup is never suppressed by an admission gate."""
        self.children.check_owner()
        if self.result is not None:
            # Completed transports own no remaining descriptors or tokens.
            return False
        self._mark_failed()
        if self._close_all() and self.account.trace_transport is self:
            self.account.trace_transport = None
        return False

    def _check_owner(self):
        self.children.check_owner()
        lab.require(self.children.accounting is self.account
                    and self.children.runtime_owner is self.owner
                    and self.account.trace_transport is self
                    and not self.account.sealed and not self.account.uncertain
                    and not self.owner.latched and not self.failed
                    and self.account.active.get(self.token) == "trace_window"
                    and self.token not in self.account.unknown,
                    "trace_transport_not_owned")

    def bind_child(self):
        """Bind only the exact future owner-created direct child record.

        The record does NOT establish kernel-enforced confinement or
        exclusive writer inheritance. Both remain independent blockers.
        """
        gate()
        require_phase_handoff()
        require_kernel_confinement()
        require_exclusive_writer()
        try:
            self._check_owner()
            lab.require(self.record is None, "trace_child_already_bound")
            record = self.account.children[self.role]
            lab.require(record.get("trace_transport") is self
                        and record.get("trace_nonce") == self.nonce
                        and record.get("reaped") is False
                        and not record.get("trace_bound")
                        and record.get("pipe") is None
                        and lab.integer(record.get("pid")) and record["pid"] > 0
                        and lab.integer(record.get("pidfd")) and record["pidfd"] > 2
                        and lab.integer(record.get("started_ns"))
                        and self.prepared_ns <= record["started_ns"] <= time.monotonic_ns(),
                        "invalid_owned_trace_child")
            self.record = record
            self.pid, self.pidfd = record["pid"], record["pidfd"]
            self.pidfd_identity = verify_pidfd(self.pidfd, self.pid)
            lab.require(self.pidfd not in {item["fd"] for item in self.ends.values()},
                        "trace_pidfd_alias")
            self.ledger = OfflineTraceLedger(self.children.approval, self.case,
                                              self.nonce, record["started_ns"])
            self.poller = select.poll()
            self.readers = {c: self._fd(c, "r") for c in CHANNELS}
            for channel in CHANNELS:
                self._close((channel, "w"))
                self.poller.register(self.readers[channel],
                                     select.POLLIN | select.POLLHUP | select.POLLERR)
            self.poller.register(self.pidfd, select.POLLIN)
            self.buffers = {"ready": bytearray(), "sender": bytearray()}
            self.frames = {}
            self.eof = set()
            self.sender_attempts = None
            self.sender_ns = None
            record["trace_bound"] = True
        except BaseException:
            self._mark_failed()
            self.owner.contain("uncertain")
            raise

    def run_until_complete(self, owner_tick):
        """Bounded owner-loop candidate; timer also interrupts idle waits."""
        def operation(timer):
            while True:
                status = self.poll_once()
                if status != "trace_transport_pending_not_permission":
                    return status
                timer.arm(self.ledger.deadline_ns())
                if owner_tick() is not True:
                    raise lab.Blocked("trace_owner_tick_failed")
                time.sleep(0.01)
        return run_with_owner_deadline(self, operation)

    def _record_check(self):
        self._check_owner()
        lab.require(self.record is not None
                    and self.account.children.get(self.role) is self.record
                    and self.record.get("trace_transport") is self
                    and self.record.get("trace_bound") is True
                    and self.record.get("trace_nonce") == self.nonce
                    and self.record.get("reaped") is False
                    and self.record.get("pid") == self.pid
                    and self.record.get("pidfd") == self.pidfd
                    and verify_pidfd(self.pidfd, self.pid) == self.pidfd_identity,
                    "trace_child_record_changed")
        for channel in CHANNELS:
            lab.require(self._fd(channel, "r") == self.readers[channel]
                        and self.ends[channel, "w"]["fd"] is None,
                        "trace_transport_changed")

    def _control_frame(self, channel, chunk, now):
        buf = self.buffers[channel]
        lab.require(channel not in self.frames and len(buf) + len(chunk) <= MAX_BYTES,
                    "trace_control_overflow_or_duplicate")
        buf.extend(chunk)
        if b"\n" not in buf:
            return
        lab.require(buf.endswith(b"\n") and buf.count(b"\n") == 1,
                    "invalid_trace_control_framing")
        frame = lab.parse_json(bytes(buf[:-1]))
        if channel == "ready":
            self.ledger.ready(frame, now)
        else:
            lab.require(type(frame) is dict and set(frame) ==
                        {"event", "binding", "payload"}
                        and frame["event"] == "sender_complete"
                        and json.dumps(frame["binding"], sort_keys=True) ==
                        json.dumps(self.ledger.binding, sort_keys=True),
                        "trace_sender_binding_mismatch")
            payload = frame["payload"]
            lab.require(type(payload) is dict and set(payload) ==
                        {"monotonic_ns", "attempts"}
                        and self.ledger.ready_ns is not None
                        and lab.integer(payload["monotonic_ns"])
                        and self.ledger.ready_ns <= payload["monotonic_ns"] <= now,
                        "trace_sender_time_mismatch")
            attempts = payload["attempts"]
            lab.require(type(attempts) is list and len(attempts) == evidence.COUNT
                        and all(type(a) is dict and set(a) == {"sequence", "result"}
                                and type(a["sequence"]) is int and a["sequence"] == n
                                and a["result"] in ("sent", "local_permission_denied")
                                for n, a in enumerate(attempts, 1)),
                        "trace_sender_attempts_invalid")
            self.sender_ns = payload["monotonic_ns"]
            self.sender_attempts = attempts
        self.frames[channel] = True
        buf.clear()

    def _read(self, channel):
        try:
            data = os.read(self.readers[channel], MAX_BYTES + 1)
        except BlockingIOError:
            return
        now = time.monotonic_ns()
        self.ledger._time(now)
        if data:
            if channel == "trace":
                self.ledger.feed(data, now)
            else:
                self._control_frame(channel, data, now)
        else:
            if channel == "trace":
                self.ledger.end(now)
            else:
                lab.require(channel in self.frames and not self.buffers[channel],
                            "trace_control_early_eof")
            self.eof.add(channel)
            self.poller.unregister(self.readers[channel])

    def _finish(self):
        self._record_check()
        lab.require(self.eof == set(CHANNELS)
                    and self.sender_ns is not None
                    and self.ledger.ready_ns <= self.sender_ns <= self.ledger.end_ns,
                    "trace_completion_incomplete")
        # Reap through the original pidfd, never an arbitrary attach PID.
        status = os.waitid(os.P_PIDFD, self.pidfd, os.WEXITED | os.WNOHANG)
        lab.require(status is not None and status.si_pid == self.pid,
                    "trace_direct_child_reap_uncertain")
        self.record["reaped"] = True
        lab.require(status.si_code == os.CLD_EXITED and status.si_status == 0,
                    "trace_direct_child_failed")
        candidate = self.ledger.finish(self.children.approval, self.sender_attempts,
                                       time.monotonic_ns())
        lab.require(self._close_all(), "trace_descriptor_cleanup_uncertain")
        lab.require(verify_pidfd(self.pidfd, self.pid, reaped=True) == self.pidfd_identity,
                    "trace_pidfd_changed_before_close")
        self.record["pidfd"] = None
        os.close(self.pidfd)
        del self.account.children[self.role]
        self.account.finish(self.token, True)
        self.account.trace_transport = None
        self.result = candidate
        return "owned_transport_candidate_not_evidence"

    def poll_once(self):
        gate()
        require_phase_handoff()
        require_kernel_confinement()
        require_exclusive_writer()
        if self.owner.latched:
            return "containment_required"
        try:
            self._record_check()
            self.ledger._time(time.monotonic_ns())
            events = self.poller.poll(0)
            flags = {}
            for fd, event in events:
                lab.require(fd not in flags and fd in {self.pidfd, *self.readers.values()}
                            and not event & (select.POLLERR | select.POLLNVAL),
                            "trace_poll_descriptor_fault")
                flags[fd] = event
            for channel in CHANNELS:
                fd = self.readers[channel]
                if fd in flags:
                    lab.require(channel not in self.eof
                                and flags[fd] & (select.POLLIN | select.POLLHUP)
                                and not flags[fd] & ~(select.POLLIN | select.POLLHUP),
                                "trace_pipe_poll_fault")
                    self._read(channel)
            if self.pidfd in flags:
                lab.require(flags[self.pidfd] == select.POLLIN,
                            "trace_pidfd_poll_fault")
                if self.eof == set(CHANNELS):
                    return self._finish()
            return "trace_transport_pending_not_permission"
        except TraceDeadlineExpired:
            # The outer deadline boundary disarms before containment.
            raise
        except BaseException:
            self._mark_failed()
            self.owner.contain("uncertain")
            return "containment_required"


if __name__ == "__main__":
    require_phase_handoff()
