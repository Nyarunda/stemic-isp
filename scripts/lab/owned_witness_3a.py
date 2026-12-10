"""Owned synthetic ingress-window protocol, preparation only.

One fixed case/phase per admission, exact child pipe, bounded nonblocking
polling and exact reaping. No sender scheduling, link-up or tracer launch.
"""
import json
import os
import select
import stat
import sys
import time

import closed_only_3a as lab
import inventory_collector_3a as inventory
import launcher_3a as launcher
import probe_evidence_3a as evidence
import probe_udp_3a as probe
import witness_3a as witness
import witness_acquisition_3a as acquisition

EXECUTION_READY = False
MAX_BYTES = 8192
STARTUP_NS = 5_000_000_000
EXIT_NS = 2_000_000_000
PHASES = probe.PHASES
TRACE_ROLES = tuple("trace:" + case for case in evidence.CASE_IDS
                    if evidence.case_plan(case)["hook"] == "output")
WINDOW_ROLES = tuple("witness:" + case + ":" + phase
                     for case in evidence.CASE_IDS for phase in PHASES
                     if phase != "denied" or evidence.case_plan(case)["hook"] != "output")


def require(condition, reason):
    lab.require(condition, reason)


def gate():
    require(EXECUTION_READY, "preparation_only_execution_blocked")
    acquisition.gate()


def require_phase_handoff():
    # No authenticated up-phase controller exists yet. This is not a
    # caller-supplied boolean or an approval flag that can bypass it.
    raise lab.Blocked("witness_phase_handoff_not_implemented")


def fixed_window(a, case, phase, nonce):
    """No arbitrary command, interface, role, or target."""
    role = "witness:" + case + ":" + phase
    require(role in WINDOW_ROLES, "invalid_ingress_window")
    require(a.get("owned_witness_reviewed") is True, "owned_witness_not_reviewed")
    plan = acquisition.prepare(a, case, phase, nonce, "ingress")
    return role, plan


def fixed_argv(a, case, phase, nonce):
    role, _ = fixed_window(a, case, phase, nonce)
    return role, (launcher.PYTHON, "-E", "-s", "-B",
                  str(launcher.INSTALL / "owned_witness_3a.py"),
                  case, phase, nonce)


def binding(a, plan):
    return {"approval_sha256": inventory.approval_binding(a),
            "boot": a["boot_id"], "generation": a["lifecycle_generation"],
            **{k: plan[k] for k in ("case", "phase", "nonce", "namespace", "ifname", "ifindex")}}


def child_main(case, phase, nonce):
    """Future fixed owned child only; no standalone admission authority."""
    gate()
    require_phase_handoff()
    a = lab.read_approval()
    _, plan = fixed_window(a, case, phase, nonce)
    require(lab.integer(a["lifecycle_generation"]) and a["lifecycle_generation"] > 0,
            "invalid_witness_generation")
    identity = binding(a, plan)

    def emit(event, payload):
        raw = (json.dumps({"event": event, "binding": identity, "payload": payload},
                          sort_keys=True, separators=(",", ":")) + "\n").encode()
        require(len(raw) <= MAX_BYTES, "witness_frame_overflow")
        sys.stdout.buffer.write(raw)
        sys.stdout.buffer.flush()

    result = acquisition.acquire_ingress(a, case, phase, nonce,
                                        lambda started: emit("ready", started))
    # The acquisition has returned and its descriptors have been closed.
    emit("complete", result)


class WindowLedger:
    """Absorbing two-frame protocol; completion alone is not evidence."""

    def __init__(self, a, case, phase, nonce, started):
        _, self.plan = fixed_window(a, case, phase, nonce)
        self.binding = binding(a, self.plan)
        require(lab.integer(started), "invalid_child_start")
        self.child_started = self.last_now = started
        self.ready = None
        self.complete = None
        self.pending = b""
        self.total = 0
        self.failed = False
        self.finished = False

    def check_time(self, now):
        require(not self.failed and not self.finished and lab.integer(now) and now >= self.last_now,
                "witness_clock_or_latch")
        self.last_now = now
        if self.ready is None:
            require(now - self.child_started < STARTUP_NS, "witness_start_timeout")
        elif self.complete is None:
            require(now - self.ready < witness.CAPTURE_NS + EXIT_NS,
                    "witness_window_timeout")
        else:
            require(now - self.complete["monotonic_ns"] < EXIT_NS,
                    "witness_exit_timeout")

    def feed(self, chunk, now):
        try:
            self.check_time(now)
            require(isinstance(chunk, bytes) and chunk and self.total + len(chunk) <= MAX_BYTES,
                    "witness_pipe_overflow")
            self.total += len(chunk)
            frames = (self.pending + chunk).split(b"\n")
            self.pending = frames.pop()
            for raw in frames:
                frame = lab.parse_json(raw)
                require(isinstance(frame, dict) and set(frame) == {"event", "binding", "payload"}
                        and json.dumps(frame["binding"], sort_keys=True) ==
                        json.dumps(self.binding, sort_keys=True), "witness_frame_binding_mismatch")
                if frame["event"] == "ready":
                    started = frame["payload"]
                    require(self.ready is None and self.complete is None
                            and lab.integer(started) and self.child_started <= started <= now
                            and started - self.child_started < STARTUP_NS
                            and now - started < witness.CAPTURE_NS, "invalid_witness_ready")
                    self.ready = started
                elif frame["event"] == "complete":
                    result = frame["payload"]
                    require(self.ready is not None and self.complete is None
                            and isinstance(result, dict) and lab.integer(result.get("monotonic_ns"))
                            and self.ready + witness.CAPTURE_NS <= result["monotonic_ns"] <= now
                            and now - result["monotonic_ns"] < EXIT_NS,
                            "invalid_witness_completion_time")
                    expected = witness.witness_frame(self.plan, self.ready,
                                                     result["monotonic_ns"], result["observed"])
                    require(json.dumps(result, sort_keys=True) == json.dumps(expected, sort_keys=True),
                            "witness_completion_mismatch")
                    self.complete = expected
                else:
                    raise lab.Blocked("unexpected_witness_frame")
            return True
        except Exception:
            self.failed = True
            return False

    def finish(self, status, now):
        try:
            self.check_time(now)
            require(self.complete is not None and not self.pending
                    and os.WIFEXITED(status) and os.WEXITSTATUS(status) == 0,
                    "witness_child_completion_unverified")
            self.finished = True
            return self.complete
        except Exception:
            self.failed = True
            raise


class OwnedWindow:
    """Bind only an exact owner-created record, never adopt arbitrary PIDs.

    The future phase controller must start the owned role, then drive this
    poller alongside health checks. No synchronous wait, no sender launch.
    """
    def __init__(self, children, case, phase, nonce):
        gate()
        import owned_process_3a as owned
        require(isinstance(children, owned.OwnedChildren), "wrong_witness_owner")
        children.check_owner()
        self.children = children
        self.role, self.plan = fixed_window(children.approval, case, phase, nonce)
        require(not children.accounting.sealed and not children.accounting.uncertain,
                "witness_admission_sealed")
        self.record = children.accounting.children[self.role]
        self.token = self.record.get("window_token")
        require(children.accounting.active.get(self.token) == "witness_window"
                and self.token not in children.accounting.unknown
                and self.record.get("window_nonce") == nonce and not self.record["reaped"]
                and not self.record.get("window_bound"),
                "wrong_owned_witness_record")
        self.pipe, self.pidfd = self.record["pipe"], self.record["pidfd"]
        require(all(lab.integer(fd) and fd > 2 for fd in (self.pipe, self.pidfd))
                and self.pipe != self.pidfd, "invalid_witness_descriptors")
        info = os.fstat(self.pipe)
        require(stat.S_ISFIFO(info.st_mode) and not os.get_blocking(self.pipe),
                "invalid_witness_pipe")
        self.identity = lab.identity(info)
        self.ledger = WindowLedger(children.approval, case, phase, nonce,
                                   self.record["started_ns"])
        self.poller = select.poll()
        self.poller.register(self.pipe, select.POLLIN | select.POLLHUP | select.POLLERR)
        self.poller.register(self.pidfd, select.POLLIN)
        self.record["window_bound"] = True
        self.eof = False
        self.result = None
        self.failed = False

    def poll_once(self, owner):
        gate()
        if owner.latched:
            return "containment_required"
        try:
            require(not self.failed and self.result is None
                    and not self.children.accounting.sealed
                    and not self.children.accounting.uncertain,
                    "witness_window_not_active")
            self.children.check_owner()
            require(self.children.accounting.children.get(self.role) is self.record
                    and self.record["pipe"] == self.pipe
                    and self.record["pidfd"] == self.pidfd
                    and not self.record["reaped"]
                    and self.record.get("window_bound") is True
                    and self.children.accounting.active.get(self.token) == "witness_window"
                    and lab.identity(os.fstat(self.pipe)) == self.identity
                    and not os.get_blocking(self.pipe), "witness_record_changed")
            self.ledger.check_time(time.monotonic_ns())
            events = self.poller.poll(0)
            exited = False
            for fd, flags in events:
                require(not flags & (select.POLLERR | select.POLLNVAL),
                        "witness_descriptor_fault")
                if fd == self.pidfd:
                    require(flags == select.POLLIN, "witness_pidfd_fault")
                    exited = True
                else:
                    require(fd == self.pipe and flags & (select.POLLIN | select.POLLHUP),
                            "witness_pipe_fault")
                    if not self.eof:
                        try:
                            chunk = os.read(self.pipe, MAX_BYTES + 1)
                        except BlockingIOError:
                            continue
                        if chunk:
                            require(self.ledger.feed(chunk, time.monotonic_ns()),
                                    "witness_frame_invalid")
                        else:
                            self.eof = True
                            require(self.ledger.complete is not None, "witness_early_eof")
            if self.eof and exited:
                pid, status = os.waitpid(self.record["pid"], os.WNOHANG)
                require(pid == self.record["pid"], "witness_reap_uncertain")
                self.record["reaped"] = True
                self.result = self.ledger.finish(status, time.monotonic_ns())
                for key in ("pipe", "pidfd"):
                    os.close(self.record[key])
                    self.record[key] = None
                del self.children.accounting.children[self.role]
                self.children.accounting.finish(self.token, True)
                return "owned_witness_complete_candidate"
            if self.ledger.complete is not None:
                return "waiting_for_exit"
            return "window_ready_candidate" if self.ledger.ready is not None else "waiting"
        except Exception:
            self.failed = True
            self.ledger.failed = True
            if self.token in self.children.accounting.active and self.token not in self.children.accounting.unknown:
                self.children.accounting.finish(self.token, False)
            self.children.accounting.fail()
            owner.contain("uncertain")
            return "containment_required"


def main():
    gate()
    require(len(sys.argv) == 4, "invalid_witness_arguments")
    child_main(*sys.argv[1:])


if __name__ == "__main__":
    main()
