"""5C1: fixed read-only inventory contract and pre-link-up review.

No namespace entry, command invocation, packet acquisition or link mutation.
Raw inventories must eventually come from independently scoped readers.
The validators alone cannot authenticate that provenance.
"""
import ipaddress
import time

import closed_only_3a as lab
import fixture_network_3a as net
import probe_evidence_3a as evidence
import systemd_lifecycle_3a as systemd
import readback_stream_3a as stream

EXECUTION_READY = False
MAX_ROWS = 64
MAX_AGE_NS = net.MAX_READINESS_AGE_NS


def require(condition, reason):
    lab.require(condition, reason)


def read_plan(a):
    """Fixed read-only query catalogue, not an executable dispatcher."""
    net.validate_manifest(a)
    plan = net.configuration_plan(a)
    queries = {}
    for pin in net.LINK_NAMES:
        commands = [
            (lab.IP, "-d", "-j", "link", "show"),
            (lab.IP, "-j", "address", "show"),
        ]
        for family in ("-4", "-6"):
            commands.extend((
                (lab.IP, family, "-j", "route", "show", "table", "all"),
                (lab.IP, family, "-j", "rule", "show"),
                (lab.IP, family, "-j", "neigh", "show"),
            ))
        commands.extend(("/usr/sbin/sysctl", "-n", key)
                        for target, key, _ in plan["settings"] if target == pin)
        # Acquire full traffic-control and offload inventory in a later
        # independently scoped collector; no mutation command here.
        commands.append(("/usr/sbin/tc", "-j", "qdisc", "show"))
        for iface in sorted(net.LINK_NAMES[pin]):
            commands.extend((("/usr/sbin/tc", "-j", "filter", "show", "dev", iface, "root"),
                             ("/usr/sbin/tc", "-j", "filter", "show", "dev", iface, "ingress"),
                             ("/usr/sbin/tc", "-j", "filter", "show", "dev", iface, "egress"),
                             ("/usr/sbin/ethtool", "-k", iface)))
        queries[pin] = tuple(commands)
    return queries


def rows(value):
    require(isinstance(value, list) and len(value) <= MAX_ROWS
            and all(isinstance(row, dict) for row in value),
            "invalid_inventory_rows")
    return value


def unique(values, reason):
    require(len(values) == len(set(values)), reason)
    return set(values)


def verify_rules(value, family):
    seen = []
    for row in rows(value):
        require(set(row) <= {"priority", "src", "table", "protocol"}
                and row.get("src") == "all" and lab.integer(row.get("priority")),
                "unexpected_policy_rule")
        pair = (row["priority"], row.get("table"))
        require(pair in {(0, "local"), (32766, "main"), (32767, "default")},
                "unexpected_policy_rule")
        seen.append(pair)
    require({(0, "local"), (32766, "main")} <= unique(seen, "duplicate_policy_rule"),
            "missing_policy_rule")


def local_endpoints(a, pin):
    return {entry["ifname"]: entry for entry in net.validate_manifest(a).values()
            if entry["pin"] == pin}


def verify_links(a, pin, value):
    expected = local_endpoints(a, pin)
    seen, indices = [], []
    for row in rows(value):
        name = row.get("ifname")
        idx = row.get("ifindex")
        flags = row.get("flags")
        require(name in net.LINK_NAMES[pin] and lab.integer(idx) and idx > 0
                and isinstance(flags, list) and all(isinstance(x, str) for x in flags)
                and not {"UP", "LOWER_UP"}.intersection(flags)
                and not ({"master", "master_index", "xdp", "xdp_prog_id",
                          "xdp_attached"} & set(row)), "unexpected_down_link")
        if name == "lo":
            require(row.get("link_type") == "loopback", "wrong_loopback")
        else:
            entry = expected[name]
            require(idx == entry["ifindex"] and row.get("address") == entry["mac"]
                    and row.get("linkinfo", {}).get("info_kind") == "veth",
                    "fixture_link_binding_mismatch")
        seen.append(name)
        indices.append(idx)
    require(unique(seen, "duplicate_link") == net.LINK_NAMES[pin],
            "missing_fixture_links")
    unique(indices, "duplicate_link_index")


def verify_addresses(a, pin, value):
    expected = {(iface, family, address, prefix)
                for target, iface, family, address, prefix, _ in
                net.configuration_plan(a)["addresses"] if target == pin}
    observed, names = [], []
    indices = local_endpoints(a, pin)
    for row in rows(value):
        name = row.get("ifname")
        require(name in net.LINK_NAMES[pin], "unexpected_address_interface")
        names.append(name)
        if name != "lo":
            require(row.get("ifindex") == indices[name]["ifindex"],
                    "address_interface_index_mismatch")
        for addr in rows(row.get("addr_info")):
            family = {"inet": 4, "inet6": 6}.get(addr.get("family"))
            require(family is not None and lab.integer(addr.get("prefixlen"))
                    and not any(addr.get(k) for k in
                                ("tentative", "dadfailed", "temporary", "deprecated", "dynamic"))
                    and not ({"tentative", "dadfailed", "temporary", "deprecated", "dynamic"}
                             & set(addr.get("flags", []))), "uncertain_fixture_address")
            address = ipaddress.ip_address(addr["local"])
            require(address.version == family, "address_family_mismatch")
            # Down-only contract: no assigned loopback or link-local addresses
            # expected on this fresh fixture. Kernel differences fail closed.
            require(name != "lo" and addr.get("scope") == "global",
                    "unexpected_down_address")
            observed.append((name, family, str(address), addr["prefixlen"]))
    require(unique(names, "duplicate_address_interface") == net.LINK_NAMES[pin]
            and unique(observed, "duplicate_address") == expected,
            "fixture_addresses_mismatch")


def verify_neighbors(a, pin, family, value):
    expected = {(iface, address, mac) for target, iface, f, address, mac, _ in
                net.configuration_plan(a)["neighbors"] if target == pin and f == family}
    observed = []
    for row in rows(value):
        require(set(row) <= {"dst", "dev", "lladdr", "state", "router", "flags"}
                and row.get("state") == ["PERMANENT"]
                and not row.get("router") and not row.get("flags"),
                "nonpermanent_or_unexpected_neighbor")
        address = ipaddress.ip_address(row["dst"])
        require(address.version == family, "neighbor_family_mismatch")
        observed.append((row["dev"], str(address), net.valid_mac(row["lladdr"])))
    require(unique(observed, "duplicate_neighbor") == expected,
            "fixture_neighbors_mismatch")


def route_contract(a, pin, family):
    """Required explicit routes plus exact possible kernel-generated forms.

    Kernel connected/local/broadcast routes may be absent while down.
    That is NOT a usable route proof. Explicit host routes must exist;
    target-kernel persistence and up-phase readback remain mandatory.
    """
    required, possible = set(), set()
    for target, iface, f, dst, prefix, gateway, _ in net.configuration_plan(a)["routes"]:
        if target == pin and f == family:
            required.add((str(ipaddress.ip_network((dst, prefix))), iface,
                          "main", "unicast", "static", gateway))
    for iface, entry in local_endpoints(a, pin).items():
        address = ipaddress.ip_address(entry["addresses"][str(family)])
        network = ipaddress.ip_network((address, net.networks(
            next(n for n, e in a["probe_endpoints"].items()
                 if e["pin"] == pin and e["ifname"] == iface))[family].prefixlen),
            strict=False)
        possible.add((str(network), iface, "main", "unicast", "kernel", None))
        possible.add((str(ipaddress.ip_network((address, address.max_prefixlen))),
                      iface, "local", "local", "kernel", None))
        if family == 4:
            for broadcast in (network.network_address, network.broadcast_address):
                possible.add((str(ipaddress.ip_network((broadcast, 32))), iface,
                              "local", "broadcast", "kernel", None))
    return required, possible


def verify_routes(a, pin, family, value):
    required, possible = route_contract(a, pin, family)
    observed = []
    for row in rows(value):
        require(set(row) <= {"dst", "dev", "table", "type", "protocol", "gateway",
                             "scope", "prefsrc", "metric", "flags"}
                and row.get("dst") not in (None, "default")
                and row.get("dev") in local_endpoints(a, pin),
                "unexpected_route_shape")
        dst = ipaddress.ip_network(row["dst"], strict=False)
        require(dst.version == family, "route_family_mismatch")
        gateway = row.get("gateway")
        table = row.get("table", "main")
        table = {254: "main", 255: "local"}.get(table, table)
        kind = row.get("type", "unicast")
        protocol = row.get("protocol", "boot")
        # ip route add with no protocol parameter is normally boot.
        if protocol == "boot" and gateway is not None:
            protocol = "static"
        key = (str(dst), row["dev"], table, kind, protocol, gateway)
        require(key in required | possible, "unexpected_route_target")
        flags = row.get("flags", [])
        require(isinstance(flags, list) and set(flags) <= {"linkdown", "onlink"}
                and ("onlink" not in flags or key in required),
                "unexpected_route_flags")
        if key in required:
            require("onlink" in flags, "missing_explicit_onlink_route")
        source = row.get("prefsrc")
        require(source is None or source ==
                local_endpoints(a, pin)[row["dev"]]["addresses"][str(family)],
                "unexpected_route_source")
        observed.append(key)
    seen = unique(observed, "duplicate_route")
    require(required <= seen, "down_interface_explicit_route_missing")
    return {"required_explicit": len(required), "observed_kernel": len(seen - required)}


def validate_down_inventory(a, inventory):
    """Strict candidate normalization of all five namespaces.

    No default route, policy rule exception or dynamic neighbour allowed.
    Missing explicit routes fail closed, even if the kernel rejects them.
    tc/offload, reciprocal FD identity, independent collection and
    up-phase kernel-generated routes remain separate mandatory proof.
    """
    require(isinstance(inventory, dict) and set(inventory) == set(net.LINK_NAMES),
            "missing_namespace_inventory")
    settings = net.configuration_plan(a)["settings"]
    result = {}
    for pin, value in inventory.items():
        require(isinstance(value, dict) and set(value) ==
                {"links", "addresses", "settings", "rules", "routes", "neighbors"},
                "incomplete_namespace_inventory")
        expected = {key: v for target, key, v in settings if target == pin}
        require(value["settings"] == expected
                and all(type(v) is int for v in value["settings"].values()),
                "fixture_sysctl_mismatch")
        verify_links(a, pin, value["links"])
        verify_addresses(a, pin, value["addresses"])
        for kind in ("rules", "routes", "neighbors"):
            require(set(value[kind]) == {"4", "6"}, "missing_inventory_family")
        result[pin] = {}
        for family in (4, 6):
            key = str(family)
            verify_rules(value["rules"][key], family)
            verify_neighbors(a, pin, family, value["neighbors"][key])
            result[pin][key] = verify_routes(a, pin, family, value["routes"][key])
    return result


def review_prelink(now, boot, generation, observations, monitor_stamp,
                   reader_sample, reader_sequence, inventory_stamp):
    """Offline conjunction; never an authority or a reusable lease.

    Actual owner, guard, independent inventory and policy provenance
    must be bound by the future serialized runtime. No action callback.
    """
    net.review_linkup(now, boot, generation, observations)
    for stamp in (monitor_stamp, inventory_stamp):
        require(lab.integer(stamp) and stamp <= now and now - stamp < MAX_AGE_NS,
                "prelink_observation_stale")
    require(lab.integer(reader_sequence) and reader_sequence > 0,
            "invalid_prelink_reader_sequence")
    evidence.validate_sample(reader_sample, reader_sequence)
    require(reader_sample["phase"] == "down"
            and all(not s["admin_up"] and not s["carrier_up"]
                    for s in reader_sample["carrier"].values())
            and reader_sample["finished_ns"] <= now
            and now - reader_sample["started_ns"] < MAX_AGE_NS,
            "prelink_readback_stale_or_not_down")
    return "prelink_review_candidate_not_authority"


def review_live_dependencies(owner, monitor, supervisor, reader, boot, generation):
    """Gated fresh dependency check only; cannot raise any interface.

    The final runtime must independently bind these exact objects and
    serialize observation and each transition against containment.
    """
    require(EXECUTION_READY, "preparation_only_execution_blocked")
    systemd.gate()
    require(isinstance(owner, systemd.ext.Owner)
            and isinstance(monitor, systemd.ServiceMonitor)
            and isinstance(supervisor, systemd.owned.runtime.SupervisorPipe)
            and isinstance(reader, stream.BoundReader), "prelink_binding_missing")
    try:
        require(monitor.a.get("network_readback_reviewed") is True
                and not owner.latched and monitor.ready and not monitor.failed,
                "owner_not_ready")
        monitor.check(force=True)
        require(supervisor.poll_once() == "observing_not_permission",
                "supervisor_not_ready")
        require(reader.poll_once(boot, generation) == "fresh_readback_not_permission",
                "independent_reader_not_ready")
        now = time.monotonic_ns()
        heartbeat = supervisor.frames.heartbeat
        sample = reader.stream.ledger.last
        require(heartbeat.seen and not heartbeat.failed and heartbeat.last <= now
                and now - heartbeat.last < MAX_AGE_NS
                and monitor.last_check <= now and now - monitor.last_check < MAX_AGE_NS
                and sample is not None and sample["phase"] == "down"
                and sample["finished_ns"] <= now
                and now - sample["started_ns"] < MAX_AGE_NS
                and all(not item["admin_up"] and not item["carrier_up"]
                        for item in sample["carrier"].values()),
                "prelink_dependency_stale")
        return "dependencies_review_candidate_not_authority"
    except Exception:
        owner.contain("uncertain")
        return "containment_required"


def run():
    raise lab.Blocked("preparation_only_execution_blocked")


if __name__ == "__main__":
    run()
