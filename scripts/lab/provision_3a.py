"""Preparation-only 3A fixture provisioner. No execution authorization.

Create fresh, down-only synthetic namespaces and two veth pairs. No
addresses, routes, firewall rules, interface raising, host network
changes, service installation or automatic approval.
"""
import ctypes as C
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import select
import signal
import socket
import stat
import struct
import subprocess
import sys

import closed_only_3a as lab
import ipv6_linklocal_3a as ipv6
import launcher_3a as launcher
import fixture_network_3a as network

EXECUTION_READY = False
INSTALL = launcher.INSTALL
PINS = launcher.PINS
APPROVAL_DIR = Path(lab.APPROVAL_DIR)
BOOTSTRAP = "3a-provision-approved.json"
CANDIDATE = "approval-candidate.json"
NSENTER = "/usr/bin/nsenter"
MOUNT = "/usr/bin/mount"
USER_PIN = "resource.user"
NET_PINS = ("resource.net", "left.net", "right.net")
ALL_NET_PINS = NET_PINS + network.CONTROL_PINS
PAIRS = (("sl3a_left", "sl3a_lp", "left.net"),
         ("sl3a_right", "sl3a_rp", "right.net"))
MODULES = tuple(name for name, _ in launcher.INSTALL_MODULES)
DIGEST_KEYS = tuple(key for _, key in launcher.INSTALL_MODULES)
ATTESTATIONS = ("provider_ssh_restricted", "key_only_ssh", "console_available",
                "vnc_disabled_outside_use", "snapshots_and_backups_off",
                "no_snapshot_restore", "management_only_eth0",
                "owner_self_review", "dedicated_vm_confirmed",
                "fixture_provisioning_reviewed")
RTM_GETNSID = 90
RTM_NEWNSID = 88
NETNSA_FD = 3
NETNSA_NSID = 1


def require(condition, reason):
    lab.require(condition, reason)


def exact_id(value):
    return (isinstance(value, list) and len(value) == 2
            and all(lab.integer(x) and x > 0 for x in value))


def map_text(roles, kind):
    require(kind in ("uid", "gid"), "invalid_map_kind")
    values = [(0, 0)] + [(r[kind], r["host_" + kind]) for r in roles.values()]
    return "".join(f"{inside} {outside} 1\n" for inside, outside in values)


def validate_bootstrap(a):
    require(a["scope"] == "3A_DOWN_ONLY_PROVISION" and a["provision_authorized"] is True,
            "provision_approval_missing")
    require(all(a.get(k) is True for k in ATTESTATIONS), "preflight_attestation_missing")
    require(isinstance(a["reviewed_commit"], str)
            and re.fullmatch(r"[0-9a-f]{40}", a["reviewed_commit"]), "invalid_commit")
    launcher.validate_install_digests(a)
    launcher.validate_unit_digests(a)
    require(set(a["roles"]) == set(lab.ROLES), "invalid_roles")
    for key in ("uid", "gid", "host_uid", "host_gid"):
        values = [a["roles"][r][key] for r in lab.ROLES]
        require(len(set(values)) == len(values)
                and all(lab.integer(v) and 0 < v < 2**32 - 1 for v in values),
                "invalid_role_mapping")
    launcher.all_roles(a)  # validate optional dedicated probe ID extension
    if "probe_identities" in a:
        require(a.get("fixture_network_preparation_authorized") is True,
                "down_network_preparation_not_approved")
    require(exact_id(a["host_user_ns"]) and exact_id(a["host_net_ns"]),
            "invalid_host_identity")
    if a.get("offload_preparation_authorized") is True:
        import offload_preflight_3a as offload
        require(set(a.get("acquisition_identities", {})) == {"inventory", "packet_witness"}
                and "probe_identities" in a and "inventory_offloads" not in a,
                "offload_bootstrap_binding_missing")
        offload.verify_bootstrap_fields(a)
    # Never accept an imported active worker approval as a bootstrap.
    require("run_authorized" not in a and "resource_net_ns" not in a
            and "links" not in a, "unexpected_bootstrap_authority")


def read_bootstrap():
    launcher.verified_directory(APPROVAL_DIR)
    dirfd = os.open(APPROVAL_DIR, os.O_RDONLY | os.O_DIRECTORY
                    | os.O_NOFOLLOW | os.O_CLOEXEC)
    try:
        fd = os.open(BOOTSTRAP, os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC
                     | os.O_NONBLOCK, dir_fd=dirfd)
        with os.fdopen(fd, "rb") as stream:
            info = os.fstat(stream.fileno())
            require(lab.root_owned(info, stat.S_ISREG) and info.st_nlink == 1
                    and 0 < info.st_size <= lab.MAX_APPROVAL_BYTES, "unsafe_bootstrap_file")
            raw = stream.read(lab.MAX_APPROVAL_BYTES + 1)
            require(len(raw) <= lab.MAX_APPROVAL_BYTES, "unsafe_bootstrap_file")
            return lab.parse_json(raw)
    finally:
        os.close(dirfd)


def verify_context(a):
    require(os.getresuid() == (0, 0, 0) and os.getresgid() == (0, 0, 0),
            "operator_root_required")
    require(not os.environ.get("CI") and not os.environ.get("GITHUB_ACTIONS"),
            "ci_execution_refused")
    require(os.uname().release == lab.KERNEL, "kernel_mismatch")
    release = Path("/etc/os-release").read_text().splitlines()
    require('VERSION_ID="24.04"' in release and "ID=ubuntu" in release, "os_mismatch")
    require(Path("/etc/machine-id").read_text().strip() == a["machine_id"]
            and Path("/proc/sys/kernel/random/boot_id").read_text().strip() == a["boot_id"],
            "host_or_boot_mismatch")
    for kind in ("user", "net"):
        for process in ("self", "1"):
            require(lab.identity(os.stat(f"/proc/{process}/ns/{kind}"))
                    == a["host_" + kind + "_ns"], "unexpected_host_namespace")
    launcher.verified_directory(INSTALL)
    require(Path(__file__).resolve() == INSTALL / MODULES[0], "wrong_install_location")
    for name, key in zip(MODULES, DIGEST_KEYS):
        path = INSTALL / name
        info = path.lstat()
        require(lab.root_owned(info, stat.S_ISREG) and info.st_nlink == 1,
                "unsafe_install_file")
        require(hashlib.sha256(path.read_bytes()).hexdigest() == a[key],
                "install_digest_mismatch")
    # No existing fixture or worker approval is adopted or overwritten.
    require(not os.path.lexists(APPROVAL_DIR / lab.APPROVAL_FILE), "active_approval_exists")
    launcher.verified_directory(PINS.parent)


def fixed_command(argv):
    result = subprocess.run(argv, text=True, capture_output=True, timeout=10,
                            close_fds=True, cwd="/",
                            env={"PATH": "/usr/sbin:/usr/bin", "LC_ALL": "C"})
    require(result.returncode == 0 and len(result.stdout) <= 1000000,
            "provision_command_failed_or_uncertain")
    return result.stdout


def host_context(a):
    for kind in ("user", "net"):
        require(lab.identity(os.stat("/proc/self/ns/" + kind)) == a["host_" + kind + "_ns"],
                "provisioner_left_host_context")


def unshare(flag):
    lib = launcher.libc()
    lib.unshare.argtypes = [C.c_int]
    lib.unshare.restype = C.c_int
    launcher.checked(lib.unshare(flag), "namespace_creation_failed")


def wait_byte(fd, expected):
    require(bool(select.select([fd], [], [], 5)[0]), "holder_timeout")
    require(os.read(fd, 1) == expected, "holder_failed")


def start_holder(a, new_user):
    """A direct unreaped child owns its PID until its namespace is pinned."""
    ready_r, ready_w = os.pipe()
    go_r, go_w = os.pipe()
    pid = os.fork()
    if pid == 0:
        try:
            os.close(ready_r)
            os.close(go_w)
            if new_user:
                unshare(launcher.CLONE_NEWUSER)
                os.write(ready_w, b"U")
                if os.read(go_r, 1) != b"M":
                    os._exit(1)
                require(os.getresuid() == (0, 0, 0)
                        and os.getresgid() == (0, 0, 0), "child_root_mapping_failed")
            else:
                fd = os.open(PINS / USER_PIN, os.O_RDONLY | os.O_CLOEXEC | os.O_NOFOLLOW)
                try:
                    launcher.checked(launcher.libc().setns(fd, launcher.CLONE_NEWUSER),
                                     "user_namespace_entry_failed")
                finally:
                    os.close(fd)
            unshare(launcher.CLONE_NEWNET)
            os.write(ready_w, b"N")
            # Parent retains the holder until all link creation is finished.
            os.read(go_r, 1)
            os._exit(0)
        except BaseException:
            os._exit(1)
    os.close(ready_w)
    os.close(go_r)
    try:
        if new_user:
            wait_byte(ready_r, b"U")
            # Trusted initial root writes exact maps; never deny setgroups as
            # a workaround, since the role launcher must clear groups.
            for kind in ("uid", "gid"):
                Path(f"/proc/{pid}/{kind}_map").write_text(map_text(launcher.all_roles(a), kind))
            require(os.write(go_w, b"M") == 1, "holder_handshake_failed")
        wait_byte(ready_r, b"N")
        return pid, go_w
    except BaseException:
        os.close(go_w)
        stop_holder(pid)
        raise
    finally:
        os.close(ready_r)


def stop_holder(pid):
    # Only direct children of this process; never kill arbitrary PID input.
    try:
        os.kill(pid, signal.SIGKILL)
    except ProcessLookupError:
        pass
    os.waitpid(pid, 0)


def pin(a, pid, kind, name):
    host_context(a)
    source = f"/proc/{pid}/ns/{kind}"
    expected = lab.identity(os.stat(source))
    require(expected != a["host_" + kind + "_ns"], "host_pin_refused")
    target = PINS / name
    fd = os.open(target, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
    os.close(fd)
    fixed_command([MOUNT, "--bind", source, str(target)])
    fd = os.open(target, os.O_RDONLY | os.O_CLOEXEC | os.O_NOFOLLOW)
    try:
        require(lab.identity(os.fstat(fd)) == expected, "pin_identity_mismatch")
        if kind == "net":
            owner = fcntl.ioctl(fd, lab.NS_GET_USERNS)
            try:
                require(lab.identity(os.fstat(owner))
                        == lab.identity(os.stat(PINS / USER_PIN)), "wrong_netns_owner")
            finally:
                os.close(owner)
        else:
            parent = fcntl.ioctl(fd, launcher.NS_GET_PARENT)
            try:
                require(lab.identity(os.fstat(parent)) == a["host_user_ns"],
                        "wrong_user_namespace_parent")
            finally:
                os.close(parent)
    finally:
        os.close(fd)
    return expected


def verify_pin(name, expected):
    fd = launcher.open_pin(name, expected)
    os.close(fd)


def inspect_links(net_pin, identities):
    require(net_pin in ALL_NET_PINS, "unknown_namespace_pin")
    verify_pin(net_pin, identities[net_pin])
    result = lab.parse_json(fixed_command(
        [NSENTER, "--net=" + str(PINS / net_pin), "--", lab.IP,
         "-d", "-j", "link", "show"]))
    verify_pin(net_pin, identities[net_pin])
    return result


def nsid_response(data, sequence):
    """Strict single netlink reply parser for the FD-bound peer query."""
    require(len(data) >= 20, "short_nsid_reply")
    length, kind, flags, seq, _ = struct.unpack_from("=IHHII", data)
    require(length == len(data) and kind == RTM_NEWNSID and seq == sequence
            and not flags & 0x12, "unexpected_nsid_reply")
    pos = 20
    values = []
    while pos < length:
        require(pos + 4 <= length, "short_nsid_attribute")
        size, attr = struct.unpack_from("=HH", data, pos)
        require(size >= 4 and pos + size <= length, "invalid_nsid_attribute")
        if attr == NETNSA_NSID:
            require(size == 8, "invalid_nsid_value")
            values.append(struct.unpack_from("=i", data, pos + 4)[0])
        pos += (size + 3) & ~3
    require(pos == length and len(values) == 1 and values[0] >= 0,
            "unassigned_peer_nsid")
    return values[0]


def query_peer_nsid(source, target, identities):
    """Enter only a pinned netns in a short-lived child; use target FD, not name."""
    # Only the fixed reciprocal resource pairs or the unrelated control pair.
    allowed = {(src, dst) for _, _, peer in PAIRS
               for src, dst in (("resource.net", peer), (peer, "resource.net"))}
    allowed.update((network.CONTROL_PINS, tuple(reversed(network.CONTROL_PINS))))
    require((source, target) in allowed, "invalid_nsid_query")
    readfd, writefd = os.pipe()
    pid = os.fork()
    if pid == 0:
        try:
            os.close(readfd)
            src = launcher.open_pin(source, identities[source])
            dst = launcher.open_pin(target, identities[target])
            try:
                launcher.checked(launcher.libc().setns(src, launcher.CLONE_NEWNET),
                                 "nsid_namespace_entry_failed")
                require(lab.identity(os.stat("/proc/self/ns/net")) == identities[source],
                        "nsid_namespace_mismatch")
                # rtgenmsg plus padding, NETNSA_FD, NLM_F_REQUEST; kernel
                # reply sender must be kernel and sequence must match.
                seq = 1
                request = (struct.pack("=IHHII", 28, RTM_GETNSID, 1, seq, 0)
                           + b"\0" * 4 + struct.pack("=HHi", 8, NETNSA_FD, dst))
                with socket.socket(socket.AF_NETLINK, socket.SOCK_RAW, 0) as sock:
                    sock.bind((0, 0))
                    sock.settimeout(3)
                    sock.sendto(request, (0, 0))
                    data, _, flags, sender = sock.recvmsg(4096)
                    require(sender == (0, 0) and flags == 0, "invalid_nsid_sender")
                    result = nsid_response(data, seq)
                os.write(writefd, struct.pack("=i", result))
            finally:
                os.close(dst)
                os.close(src)
            os._exit(0)
        except BaseException:
            os._exit(1)
    os.close(writefd)
    try:
        require(bool(select.select([readfd], [], [], 5)[0]), "nsid_query_timeout")
        raw = os.read(readfd, 4)
        require(len(raw) == 4, "nsid_query_failed")
        return struct.unpack("=i", raw)[0]
    finally:
        os.close(readfd)
        stop_holder(pid)


def checked_inventory(links, names):
    require(isinstance(links, list) and len(links) == len(names),
            "unexpected_fixture_inventory")
    inventory = {}
    for link in links:
        name = link.get("ifname")
        index = link.get("ifindex")
        require(name in names and name not in inventory and lab.integer(index)
                and index > 0 and "UP" not in link.get("flags", [])
                and not ({"master", "master_index", "xdp", "xdp_prog_id",
                          "xdp_attached"} & set(link)), "unexpected_fixture_link")
        if name == "lo":
            require(link.get("link_type") == "loopback", "unexpected_loopback")
        else:
            require(link.get("linkinfo", {}).get("info_kind") == "veth",
                    "unexpected_peer_kind")
        inventory[name] = link
    require(set(inventory) == set(names)
            and len({x["ifindex"] for x in inventory.values()}) == len(names),
            "incomplete_fixture_inventory")
    return inventory


def peer_manifest(inventories, nsids, identities):
    require(set(inventories) == set(NET_PINS), "incomplete_fixture_inventory")
    require(set(identities) == set(NET_PINS)
            and all(exact_id(v) for v in identities.values())
            and len({tuple(v) for v in identities.values()}) == len(NET_PINS),
            "overlapping_network_namespaces")
    require(set(nsids) == {(src, dst) for _, _, peer in PAIRS
                          for src, dst in (("resource.net", peer), (peer, "resource.net"))}
            and all(lab.integer(v) for v in nsids.values()), "incomplete_peer_nsid")
    require(nsids[("resource.net", "left.net")] != nsids[("resource.net", "right.net")],
            "overlapping_peer_nsids")
    resource = checked_inventory(inventories["resource.net"], lab.LINKS)
    links = {"lo": {"ifindex": resource["lo"]["ifindex"]}}
    peers = {}
    for local, remote, pin_name in PAIRS:
        peer = checked_inventory(inventories[pin_name], {"lo", remote})[remote]
        here = resource[local]
        require(here.get("link_index") == peer["ifindex"]
                and peer.get("link_index") == here["ifindex"]
                and here.get("link_netnsid") == nsids[("resource.net", pin_name)]
                and peer.get("link_netnsid") == nsids[(pin_name, "resource.net")],
                "reciprocal_peer_identity_mismatch")
        links[local] = {"ifindex": here["ifindex"], "peer_ifindex": peer["ifindex"],
                        "peer_netnsid": here["link_netnsid"]}
        peers[local] = {"pin": pin_name, "namespace": identities[pin_name],
                        "ifname": remote, "ifindex": peer["ifindex"],
                        "resource_ifindex": here["ifindex"],
                        "resource_netnsid": peer["link_netnsid"]}
    return links, peers


def control_manifest(inventories, identities, nsids):
    left, right = network.CONTROL_PINS
    require(set(inventories) == set(identities) == set(ALL_NET_PINS)
            and all(exact_id(v) for v in identities.values())
            and len({tuple(v) for v in identities.values()}) == len(ALL_NET_PINS),
            "overlapping_control_namespaces")
    require(set(nsids) == {(left, right), (right, left)}
            and all(lab.integer(v) for v in nsids.values()), "invalid_control_nsids")
    result = {}
    for source, target, name, other in (
            (left, right, "sl3a_cl", "sl3a_cr"),
            (right, left, "sl3a_cr", "sl3a_cl")):
        here = checked_inventory(inventories[source], network.LINK_NAMES[source])[name]
        there = checked_inventory(inventories[target], network.LINK_NAMES[target])[other]
        require(here.get("link_index") == there["ifindex"]
                and here.get("link_netnsid") == nsids[(source, target)],
                "control_peer_identity_mismatch")
        result[source] = {"namespace": identities[source], "ifname": name,
                          "ifindex": here["ifindex"], "peer_pin": target,
                          "peer_ifindex": there["ifindex"],
                          "peer_netnsid": nsids[(source, target)]}
    return result


def approval_candidate(a, identities, user, links, peers):
    """Not an approval: all review/run flags intentionally false."""
    candidate = {key: a[key] for key in
                 (*ATTESTATIONS, *DIGEST_KEYS, *(key for _, key in launcher.UNIT_FILES),
                  "reviewed_commit", "roles", "machine_id",
                  "boot_id", "host_user_ns", "host_net_ns")}
    candidate.update(format_version=1, scope="3A_CLOSED_ONLY", run_authorized=False,
                     topology_reviewed=False, containment_ready=False,
                     launcher_reviewed=False, peer_pins_reviewed=False,
                     local_install_reviewed=False, ipv6_fixture_authorized=False,
                     resource_user_ns=user, resource_net_ns=identities["resource.net"],
                     links=links, peers=peers)
    if "probe_identities" in a:
        candidate["probe_identities"] = a["probe_identities"]
        if "acquisition_identities" in a:
            candidate["acquisition_identities"] = a["acquisition_identities"]
    if a.get("offload_preparation_authorized") is True:
        import offload_preflight_3a as offload
        candidate["inventory_tools"] = offload.verify_bootstrap_fields(a)
        candidate["reviewed_inventory_binary_sha256"] = dict(a["reviewed_inventory_binary_sha256"])
    candidate.update(probe_role_reviewed=False, probe_topology_reviewed=False,
                     evidence_readback_authorized=False,
                     external_owner_reviewed=False, scoped_actuator_reviewed=False,
                     owned_process_reviewed=False, retention_reviewed=False,
                     witness_reviewed=False, systemd_fixture_reviewed=False,
                     systemd_stop_reviewed=False, systemd_owner_reviewed=False,
                     network_readback_reviewed=False, inventory_collector_reviewed=False,
                     witness_acquisition_reviewed=False, inventory_stream_reviewed=False,
                     inventory_tools_reviewed=False, inventory_offloads_reviewed=False,
                     offload_preparation_reviewed=False, inventory_binary_provenance_reviewed=False,
                     owned_witness_reviewed=False, confined_trace_reviewed=False)
    return candidate


def configure_down_candidate(a, candidate, identities):
    """Apply only fixed down-only synthetic intent in a future approved stage.

    Local command success and local readback are not independent
    evidence. Never raise an interface or promote candidate authority.
    Full route/neighbor/role and kernel proof is still a run blocker.
    """
    require(EXECUTION_READY and network.EXECUTION_READY and lab.EXECUTION_READY
            and launcher.EXECUTION_READY and ipv6.EXECUTION_READY,
            "preparation_only_execution_blocked")
    require(a.get("fixture_network_preparation_authorized") is True
            and candidate["run_authorized"] is False
            and candidate["linkup_authorized"] is False, "down_network_preparation_not_approved")
    plan = network.configuration_plan(candidate)
    require(set(identities) == set(ALL_NET_PINS), "incomplete_fixture_namespaces")

    def check_down():
        host_context(a)
        for pin_name in ALL_NET_PINS:
            require(identities[pin_name] != a["host_net_ns"], "host_namespace_refused")
            indexed = checked_inventory(inspect_links(pin_name, identities),
                                        network.LINK_NAMES[pin_name])
            require(all("LOWER_UP" not in row["flags"] for row in indexed.values()),
                    "fixture_carrier_unexpected")
            for entry in candidate["probe_endpoints"].values():
                if entry["pin"] == pin_name:
                    link = indexed[entry["ifname"]]
                    require(link["ifindex"] == entry["ifindex"]
                            and link["address"] == entry["mac"]
                            and "LOWER_UP" not in link["flags"], "fixture_identity_changed")

    def local(pin_name, argv):
        require(pin_name in ALL_NET_PINS, "unexpected_network_target")
        check_down()
        verify_pin(pin_name, identities[pin_name])
        output = fixed_command([NSENTER, "--net=" + str(PINS / pin_name), "--", *argv])
        verify_pin(pin_name, identities[pin_name])
        check_down()
        return output

    def offload_boundary():
        """Rebind both resource pairs and the isolated control pair."""
        check_down()
        inventories = {name: inspect_links(name, identities) for name in ALL_NET_PINS}
        nsids = {(src, dst): query_peer_nsid(src, dst, identities)
                 for _, _, peer in PAIRS
                 for src, dst in (("resource.net", peer), (peer, "resource.net"))}
        links, peers = peer_manifest({n: inventories[n] for n in NET_PINS}, nsids,
                                     {n: identities[n] for n in NET_PINS})
        left, right = network.CONTROL_PINS
        control = control_manifest(inventories, identities,
                                   {(src, dst): query_peer_nsid(src, dst, identities)
                                    for src, dst in ((left, right), (right, left))})
        require(links == candidate["links"] and peers == candidate["peers"]
                and control == candidate["control_links"],
                "offload_reciprocal_identity_changed")
        check_down()

    def prepare_offload():
        import offload_preflight_3a as offload
        import inventory_collector_3a as collector
        offload.gate()
        require(a.get("offload_preparation_authorized") is True
                and candidate.get("run_authorized") is False
                and candidate.get("linkup_authorized") is False,
                "offload_preparation_not_authorized")
        fields = {"inventory_tools": offload.verify_bootstrap_fields(a)}

        def query(pin_name, argv):
            # Fixed feature commands are generated by the pure policy, not
            # accepted from a request. Revalidate tools and topology each time.
            offload_boundary()
            collector.verify_tool_files(fields)
            out = local(pin_name, list(argv))
            collector.verify_tool_files(fields)
            offload_boundary()
            return out

        for pin_name, names in network.LINK_NAMES.items():
            for iface in sorted(names - {"lo"}):
                for feature, _ in offload.DISABLE:
                    observed = query(pin_name, (offload.ETHTOOL, "-k", iface))
                    command = offload.feature_command(candidate, pin_name, iface,
                                                      feature, observed)
                    if command is not None:
                        query(pin_name, command)
                        observed = query(pin_name, (offload.ETHTOOL, "-k", iface))
                        require(collector.parse_feature_map(iface, observed)[feature]
                                in ("off", "off [fixed]"), "offload_write_unverified")
        # Read back every interface only after all writes. This separate
        # provisioner observation is a proposed baseline, not approval.
        observations = {pin_name: {
            iface: query(pin_name, (offload.ETHTOOL, "-k", iface))
            for iface in sorted(names)}
            for pin_name, names in network.LINK_NAMES.items()}
        candidate["inventory_offloads"] = offload.build_offload_fields(candidate, observations)
        candidate["offload_preparation_commands_completed"] = True
        require(candidate["inventory_tools_reviewed"] is False
                and candidate["inventory_offloads_reviewed"] is False
                and candidate["offload_preparation_reviewed"] is False,
                "offload_candidate_review_flags_changed")

    # Configuration is confined to the fresh fixture while all links
    # remain down. A failed write/readback stops; no rollback guessing.
    for pin_name, key, value in plan["settings"]:
        local(pin_name, ["/usr/sbin/sysctl", "-w", f"{key}={value}"])
        require(local(pin_name, ["/usr/sbin/sysctl", "-n", key]).strip() == str(value),
                "fixture_sysctl_readback_mismatch")
    for pin_name, iface, family, address, prefix, nodad in plan["addresses"]:
        argv = [lab.IP, f"-{family}", "address", "add", f"{address}/{prefix}",
                "dev", iface]
        if nodad:
            argv.append("nodad")
        local(pin_name, argv)
    for pin_name, iface, family, address, mac, state in plan["neighbors"]:
        local(pin_name, [lab.IP, f"-{family}", "neigh", "add", address,
                         "lladdr", mac, "nud", state, "dev", iface])
    for pin_name, iface, family, target, prefix, gateway, flag in plan["routes"]:
        local(pin_name, [lab.IP, f"-{family}", "route", "add", f"{target}/{prefix}",
                         "via", gateway, "dev", iface, flag])
    # Retain only a non-authorizing marker; a later independent
    # collector must inspect all actual settings, addresses, neighbors,
    # route tables/rules, peer identity and offload before link-up.
    check_down()
    if a.get("offload_preparation_authorized") is True:
        prepare_offload()
    candidate["down_configuration_commands_completed"] = True
    candidate["fixture_network_configured"] = False


def write_candidate(candidate):
    path = PINS / CANDIDATE
    data = (json.dumps(candidate, sort_keys=True, indent=2) + "\n").encode()
    require(len(data) <= lab.MAX_APPROVAL_BYTES, "candidate_too_large")
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, "wb") as stream:
        stream.write(data)
        stream.flush()
        os.fsync(stream.fileno())
    # No copy to the approval location; operator review is a separate gate.


def provision():
    require(EXECUTION_READY and lab.EXECUTION_READY and launcher.EXECUTION_READY
            and ipv6.EXECUTION_READY and network.EXECUTION_READY,
            "preparation_only_execution_blocked")
    a = read_bootstrap()
    validate_bootstrap(a)
    verify_context(a)
    if a.get("offload_preparation_authorized") is True:
        import offload_preflight_3a as offload
        offload.gate()
        offload.verify_reviewed_tools(a)
    os.mkdir(PINS, 0o700)  # exclusive; no stale fixture adoption
    holders = []
    pins = ALL_NET_PINS if "probe_identities" in a else NET_PINS
    try:
        resource = start_holder(a, True)
        holders.append(resource)
        user = pin(a, resource[0], "user", USER_PIN)
        identities = {"resource.net": pin(a, resource[0], "net", "resource.net")}
        for name in pins[1:]:
            holder = start_holder(a, False)
            holders.append(holder)
            identities[name] = pin(a, holder[0], "net", name)
        require(len({tuple(v) for v in identities.values()}) == len(pins),
                "overlapping_network_namespaces")
        for name in pins:
            checked_inventory(inspect_links(name, identities), {"lo"})
        for (local, remote, peer), holder in zip(PAIRS, holders[1:]):
            host_context(a)
            verify_pin("resource.net", identities["resource.net"])
            verify_pin(peer, identities[peer])
            # PID is a direct, unreaped child and checked against pinned
            # descriptor. Both ends created directly in private namespaces.
            require(lab.identity(os.stat(f"/proc/{holder[0]}/ns/net"))
                    == identities[peer], "peer_holder_changed")
            fixed_command([NSENTER, "--net=" + str(PINS / "resource.net"),
                           "--", lab.IP, "link", "add", "name", local,
                           "type", "veth", "peer", "name", remote,
                           "netns", str(holder[0])])
        if pins == ALL_NET_PINS:
            left, right = network.CONTROL_PINS
            host_context(a)
            verify_pin(left, identities[left])
            verify_pin(right, identities[right])
            target = holders[pins.index(right)][0]
            require(lab.identity(os.stat(f"/proc/{target}/ns/net"))
                    == identities[right], "control_holder_changed")
            fixed_command([NSENTER, "--net=" + str(PINS / left), "--", lab.IP,
                           "link", "add", "name", "sl3a_cl", "type", "veth",
                           "peer", "name", "sl3a_cr", "netns", str(target)])
        inventories = {name: inspect_links(name, identities) for name in pins}
        nsids = {(src, dst): query_peer_nsid(src, dst, identities)
                 for _, _, peer in PAIRS
                 for src, dst in (("resource.net", peer), (peer, "resource.net"))}
        links, peers = peer_manifest({n: inventories[n] for n in NET_PINS}, nsids,
                                     {n: identities[n] for n in NET_PINS})
        candidate = approval_candidate(a, identities, user, links, peers)
        if pins == ALL_NET_PINS:
            left, right = network.CONTROL_PINS
            control_nsids = {(src, dst): query_peer_nsid(src, dst, identities)
                             for src, dst in ((left, right), (right, left))}
            candidate["control_links"] = control_manifest(inventories, identities, control_nsids)
            indexed = {name: checked_inventory(inventories[name], network.LINK_NAMES[name])
                       for name in pins}
            candidate["probe_endpoints"] = network.endpoint_manifest(candidate, identities, indexed)
            # The candidate carries intent only, not a configured topology.
            candidate["fixture_network_reviewed"] = False
            candidate["fixture_network_configured"] = False
            candidate["linkup_authorized"] = False
            configure_down_candidate(a, candidate, identities)
        write_candidate(candidate)
        lab.emit("down_fixture_candidate_not_run_approval")
    finally:
        # Reap only our children; bind mounts retain namespace identity.
        # On partial failure retain down-only pins for operator containment.
        # Do not unmount/delete blindly or allow another provisioning attempt.
        for pid, fd in reversed(holders):
            os.close(fd)
            stop_holder(pid)


def main():
    try:
        provision()
    except lab.Blocked as exc:
        lab.emit("containment_required", reason=str(exc))
        return 1
    except (OSError, ValueError, KeyError, TypeError, AttributeError,
            subprocess.SubprocessError, OverflowError, struct.error):
        lab.emit("containment_required", reason="provisioning_unverified_or_uncertain")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
