"""5C3 offline authenticated phase protocol. No live handoff authority."""
import hashlib
import hmac
import json
import re

import closed_only_3a as lab

EXECUTION_READY = False
PHASES = ("down_verified", "up_requested", "up_verified", "down_requested", "down_verified_final")
PARTIES = ("owner", "owner", "observer", "owner", "observer")
MAX_MESSAGE = 2048


def require_phase_handoff():
    raise lab.Blocked("authenticated_phase_handoff_not_proven")


def admit():
    lab.require(EXECUTION_READY, "preparation_only_execution_blocked")
    require_phase_handoff()


def canonical(frame):
    raw = json.dumps(frame, sort_keys=True, separators=(",", ":"), ensure_ascii=True,
                     allow_nan=False).encode("ascii")
    lab.require(len(raw) <= MAX_MESSAGE, "handoff_message_overflow")
    return raw


class NonceRegistry:
    """In-memory fixture replay guard. Not durable or cross-process."""
    def __init__(self):
        self._used = set()

    def reserve(self, nonce):
        lab.require(nonce not in self._used, "handoff_nonce_reused")
        self._used.add(nonce)


class HandoffLedger:
    """Offline HMAC fixture verifier with distinct party keys.

    Real key provisioning, peer authentication, independently observed
    state, durable replay prevention and actual phase actions are absent.
    This object must never be used as a runtime authorization token.
    """
    def __init__(self, keys, boot, generation, approval_sha256, nonce, *, registry):
        lab.require(type(keys) is dict and set(keys) == {"owner", "observer"}
                    and all(type(k) is bytes and len(k) == 32 for k in keys.values())
                    and keys["owner"] != keys["observer"], "invalid_handoff_keys")
        lab.require(type(boot) is str and 0 < len(boot) <= 64
                    and type(generation) is int and generation > 0
                    and type(approval_sha256) is str
                    and re.fullmatch("[0-9a-f]{64}", approval_sha256) is not None
                    and type(nonce) is str
                    and re.fullmatch("[0-9a-f]{32}", nonce) is not None,
                    "invalid_handoff_binding")
        lab.require(type(registry) is NonceRegistry, "invalid_nonce_registry")
        registry.reserve(nonce)
        self.keys = dict(keys)
        self.binding = {"boot": boot, "generation": generation,
                        "approval_sha256": approval_sha256, "nonce": nonce}
        self.sequence = 0
        self.previous = "0" * 64
        self.failed = False

    def accept(self, frame, tag):
        try:
            lab.require(not self.failed and self.sequence < len(PHASES),
                        "handoff_latched")
            lab.require(type(frame) is dict and set(frame) ==
                        set(self.binding) | {"sequence", "phase", "party", "previous"},
                        "invalid_handoff_frame")
            lab.require(all(type(frame[k]) is type(v) and frame[k] == v
                            for k, v in self.binding.items())
                        and type(frame["sequence"]) is int
                        and frame["sequence"] == self.sequence + 1
                        and frame["phase"] == PHASES[self.sequence]
                        and frame["party"] == PARTIES[self.sequence]
                        and frame["previous"] == self.previous,
                        "handoff_binding_or_order_mismatch")
            raw = canonical(frame)
            expected = hmac.digest(self.keys[PARTIES[self.sequence]],
                                   b"stemic-3a-handoff-v1\\x00" + raw, "sha256")
            lab.require(type(tag) is bytes and len(tag) == 32
                        and hmac.compare_digest(tag, expected), "handoff_authentication_failed")
            self.previous = hashlib.sha256(raw + tag).hexdigest()
            self.sequence += 1
            return "offline_handoff_candidate_not_permission"
        except Exception:
            self.failed = True
            raise
