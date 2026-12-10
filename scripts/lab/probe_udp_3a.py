"""Bounded synthetic UDP endpoint candidate; never run during preparation.

Only fixed cases, fixed payloads and locally approved namespace/address
bindings. No raw socket, DNS, external destination or arbitrary payload.
The future reviewed harness launches distinct zero-capability endpoint
processes and collects their separate local pipes.
"""
import argparse
import errno
import fcntl
import hashlib
import ipaddress
import os
from pathlib import Path
import socket
import stat
import struct
import sys
import time

import closed_only_3a as lab
import probe_evidence_3a as evidence

EXECUTION_READY = False
PHASES = ("control_before", "denied", "control_after")
PORT = 39031
SOURCE_PORT = 39032
WINDOW_SECONDS = 2
MAGIC = b"SL3APRB1"
ENDPOINTS = ("left", "right", "resource_left", "resource_right",
             "control_left", "control_right")
CONTROL_LINKS = {"control_left": "sl3a_cl", "control_right": "sl3a_cr"}
ENDPOINT_PINS = {"left": "left.net", "right": "right.net",
                 "resource_left": "resource.net", "resource_right": "resource.net",
                 "control_left": "control-left.net", "control_right": "control-right.net"}
ID_FIELDS = ("uid", "gid", "host_uid", "host_gid")


def require(condition, reason):
    lab.require(condition, reason)


def payload(case, phase, nonce, sequence):
    require(case in evidence.CASE_IDS and phase in PHASES
            and isinstance(nonce, str) and len(nonce) == 32
            and all(c in "0123456789abcdef" for c in nonce)
            and type(sequence) is int and 1 <= sequence <= evidence.COUNT,
            "invalid_probe_payload")
    return struct.pack("!8s16sBBHI", MAGIC, bytes.fromhex(nonce),
                       evidence.CASE_IDS.index(case), PHASES.index(phase), sequence, 0)


def decode_payload(data, case, phase, nonce):
    require(len(data) == 32, "invalid_payload_size")
    for sequence in range(1, evidence.COUNT + 1):
        if data == payload(case, phase, nonce, sequence):
            return sequence
    raise lab.Blocked("unmatched_probe_payload")


def address(endpoint, family, value):
    require(endpoint in ENDPOINTS and family in evidence.FAMILIES, "unknown_endpoint")
    ip = ipaddress.ip_address(value)
    side = endpoint.rsplit("_", 1)[-1]
    # Control namespace is disconnected; reuse the existing documentation
    # prefix rather than committing any local address. The control pair
    # shares the left prefix, never an actual resource route.
    side = "left" if endpoint.startswith("control_") else side
    networks = map(ipaddress.ip_network, lab.NETWORKS["sl3a_" + side])
    require(ip.version == family and getattr(ip, "scope_id", None) is None
            and any(ip in network and ip != network.network_address
                    and (family != 4 or ip != network.broadcast_address)
                    for network in networks if network.version == family)
            and not ip.is_multicast and not ip.is_unspecified, "non_synthetic_address")
    return str(ip)


def acquisition_identities(a):
    """Optional separately mapped roles, never reuse an endpoint identity."""
    extra = a.get("acquisition_identities", {})
    require(isinstance(extra, dict) and set(extra) in (set(), {"packet_witness", "inventory"}),
            "invalid_acquisition_roles")
    for role in extra.values():
        require(isinstance(role, dict) and set(role) == set(ID_FIELDS),
                "invalid_acquisition_identity")
    return extra


def validate_identities(a):
    identities = a["probe_identities"]
    require(isinstance(identities, dict) and set(identities) == set(ENDPOINTS),
            "incomplete_probe_identities")
    for role in identities.values():
        require(isinstance(role, dict) and set(role) == set(ID_FIELDS),
                "invalid_probe_identity_shape")
    for field in ID_FIELDS:
        values = [r[field] for r in a["roles"].values()] + [
            identities[name][field] for name in ENDPOINTS] + [
            role[field] for role in acquisition_identities(a).values()]
        require(all(lab.integer(v) and 0 < v < 2**32 - 1 for v in values)
                and len(set(values)) == len(values), "probe_role_identity_overlap")


def endpoint_pair(a, case, phase):
    plan = evidence.case_plan(case)
    require(phase in PHASES, "invalid_phase")
    validate_identities(a)
    roles = a["probe_endpoints"]
    require(set(roles) == set(ENDPOINTS), "incomplete_probe_endpoints")
    bindings = {}
    for name in ENDPOINTS:
        entry = roles[name]
        require(all(entry[k] == a["probe_identities"][name][k] for k in ID_FIELDS)
                and entry["pin"] == ENDPOINT_PINS[name], "probe_identity_binding_mismatch")
        require(isinstance(entry["namespace"], list) and len(entry["namespace"]) == 2
                and all(lab.integer(n) and n > 0 for n in entry["namespace"])
                and entry["namespace"] != a["host_net_ns"], "invalid_probe_namespace")
        require(all(lab.integer(entry[k]) and entry[k] > 0
                    for k in ("uid", "gid", "ifindex")), "invalid_probe_identity")
        if name.startswith("resource_"):
            require(entry["namespace"] == a["resource_net_ns"]
                    and entry["ifname"] == "sl3a_" + name.split("_", 1)[1]
                    and entry["ifindex"] == a["links"][entry["ifname"]]["ifindex"],
                    "resource_probe_binding_mismatch")
        elif name in ("left", "right"):
            peer = a["peers"]["sl3a_" + name]
            require(entry["namespace"] == peer["namespace"]
                    and entry["ifname"] == peer["ifname"]
                    and entry["ifindex"] == peer["ifindex"], "peer_probe_binding_mismatch")
        else:
            require(entry["ifname"] == CONTROL_LINKS[name], "control_link_mismatch")
        require(set(entry["addresses"]) == {"4", "6"}, "incomplete_probe_addresses")
        for family in evidence.FAMILIES:
            address(name, family, entry["addresses"][str(family)])
        bindings[name] = (entry["namespace"], address(name, plan["family"],
                                                    entry["addresses"][str(plan["family"])]))
    resource_namespaces = {tuple(bindings[n][0]) for n in ENDPOINTS[:4]}
    control_namespaces = {tuple(bindings[n][0]) for n in ENDPOINTS[4:]}
    require(len(resource_namespaces) == 3 and len(control_namespaces) == 2
            and not resource_namespaces & control_namespaces, "control_path_not_distinct")
    require(len({roles[n]["uid"] for n in ENDPOINTS}) == len(ENDPOINTS)
            and len({roles[n]["gid"] for n in ENDPOINTS}) == len(ENDPOINTS)
            and not ({roles[n]["uid"] for n in ENDPOINTS}
                     & {r["uid"] for r in a["roles"].values()})
            and not ({roles[n]["gid"] for n in ENDPOINTS}
                     & {r["gid"] for r in a["roles"].values()}),
            "probe_role_identity_overlap")
    sender = plan["sender" if phase == "denied" else "control_sender"]
    receiver = plan["receiver" if phase == "denied" else "control_receiver"]
    for left, right in (("left", "resource_left"), ("right", "resource_right"),
                        ("control_left", "control_right")):
        for family in evidence.FAMILIES:
            require(address(left, family, roles[left]["addresses"][str(family)])
                    != address(right, family, roles[right]["addresses"][str(family)]),
                    "identical_probe_addresses")
    require(bindings[sender][1] != bindings[receiver][1], "identical_probe_addresses")
    return plan, sender, receiver, bindings


def check_context(a, endpoint):
    lab.validate_approval(a, "observer")
    validate_identities(a)
    require(endpoint in ENDPOINTS, "unknown_endpoint")
    require(os.environ.get("CI") is None and os.environ.get("GITHUB_ACTIONS") is None,
            "ci_execution_refused")
    require(a.get("probe_role_reviewed") is True
            and a.get("probe_topology_reviewed") is True
            and hashlib.sha256(Path(__file__).read_bytes()).hexdigest() == a.get("probe_sha256"),
            "probe_role_not_approved")
    require(os.uname().release == lab.KERNEL
            and Path("/etc/machine-id").read_text().strip() == a["machine_id"]
            and Path("/proc/sys/kernel/random/boot_id").read_text().strip() == a["boot_id"],
            "wrong_probe_host_or_boot")
    role = a["probe_endpoints"][endpoint]
    require(all(role[k] == a["probe_identities"][endpoint][k] for k in ID_FIELDS)
            and role["pin"] == ENDPOINT_PINS[endpoint], "probe_identity_binding_mismatch")
    release = Path("/etc/os-release").read_text().splitlines()
    require('VERSION_ID="24.04"' in release and "ID=ubuntu" in release, "os_mismatch")
    for kind in ("uid", "gid"):
        expected = {(0, 0, 1)} | {(r[kind], r["host_" + kind], 1)
                    for r in (*a["roles"].values(), *a["probe_identities"].values(),
                              *acquisition_identities(a).values())}
        rows = [tuple(map(int, line.split())) for line in
                Path("/proc/self/" + kind + "_map").read_text().splitlines()]
        require(len(rows) == len(expected) and set(rows) == expected, "wrong_probe_id_map")
    require(os.getresuid() == (role["uid"],) * 3
            and os.getresgid() == (role["gid"],) * 3 and not os.getgroups(),
            "wrong_probe_identity")
    status = dict(line.split(":", 1) for line in Path("/proc/self/status").read_text()
                  .splitlines() if ":" in line)
    require(all(int(status[k].strip(), 16) == 0
                for k in ("CapInh", "CapPrm", "CapEff", "CapBnd", "CapAmb"))
            and status["NoNewPrivs"].strip() == "1" and status["Seccomp"].strip() == "2",
            "probe_privilege_mismatch")
    require(lab.identity(os.stat("/proc/self/ns/user")) == a["resource_user_ns"],
            "wrong_probe_user_namespace")
    fd = os.open("/proc/self/ns/net", os.O_RDONLY | os.O_CLOEXEC)
    try:
        require(lab.identity(os.fstat(fd)) == role["namespace"], "wrong_probe_netns")
        owner = fcntl.ioctl(fd, lab.NS_GET_USERNS)
        try:
            require(lab.identity(os.fstat(owner)) == a["resource_user_ns"],
                    "wrong_probe_netns_owner")
        finally:
            os.close(owner)
    finally:
        os.close(fd)
    for fd in os.listdir("/proc/self/fd"):
        number = int(fd)
        try:
            info = os.fstat(number)
        except OSError:
            continue
        require(number <= 2 and (stat.S_ISFIFO(info.st_mode) or stat.S_ISREG(info.st_mode)
                or (stat.S_ISCHR(info.st_mode) and info.st_rdev == os.stat("/dev/null").st_rdev)),
                "unexpected_probe_descriptor")
    # Fixed interface query using an ordinary UDP socket, no raw/netlink
    # socket or libc fallback to other address families.
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as query:
        name = role["ifname"].encode("ascii")
        require(len(name) < 16, "invalid_probe_interface")
        data = fcntl.ioctl(query.fileno(), 0x8933, struct.pack("16s24x", name))
        require(struct.unpack_from("=i", data, 16)[0] == role["ifindex"],
                "probe_interface_changed")


def validate_source(peer, sender):
    require(ipaddress.ip_address(peer[0]) == ipaddress.ip_address(sender)
            and peer[1] == SOURCE_PORT, "unexpected_probe_source")


def run(case, phase, nonce, action):
    require(EXECUTION_READY and evidence.EXECUTION_READY and lab.EXECUTION_READY,
            "preparation_only_execution_blocked")
    require(action in ("send", "receive"), "invalid_probe_action")
    payload(case, phase, nonce, 1)
    a = lab.read_approval()
    plan, sender, receiver, bindings = endpoint_pair(a, case, phase)
    endpoint = sender if action == "send" else receiver
    check_context(a, endpoint)
    family = socket.AF_INET if plan["family"] == 4 else socket.AF_INET6
    with socket.socket(family, socket.SOCK_DGRAM) as sock:
        if family == socket.AF_INET6:
            sock.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 1)
        sock.settimeout(WINDOW_SECONDS)
        if action == "send":
            sock.bind((bindings[sender][1], SOURCE_PORT))
            attempts = []
            for seq in range(1, evidence.COUNT + 1):
                data = payload(case, phase, nonce, seq)
                try:
                    require(sock.sendto(data, (bindings[receiver][1], PORT)) == len(data),
                            "short_probe_send")
                    result = "sent"
                except OSError as exc:
                    require(phase == "denied" and plan["hook"] == "output"
                            and exc.errno in (errno.EPERM, errno.EACCES),
                            "probe_send_failed_or_uncertain")
                    result = "local_permission_denied"
                attempts.append({"sequence": seq, "result": result})
            result_event = "probe_send_complete"
            result_fields = {"attempts": attempts}
        else:
            sock.bind((bindings[receiver][1], PORT))
            lab.emit("probe_receiver_ready", case=case, phase=phase, nonce=nonce,
                     endpoint=endpoint)
            deadline = time.monotonic() + WINDOW_SECONDS
            received = []
            while time.monotonic() < deadline:
                sock.settimeout(max(0.001, deadline - time.monotonic()))
                try:
                    data, peer = sock.recvfrom(33)
                except socket.timeout:
                    break
                validate_source(peer, bindings[sender][1])
                sequence = decode_payload(data, case, phase, nonce)
                require(sequence not in received, "duplicate_probe_delivery")
                received.append(sequence)
            result_event = "probe_receive_complete"
            result_fields = {"received": received}
    check_context(a, endpoint)
    lab.emit(result_event, case=case, phase=phase, nonce=nonce,
             endpoint=endpoint, **result_fields)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("case", choices=evidence.CASE_IDS)
    parser.add_argument("phase", choices=PHASES)
    parser.add_argument("nonce")
    parser.add_argument("action", choices=("send", "receive"))
    args = parser.parse_args()
    try:
        run(args.case, args.phase, args.nonce, args.action)
    except lab.Blocked as exc:
        lab.emit("containment_required", reason=str(exc))
        return 1
    except (OSError, ValueError, KeyError, TypeError, AttributeError, OverflowError):
        lab.emit("containment_required", reason="probe_unverified_or_uncertain")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
