"""Synthetic packet and stream fixtures only; no real sockets or trace."""
import hashlib
import ipaddress
import json
import socket
import struct
import unittest
from unittest.mock import MagicMock, patch

import closed_only_3a as lab
import probe_evidence_3a as evidence
import probe_udp_3a as probe
import readback_stream_3a as stream
import witness_3a as witness
from test_fixture_network_3a import fixture
from test_probe_evidence_3a import counters, readback


def plan(case="v4-input-left", phase="denied"):
    a, _, _, _ = fixture()
    return witness.witness_plan(a, case, phase, "a" * 32)


def packet(p, seq=1):
    data = probe.payload(p["case"], p["phase"], p["nonce"], seq)
    udp = struct.pack("!HHHH", probe.SOURCE_PORT, probe.PORT, len(data) + 8, 0) + data
    src, dst = (ipaddress.ip_address(p[k]).packed for k in ("source", "destination"))
    if p["family"] == 4:
        header = struct.pack("!BBHHHBBH", 0x45, 0, 20 + len(udp), 0, 0,
                             64, socket.IPPROTO_UDP, 0)
    else:
        header = struct.pack("!IHBB", 6 << 28, len(udp), socket.IPPROTO_UDP, 64)
    return header + src + dst + udp


def packet_address(p):
    return (p["ifname"], witness.ETHERTYPES[p["family"]], witness.PACKET_HOST, 1, b"")


def trace_fixture(p):
    binding = {k: p[k] for k in ("namespace", "ifname", "ifindex", "sender")}
    binding["socket_fd"] = 3
    size = 16 if p["family"] == 4 else 28
    source = witness.sockaddr_text(p["family"], p["source"], probe.SOURCE_PORT)[0]
    dest = witness.sockaddr_text(p["family"], p["destination"], probe.PORT)[1]
    lines = [f"bind(3, {source}, {size}) = 0"]
    for n in range(1, 4):
        payload = witness.hex_string(probe.payload(p["case"], p["phase"], p["nonce"], n))
        lines.append(f"sendto(3, {payload}, 32, 0, {dest}, {size}) = -1 EPERM (Operation not permitted)")
    return ("\n".join(lines) + "\n").encode(), binding


def sample(seq=1, start=10, end=20, phase="up"):
    value = readback(seq, start, end, counters())
    value["phase"] = phase
    if phase == "down":
        for carrier in value["carrier"].values():
            carrier.update(admin_up=False, carrier_up=False, operstate="DOWN")
    return value


def frame(value):
    return json.dumps(value).encode() + b"\n"


class WitnessTests(unittest.TestCase):
    def test_fixed_targets_all_cases_and_phases(self):
        for case in evidence.CASE_IDS:
            for phase in probe.PHASES:
                p = plan(case, phase)
                c = evidence.case_plan(case)
                if phase != "denied":
                    self.assertEqual(p["mode"], "ingress")
                    self.assertEqual(p["pin"], probe.ENDPOINT_PINS[c["control_receiver"]])
                elif c["hook"] == "output":
                    self.assertEqual(p["mode"], "syscall")
                    self.assertEqual(p["ifname"], "sl3a_" + case.rsplit("-", 1)[1])
                else:
                    self.assertEqual((p["pin"], p["ifname"]), ("resource.net", c["ingress"]))

    def test_ingress_same_addresses_wrong_namespace_or_index_refused(self):
        p = plan()
        d = packet(p)
        self.assertEqual(witness.accept_ingress(p, p["namespace"], p["ifindex"],
                                                packet_address(p), d), 1)
        for ns, idx, name in (([1, 99], p["ifindex"], p["ifname"]),
                              (p["namespace"], p["ifindex"] + 1, p["ifname"]),
                              (p["namespace"], p["ifindex"], "sl3a_cr")):
            meta = (name, *packet_address(p)[1:])
            with self.assertRaises(lab.Blocked):
                witness.accept_ingress(p, ns, idx, meta, d)
        # Control and resource use the same documentation address pair;
        # a control socket cannot certify a resource observation.
        control = plan(phase="control_before")
        self.assertEqual((control["source"], control["destination"]),
                         (p["source"], p["destination"]))
        with self.assertRaises(lab.Blocked):
            witness.accept_ingress(p, control["namespace"], p["ifindex"],
                                   packet_address(p), d)

    def test_dual_stack_exact_payload_and_direction(self):
        for case in ("v4-forward-right", "v6-input-left"):
            p = plan(case)
            data = packet(p, 2)
            self.assertEqual(witness.decode_datagram(data, p), 2)
            wrong = bytearray(data)
            wrong[-1] ^= 1
            for invalid in (data[:-1], data + b"x", bytes(wrong)):
                with self.assertRaises(lab.Blocked):
                    witness.decode_datagram(invalid, p)
            meta = list(packet_address(p))
            meta[2] = 4  # outgoing
            with self.assertRaises(lab.Blocked):
                witness.accept_ingress(p, p["namespace"], p["ifindex"], tuple(meta), data)

    def test_fragment_or_ipv6_extension_is_inconclusive(self):
        p = plan()
        data = bytearray(packet(p))
        data[6] = 0x20
        with self.assertRaises(lab.Blocked):
            witness.decode_datagram(bytes(data), p)
        p = plan("v6-forward-right")
        data = bytearray(packet(p))
        data[6] = 44
        with self.assertRaises(lab.Blocked):
            witness.decode_datagram(bytes(data), p)

    def test_complete_sequence_required(self):
        p = plan()
        for observed in ([1, 2], [1, 1, 3], [1, 2, 3, 4]):
            with self.assertRaises(lab.Blocked):
                witness.witness_frame(p, 10, 20, observed)
        self.assertEqual(witness.witness_frame(p, 10, 20, [3, 1, 2])["observed"], [1, 2, 3])

    def test_independent_output_trace_exact_arguments_results_and_source_bind(self):
        for case in ("v4-output-left", "v6-output-right"):
            p = plan(case)
            raw, binding = trace_fixture(p)
            records = witness.parse_trace(p, raw, binding)
            attempts = [{"sequence": n, "result": "local_permission_denied"} for n in range(1, 4)]
            result = witness.complete_output_trace(p, records, binding, attempts, 10, 20)
            self.assertEqual(result["ingress"], "local_send_syscall")
            self.assertEqual(result["observed"], [1, 2, 3])
            self.assertNotIn("-p", witness.trace_plan(p))
            for bad in (raw[:-1], raw.replace(b"bind(3", b"bind(4"),
                        raw.replace(b"sendto(3", b"sendto(4"),
                        raw.replace(b"EPERM (Operation not permitted)", b"ENETUNREACH"),
                        raw + b"unexpected\n"):
                with self.assertRaises(lab.Blocked):
                    witness.parse_trace(p, bad, binding)
            wrong = dict(binding, namespace=[1, 99])
            with self.assertRaises(lab.Blocked):
                witness.parse_trace(p, raw, wrong)
            attempts[0]["result"] = "sent"
            with self.assertRaises(lab.Blocked):
                witness.complete_output_trace(p, records, binding, attempts, 10, 20)

    def test_mock_receive_rejects_loss_or_early_timeout(self):
        a, _, _, _ = fixture()
        a.update(witness_reviewed=True, probe_topology_reviewed=True,
                 witness_sha256=hashlib.sha256(b"fixture").hexdigest())
        p = witness.witness_plan(a, "v4-input-left", "denied", "a" * 32)
        for fault in ("none", "drop", "early_timeout", "truncated", "wrong_cookie"):
            with self.subTest(fault=fault):
                sock = MagicMock()
                sock.family = socket.AF_PACKET
                sock.getsockname.return_value = packet_address(p)
                stats = iter((struct.pack("=II", 0, 0),
                              struct.pack("=II", 3, int(fault == "drop"))))
                def option(level, name, *args):
                    if (level, name) == (socket.SOL_SOCKET, socket.SO_TYPE):
                        return socket.SOCK_DGRAM
                    if (level, name) == (socket.SOL_SOCKET, witness.SO_NETNS_COOKIE):
                        return struct.pack("=Q", 99 if fault == "wrong_cookie" else 7)
                    if (level, name) == (witness.SOL_PACKET, witness.PACKET_STATISTICS):
                        return next(stats)
                    raise AssertionError("unexpected socket option")
                sock.getsockopt.side_effect = option
                clock = [100]
                seq = [0]
                def receive(_size):
                    if seq[0] == 3:
                        if fault != "early_timeout":
                            clock[0] = 100 + witness.CAPTURE_NS
                        raise socket.timeout()
                    seq[0] += 1
                    clock[0] += 100
                    return (packet(p, seq[0]), [],
                            socket.MSG_TRUNC if fault == "truncated" else 0,
                            packet_address(p))
                sock.recvmsg.side_effect = receive
                ready = MagicMock()
                # Entire adapter is mocked; no real descriptor, file or
                # clock is used and no execution switch is changed.
                with patch.object(witness, "require_capture_gate"), \
                        patch.object(lab, "validate_approval"), \
                        patch.object(witness, "Path") as path, \
                        patch.object(witness.time, "monotonic_ns", side_effect=lambda: clock[0]):
                    path.return_value.read_bytes.return_value = b"fixture"
                    args = (a, p["case"], p["phase"], p["nonce"], sock,
                            lambda: (p["namespace"], p["ifname"], p["ifindex"], 7), ready)
                    if fault == "none":
                        result = witness.receive_ingress(*args)
                        self.assertEqual(result["observed"], [1, 2, 3])
                        ready.assert_called_once_with(100)
                    else:
                        with self.assertRaises(lab.Blocked):
                            witness.receive_ingress(*args)

    def test_ingress_interlock_before_descriptor_use(self):
        with patch.object(witness, "witness_plan") as target, \
                self.assertRaisesRegex(lab.Blocked, "preparation_only_execution_blocked"):
            witness.receive_ingress({}, "", "", "", None, None, None)
        target.assert_not_called()


class StreamTests(unittest.TestCase):
    def test_fragmented_frames_continuity_and_retention(self):
        s = stream.Stream("up", 1, 1, 0)
        self.assertEqual(s.tick(1, 1, 1), "waiting_for_independent_readback")
        raw = frame(sample())
        self.assertEqual(s.feed(raw[:20], 20, 1, 1), "waiting_for_independent_readback")
        self.assertEqual(s.feed(raw[20:], 21, 1, 1), "fresh_readback_not_permission")
        self.assertEqual(s.feed(frame(sample(2, 22, 30)), 31, 1, 1),
                         "fresh_readback_not_permission")
        retained = []
        self.assertEqual(s.retain_samples(lambda batch: retained.extend(batch) is None), 2)
        self.assertEqual([x["sequence"] for x in retained], [1, 2])
        self.assertEqual(s.ledger.last["sequence"], 2)

    def test_missing_reader_stale_or_dead_latches(self):
        s = stream.Stream("up", 1, 1, 0)
        self.assertEqual(s.tick(stream.STARTUP_NS, 1, 1), "containment_required")
        self.assertEqual(s.feed(frame(sample()), stream.STARTUP_NS + 1, 1, 1),
                         "containment_required")
        for mode in ("dead", "stale", "boot", "generation", "clock"):
            s = stream.Stream("up", 1, 1, 0)
            s.feed(frame(sample()), 21, 1, 1)
            args = {"now_ns": 22, "boot": 1, "generation": 1, "child_alive": True}
            if mode == "dead":
                args["child_alive"] = False
            elif mode == "stale":
                args["now_ns"] = 20 + evidence.MAX_GAP_NS
            elif mode == "boot":
                args["boot"] = 2
            elif mode == "generation":
                args["generation"] = 2
            else:
                args["now_ns"] = 20
            self.assertEqual(s.tick(**args), "containment_required")
            self.assertEqual(s.tick(23, 1, 1), "containment_required")

    def test_invalid_frames_sequence_and_phase(self):
        for bad in (b'{"event":"observer_heartbeat_not_proof"}\n',
                    b'{"event":1,"event":2}\n', b"x" * (stream.MAX_FRAME + 1),
                    frame(sample(2)), frame(sample(phase="down"))):
            s = stream.Stream("up", 1, 1, 0)
            self.assertEqual(s.feed(bad, 21, 1, 1), "containment_required")
        s = stream.Stream("up", 1, 1, 0)
        s.feed(frame(sample()), 21, 1, 1)
        self.assertEqual(s.feed(frame(sample()), 22, 1, 1), "containment_required")

    def test_carrier_and_retention_are_required(self):
        s = stream.Stream("down", 1, 1, 0)
        value = sample(phase="down")
        value["carrier"]["sl3a_left"]["carrier_up"] = True
        self.assertEqual(s.feed(frame(value), 21, 1, 1), "containment_required")
        s = stream.Stream("up", 1, 1, 0)
        with patch.object(stream, "MAX_SAMPLES", 1):
            s.feed(frame(sample()), 21, 1, 1)
            self.assertEqual(s.feed(frame(sample(2, 22, 30)), 31, 1, 1),
                             "containment_required")

    def test_uncertain_retention_latches_without_discard(self):
        s = stream.Stream("up", 1, 1, 0)
        s.feed(frame(sample()), 21, 1, 1)
        with self.assertRaises(lab.Blocked):
            s.retain_samples(lambda batch: False)
        self.assertEqual(len(s.samples), 1)
        self.assertEqual(s.tick(22, 1, 1), "containment_required")

    def test_bound_reader_gate_and_fixed_launch_plan(self):
        self.assertEqual(stream.launch_plan("up")[-1], "evidence-up")
        with self.assertRaises(lab.Blocked):
            stream.launch_plan("arbitrary")
        with patch.object(stream.os, "fstat") as fstat, \
                self.assertRaisesRegex(lab.Blocked, "preparation_only_execution_blocked"):
            stream.BoundReader(None, 3, 4)
        fstat.assert_not_called()


if __name__ == "__main__":
    unittest.main()
