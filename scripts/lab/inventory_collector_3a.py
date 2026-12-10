"""5C2a: independent fixed down-inventory collector candidate.

Runs as a separately owned child, confined to one approved fixture
namespace. No packet capture, tracer attachment or link modification.
The trusted fixed code selects all commands; seccomp alone cannot
restrict exec paths or netlink payloads.
"""
import hashlib
import json
import os
from pathlib import Path
import re
import select
import stat
import subprocess
import sys
import time

import closed_only_3a as lab
import launcher_3a as launcher
import fixture_network_3a as net
import network_readback_3a as readback
import systemd_lifecycle_3a as systemd

EXECUTION_READY = False
TOOLS = {
    lab.IP: ("-Version",),
    "/usr/sbin/sysctl": ("--version",),
    "/usr/sbin/tc": ("-Version",),
    "/usr/sbin/ethtool": ("--version",),
    "/usr/bin/strace": ("--version",),
}
MAX_TOOL_BYTES = 65536
MAX_FRAME_BYTES = 262144
COLLECT_NS = 5_000_000_000
OFF_REQUIRED = frozenset(("generic-receive-offload", "generic-segmentation-offload",
                          "tcp-segmentation-offload", "large-receive-offload",
                          "rx-checksumming", "tx-checksumming"))
OFF_PREFIXES = ("tx-tcp-", "tx-udp-", "tx-gso-", "rx-gro-", "rx-lro-",
                "tx-esp-", "hw-tc-", "rx-udp-gro-")


def require(condition, reason):
    lab.require(condition, reason)


def gate():
    require(EXECUTION_READY and readback.EXECUTION_READY,
            "preparation_only_execution_blocked")
    systemd.gate()


def validate_tool_manifest(a):
    manifest = a.get("inventory_tools")
    require(isinstance(manifest, dict) and set(manifest) == set(TOOLS),
            "incomplete_tool_provenance")
    for entry in manifest.values():
        require(isinstance(entry, dict) and set(entry) == {"sha256", "version"}
                and isinstance(entry["sha256"], str)
                and re.fullmatch(r"[a-f0-9]{64}", entry["sha256"])
                and isinstance(entry["version"], str)
                and 0 < len(entry["version"]) <= 512
                and entry["version"].isascii()
                and "\n" not in entry["version"] and "\r" not in entry["version"],
                "invalid_tool_provenance")
    return manifest


def verify_tool_files(a):
    """Protected exact binary bytes. No package installation or discovery."""
    manifest = validate_tool_manifest(a)
    for name, entry in manifest.items():
        path = Path(name)
        launcher.verified_directory(path.parent)
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC)
        try:
            first = os.fstat(fd)
            require(lab.root_owned(first, stat.S_ISREG) and first.st_nlink == 1
                    and 0 < first.st_size <= 64 * 1024 * 1024
                    and first.st_mode & 0o111 and not first.st_mode & 0o6000,
                    "unsafe_inventory_tool")
            digest = hashlib.sha256()
            count = 0
            while True:
                chunk = os.read(fd, 65536)
                if not chunk:
                    break
                count += len(chunk)
                require(count <= first.st_size, "inventory_tool_changed")
                digest.update(chunk)
            last = os.fstat(fd)
            require(count == first.st_size
                    and (last.st_size, last.st_mtime_ns, last.st_ctime_ns) ==
                    (first.st_size, first.st_mtime_ns, first.st_ctime_ns)
                    and lab.identity(path.lstat()) == lab.identity(first)
                    and digest.hexdigest() == entry["sha256"], "inventory_tool_digest_mismatch")
        finally:
            os.close(fd)


def expected_identity(a, pin):
    require(pin in net.LINK_NAMES, "invalid_inventory_pin")
    identities = {tuple(e["namespace"]) for e in net.validate_manifest(a).values()
                  if e["pin"] == pin}
    require(len(identities) == 1, "inventory_namespace_ambiguous")
    return list(next(iter(identities)))


def check_scoped(a, pin):
    role = a["acquisition_identities"]["inventory"]
    require(lab.identity(os.stat("/proc/self/ns/user")) == a["resource_user_ns"]
            and lab.identity(os.stat("/proc/self/ns/net")) == expected_identity(a, pin)
            and Path("/proc/sys/kernel/random/boot_id").read_text().strip() == a["boot_id"],
            "inventory_namespace_changed")
    require(os.getresuid() == (role["uid"],) * 3
            and os.getresgid() == (role["gid"],) * 3 and not os.getgroups(),
            "inventory_identity_mismatch")
    status = dict(line.split(":", 1) for line in Path("/proc/self/status").read_text()
                  .splitlines() if ":" in line)
    require(all(int(status[k].strip(), 16) == 0
                for k in ("CapInh", "CapPrm", "CapEff", "CapBnd", "CapAmb"))
            and status["NoNewPrivs"].strip() == "1" and status["Seccomp"].strip() == "2",
            "inventory_privilege_mismatch")


def read_command(a, pin, argv, deadline):
    """Only fixed catalogue or exact version queries, bounded stdout."""
    allowed = set(readback.read_plan(a)[pin])
    allowed.update((name, *args) for name, args in TOOLS.items())
    require(argv in allowed, "unreviewed_inventory_command")
    check_scoped(a, pin)
    require(time.monotonic_ns() < deadline, "inventory_deadline")
    proc = subprocess.Popen(argv, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                            stderr=subprocess.DEVNULL, close_fds=True, cwd="/",
                            env={"PATH": "/usr/sbin:/usr/bin", "LC_ALL": "C"})
    data = bytearray()
    try:
        fd = proc.stdout.fileno()
        while True:
            remaining = deadline - time.monotonic_ns()
            require(remaining > 0 and select.select([fd], [], [], remaining / 1e9)[0],
                    "inventory_command_timeout")
            chunk = os.read(fd, min(8192, MAX_TOOL_BYTES + 1 - len(data)))
            if not chunk:
                break
            data.extend(chunk)
            require(len(data) <= MAX_TOOL_BYTES, "inventory_output_limit")
        remaining = deadline - time.monotonic_ns()
        require(remaining > 0 and proc.wait(timeout=remaining / 1e9) == 0,
                "inventory_command_failed")
    finally:
        try:
            # Never grant a same-UID signal syscall to the collector. An
            # outstanding tool is an uncertain operation for owner-side
            # fixed-group containment, not a reason to broaden the filter.
            require(proc.poll() is not None, "inventory_tool_still_running")
        finally:
            proc.stdout.close()
    check_scoped(a, pin)
    return bytes(data).decode("utf-8", errors="strict")


def verify_qdisc(pin, value):
    seen = set()
    for row in readback.rows(value):
        require(set(row) <= {"kind", "handle", "dev", "root", "refcnt", "options"}
                and row.get("kind") == "noqueue" and row.get("handle") == "0:"
                and row.get("root") is True and row.get("dev") in net.LINK_NAMES[pin]
                and row["dev"] not in seen and row.get("options", {}) == {},
                "unexpected_fixture_qdisc")
        seen.add(row["dev"])
    require(seen == net.LINK_NAMES[pin], "missing_fixture_qdisc")


def parse_offload(iface, raw):
    require(isinstance(raw, str) and len(raw) <= MAX_TOOL_BYTES,
            "invalid_offload_readback")
    lines = raw.splitlines()
    require(lines and lines[0] == "Features for " + iface + ":", "wrong_offload_interface")
    features = {}
    for line in lines[1:]:
        match = re.fullmatch(r"\s*([a-z0-9-]+): (on|off)( \[fixed\])?", line)
        require(match is not None and match[1] not in features, "invalid_offload_feature")
        features[match[1]] = match[2] + (match[3] or "")
    require(OFF_REQUIRED <= set(features), "missing_offload_features")
    # Loopback is independently required down and has immutable features.
    # Its entire reviewed feature map must still match exactly.
    if iface != "lo":
        require(all(value.startswith("off") for name, value in features.items()
                    if name in OFF_REQUIRED or name.startswith(OFF_PREFIXES)),
                "offload_can_change_packet_accounting")
    return features


def verify_traffic(a, pin, qdisc, filters, offload):
    verify_qdisc(pin, qdisc)
    interfaces = net.LINK_NAMES[pin]
    require(set(filters) == interfaces
            and all(set(v) == {"root", "ingress", "egress"}
                    and all(v[k] == [] for k in v) for v in filters.values()),
            "unexpected_fixture_filter")
    expected = a.get("inventory_offloads")
    require(isinstance(expected, dict) and set(expected) == set(net.LINK_NAMES),
            "missing_reviewed_offload_inventory")
    require(set(offload) == set(expected[pin]) == interfaces,
            "missing_interface_offload")
    for iface, raw in offload.items():
        require(parse_offload(iface, raw) == expected[pin][iface],
                "offload_inventory_mismatch")


def acquire(a, pin, deadline):
    """Collect independently in the scoped child; no supplied raw dict."""
    query = lambda argv: read_command(a, pin, tuple(argv), deadline)
    parse = lambda argv: lab.parse_json(query(argv))
    for name, args in TOOLS.items():
        lines = query((name, *args)).splitlines()
        require(lines and lines[0] == a["inventory_tools"][name]["version"],
                "inventory_tool_version_mismatch")
    data = {"links": parse((lab.IP, "-d", "-j", "link", "show")),
            "addresses": parse((lab.IP, "-j", "address", "show")),
            "settings": {}, "rules": {}, "routes": {}, "neighbors": {}}
    for f in ("4", "6"):
        for key, args in (("rules", ("rule", "show")),
                          ("routes", ("route", "show", "table", "all")),
                          ("neighbors", ("neigh", "show"))):
            data[key][f] = parse((lab.IP, "-" + f, "-j", *args))
    for target, key, _ in net.configuration_plan(a)["settings"]:
        if target == pin:
            raw = query(("/usr/sbin/sysctl", "-n", key)).strip()
            require(re.fullmatch(r"[0-9]+", raw), "invalid_sysctl_readback")
            data["settings"][key] = int(raw)
    qdisc = parse(("/usr/sbin/tc", "-j", "qdisc", "show"))
    filters, offload = {}, {}
    for iface in sorted(net.LINK_NAMES[pin]):
        filters[iface] = {direction: parse(("/usr/sbin/tc", "-j", "filter", "show",
                                           "dev", iface, direction))
                          for direction in ("root", "ingress", "egress")}
        offload[iface] = query(("/usr/sbin/ethtool", "-k", iface))
    verify_traffic(a, pin, qdisc, filters, offload)
    return {"network": data, "qdisc": qdisc, "filters": filters, "offload": offload}


def approval_binding(a):
    return hashlib.sha256(json.dumps(a, sort_keys=True, separators=(",", ":"),
                                     allow_nan=False).encode()).hexdigest()


def collect(pin):
    gate()
    require(pin in net.LINK_NAMES, "invalid_inventory_pin")
    a = lab.read_approval()
    launcher.validate_mapping(a)
    launcher.check_initial_context(a)
    require(a.get("inventory_collector_reviewed") is True
            and a.get("network_readback_reviewed") is True
            and type(a.get("lifecycle_generation")) is int
            and a["lifecycle_generation"] > 0, "inventory_not_approved")
    require(Path(__file__).resolve() == launcher.INSTALL / "inventory_collector_3a.py",
            "wrong_inventory_collector_location")
    verify_tool_files(a)
    identity = expected_identity(a, pin)
    lib = launcher.libc()
    launcher.enter_network(a, lib, pin, identity)
    require("inventory" in a.get("acquisition_identities", {}),
            "dedicated_inventory_identity_required")
    launcher.drop_identity(a, "inventory", None, lib)
    launcher.close_extra_descriptors()
    launcher.install_sandbox("inventory")
    check_scoped(a, pin)
    started = time.monotonic_ns()
    data = acquire(a, pin, started + COLLECT_NS)
    check_scoped(a, pin)
    verify_tool_files(a)
    finished = time.monotonic_ns()
    require(started < finished <= started + COLLECT_NS, "inventory_deadline")
    frame = {"event": "independent_down_inventory", "pin": pin, "namespace": identity,
             "boot": a["boot_id"], "generation": a["lifecycle_generation"],
             "approval_sha256": approval_binding(a),
             "started_ns": started, "finished_ns": finished, "data": data}
    raw = json.dumps(frame, separators=(",", ":"), sort_keys=True).encode() + b"\n"
    require(len(raw) <= MAX_FRAME_BYTES, "inventory_frame_limit")
    sys.stdout.buffer.write(raw)
    sys.stdout.buffer.flush()


def validate_frame(a, pin, frame, child_started, now):
    require(isinstance(frame, dict) and set(frame) ==
            {"event", "pin", "namespace", "boot", "generation", "approval_sha256", "started_ns",
             "finished_ns", "data"} and frame["event"] == "independent_down_inventory"
            and frame["pin"] == pin and isinstance(frame["namespace"], list)
            and all(lab.integer(n) for n in frame["namespace"])
            and frame["namespace"] == expected_identity(a, pin)
            and frame["approval_sha256"] == approval_binding(a)
            and frame["boot"] == a["boot_id"]
            and type(frame["generation"]) is int
            and frame["generation"] == a["lifecycle_generation"]
            and all(lab.integer(n) for n in (child_started, now, frame["started_ns"],
                                            frame["finished_ns"]))
            and child_started <= frame["started_ns"] < frame["finished_ns"] <= now
            and frame["finished_ns"] - frame["started_ns"] <= COLLECT_NS,
            "inventory_frame_binding_mismatch")
    data = frame["data"]
    require(isinstance(data, dict) and set(data) == {"network", "qdisc", "filters", "offload"},
            "incomplete_collected_inventory")
    verify_traffic(a, pin, data["qdisc"], data["filters"], data["offload"])
    return data["network"]


def receive_owned(a, children, pin):
    """Acquire one exact owned collector frame from its private child pipe.

    The caller is the trusted owner, not a caller-supplied PID/FD.
    Retain uncertain child/operation records for containment and reaping.
    No standalone owner-loop integration or permission is implied.
    """
    gate()
    owned = systemd.owned
    require(isinstance(children, owned.OwnedChildren) and children.approval == a,
            "wrong_inventory_owner")
    children.check_owner()
    require(pin in net.LINK_NAMES, "invalid_inventory_pin")
    role = "inventory:" + pin
    token = children.accounting.begin("inventory_collect")
    try:
        children.start(role)
        record = children.accounting.children[role]
        deadline = record["started_ns"] + COLLECT_NS
        raw = bytearray()
        while True:
            remaining = deadline - time.monotonic_ns()
            require(remaining > 0 and
                    select.select([record["pipe"]], [], [], remaining / 1e9)[0],
                    "owned_inventory_timeout")
            chunk = os.read(record["pipe"], min(8192, MAX_FRAME_BYTES + 1 - len(raw)))
            if not chunk:
                break
            raw.extend(chunk)
            require(len(raw) <= MAX_FRAME_BYTES, "owned_inventory_overflow")
        remaining = deadline - time.monotonic_ns()
        require(remaining > 0 and
                select.select([record["pidfd"]], [], [], remaining / 1e9)[0],
                "owned_inventory_exit_timeout")
        pid, status = os.waitpid(record["pid"], os.WNOHANG)
        require(pid == record["pid"], "owned_inventory_reap_uncertain")
        record["reaped"] = True
        require(os.WIFEXITED(status) and os.WEXITSTATUS(status) == 0
                and raw.endswith(b"\n") and raw.count(b"\n") == 1,
                "owned_inventory_child_failed")
        frame = lab.parse_json(bytes(raw))
        validate_frame(a, pin, frame, record["started_ns"], time.monotonic_ns())
        for key in ("pipe", "pidfd"):
            os.close(record[key])
            record[key] = None
        del children.accounting.children[role]
        children.accounting.finish(token, True)
        return frame
    except BaseException:
        children.accounting.finish(token, False)
        raise


def collect_owned_batch(a, owner, children):
    """Gated independent acquisition, never a link-up authority.

    Not yet wired into the owner loop. A complete batch must fit the
    existing freshness bound; sequential collection may fail safely.
    Repeated roles cannot be admitted in this lifecycle.
    """
    gate()
    require(isinstance(owner, systemd.ext.Owner) and not owner.latched,
            "inventory_owner_not_ready")
    try:
        frames = {pin: receive_owned(a, children, pin) for pin in net.LINK_NAMES}
        now = time.monotonic_ns()
        require(all(0 <= now - frame["started_ns"] < net.MAX_READINESS_AGE_NS
                    for frame in frames.values()), "inventory_batch_stale")
        summary = readback.validate_down_inventory(
            a, {pin: frame["data"]["network"] for pin, frame in frames.items()})
        return {"result": "independent_down_inventory_candidate_not_authority",
                "oldest_started_ns": min(frame["started_ns"] for frame in frames.values()),
                "finished_ns": now, "summary": summary}
    except Exception:
        owner.contain("uncertain")
        return {"result": "containment_required"}


def main():
    gate()
    require(len(sys.argv) == 2, "invalid_inventory_arguments")
    collect(sys.argv[1])


if __name__ == "__main__":
    main()
