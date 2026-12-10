"""R06 independent synthetic probe witness preparation.

Only fixed 3A fixture paths. Capture consumes a separately provisioned,
receive-only packet descriptor; no raw socket creation, tracing attach,
privilege change, arbitrary target, forwarding or host networking.
The external lifecycle owner must establish provenance before use.
"""
import hashlib
import ipaddress
import re
import select
from pathlib import Path
import socket
import struct
import time

import closed_only_3a as lab
import fixture_network_3a as network
import probe_evidence_3a as evidence
import probe_udp_3a as probe

EXECUTION_READY = False
ETHERTYPES = {4: 0x0800, 6: 0x86dd}
PACKET_HOST = 0
SOL_PACKET = 263
PACKET_STATISTICS = 6
SO_NETNS_COOKIE = 71  # Linux; exact target-kernel behaviour must be tested
CAPTURE_NS = 6_000_000_000
MAX_FRAMES = 64


def require(condition, reason):
    lab.require(condition, reason)


def witness_plan(a, case, phase, nonce):
    """The capture identity is namespace + interface, never address alone."""
    probe.payload(case, phase, nonce, 1)
    entries = network.validate_manifest(a)
    plan, sender, receiver, bindings = probe.endpoint_pair(a, case, phase)
    if phase != "denied":
        target = receiver
        ingress = "control"
        mode = "ingress"
    elif plan["hook"] == "output":
        target = sender
        ingress = "local_send_syscall"
        mode = "syscall"
    else:
        target = "resource_" + plan["ingress"].rsplit("_", 1)[-1]
        ingress = plan["ingress"]
        mode = "ingress"
    entry = entries[target]
    return {
        "mode": mode, "ingress": ingress, "pin": entry["pin"],
        "namespace": list(entry["namespace"]), "ifname": entry["ifname"],
        "ifindex": entry["ifindex"], "family": plan["family"],
        "source": bindings[sender][1], "destination": bindings[receiver][1],
        "sender": sender, "case": case, "phase": phase, "nonce": nonce,
    }


def check_identity(plan, namespace, ifname, ifindex):
    require(namespace == plan["namespace"] and ifname == plan["ifname"]
            and lab.integer(ifindex) and ifindex == plan["ifindex"],
            "witness_interface_identity_mismatch")


def decode_datagram(data, plan):
    """Strict L3 parser for the fixed UDP fixture, no arbitrary decoding.

    Reject fragmentation, IPv4 options, IPv6 extensions and truncated or
    padded datagrams. The target fixture should produce none of these.
    """
    require(isinstance(data, bytes) and len(data) >= 28, "short_witness_packet")
    family = data[0] >> 4
    require(family == plan["family"], "witness_family_mismatch")
    if family == 4:
        require(data[0] == 0x45 and data[9] == socket.IPPROTO_UDP
                and struct.unpack_from("!H", data, 2)[0] == len(data)
                and not struct.unpack_from("!H", data, 6)[0] & 0xbfff,
                "unsupported_ipv4_witness_packet")
        offset = 20
        src, dst = data[12:16], data[16:20]
    else:
        require(len(data) >= 48 and data[6] == socket.IPPROTO_UDP
                and struct.unpack_from("!H", data, 4)[0] + 40 == len(data),
                "unsupported_ipv6_witness_packet")
        offset = 40
        src, dst = data[8:24], data[24:40]
    require(ipaddress.ip_address(src) == ipaddress.ip_address(plan["source"])
            and ipaddress.ip_address(dst) == ipaddress.ip_address(plan["destination"]),
            "witness_address_mismatch")
    sport, dport, length, _ = struct.unpack_from("!HHHH", data, offset)
    require(sport == probe.SOURCE_PORT and dport == probe.PORT
            and length == 40 and len(data) == offset + length,
            "witness_udp_binding_mismatch")
    return probe.decode_payload(data[offset + 8:], plan["case"], plan["phase"], plan["nonce"])


def accept_ingress(plan, namespace, ifindex, packet_address, data):
    """Packet socket metadata and pinned namespace must agree first."""
    require(plan["mode"] == "ingress"
            and isinstance(packet_address, tuple) and len(packet_address) == 5,
            "invalid_ingress_metadata")
    name, protocol, packet_type, _, _ = packet_address
    check_identity(plan, namespace, name, ifindex)
    require(protocol == ETHERTYPES[plan["family"]] and packet_type == PACKET_HOST,
            "wrong_ingress_direction_or_protocol")
    return decode_datagram(data, plan)


def complete_sequences(sequences):
    evidence.exact_sequences(sequences, range(1, evidence.COUNT + 1),
                             "incomplete_independent_attempts")
    return sorted(sequences)


def witness_frame(plan, started_ns, finished_ns, sequences):
    require(lab.integer(started_ns) and lab.integer(finished_ns)
            and started_ns < finished_ns
            and finished_ns - started_ns <= evidence.MAX_CASE_NS,
            "invalid_witness_window")
    return {"event": "independent_probe_witness_complete", "endpoint": "witness",
            "case": plan["case"], "phase": plan["phase"], "nonce": plan["nonce"],
            "owner_self_review": True, "monotonic_ns": finished_ns,
            "started_ns": started_ns, "ingress": plan["ingress"],
            "observed": complete_sequences(sequences)}


def validate_trace(plan, records, binding):
    """OUTPUT witness normalization from an independent child tracer.

    A future fixed direct-child tracing adapter must acquire the actual
    syscall arguments and result, not copy sender events. It must bind
    pidfd, namespace, socket FD and selected source/interface before
    tracing and verify the sender's termination. No attach API here.
    """
    require(plan["mode"] == "syscall", "wrong_trace_mode")
    require(set(binding) == {"namespace", "ifname", "ifindex", "sender", "socket_fd"}
            and binding["sender"] == plan["sender"]
            and lab.integer(binding["socket_fd"]) and binding["socket_fd"] > 2,
            "invalid_trace_binding")
    check_identity(plan, binding["namespace"], binding["ifname"], binding["ifindex"])
    require(isinstance(records, list) and len(records) == evidence.COUNT,
            "incomplete_syscall_trace")
    sequences = []
    results = []
    for record in records:
        require(set(record) == {"syscall", "socket_fd", "source", "source_port",
                                "destination", "port", "payload", "result"}
                and record["syscall"] == "sendto"
                and record["socket_fd"] == binding["socket_fd"]
                and record["source"] == plan["source"]
                and record["source_port"] == probe.SOURCE_PORT
                and record["destination"] == plan["destination"]
                and record["port"] == probe.PORT
                and record["result"] in ("sent", "local_permission_denied"),
                "unexpected_syscall_trace")
        sequence = probe.decode_payload(record["payload"], plan["case"],
                                        plan["phase"], plan["nonce"])
        sequences.append(sequence)
        results.append({"sequence": sequence, "result": record["result"]})
    require(sequences == list(range(1, evidence.COUNT + 1)), "trace_sequence_mismatch")
    return results


def trace_plan(plan):
    """Fixed future direct-child trace invocation, never attach to a PID.

    This is a plan only. A separately reviewed launcher must establish
    the sender namespace/UID, zero caps, child sandbox and dedicated
    trace pipe. Do not run strace from initial root or relax ptrace
    restrictions on an existing worker.
    """
    require(plan["mode"] == "syscall" and plan["phase"] == "denied"
            and evidence.case_plan(plan["case"])["hook"] == "output", "wrong_trace_mode")
    probe.payload(plan["case"], plan["phase"], plan["nonce"], 1)
    return ("/usr/bin/strace", "-qq", "-xx", "-s", "64", "-e", "trace=bind,sendto",
            "--", "/usr/bin/python3", "-E", "-s", "-B",
            "/opt/stemic-lab/3a/probe_udp_3a.py",
            plan["case"], plan["phase"], plan["nonce"], "send")


def hex_string(data):
    return '"' + "".join("\\x%02x" % value for value in data) + '"'


def sockaddr_text(family, address, port):
    # strace renders address helpers differently across releases; accept
    # only the exact approved canonical address, either literal or -xx.
    canonical = str(ipaddress.ip_address(address))
    quoted = ('"' + canonical + '"', hex_string(canonical.encode("ascii")))
    if family == 4:
        return tuple("{sa_family=AF_INET, sin_port=htons(%d), sin_addr=inet_addr(%s)}"
                     % (port, value) for value in quoted)
    return tuple("{sa_family=AF_INET6, sin6_port=htons(%d), sin6_flowinfo=htonl(0), "
                 "inet_pton(AF_INET6, %s, &sin6_addr), sin6_scope_id=0}"
                 % (port, value) for value in quoted)


def parse_trace(plan, raw, binding):
    """Strict bounded parser for candidate strace -qq -xx output.

    The independently owned tracer pipe, exact child and exit status
    must be authenticated by the future local adapter. Format differences
    on the target installation are inconclusive, not silently ignored.
    """
    require(plan["mode"] == "syscall" and isinstance(raw, bytes)
            and 0 < len(raw) <= 8192 and raw.endswith(b"\n"), "invalid_trace_bytes")
    lines = raw.decode("ascii").splitlines()
    require(len(lines) == evidence.COUNT + 1, "unexpected_trace_lines")
    fd = binding["socket_fd"]
    require(lab.integer(fd) and fd > 2, "invalid_trace_fd")
    size = 16 if plan["family"] == 4 else 28
    src = sockaddr_text(plan["family"], plan["source"], probe.SOURCE_PORT)
    dst = sockaddr_text(plan["family"], plan["destination"], probe.PORT)

    def split_result(line):
        match = re.fullmatch(r"(.+?)\s+=\s+(.+)", line)
        require(match is not None, "invalid_trace_line")
        return match.groups()

    call, result = split_result(lines[0])
    require(call in {f"bind({fd}, {addr}, {size})" for addr in src}
            and result == "0", "trace_source_bind_mismatch")
    records = []
    for sequence, line in enumerate(lines[1:], 1):
        call, result = split_result(line)
        payload = probe.payload(plan["case"], plan["phase"], plan["nonce"], sequence)
        encoded = hex_string(payload)
        require(call in {f"sendto({fd}, {encoded}, 32, 0, {addr}, {size})" for addr in dst},
                "trace_send_arguments_mismatch")
        outcomes = {"32": "sent", "-1 EPERM (Operation not permitted)": "local_permission_denied",
                    "-1 EACCES (Permission denied)": "local_permission_denied"}
        require(result in outcomes, "trace_send_result_uncertain")
        records.append({"syscall": "sendto", "socket_fd": fd,
                        "source": plan["source"], "source_port": probe.SOURCE_PORT,
                        "destination": plan["destination"], "port": probe.PORT,
                        "payload": payload, "result": outcomes[result]})
    validate_trace(plan, records, binding)
    return records


def complete_output_trace(plan, records, binding, sender_attempts, started_ns, finished_ns):
    results = validate_trace(plan, records, binding)
    require(results == sender_attempts, "sender_trace_result_mismatch")
    return witness_frame(plan, started_ns, finished_ns,
                         [item["sequence"] for item in results])


def require_capture_gate():
    require(EXECUTION_READY and network.EXECUTION_READY and evidence.EXECUTION_READY
            and probe.EXECUTION_READY and lab.EXECUTION_READY,
            "preparation_only_execution_blocked")


def ipv6_noise_hint(plan, namespace, index, address, data):
    """Diagnostic only: never count control traffic as a probe or ignore it.

    A plausible ICMPv6 control header is not validated neighbour evidence.
    No addresses, packet contents or host identities leave this function.
    """
    if (plan["family"] != 6 or not isinstance(address, tuple) or len(address) != 5
            or namespace != plan["namespace"] or index != plan["ifindex"]
            or address[0] != plan["ifname"] or address[1] != ETHERTYPES[6]
            or not isinstance(data, bytes) or len(data) < 48
            or data[0] >> 4 != 6
            or struct.unpack_from("!H", data, 4)[0] + 40 != len(data)):
        return False
    # One bounded Hop-by-Hop header for MLD (not a general extension
    # walker). The label is diagnostic, never an acceptance exception.
    offset = 40
    if data[6] == 0:
        size = (data[41] + 1) * 8
        if data[40] != socket.IPPROTO_ICMPV6 or size > 64 or offset + size + 8 > len(data):
            return False
        offset += size
        return data[offset] in (130, 131, 132, 143)
    return data[6] == socket.IPPROTO_ICMPV6 and data[offset] in (133, 134, 135, 136, 137)


def receive_ingress(a, case, phase, nonce, packet_socket, check_context, ready, *, nonblocking=False):
    """Bounded receive candidate on a prebound, reviewed packet descriptor.

    No socket is opened here. The future scoped witness launcher must
    establish the dedicated witness identity, remove all capabilities
    and install a receive-only filter before calling this function.
    check_context is a trusted local adapter, not external caller input:
    it returns current pinned namespace, interface name/index and the
    namespace cookie from an independently opened reference socket in
    that verified namespace. It must prove role privilege on every check.
    Never derive the reference cookie from the capture descriptor itself.
    """
    require_capture_gate()
    lab.validate_approval(a, "observer")
    require(a.get("witness_reviewed") is True and a.get("probe_topology_reviewed") is True
            and hashlib.sha256(Path(__file__).read_bytes()).hexdigest() == a.get("witness_sha256"),
            "witness_not_approved")
    plan = witness_plan(a, case, phase, nonce)
    require(plan["mode"] == "ingress", "wrong_capture_mode")
    require(packet_socket.family == socket.AF_PACKET
            and packet_socket.getsockopt(socket.SOL_SOCKET, socket.SO_TYPE) == socket.SOCK_DGRAM,
            "wrong_capture_socket")
    bound = packet_socket.getsockname()
    require(bound[0] == plan["ifname"] and bound[1] == ETHERTYPES[plan["family"]],
            "capture_socket_not_bound")
    def verify_context():
        namespace, name, index, cookie = check_context()
        check_identity(plan, namespace, name, index)
        require(lab.integer(cookie) and 0 < cookie < 2**64, "invalid_reference_netns_cookie")
        raw_cookie = packet_socket.getsockopt(socket.SOL_SOCKET, SO_NETNS_COOKIE, 8)
        require(len(raw_cookie) == 8 and struct.unpack("=Q", raw_cookie)[0] == cookie,
                "capture_descriptor_namespace_mismatch")
        return namespace, index

    verify_context()
    # Reset the kernel drop counter immediately before the window.
    previous = packet_socket.getsockopt(SOL_PACKET, PACKET_STATISTICS, 8)
    require(len(previous) == 8 and struct.unpack("=II", previous) == (0, 0),
            "capture_socket_not_fresh")
    started = time.monotonic_ns()
    ready(started)
    deadline = started + CAPTURE_NS
    sequences = []
    frames = 0
    while time.monotonic_ns() < deadline:
        remaining = deadline - time.monotonic_ns()
        if nonblocking:
            # The acquisition profile cannot change descriptor flags or
            # socket options after sealing. Wait on the prebound FD only.
            if remaining <= 0 or not select.select([packet_socket], [], [], remaining / 1e9)[0]:
                break
        else:
            packet_socket.settimeout(max(0.001, remaining / 1e9))
        try:
            data, _, flags, address = packet_socket.recvmsg(128)
        except socket.timeout:
            break
        except BlockingIOError:
            require(nonblocking, "unexpected_nonblocking_socket")
            continue
        require(flags == 0 and time.monotonic_ns() <= deadline, "uncertain_capture_frame")
        frames += 1
        require(frames <= MAX_FRAMES, "capture_overflow")
        namespace, index = verify_context()
        # Strict quiet window. Unexpected traffic is inconclusive rather
        # than filtered away, including wrong direction or family.
        if ipv6_noise_hint(plan, namespace, index, address, data):
            raise lab.Blocked("ipv6_control_noise_inconclusive")
        sequence = accept_ingress(plan, namespace, index, address, data)
        require(sequence not in sequences, "duplicate_witness_packet")
        sequences.append(sequence)
    require(time.monotonic_ns() >= deadline, "capture_window_incomplete")
    stats = packet_socket.getsockopt(SOL_PACKET, PACKET_STATISTICS, 8)
    require(len(stats) == 8 and struct.unpack("=II", stats) == (frames, 0),
            "capture_loss_or_unread_frames")
    verify_context()
    require(packet_socket.getsockname()[:2] == bound[:2], "capture_binding_changed")
    return witness_frame(plan, started, time.monotonic_ns(), sequences)


def run():
    # No standalone capture or tracer execution entrypoint.
    raise lab.Blocked("preparation_only_execution_blocked")


if __name__ == "__main__":
    run()
