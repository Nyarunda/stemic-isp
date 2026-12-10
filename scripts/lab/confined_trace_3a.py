"""Offline candidate only. No tracer launch, attach, or live evidence authority."""
import closed_only_3a as lab
import witness_3a as witness
import witness_acquisition_3a as acquisition
import owned_witness_3a as owned_window
import probe_evidence_3a as evidence

EXECUTION_READY = False
MAX_BYTES = 8192
STARTUP_NS = 5_000_000_000
EXIT_NS = 2_000_000_000
TRACE_ROLES = tuple("trace:" + case for case in evidence.CASE_IDS
                    if evidence.case_plan(case)["hook"] == "output")


def gate():
    lab.require(EXECUTION_READY, "preparation_only_execution_blocked")
    acquisition.gate()


def require_phase_handoff():
    raise lab.Blocked("trace_phase_handoff_not_implemented")


def admit(*args, **kwargs):
    # No reservation, descriptor acquisition or process creation.
    require_phase_handoff()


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

    def _time(self, now):
        lab.require(not self.failed and not self.finished and lab.integer(now)
                    and self.last <= now,
                    "trace_deadline_or_latch")
        limit = (self.start + STARTUP_NS if self.ready_ns is None else
                 self.ready_ns + evidence.MAX_CASE_NS if self.end_ns is None else
                 self.end_ns + EXIT_NS)
        lab.require(now <= limit, "trace_deadline")
        self.last = now

    def ready(self, frame, now):
        try:
            self._time(now)
            lab.require(self.ready_ns is None and type(frame) is dict
                        and set(frame) == {"event", "binding", "payload"}
                        and frame["event"] == "tracer_ready"
                        and frame["binding"] == self.binding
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


if __name__ == "__main__":
    require_phase_handoff()
