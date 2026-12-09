"""Preparation-only real-kernel observation fixture; never execute in CI.

Keep IPv6 enabled, but do not adopt link-local exceptions into the existing
worker until actual isolated-kernel evidence has been reviewed. This reader
does not create interfaces, change sysctls, send packets or change rules.
"""
import argparse
import hashlib
import ipaddress
from pathlib import Path
import subprocess
import sys

import closed_only_3a as lab

EXECUTION_READY = False
VETH = ("sl3a_left", "sl3a_right")
PREFIX = ipaddress.IPv6Network("fe80::/64")
RESERVED = ipaddress.IPv6Network("fe80::/10")
SETTINGS = ("disable_ipv6", "addr_gen_mode", "accept_ra", "autoconf",
            "accept_redirects", "router_solicitations")


def require(condition, reason):
    lab.require(condition, reason)


def classify(links, addresses, routes, expected, settings, phase):
    """Pure candidate policy; only exact, device-bound link-local forms."""
    require(phase in ("down", "up"), "invalid_phase")
    require(set(settings) == set(VETH), "missing_ipv6_settings")
    for name in VETH:
        value = settings[name]
        require(set(value) == set(SETTINGS), "missing_ipv6_settings")
        require(value["disable_ipv6"] == 0 and value["addr_gen_mode"] == 0
                and all(value[k] == 0 for k in SETTINGS[2:]),
                "unexpected_ipv6_autoconfiguration")
    require(all(("UP" in link.get("flags", [])) == (phase == "up")
                for link in links if link.get("ifname") in VETH),
            "unexpected_link_phase")

    local = {name: set() for name in VETH}
    filtered_addresses = []
    for iface in addresses:
        ordinary = []
        name = iface["ifname"]
        for addr in iface.get("addr_info", []):
            address = ipaddress.ip_address(addr["local"])
            if address.version == 6 and address in RESERVED:
                require(name in VETH and phase == "up" and address in PREFIX
                        and addr["prefixlen"] == 64
                        and addr.get("family") == "inet6"
                        and addr.get("scope") == "link"
                        and not any(addr.get(k) for k in ("tentative", "dadfailed",
                                                        "deprecated", "temporary"))
                        and not ({"tentative", "dadfailed", "deprecated", "temporary"}
                                 & set(addr.get("flags", []))),
                        "unexpected_linklocal_address")
                require(address not in local[name], "duplicate_linklocal_address")
                local[name].add(address)
            else:
                ordinary.append(addr)
        filtered_addresses.append({**iface, "addr_info": ordinary})

    prefix_count = dict.fromkeys(VETH, 0)
    host_count = dict.fromkeys(VETH, 0)
    ordinary_routes = []
    for route in routes:
        dst = route.get("dst")
        network = None if dst in (None, "default") else ipaddress.ip_network(dst, strict=False)
        if network is None or network.version != 6 or not network.overlaps(RESERVED):
            ordinary_routes.append(route)
            continue
        name = route.get("dev")
        require(name in VETH and phase == "up" and network.subnet_of(PREFIX)
                and route.get("protocol") == "kernel"
                and not ({"gateway", "via", "nexthops", "nhid", "encap", "from",
                          "prefsrc", "src", "expires"} & set(route)),
                "unexpected_linklocal_route")
        kind = route.get("type", "unicast")
        table = route.get("table", "main")
        # No wildcard route acceptance. The exact kernel-generated main
        # prefix and local host route must agree with this device's address.
        if kind == "unicast" and table in ("main", 254) and network == PREFIX:
            require(route.get("scope", "global") in ("global", "link"),
                    "unexpected_linklocal_scope")
            prefix_count[name] += 1
        elif kind == "local" and table in ("local", 255) and network.prefixlen == 128:
            require(network.network_address in local[name]
                    and route.get("scope", "global") in ("global", "host"),
                    "unbound_linklocal_host_route")
            host_count[name] += 1
        else:
            raise lab.Blocked("unexpected_linklocal_route_kind")

    # Reuse all existing checks for ordinary topology, not a broad exception.
    ordinary = lab.check_topology(links, filtered_addresses, ordinary_routes, expected,
                                  down=(phase == "down"))
    count = 1 if phase == "up" else 0
    require(all(len(local[name]) == prefix_count[name] == host_count[name] == count
                for name in VETH), "missing_or_excess_linklocal_evidence")
    # Require actual IPv6 test addresses in the up phase, not an IPv4-only pass.
    if phase == "up":
        for iface in filtered_addresses:
            if iface["ifname"] in VETH:
                require(any(a.get("family") == "inet6" for a in iface["addr_info"]),
                        "missing_synthetic_ipv6_address")
    summary = {"phase": phase, "links": {
        name: {"linklocal_addresses": len(local[name]),
               "prefix_routes": prefix_count[name], "local_routes": host_count[name]}
        for name in VETH
    }}
    # Raw synthetic identities are used only for stable local comparisons.
    # The public evidence event contains counts, not address/interface data.
    fingerprint = (ordinary, tuple((name, tuple(sorted(local[name]))) for name in VETH),
                   sorted(repr(sorted(route.items())) for route in routes), settings)
    return summary, fingerprint


def collect(a, phase):
    """Read real kernel state only after independently approved setup."""
    lab.check_namespace(a)
    first = lab.check_closed_rules(lab.rules(a))
    links = lab.parse_json(lab.command(a, [lab.IP, "-d", "-j", "link", "show"]))
    addresses = lab.parse_json(lab.command(a, [lab.IP, "-j", "address", "show"]))
    routes = []
    for family in ("-4", "-6"):
        routes.extend(lab.parse_json(lab.command(
            a, [lab.IP, family, "-j", "route", "show", "table", "all"]
        )))
    settings = {}
    for name in VETH:
        settings[name] = {key: int(Path("/proc/sys/net/ipv6/conf", name, key)
                                  .read_text().strip()) for key in SETTINGS}
    # Reject nonstandard policy routing; do not trust absence of a main-table
    # default alone. Other rule forms are inconclusive on the target kernel.
    for family in ("-4", "-6"):
        rules = lab.parse_json(lab.command(a, [lab.IP, family, "-j", "rule", "show"]))
        require(isinstance(rules, list), "invalid_policy_rules")
        seen = set()
        for rule in rules:
            table = rule.get("table")
            priority = rule.get("priority")
            pair = (priority, table)
            require(pair in {(0, "local"), (32766, "main"), (32767, "default")}
                    and pair not in seen and rule.get("src") == "all"
                    and not (set(rule) - {"priority", "src", "table", "protocol"}),
                    "unexpected_policy_rule")
            seen.add(pair)
        require({(0, "local"), (32766, "main")} <= seen, "missing_policy_rule")
    result = classify(links, addresses, routes, a["links"], settings, phase)
    second = lab.check_closed_rules(lab.rules(a))
    require(all(second[h][k] >= first[h][k] for h in lab.HOOKS for k in ("bytes", "packets")),
            "counter_rollback")
    lab.check_namespace(a)
    return result


def run(phase):
    require(EXECUTION_READY and lab.EXECUTION_READY, "preparation_only_execution_blocked")
    a = lab.read_approval()
    lab.check_worker_context(a, "readback")
    require(a.get("ipv6_fixture_authorized") is True
            and hashlib.sha256(Path(__file__).read_bytes()).hexdigest()
            == a.get("ipv6_fixture_sha256"), "fixture_not_approved")
    require(lab.command(a, [lab.NFT, "--version"]).split()[1] == "v" + lab.NFT_VERSION,
            "nft_version_mismatch")
    first = collect(a, phase)
    second = collect(a, phase)
    require(first == second, "unstable_linklocal_observation")
    lab.emit("ipv6_linklocal_observation_not_traffic_proof", **second[0])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("phase", choices=("down", "up"))
    args = parser.parse_args()
    try:
        run(args.phase)
    except lab.Blocked as exc:
        lab.emit("containment_required", reason=str(exc))
        return 1
    except (OSError, ValueError, KeyError, TypeError, AttributeError,
            subprocess.SubprocessError, OverflowError, IndexError):
        lab.emit("containment_required", reason="unverified_or_uncertain")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
