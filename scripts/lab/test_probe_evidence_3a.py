"""Pure fixture tests; no packets, sockets, namespace entry or VM access."""
import copy
import unittest
from unittest.mock import patch

import closed_only_3a as lab
import probe_evidence_3a as e
import probe_udp_3a as udp


def counters():
    return {hook: {"packets": 0, "bytes": 0} for hook in e.HOOKS}


def readback(seq, start, end, counts):
    return {"event": "independent_closed_readback", "owner_self_review": True,
            "sequence": seq, "started_ns": start, "finished_ns": end,
            "phase": "up", "counters": copy.deepcopy(counts),
            "carrier": {n: {"admin_up": True, "carrier_up": True, "operstate": "UP"}
                        for n in ("sl3a_left", "sl3a_right")}}


def case_fixture(case):
    plan = e.case_plan(case)
    windows = {}
    for i, phase in enumerate(udp.PHASES, 1):
        control = phase != "denied"
        windows[phase] = {
            "phase": phase, "nonce": f"{i:032x}", "family": plan["family"],
            "sender": plan["control_sender" if control else "sender"],
            "receiver": plan["control_receiver" if control else "receiver"],
            "started_ns": i * 100, "finished_ns": i * 100 + 10,
            "attempts": [{"sequence": n, "result": "sent"} for n in range(1, 4)],
            "received": [1, 2, 3] if control else [],
            "receiver_ready": True, "receiver_completed": True,
            "observer_completed": True,
            "ingress": "control" if control else (plan["ingress"] or "local_send_syscall"),
            "observed": [1, 2, 3],
        }
    first = counters()
    second = counters()
    second[plan["hook"]] = {"packets": 3,
                            "bytes": 3 * ((20 if plan["family"] == 4 else 40) + 40)}
    windows.update(readbacks=[readback(1, 150, 160, first),
                             readback(2, 250, 260, second)],
                   management_before=True, management_after=True)
    return windows


class EvidenceTests(unittest.TestCase):
    def test_full_dual_stack_hook_direction_matrix(self):
        self.assertEqual(len(e.CASE_IDS), 12)
        for case in e.CASE_IDS:
            with self.subTest(case=case):
                result = e.evaluate_case(case, case_fixture(case))
                self.assertEqual(result["result"], "candidate_denial_evidence")
                self.assertEqual(result["positive_controls_delivered"], 6)

    def test_missing_packet_is_not_denial(self):
        case = "v4-forward-left"
        for field, value in (("observed", []), ("receiver_ready", False),
                             ("receiver_completed", False), ("observer_completed", False),
                             ("attempts", []), ("received", [1])):
            fixture = case_fixture(case)
            fixture["denied"][field] = value
            with self.subTest(field=field), self.assertRaises(lab.Blocked):
                e.evaluate_case(case, fixture)
        for phase in ("control_before", "control_after"):
            fixture = case_fixture(case)
            fixture[phase]["received"] = [1, 2]
            with self.assertRaises(lab.Blocked):
                e.evaluate_case(case, fixture)

    def test_counter_exactness_and_route_error(self):
        case = "v6-output-right"
        for packets in (0, 2, 4):
            fixture = case_fixture(case)
            fixture["readbacks"][-1]["counters"]["output"]["packets"] = packets
            with self.assertRaises(lab.Blocked):
                e.evaluate_case(case, fixture)
        fixture = case_fixture(case)
        fixture["readbacks"][-1]["counters"]["input"]["packets"] = 1
        with self.assertRaises(lab.Blocked):
            e.evaluate_case(case, fixture)
        fixture = case_fixture(case)
        fixture["denied"]["attempts"][0]["result"] = "route_error"
        with self.assertRaises(lab.Blocked):
            e.evaluate_case(case, fixture)
        fixture["denied"]["attempts"][0]["result"] = "local_permission_denied"
        self.assertEqual(e.evaluate_case(case, fixture)["attempts"], 3)

    def test_wrong_path_or_missing_management(self):
        case = "v4-input-right"
        fixture = case_fixture(case)
        fixture["denied"]["ingress"] = "sl3a_left"
        with self.assertRaises(lab.Blocked):
            e.evaluate_case(case, fixture)
        fixture = case_fixture(case)
        fixture["management_after"] = False
        with self.assertRaises(lab.Blocked):
            e.evaluate_case(case, fixture)
        fixture = case_fixture(case)
        fixture["readbacks"][0]["carrier"]["sl3a_left"]["carrier_up"] = False
        with self.assertRaises(lab.Blocked):
            e.evaluate_case(case, fixture)

    def test_readback_continuity_and_latch(self):
        a = readback(1, 10, 20, counters())
        ledger = e.ReadbackLedger()
        ledger.append(a, 21)
        a["counters"]["input"]["packets"] = 9
        self.assertEqual(ledger.last["counters"]["input"]["packets"], 0)
        self.assertTrue(ledger.tick(30))
        self.assertFalse(ledger.tick(20 + e.MAX_GAP_NS))
        with self.assertRaises(lab.Blocked):
            ledger.append(readback(2, 30, 40, counters()), 41)
        ledger = e.ReadbackLedger()
        ledger.append(readback(1, 10, 20, counters()), 21)
        with self.assertRaises(lab.Blocked):
            ledger.append(readback(3, 30, 40, counters()), 41)
        self.assertTrue(ledger.failed)

    def test_distinct_frame_binding(self):
        case, phase, nonce = "v4-input-left", "denied", "a" * 32
        def frame(kind, endpoint, stamp, **extra):
            return dict(event=kind, endpoint=endpoint, monotonic_ns=stamp,
                        case=case, phase=phase, nonce=nonce, owner_self_review=True, **extra)
        sender = frame("probe_send_complete", "left", 20,
                       attempts=[{"sequence": n, "result": "sent"} for n in range(1, 4)])
        ready = frame("probe_receiver_ready", "resource_left", 10)
        received = frame("probe_receive_complete", "resource_left", 30, received=[])
        witness = frame("independent_probe_witness_complete", "witness", 40,
                        ingress="sl3a_left", observed=[1, 2, 3], started_ns=1)
        self.assertEqual(e.assemble_window(case, phase, nonce, sender, ready, received,
                                          witness)["observed"], [1, 2, 3])
        witness["endpoint"] = "left"
        with self.assertRaises(lab.Blocked):
            e.assemble_window(case, phase, nonce, sender, ready, received, witness)

    def test_exact_payload(self):
        case, phase, nonce = "v6-forward-right", "denied", "b" * 32
        data = udp.payload(case, phase, nonce, 2)
        self.assertEqual(len(data), 32)
        self.assertEqual(udp.decode_payload(data, case, phase, nonce), 2)
        for bad in (data[:-1], data + b"x", udp.payload(case, "control_before", nonce, 2)):
            with self.assertRaises(lab.Blocked):
                udp.decode_payload(bad, case, phase, nonce)

    def test_interlocks_before_any_local_access(self):
        with patch.object(lab, "read_approval") as read, \
                patch.object(e, "snapshot") as snapshot, \
                self.assertRaisesRegex(lab.Blocked, "preparation_only_execution_blocked"):
            e.readback_loop("up")
        read.assert_not_called()
        snapshot.assert_not_called()
        with patch.object(lab, "read_approval") as read, \
                patch.object(udp.socket, "socket") as sock, \
                self.assertRaisesRegex(lab.Blocked, "preparation_only_execution_blocked"):
            udp.run("v4-input-left", "denied", "a" * 32, "send")
        read.assert_not_called()
        sock.assert_not_called()


if __name__ == "__main__":
    unittest.main()
