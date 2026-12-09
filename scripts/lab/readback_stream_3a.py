"""R13 independent readback stream candidate; no live launcher dispatch.

The external lifecycle owner must create the exact reviewed child and
retain its pidfd and pipe. This module never raises links, restarts a
reader, or turns observations into execution authority.
"""
import json
import os
import select
import stat
import time

import closed_only_3a as lab
import fixture_network_3a as network
import launcher_3a as launcher
import probe_evidence_3a as evidence

EXECUTION_READY = False
MAX_FRAME = 4096
MAX_BATCH = 32
MAX_SAMPLES = 64
STARTUP_NS = 20_000_000_000


def require(condition, reason):
    lab.require(condition, reason)


def launch_plan(phase):
    require(phase in ("down", "up"), "invalid_readback_phase")
    return (launcher.PYTHON, "-E", "-s", "-B",
            str(launcher.INSTALL / "launcher_3a.py"), "evidence-" + phase)


class Stream:
    """Bounded local frame ledger, single boot, generation and phase.

    A missing startup sample is WAITING, not healthy. Every fault is
    absorbing. A phase change needs a new separately reviewed binding;
    the old stream never authorizes that transition.
    """

    def __init__(self, phase, boot, generation, started_ns):
        require(phase in ("down", "up") and lab.integer(boot) and boot > 0
                and lab.integer(generation) and generation > 0
                and lab.integer(started_ns), "invalid_readback_binding")
        self.phase = phase
        self.boot = boot
        self.generation = generation
        self.started_ns = started_ns
        self.last_now = started_ns
        self.pending = b""
        self.ledger = evidence.ReadbackLedger()
        self.samples = []
        self.failed = False

    def fail(self):
        self.failed = True
        self.ledger.failed = True
        return "containment_required"

    def tick(self, now_ns, boot, generation, child_alive=True):
        if (self.failed or child_alive is not True
                or type(boot) is not int or boot != self.boot
                or type(generation) is not int or generation != self.generation
                or not lab.integer(now_ns) or now_ns < self.last_now):
            return self.fail()
        self.last_now = now_ns
        if self.ledger.last is None:
            if now_ns - self.started_ns >= STARTUP_NS:
                return self.fail()
            return "waiting_for_independent_readback"
        if not self.ledger.tick(now_ns):
            return self.fail()
        return "fresh_readback_not_permission"

    def feed(self, chunk, now_ns, boot, generation):
        try:
            require(self.tick(now_ns, boot, generation) != "containment_required",
                    "readback_stream_latched")
            require(isinstance(chunk, bytes) and 0 < len(chunk) <= MAX_FRAME * MAX_BATCH,
                    "invalid_readback_chunk")
            lines = (self.pending + chunk).split(b"\n")
            self.pending = lines.pop()
            require(len(self.pending) <= MAX_FRAME and len(lines) <= MAX_BATCH,
                    "readback_frame_overflow")
            for line in lines:
                require(0 < len(line) <= MAX_FRAME, "readback_frame_overflow")
                frame = lab.parse_json(line)
                require(isinstance(frame, dict)
                        and frame.get("event") == "independent_closed_readback"
                        and frame.get("phase") == self.phase
                        and type(frame.get("sequence")) is int
                        and lab.integer(frame.get("started_ns"))
                        and frame["started_ns"] >= self.started_ns,
                        "unexpected_readback_frame")
                self.ledger.append(frame, now_ns)
                for carrier in frame["carrier"].values():
                    if self.phase == "down":
                        require(not carrier["admin_up"] and not carrier["carrier_up"],
                                "unexpected_down_phase_carrier")
                    else:
                        require(carrier["admin_up"] and carrier["carrier_up"]
                                and carrier["operstate"] == "UP",
                                "unexpected_up_phase_carrier")
                require(len(self.samples) < MAX_SAMPLES, "readback_retention_full")
                self.samples.append(json.loads(json.dumps(frame)))
            return self.tick(now_ns, boot, generation)
        except Exception:
            return self.fail()

    def retain_samples(self, sink):
        """Transfer to the trusted local retention adapter before clearing.

        A failed or uncertain acknowledgment latches; keep the originals
        for review. Never clear the sequence/deadline or retry automatically.
        """
        require(not self.failed, "readback_stream_latched")
        count = len(self.samples)
        if not count:
            return 0
        try:
            require(sink(json.loads(json.dumps(self.samples))) is True,
                    "readback_retention_uncertain")
        except Exception:
            self.fail()
            raise
        self.samples = []
        return count


class BoundReader:
    """Candidate nonblocking poll adapter for an exact owner-created child.

    Only the trusted external lifecycle owner may instantiate this. It
    must independently verify that pidfd corresponds to the child, pipe
    has no other writers, and boot/generation and role identity are live.
    No subprocess launch or signal path in this module.
    """

    def __init__(self, stream, pipe_fd, pidfd):
        require(EXECUTION_READY and network.EXECUTION_READY and launcher.EXECUTION_READY
                and evidence.EXECUTION_READY and lab.EXECUTION_READY,
                "preparation_only_execution_blocked")
        require(isinstance(stream, Stream) and lab.integer(pipe_fd) and pipe_fd > 2
                and lab.integer(pidfd) and pidfd > 2 and pipe_fd != pidfd,
                "invalid_readback_descriptors")
        self.stream = stream
        self.pipe = pipe_fd
        self.pidfd = pidfd
        info = os.fstat(pipe_fd)
        require(stat.S_ISFIFO(info.st_mode) and not os.get_blocking(pipe_fd),
                "readback_pipe_not_nonblocking")
        self.pipe_identity = lab.identity(info)
        self.poller = select.poll()
        self.poller.register(pipe_fd, select.POLLIN | select.POLLHUP | select.POLLERR)
        self.poller.register(pidfd, select.POLLIN)

    def poll_once(self, boot, generation):
        try:
            now = time.monotonic_ns()
            if self.stream.tick(now, boot, generation) == "containment_required":
                return self.stream.fail()
            require(lab.identity(os.fstat(self.pipe)) == self.pipe_identity,
                    "readback_pipe_identity_changed")
            events = self.poller.poll(0)
            for fd, flags in events:
                if fd == self.pidfd or fd != self.pipe or flags & (
                        select.POLLHUP | select.POLLERR | select.POLLNVAL):
                    return self.stream.fail()
            for fd, flags in events:
                if flags & select.POLLIN:
                    data = os.read(fd, MAX_FRAME)
                    if not data:
                        return self.stream.fail()
                    if self.stream.feed(data, time.monotonic_ns(), boot,
                                        generation) == "containment_required":
                        return self.stream.fail()
            return self.stream.tick(time.monotonic_ns(), boot, generation)
        except Exception:
            return self.stream.fail()


def run():
    raise lab.Blocked("preparation_only_execution_blocked")


if __name__ == "__main__":
    run()
