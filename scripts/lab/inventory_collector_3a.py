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


def tool_file_digest(name):
    """Hash only an exact fixed binary, without executing it."""
    require(name in TOOLS, "unreviewed_inventory_tool")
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
                and lab.identity(path.lstat()) == lab.identity(first),
                "inventory_tool_changed")
        return digest.hexdigest()
    finally:
        os.close(fd)


def verify_tool_files(a):
    """Protected exact binary bytes. No package installation or discovery."""
    manifest = validate_tool_manifest(a)
    for name, entry in manifest.items():
        require(tool_file_digest(name) == entry["sha256"], "inventory_tool_digest_mismatch")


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


def parse_feature_map(iface, raw):
    require(isinstance(raw, str) and len(raw) <= MAX_TOOL_BYTES,
            "invalid_offload_readback")
    lines = raw.splitlines()
    require(lines and lines[0] == "Features for " + iface + ":", "wrong_offload_interface")
    features = {}
    for line in lines[1:]:
        match = re.fullmatch(r"\s*([a-z0-9-]+): (on|off)( \[fixed\])?", line)
        require(match is not None and match[1] not in features, "invalid_offload_feature")
        features[match[1]] = match[2] + (match[3] or "")
    require(OFF_REQUIRED <= set(features) and len(features) <= 128,
            "missing_or_excess_offload_features")
    return features


def require_safe_features(iface, features):
    require(isinstance(features, dict) and OFF_REQUIRED <= set(features)
            and len(features) <= 128
            and all(isinstance(k, str) and re.fullmatch(r"[a-z0-9-]{1,96}", k)
                    and v in ("on", "off", "on [fixed]", "off [fixed]")
                    for k, v in features.items()), "invalid_feature_map")
    # Loopback is independently required down and has immutable features.
    # Its entire reviewed feature map must still match exactly.
    if iface != "lo":
        require(all(value.startswith("off") for name, value in features.items()
                    if name in OFF_REQUIRED or name.startswith(OFF_PREFIXES)),
                "offload_can_change_packet_accounting")
    return features


def parse_offload(iface, raw):
    return require_safe_features(iface, parse_feature_map(iface, raw))


def validate_offload_manifest(a):
    expected = a.get("inventory_offloads")
    require(isinstance(expected, dict) and set(expected) == set(net.LINK_NAMES),
            "missing_reviewed_offload_inventory")
    for pin, interfaces in expected.items():
        require(isinstance(interfaces, dict) and set(interfaces) == net.LINK_NAMES[pin],
                "missing_interface_offload")
        for iface, features in interfaces.items():
            require_safe_features(iface, features)
    return expected


def verify_traffic(a, pin, qdisc, filters, offload):
    verify_qdisc(pin, qdisc)
    interfaces = net.LINK_NAMES[pin]
    require(set(filters) == interfaces
            and all(set(v) == {"root", "ingress", "egress"}
                    and all(v[k] == [] for k in v) for v in filters.values()),
            "unexpected_fixture_filter")
    expected = validate_offload_manifest(a)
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
    require(a.get("inventory_tools_reviewed") is True
            and a.get("inventory_offloads_reviewed") is True,
            "preflight_fields_not_reviewed")
    validate_offload_manifest(a)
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
    require(a.get("inventory_stream_reviewed") is True, "inventory_stream_not_approved")
    # One admitted child per pin, repeated fresh acquisitions. No input
    # command channel, no automatic process restart or phase switch.
    sequence = 0
    while True:
        sequence += 1
        require(sequence <= 2**63 - 1, "inventory_sequence_exhausted")
        started = time.monotonic_ns()
        data = acquire(a, pin, started + COLLECT_NS)
        check_scoped(a, pin)
        verify_tool_files(a)
        finished = time.monotonic_ns()
        require(started < finished <= started + COLLECT_NS, "inventory_deadline")
        frame = {"event": "independent_down_inventory", "pin": pin, "namespace": identity,
                 "boot": a["boot_id"], "generation": a["lifecycle_generation"],
                 "approval_sha256": approval_binding(a),
                 "sequence": sequence, "started_ns": started, "finished_ns": finished, "data": data}
        raw = json.dumps(frame, separators=(",", ":"), sort_keys=True).encode() + b"\n"
        require(len(raw) <= MAX_FRAME_BYTES, "inventory_frame_limit")
        sys.stdout.buffer.write(raw)
        sys.stdout.buffer.flush()
        time.sleep(0.25)


def validate_frame(a, pin, frame, child_started, now):
    require(isinstance(frame, dict) and set(frame) ==
            {"event", "pin", "namespace", "boot", "generation", "approval_sha256", "started_ns",
             "finished_ns", "data", "sequence"} and frame["event"] == "independent_down_inventory"
            and frame["pin"] == pin and isinstance(frame["namespace"], list)
            and all(lab.integer(n) for n in frame["namespace"])
            and frame["namespace"] == expected_identity(a, pin)
            and frame["approval_sha256"] == approval_binding(a)
            and lab.integer(frame["sequence"]) and 0 < frame["sequence"] <= 2**63 - 1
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


def main():
    gate()
    require(len(sys.argv) == 2, "invalid_inventory_arguments")
    collect(sys.argv[1])


if __name__ == "__main__":
    main()
