"""5C2b3d offline scheduling candidate. No process or network admission."""
import copy
import re

import closed_only_3a as lab
import probe_evidence_3a as evidence
import owned_witness_3a as witness

EXECUTION_READY = False
START_NS = 5_000_000_000
SEND_NS = 1_000_000_000
SKEW_NS = 100_000_000
RECEIVE_NS = 3_000_000_000
EXIT_NS = 2_000_000_000


def admit():
    lab.require(EXECUTION_READY, "preparation_only_execution_blocked")
    witness.require_phase_handoff()
    raise lab.Blocked("scheduler_watchdog_not_proven")


class Schedule:
    """Pure owner-clock transition model; timestamps are not authenticated.

    Future independent watchdog must enforce both absolute deadlines;
    tick() alone cannot protect a stalled owner.
    """
    def __init__(self, case, phase, nonce, now):
        self.plan = evidence.case_plan(case)
        lab.require(phase in witness.PHASES and type(nonce) is str
                    and re.fullmatch("[0-9a-f]{32}", nonce) is not None
                    and type(now) is int and now >= 0, "invalid_schedule")
        self.binding = (case, phase, nonce)
        self.state = "waiting_receiver"
        self.last = now
        self.receiver_deadline = now + START_NS
        self.sender_deadline = None
        self.ready = None
        self.sender_done = False
        self.receiver_done = False

    def tick(self, now):
        try:
            lab.require(self.state not in ("failed", "complete")
                        and type(now) is int and now >= self.last,
                        "schedule_clock_or_latch")
            self.last = now
            lab.require(self.receiver_done or now < self.receiver_deadline,
                        "receiver_deadline")
            lab.require(self.sender_deadline is None or self.sender_done
                        or now < self.sender_deadline, "sender_deadline")
        except Exception:
            self.state = "failed"
            raise

    def event(self, binding, kind, observed, now):
        try:
            self.tick(now)
            lab.require(binding == self.binding and type(observed) is int
                        and 0 <= observed <= now and now - observed <= SKEW_NS,
                        "schedule_binding_or_skew")
            if kind == "receiver_ready":
                lab.require(self.state == "waiting_receiver", "unexpected_receiver_ready")
                self.ready = observed
                self.receiver_deadline = observed + RECEIVE_NS + EXIT_NS
                self.sender_deadline = min(now + SEND_NS, observed + RECEIVE_NS)
                self.state = "sender_candidate"
                return "sender_candidate_not_permission"
            if kind == "sender_complete":
                lab.require(self.state == "sender_candidate" and not self.sender_done
                            and self.ready <= observed < self.sender_deadline,
                            "unexpected_sender_completion")
                self.sender_done = True
            elif kind == "receiver_complete":
                lab.require(self.state == "sender_candidate" and self.sender_done
                            and not self.receiver_done
                            and observed >= self.ready + RECEIVE_NS,
                            "unexpected_receiver_completion")
                self.receiver_done = True
            else:
                raise lab.Blocked("unexpected_schedule_event")
            if self.sender_done and self.receiver_done:
                self.state = "complete"
                return "offline_schedule_complete_not_evidence"
            return "offline_schedule_pending"
        except Exception:
            self.state = "failed"
            raise
