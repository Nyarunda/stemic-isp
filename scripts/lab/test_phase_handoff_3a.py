"""Offline handoff authentication and replay regression tests."""
import hmac
import unittest
from unittest.mock import patch

import closed_only_3a as lab
import confined_trace_3a as trace
import phase_handoff_3a as model


KEYS = {"owner": b"A" * 32, "observer": b"B" * 32}
BOOT = "fixture-boot"
APPROVAL = "a" * 64
NONCE = "b" * 32
DOMAIN = b"stemic-3a-handoff-v1\x00"


def sign(frame, key=None):
    return hmac.digest(KEYS[frame["party"]] if key is None else key,
                       DOMAIN + model.canonical(frame), "sha256")


class HandoffTests(unittest.TestCase):
    def setUp(self):
        self.registry = model.NonceRegistry()
        self.ledger = self.new_ledger()

    def new_ledger(self, nonce=NONCE):
        return model.HandoffLedger(KEYS, BOOT, 1, APPROVAL, nonce,
                                   registry=self.registry)

    def frame(self):
        i = self.ledger.sequence
        return dict(self.ledger.binding, sequence=i + 1,
                    phase=model.PHASES[i], party=model.PARTIES[i],
                    previous=self.ledger.previous)

    def reject(self, frame, tag, code):
        with self.assertRaisesRegex(lab.Blocked, code):
            self.ledger.accept(frame, tag)
        self.assertTrue(self.ledger.failed)
        with self.assertRaisesRegex(lab.Blocked, "handoff_latched"):
            self.ledger.accept(frame, tag)

    def test_wrong_key(self):
        frame = self.frame()
        self.reject(frame, sign(frame, KEYS["observer"]),
                    "handoff_authentication_failed")

    def test_modified_message(self):
        frame = self.frame()
        modified = dict(frame, previous="f" * 64)
        self.reject(modified, sign(frame), "handoff_binding_or_order_mismatch")

    def test_wrong_binding_even_when_signed(self):
        frame = dict(self.frame(), generation=2)
        self.reject(frame, sign(frame), "handoff_binding_or_order_mismatch")

    def test_truncated_or_malformed_tag(self):
        for tag in (b"", b"A" * 31, b"A" * 33, "a" * 64, None):
            with self.subTest(tag=tag):
                self.registry = model.NonceRegistry()
                self.ledger = self.new_ledger()
                self.reject(self.frame(), tag, "handoff_authentication_failed")

    def test_reused_nonce_shared_registry(self):
        with self.assertRaisesRegex(lab.Blocked, "handoff_nonce_reused"):
            self.new_ledger()
        self.new_ledger("c" * 32)

    def test_skipped_sequence(self):
        frame = dict(self.frame(), sequence=2)
        self.reject(frame, sign(frame), "handoff_binding_or_order_mismatch")

    def test_out_of_order_phase(self):
        frame = dict(self.frame(), phase="up_requested")
        self.reject(frame, sign(frame), "handoff_binding_or_order_mismatch")

    def test_repeated_message(self):
        frame = self.frame()
        tag = sign(frame)
        self.ledger.accept(frame, tag)
        self.reject(frame, tag, "handoff_binding_or_order_mismatch")

    def test_constant_time_comparison_called(self):
        frame = self.frame()
        tag = sign(frame)
        with patch.object(model.hmac, "compare_digest",
                          wraps=hmac.compare_digest) as compare:
            self.ledger.accept(frame, tag)
            compare.assert_called_once_with(tag, tag)

    def test_valid_transcript_never_authorizes(self):
        for _ in model.PHASES:
            frame = self.frame()
            self.assertEqual(self.ledger.accept(frame, sign(frame)),
                             "offline_handoff_candidate_not_permission")
        self.assertEqual(self.ledger.sequence, len(model.PHASES))
        self.assertFalse(model.EXECUTION_READY)
        with self.assertRaises(lab.Blocked):
            model.admit()
        for refusal in (model.require_phase_handoff, trace.require_phase_handoff):
            with self.assertRaises(lab.Blocked):
                refusal()
        with patch.object(model, "EXECUTION_READY", True):
            with self.assertRaisesRegex(lab.Blocked, "authenticated_phase_handoff_not_proven"):
                model.admit()
        with self.assertRaisesRegex(lab.Blocked, "handoff_latched"):
            self.ledger.accept(frame, sign(frame))

    def test_domain_separator_is_nul(self):
        self.assertEqual(DOMAIN[-1:], bytes([0]))
        self.assertEqual(DOMAIN[:-1], b"stemic-3a-handoff-v1")
        frame = self.frame()
        legacy_tag = hmac.digest(KEYS["owner"],
                                 b"stemic-3a-handoff-v1" + bytes([92]) + b"x00"
                                 + model.canonical(frame), "sha256")
        self.reject(frame, legacy_tag, "handoff_authentication_failed")
