"""Offline candidate only. No tracer launch, attach, or live evidence authority."""
import closed_only_3a as lab
import witness_3a as witness
import witness_acquisition_3a as acquisition
import owned_witness_3a as owned_window
import probe_evidence_3a as evidence

EXECUTION_READY = False
MAX_BYTES = 8192
TRACE_ROLES = tuple("trace:" + case for case in evidence.CASE_IDS
                    if evidence.case_plan(case)["hook"] == "output")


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
        self.raw = bytearray()
        self.failed = False
        self.finished = False

    def _time(self, now):
        lab.require(not self.failed and not self.finished and lab.integer(now)
                    and self.last <= now and now - self.start <= evidence.MAX_CASE_NS,
                    "trace_deadline_or_latch")
        self.last = now

    def feed(self, chunk, now):
        try:
            self._time(now)
            lab.require(type(chunk) is bytes and 0 < len(chunk)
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
            lab.require(owned_window.binding(approval, p) == self.binding,
                        "trace_binding_changed")
            candidate = acquisition.review_trace_result(
                approval, p["case"], p["phase"], p["nonce"], bytes(self.raw),
                sender_attempts, self.start, now)
            self.finished = True
            return candidate
        except Exception:
            self.failed = True
            raise


if __name__ == "__main__":
    require_phase_handoff()
