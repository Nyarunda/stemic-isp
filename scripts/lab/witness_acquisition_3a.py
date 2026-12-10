"""5C2b1: scoped synthetic witness descriptor acquisition candidate.

No executable entrypoint, host capture, arbitrary interface, tracer attach
or link-up. Future owned-child admission and tracer confinement must be
reviewed before use. The tracer contract below never invokes strace.
"""
import errno
import fcntl
import os
from pathlib import Path
import re
import socket
import stat
import struct
import time

import closed_only_3a as lab
import fixture_network_3a as network
import inventory_collector_3a as inventory
import launcher_3a as launcher
import probe_udp_3a as probe
import witness_3a as witness

EXECUTION_READY = False
CAP_NET_RAW = 13


def require(condition, reason):
    lab.require(condition, reason)


def gate():
    require(EXECUTION_READY and inventory.EXECUTION_READY and launcher.EXECUTION_READY,
            "preparation_only_execution_blocked")
    witness.require_capture_gate()
    inventory.gate()


def prepare(a, case, phase, nonce, mode):
    """Fixed synthetic case only, explicit local approval, no authority."""
    require(mode in ("ingress", "syscall"), "invalid_witness_mode")
    plan = witness.witness_plan(a, case, phase, nonce)
    require(plan["mode"] == mode and plan["pin"] in network.LINK_NAMES
            and plan["namespace"] != a["host_net_ns"], "unexpected_witness_target")
    probe.validate_identities(a)
    require(set(probe.acquisition_identities(a)) == {"inventory", "packet_witness"},
            "dedicated_acquisition_identities_required")
    require(a.get("witness_acquisition_reviewed") is True
            and a.get("witness_reviewed") is True
            and a.get("linkup_authorized") is True
            and a.get("probe_topology_reviewed") is True
            and a.get("run_authorized") is True,
            "witness_acquisition_not_approved")
    return plan


def check_context(a, plan, packet, reference, cookie):
    """Recheck scope, identity, zero caps and exact retained descriptors."""
    role = a["acquisition_identities"]["packet_witness"]
    require(lab.identity(os.stat("/proc/self/ns/user")) == a["resource_user_ns"]
            and lab.identity(os.stat("/proc/self/ns/net")) == plan["namespace"]
            and Path("/proc/sys/kernel/random/boot_id").read_text().strip() == a["boot_id"],
            "witness_scope_changed")
    require(os.getresuid() == (role["uid"],) * 3
            and os.getresgid() == (role["gid"],) * 3 and not os.getgroups(),
            "witness_identity_changed")
    status = dict(line.split(":", 1) for line in Path("/proc/self/status").read_text()
                  .splitlines() if ":" in line)
    require(all(int(status[k].strip(), 16) == 0
                for k in ("CapInh", "CapPrm", "CapEff", "CapBnd", "CapAmb"))
            and status["NoNewPrivs"].strip() == "1" and status["Seccomp"].strip() == "2",
            "witness_privilege_mismatch")
    expected = {0, 1, 2, packet.fileno(), reference.fileno()}
    seen = set()
    for name in os.listdir("/proc/self/fd"):
        fd = int(name)
        try:
            info = os.fstat(fd)
        except OSError as exc:
            require(exc.errno == errno.EBADF and fd not in expected,
                    "witness_descriptor_check_failed")
            continue
        require(fd in expected, "unexpected_witness_descriptor")
        if fd > 2:
            require(stat.S_ISSOCK(info.st_mode), "witness_descriptor_type_changed")
        else:
            require(stat.S_ISFIFO(info.st_mode) or stat.S_ISREG(info.st_mode)
                    or (stat.S_ISCHR(info.st_mode)
                        and info.st_rdev == os.stat("/dev/null").st_rdev),
                    "unsafe_witness_stdio")
        seen.add(fd)
    require(seen == expected, "missing_witness_descriptor")
    index = interface_index(reference, plan["ifname"])
    witness.check_identity(plan, plan["namespace"], plan["ifname"], index)
    require(namespace_cookie(reference) == cookie, "reference_namespace_changed")
    return plan["namespace"], plan["ifname"], index, cookie


def interface_index(reference, name):
    encoded = name.encode("ascii")
    require(len(encoded) < 16, "invalid_witness_interface")
    raw = fcntl.ioctl(reference.fileno(), 0x8933, struct.pack("16s24x", encoded))
    return struct.unpack_from("=i", raw, 16)[0]


def namespace_cookie(sock):
    raw = sock.getsockopt(socket.SOL_SOCKET, witness.SO_NETNS_COOKIE, 8)
    require(len(raw) == 8, "invalid_namespace_cookie")
    value = struct.unpack("=Q", raw)[0]
    require(value > 0, "invalid_namespace_cookie")
    return value


def acquire_ingress(a, case, phase, nonce, ready):
    """Fixed child-side acquisition; not registered with owner admission yet.

    The future owned child must enter this function from initial root
    with sole-writer private stdout and no other inherited descriptors.
    No caller-provided FD, address, interface or protocol.
    """
    gate()
    plan = prepare(a, case, phase, nonce, "ingress")
    require(a == lab.read_approval(), "witness_approval_changed")
    launcher.validate_mapping(a)
    launcher.check_initial_context(a)
    require(Path(__file__).resolve() == launcher.INSTALL / "witness_acquisition_3a.py",
            "wrong_witness_acquisition_location")
    # Never acquire on the initial host. enter_network verifies exact
    # pinned child user namespace, parent, owner, mappings and netns.
    lib = launcher.libc()
    launcher.enter_network(a, lib, plan["pin"], plan["namespace"])
    require(lab.identity(os.stat("/proc/self/ns/net")) == plan["namespace"]
            and lab.identity(os.stat("/proc/self/ns/user")) == a["resource_user_ns"],
            "witness_scope_not_entered")
    launcher.close_extra_descriptors()
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as reference:
        index = interface_index(reference, plan["ifname"])
        witness.check_identity(plan, plan["namespace"], plan["ifname"], index)
        cookie = namespace_cookie(reference)
        # Protocol zero until the exact interface is bound: never open
        # a promiscuous/all-interface capture. Child-scoped CAP_NET_RAW
        # is needed only for this descriptor acquisition.
        with socket.socket(socket.AF_PACKET, socket.SOCK_DGRAM, 0) as packet:
            packet.bind((plan["ifname"], witness.ETHERTYPES[plan["family"]]))
            packet.setblocking(False)
            require(namespace_cookie(packet) == cookie, "packet_namespace_mismatch")
            launcher.drop_identity(a, "packet_witness", None, lib)
            launcher.install_sandbox("capture", capture_fds=(packet.fileno(), reference.fileno()))
            check = lambda: check_context(a, plan, packet, reference, cookie)
            check()
            return witness.receive_ingress(a, case, phase, nonce, packet, check, ready,
                                           nonblocking=True)


def fixed_trace_contract(a, case, phase, nonce):
    """No attach syntax, arbitrary executable or ptrace grant.

    The actual tracer and tracee require a separately reviewed confined
    direct-child launch, dedicated pipe provenance and child reaping.
    The contract cannot prove that an independent trace occurred.
    """
    plan = prepare(a, case, phase, nonce, "syscall")
    tools = inventory.validate_tool_manifest(a)
    argv = witness.trace_plan(plan)
    require(argv[0] == "/usr/bin/strace" and argv[0] in tools,
            "trace_binary_not_pinned")
    return {"argv": argv, "plan": plan, "tool": dict(tools[argv[0]]),
            "sender_identity": dict(a["probe_identities"][plan["sender"]]),
            "result": "direct_child_trace_contract_not_authority"}


def review_trace_result(a, case, phase, nonce, raw, sender_attempts,
                        started_ns, finished_ns):
    """Offline strict trace candidate; never return execution authority.

    Derive the descriptor from the exact bind record, not a sender claim.
    Real tracer pipe, exact child/namespace, FD lifecycle and termination
    still require authenticated acquisition in the next review.
    """
    contract = fixed_trace_contract(a, case, phase, nonce)
    plan = contract["plan"]
    require(isinstance(raw, bytes) and 0 < len(raw) <= 8192, "invalid_trace_bytes")
    match = re.match(rb"bind\(([0-9]{1,6}), ", raw)
    require(match is not None, "trace_bind_record_missing")
    binding = {key: plan[key] for key in ("namespace", "ifname", "ifindex", "sender")}
    binding["socket_fd"] = int(match[1])
    records = witness.parse_trace(plan, raw, binding)
    frame = witness.complete_output_trace(plan, records, binding, sender_attempts,
                                          started_ns, finished_ns)
    return {"result": "unbound_trace_review_not_evidence",
            "observed": frame["observed"]}


def run():
    # No standalone capture or tracing entrypoint, even with switches changed.
    raise lab.Blocked("preparation_only_execution_blocked")


if __name__ == "__main__":
    run()
