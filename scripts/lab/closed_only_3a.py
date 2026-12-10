"""3A closed-only worker candidate; preparation is NOT run authorization.

Only an independently reviewed launcher in a disposable child namespace may
start a worker. No namespace entry/creation, host firewall change, allow
rule, repair, automatic reopening, generic IPC or real device access.
"""
import argparse
import fcntl
import hashlib
import ipaddress
import json
import os
from pathlib import Path
import re
import stat
import subprocess
import sys
import time

KERNEL = "6.8.0-155-generic"
NFT_VERSION = "1.0.9"
# Preparation-only hard interlock. A reviewed launcher, independent
# containment and probe/reboot harness are prerequisites to removing it.
# A local approval file or a CLI argument cannot bypass this interlock.
EXECUTION_READY = False
APPROVAL_DIR = "/etc/stemic-lab"
APPROVAL_FILE = "3a-run-approved.json"
NFT = "/usr/sbin/nft"
IP = "/usr/sbin/ip"
NS_GET_USERNS = 0xB701
NET_ADMIN = 1 << 12
ROLES = ("enforcer", "readback", "observer")
HOOKS = ("input", "output", "forward")
LINKS = {"lo", "sl3a_left", "sl3a_right"}
TABLE = "sl3a_closed"
# One atomic, fixed DROP-only transaction. No deletion or replacement.
BASELINE = """table inet sl3a_closed {
    chain input { type filter hook input priority 0; policy drop; counter drop; }
    chain output { type filter hook output priority 0; policy drop; counter drop; }
    chain forward { type filter hook forward priority 0; policy drop; counter drop; }
}
"""
NETWORKS = {
    "lo": ("127.0.0.0/8", "::1/128"),
    "sl3a_left": ("192.0.2.0/30", "2001:db8:1::/64"),
    "sl3a_right": ("198.51.100.0/30", "2001:db8:2::/64"),
}


class Blocked(Exception):
    """Fixed redacted reason codes."""


def require(condition, reason):
    if not condition:
        raise Blocked(reason)


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, "duplicate_json_key")
        result[key] = value
    return result


def parse_json(value):
    return json.loads(value, object_pairs_hook=unique_object)


def integer(value):
    return type(value) is int and value >= 0


def identity(info):
    return [info.st_dev, info.st_ino]


def check_closed_rules(document):
    """Complete nft JSON inventory; ignore metadata, handles and counter values."""
    require(isinstance(document, dict) and set(document) == {"nftables"},
            "invalid_ruleset")
    items = document["nftables"]
    require(isinstance(items, list), "invalid_ruleset")
    table_seen = False
    chains = set()
    counters = {}
    meta_seen = False
    for item in items:
        require(isinstance(item, dict) and len(item) == 1, "invalid_object")
        kind, obj = next(iter(item.items()))
        require(isinstance(obj, dict), "invalid_object")
        if kind == "metainfo":
            require(not meta_seen, "duplicate_metainfo")
            meta_seen = True
            continue
        obj = dict(obj)
        obj.pop("handle", None)
        if kind == "table":
            require(not table_seen and obj == {"family": "inet", "name": TABLE},
                    "unexpected_table")
            table_seen = True
        elif kind == "chain":
            name = obj.get("name")
            require(name in HOOKS and name not in chains, "unexpected_chain")
            require(obj == {"family": "inet", "table": TABLE, "name": name,
                            "type": "filter", "hook": name, "prio": 0,
                            "policy": "drop"}, "unexpected_chain")
            chains.add(name)
        elif kind == "rule":
            name = obj.get("chain")
            require(name in HOOKS and name not in counters, "unexpected_rule")
            expr = obj.pop("expr", None)
            require(obj == {"family": "inet", "table": TABLE, "chain": name},
                    "unexpected_rule")
            require(isinstance(expr, list) and len(expr) == 2
                    and expr[1] == {"drop": None}
                    and isinstance(expr[0], dict) and set(expr[0]) == {"counter"},
                    "unexpected_expression")
            counter = expr[0]["counter"]
            require(isinstance(counter, dict) and set(counter) == {"packets", "bytes"}
                    and all(integer(v) for v in counter.values()), "invalid_counter")
            counters[name] = counter
        else:
            raise Blocked("unexpected_ruleset_object")
    require(table_seen and chains == set(HOOKS) and set(counters) == set(HOOKS),
            "incomplete_closed_baseline")
    return counters


def empty_rules(document):
    require(isinstance(document, dict) and set(document) == {"nftables"}
            and isinstance(document["nftables"], list), "invalid_ruleset")
    items = document["nftables"]
    return len(items) <= 1 and all(
        isinstance(item, dict) and set(item) == {"metainfo"}
        and isinstance(item["metainfo"], dict) for item in items
    )


def check_topology(links, addresses, routes, expected, down=False):
    """Only pinned synthetic links, allowed prefixes and directly attached routes."""
    require(isinstance(links, list) and len(links) == 3, "unexpected_links")
    names = set()
    indexes = set()
    for link in links:
        name = link.get("ifname")
        require(name in LINKS and name not in names, "unexpected_links")
        names.add(name)
        index = link.get("ifindex")
        require(integer(index) and index > 0 and index not in indexes,
                "invalid_interface_identity")
        indexes.add(index)
        pinned = expected[name]
        require(index == pinned["ifindex"] and "master" not in link
                and "master_index" not in link, "interface_identity_changed")
        require(not ({"xdp", "xdp_prog_id", "xdp_attached"} & set(link)),
                "unexpected_xdp")
        if down:
            require("UP" not in link.get("flags", []), "transit_not_down")
        if name == "lo":
            require(link.get("link_type") == "loopback", "unexpected_link_kind")
        else:
            require(link.get("linkinfo", {}).get("info_kind") == "veth"
                    and link.get("link_index") == pinned["peer_ifindex"]
                    and integer(link.get("link_netnsid"))
                    and link["link_netnsid"] == pinned["peer_netnsid"],
                    "unexpected_veth_peer")
    require(names == LINKS, "missing_links")
    require(isinstance(addresses, list) and len(addresses) == 3,
            "unexpected_addresses")
    seen = set()
    for iface in addresses:
        name = iface.get("ifname")
        require(name in LINKS and name not in seen
                and iface.get("ifindex") == expected[name]["ifindex"],
                "address_interface_changed")
        seen.add(name)
        for addr in iface.get("addr_info", []):
            local = ipaddress.ip_address(addr["local"])
            network = ipaddress.ip_network(f"{local}/{addr['prefixlen']}", strict=False)
            require(any(network.version == allowed.version and network.subnet_of(allowed)
                        for allowed in map(ipaddress.ip_network, NETWORKS[name])),
                    "unexpected_address")
    require(seen == LINKS and isinstance(routes, list), "incomplete_topology")
    for route in routes:
        require(not ({"gateway", "via", "nexthops", "nhid", "encap", "from"}
                     & set(route)), "unexpected_route")
        name = route.get("dev")
        dst = route.get("dst")
        require(name in LINKS and dst not in (None, "default"), "unexpected_route")
        network = ipaddress.ip_network(dst, strict=False)
        allowed = [ipaddress.ip_network(n) for n in NETWORKS[name]]
        allowed.append(ipaddress.ip_network("ff00::/8"))
        require(any(network.version == a.version and network.subnet_of(a)
                    for a in allowed), "unexpected_route")
    # Compare bounded structural observations, not interface indexes alone.
    # Strip transient address lifetimes from the comparison; do not expose
    # the raw topology in evidence emitted to stdout.
    stable_addresses = sorted(
        (iface["ifname"], addr["local"], addr["prefixlen"])
        for iface in addresses for addr in iface.get("addr_info", [])
    )
    return {
        "links": sorted((link["ifname"], link["ifindex"],
                         sorted(link.get("flags", []))) for link in links),
        "addresses": stable_addresses,
        "routes": sorted(json.dumps(route, sort_keys=True) for route in routes),
    }


def root_owned(info, mode):
    return info.st_uid == 0 and not info.st_mode & 0o022 and mode(info.st_mode)


MAX_APPROVAL_BYTES = 128 * 1024


def read_approval():
    # Root-controlled local file only; never generated by this worker.
    flags = os.O_RDONLY | os.O_CLOEXEC | os.O_NOFOLLOW
    directory = os.open(APPROVAL_DIR, flags | os.O_DIRECTORY)
    try:
        require(root_owned(os.fstat(directory), stat.S_ISDIR), "unsafe_approval_dir")
        fd = os.open(APPROVAL_FILE, flags | os.O_NONBLOCK, dir_fd=directory)
        with os.fdopen(fd, "rb") as approval:
            info = os.fstat(approval.fileno())
            require(root_owned(info, stat.S_ISREG) and info.st_nlink == 1
                    and 0 < info.st_size <= MAX_APPROVAL_BYTES, "unsafe_approval_file")
            data = approval.read(MAX_APPROVAL_BYTES + 1)
            require(len(data) <= MAX_APPROVAL_BYTES, "unsafe_approval_file")
            return parse_json(data)
    finally:
        os.close(directory)


def validate_approval(a, role):
    require(a["scope"] == "3A_CLOSED_ONLY" and a["run_authorized"] is True
            and a["owner_self_review"] is True
            and a["provider_ssh_restricted"] is True
            and a["key_only_ssh"] is True
            and a["console_available"] is True
            and a["vnc_disabled_outside_use"] is True
            and a["snapshots_and_backups_off"] is True
            and a["no_snapshot_restore"] is True
            and a["management_only_eth0"] is True
            and a["topology_reviewed"] is True
            and a["containment_ready"] is True
            and a["launcher_reviewed"] is True, "run_approval_incomplete")
    require(re.fullmatch(r"[0-9a-f]{40}", a["reviewed_commit"])
            and re.fullmatch(r"[0-9a-f]{64}", a["worker_sha256"]),
            "invalid_review_binding")
    require(set(a["roles"]) == set(ROLES), "invalid_roles")
    roles = a["roles"]
    uids = [roles[r]["uid"] for r in ROLES]
    gids = [roles[r]["gid"] for r in ROLES]
    host_uids = [roles[r]["host_uid"] for r in ROLES]
    require(all(integer(x) and x > 0 for x in uids + gids + host_uids)
            and len(set(uids)) == len(ROLES) and len(set(gids)) == len(ROLES)
            and len(set(host_uids)) == len(ROLES), "role_identity_overlap")
    require(role in roles, "invalid_role")
    require(set(a["links"]) == LINKS, "invalid_link_manifest")
    for name, link in a["links"].items():
        require(integer(link["ifindex"]) and link["ifindex"] > 0,
                "invalid_link_manifest")
        if name != "lo":
            require(integer(link["peer_ifindex"]) and link["peer_ifindex"] > 0
                    and integer(link["peer_netnsid"]), "invalid_link_manifest")
    for key in ("host_user_ns", "host_net_ns", "resource_user_ns", "resource_net_ns"):
        require(isinstance(a[key], list) and len(a[key]) == 2
                and all(integer(x) and x > 0 for x in a[key]), "invalid_namespace")
    require(a["host_user_ns"] != a["resource_user_ns"]
            and a["host_net_ns"] != a["resource_net_ns"], "host_namespace_refused")


def check_namespace(a):
    require(identity(os.stat("/proc/self/ns/user")) == a["resource_user_ns"],
            "wrong_user_namespace")
    fd = os.open("/proc/self/ns/net", os.O_RDONLY | os.O_CLOEXEC)
    try:
        require(identity(os.fstat(fd)) == a["resource_net_ns"], "wrong_network_namespace")
        owner = fcntl.ioctl(fd, NS_GET_USERNS)
        try:
            require(identity(os.fstat(owner)) == a["resource_user_ns"],
                    "network_owner_mismatch")
        finally:
            os.close(owner)
    finally:
        os.close(fd)


def check_worker_context(a, role):
    require(os.environ.get("CI") is None and os.environ.get("GITHUB_ACTIONS") is None,
            "ci_execution_refused")
    validate_approval(a, role)
    require(os.uname().release == KERNEL, "kernel_mismatch")
    release = Path("/etc/os-release").read_text().splitlines()
    require('VERSION_ID="24.04"' in release and 'ID=ubuntu' in release, "os_mismatch")
    require(Path("/etc/machine-id").read_text().strip() == a["machine_id"]
            and Path("/proc/sys/kernel/random/boot_id").read_text().strip() == a["boot_id"],
            "host_or_boot_mismatch")
    require(hashlib.sha256(Path(__file__).read_bytes()).hexdigest() == a["worker_sha256"],
            "worker_digest_mismatch")
    r = a["roles"][role]
    require(os.getuid() == os.geteuid() == r["uid"]
            and os.getgid() == os.getegid() == r["gid"]
            and not os.getgroups(), "unexpected_role_identity")
    status = dict(line.split(":", 1) for line in Path("/proc/self/status").read_text()
                  .splitlines() if ":" in line)
    cap = NET_ADMIN if role in ("enforcer", "readback") else 0
    for key in ("CapInh", "CapPrm", "CapEff", "CapBnd", "CapAmb"):
        require(int(status[key].strip(), 16) == cap, "unexpected_capabilities")
    require(status["NoNewPrivs"].strip() == "1" and status["Seccomp"].strip() == "2",
            "launcher_sandbox_missing")
    require(all(int(x) == r["uid"] for x in status["Uid"].split())
            and all(int(x) == r["gid"] for x in status["Gid"].split()),
            "unexpected_saved_identity")
    uid_map = [tuple(map(int, line.split())) for line in
               Path("/proc/self/uid_map").read_text().splitlines()]
    require(any(inner == 0 and outer == 0 and count > 0
                for inner, outer, count in uid_map), "unexpected_uid_map")
    mapped = [outer + r["uid"] - inner for inner, outer, count in uid_map
              if inner <= r["uid"] < inner + count]
    require(mapped == [r["host_uid"]] and mapped[0] > 0, "unexpected_uid_map")
    for name in os.listdir("/proc/self/fd"):
        fd = int(name)
        try:
            info = os.fstat(fd)
        except OSError:
            continue  # directory iterator's already-closed descriptor
        require(fd <= 2 and (stat.S_ISFIFO(info.st_mode)
                             or stat.S_ISREG(info.st_mode)
                             or (stat.S_ISCHR(info.st_mode)
                                 and info.st_rdev == os.stat("/dev/null").st_rdev)),
                "unexpected_descriptor")
    check_namespace(a)


def command(a, argv, data=None):
    check_namespace(a)
    # Only fixed commands from this module, never caller arguments.
    result = subprocess.run(
        argv, input=data, text=True, capture_output=True, timeout=5,
        close_fds=True, cwd="/", env={"PATH": "/usr/sbin:/usr/bin", "LC_ALL": "C"},
    )
    check_namespace(a)
    require(result.returncode == 0, "command_failed_or_uncertain")
    require(len(result.stdout) <= 1_000_000, "output_too_large")
    return result.stdout


def topology(a, down=False):
    links = parse_json(command(a, [IP, "-d", "-j", "link", "show"]))
    addresses = parse_json(command(a, [IP, "-j", "address", "show"]))
    routes = []
    for family in ("-4", "-6"):
        routes.extend(parse_json(command(a, [IP, family, "-j", "route", "show",
                                            "table", "all"])))
    return check_topology(links, addresses, routes, a["links"], down=down)


def rules(a):
    return parse_json(command(a, [NFT, "-j", "list", "ruleset"]))


def readback(a):
    before = topology(a)
    first = check_closed_rules(rules(a))
    second = check_closed_rules(rules(a))
    require(topology(a) == before, "topology_changed")
    require(all(second[h][k] >= first[h][k] for h in HOOKS for k in ("bytes", "packets")),
            "counter_rollback")
    return second


def emit(event, **fields):
    print(json.dumps({"event": event, "monotonic_ns": time.monotonic_ns(),
                      "owner_self_review": True, **fields}), flush=True)


def run(role):
    # This PR prepares workers but does not supply a reviewed launcher,
    # independent actuator or complete traffic/reboot harness. Fail before
    # touching the approval path or running any command.
    require(EXECUTION_READY, "preparation_only_execution_blocked")
    # Never retry an uncertain mutation; stop and demand independent containment.
    a = read_approval()
    check_worker_context(a, role)
    if role == "observer":
        topology(a)
        emit("observer_ready_not_traffic_proof")
        while True:
            time.sleep(0.25)
            check_namespace(a)
            topology(a)
            emit("observer_heartbeat_not_proof")
    require(re.search(r"^nftables v" + re.escape(NFT_VERSION) + r"(?:\s|$)",
                      command(a, [NFT, "--version"])), "nft_version_mismatch")
    if role == "readback":
        emit("closed_readback_not_traffic_proof", counters=readback(a))
        return
    topology(a, down=True)
    require(empty_rules(rules(a)), "nonempty_ruleset_refused")
    command(a, [NFT, "-f", "-"], BASELINE)
    emit("install_ack_not_proof")
    # Separate process for death/stall cases; no subsequent writes.
    while True:
        time.sleep(0.25)
        check_namespace(a)
        emit("enforcer_heartbeat_not_proof")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("role", choices=ROLES)
    args = parser.parse_args()
    try:
        run(args.role)
    except Blocked as exc:
        emit("containment_required", reason=str(exc))
        return 1
    except (OSError, ValueError, KeyError, TypeError, AttributeError,
            subprocess.SubprocessError, OverflowError):
        emit("containment_required", reason="unverified_or_uncertain")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
