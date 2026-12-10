"""Exercise owner composition only with test-local gate substitutions."""
from contextlib import ExitStack
import hashlib
import hmac
import unittest
from unittest.mock import patch

import runtime_owner_3a as owner


class OwnerContractTests(unittest.TestCase):
    def fixture(self):
        w = owner.writer_model.TraceWriter("tracer", 3, (1, 20),
                                           frozenset({("tracer", 3)}))
        identity = (123, 456)
        life = owner.lifecycle_model.TraceeLifecycle(identity)
        watchdog = owner.watchdog_model.Watchdog(
            10, lambda: 0, identity=identity,
            recheck=lambda _: True, kill=lambda _: True)
        keys = {"owner": b"A" * 32, "observer": b"B" * 32}
        handoff = owner.handoff_model.HandoffLedger(
            keys, "fixture-boot", 1, "a" * 64, "b" * 32,
            registry=owner.handoff_model.NonceRegistry())
        frames = []
        previous = "0" * 64
        for i, (phase, party) in enumerate(zip(owner.handoff_model.PHASES,
                                               owner.handoff_model.PARTIES), 1):
            frame = dict(handoff.binding, sequence=i, phase=phase,
                         party=party, previous=previous)
            raw = owner.handoff_model.canonical(frame)
            tag = hmac.digest(keys[party], b"stemic-3a-handoff-v1\x00" + raw, "sha256")
            frames.append((frame, tag))
            previous = hashlib.sha256(raw + tag).hexdigest()
        state = owner.lifecycle_model.State
        return dict(writer=w, descriptors=(owner.writer_model.Descriptor(
            "tracer", 3, (1, 20), True, True),), lifecycle=life,
            transitions=((state.BOUND, identity), (state.RUNNING, identity)),
            watchdog=watchdog, plan=owner.plan_model.build_plan(w),
            handoff=handoff, frames=tuple(frames))

    def test_actual_models_called_on_owner_candidate_path(self):
        data = self.fixture()
        # Only this offline test substitutes gates. No runtime authority.
        with ExitStack() as stack:
            stack.enter_context(patch.object(owner, "require_trace_contracts"))
            stack.enter_context(patch.object(owner, "gate"))
            audit = stack.enter_context(patch.object(owner.writer_model.TraceWriter,
                "audit", autospec=True, side_effect=owner.writer_model.TraceWriter.audit))
            validate = stack.enter_context(patch.object(owner.plan_model,
                "validate_plan", wraps=owner.plan_model.validate_plan))
            transition = stack.enter_context(patch.object(data["lifecycle"],
                "transition", wraps=data["lifecycle"].transition))
            tick = stack.enter_context(patch.object(data["watchdog"],
                "tick", wraps=data["watchdog"].tick))
            accept = stack.enter_context(patch.object(data["handoff"],
                "accept", wraps=data["handoff"].accept))
            with self.assertRaisesRegex(owner.lab.Blocked, "owner_trace_runtime_not_proven"):
                owner.start_trace_owner(data)
            audit.assert_called_once_with(data["writer"], data["descriptors"])
            validate.assert_called_once_with(data["plan"])
            self.assertEqual(transition.call_count, 2)
            tick.assert_called_once_with()
            self.assertEqual(accept.call_count, len(owner.handoff_model.PHASES))
        self.assertEqual(data["handoff"].sequence, len(owner.handoff_model.PHASES))
        self.assertIs(data["lifecycle"].state, owner.lifecycle_model.State.RUNNING)
        self.assertIsNone(data["watchdog"].result)

    def test_clean_models_cannot_bypass_real_refusal(self):
        data = self.fixture()
        with patch.object(owner, "review_trace_contracts",
                          return_value="offline_owner_contracts_not_permission") as clean:
            with self.assertRaisesRegex(owner.lab.Blocked, "trace_phase_handoff_not_implemented"):
                owner.start_trace_owner(data)
            clean.assert_not_called()
        self.assertEqual(data["handoff"].sequence, 0)
        self.assertIs(data["lifecycle"].state, owner.lifecycle_model.State.SPAWNED)

    def test_each_refusal_blocks_before_models(self):
        cases = (
            ("require_phase_handoff", "trace_phase_handoff_not_implemented"),
            ("require_kernel_confinement", "trace_kernel_confinement_not_implemented"),
            ("require_exclusive_writer", "trace_exclusive_writer_not_proven"),
        )
        for index, (name, code) in enumerate(cases):
            with self.subTest(name=name), ExitStack() as stack:
                for earlier, _ in cases[:index]:
                    stack.enter_context(patch.object(owner.trace, earlier))
                review = stack.enter_context(patch.object(owner, "review_trace_contracts"))
                with self.assertRaisesRegex(owner.lab.Blocked, code):
                    owner.start_trace_owner({})
                review.assert_not_called()
        self.assertIs(owner.EXECUTION_READY, False)

    def test_bad_writer_stops_before_lifecycle(self):
        data = self.fixture()
        data["descriptors"] = ()
        with patch.object(owner, "require_trace_contracts"), patch.object(owner, "gate"):
            with self.assertRaisesRegex(owner.lab.Blocked, "owner_writer_audit_failed"):
                owner.start_trace_owner(data)
        self.assertIs(data["lifecycle"].state, owner.lifecycle_model.State.SPAWNED)
        self.assertEqual(data["handoff"].sequence, 0)
