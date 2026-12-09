"""R03-R05 isolated fixture network preparation.

Pure plans only: no host command, sysctl write, socket or link mutation.
The existing provisioner creates down-only pins; a later reviewed local
adapter must execute/verify the configuration under exclusive ownership.
"""
import ipaddress
import re

import closed_only_3a as lab
import probe_udp_3a as probe

EXECUTION_READY = False
CONTROL_PINS = ("control-left.net", "control-right.net")
PAIRS = (("resource_left", "left"), ("resource_right", "right"),
         ("control_left", "control_right"))
LINK_NAMES = {
    "resource.net": {"lo", "sl3a_left", "sl3a_right"},
    "left.net": {"lo", "sl3a_lp"},
    "right.net": {"lo", "sl3a_rp"},
    CONTROL_PINS[0]: {"lo", "sl3a_cl"},
    CONTROL_PINS[1]: {"lo", "sl3a_cr"},
}
# Existing reviewed synthetic documentation prefixes only.
PREFIX_SIDE = {"left": "left", "resource_left": "left",
               "right": "right", "resource_right": "right",
               "control_left": "left", "control_right": "left"}
HOST_OFFSET = {"left": 1, "resource_left": 2, "right": 1,
               "resource_right": 2, "control_left": 1, "control_right": 2}
FIXED_IFNAME = {"left": "sl3a_lp", "right": "sl3a_rp",
                "resource_left": "sl3a_left", "resource_right": "sl3a_right",
                **probe.CONTROL_LINKS}
IPV6_SETTINGS = (
    ("accept_ra", 0), ("autoconf", 0), ("accept_redirects", 0),
    ("router_solicitations", 0), ("accept_dad", 0), ("dad_transmits", 0),
    ("addr_gen_mode", 0), ("disable_ipv6", 0),
)
FAMILIES = (4, 6)
# A readiness observation is not a permission or a lease.
MAX_READINESS_AGE_NS = 1_000_000_000
READY_FACTS = frozenset((
    "all_fixture_links_down", "exact_closed_policy", "all_pins_verified",
    "static_neighbors_verified", "dad_off_verified", "routes_verified",
    "forwarding_verified", "no_management_path", "role_privileges_verified",
    "independent_reader_live", "supervisor_live", "external_owner_live",
    "exclusive_lifecycle_lock", "no_fault_latch", "no_pending_operations",
))
READY_SOURCES = frozenset(("independent_reader", "external_lifecycle_owner"))


def require(condition, reason):
    lab.require(condition, reason)


def networks(endpoint):
    return {n.version: n for n in map(ipaddress.ip_network,
            lab.NETWORKS["sl3a_" + PREFIX_SIDE[endpoint]])}


def planned_addresses(endpoint):
    require(endpoint in probe.ENDPOINTS, "unknown_endpoint")
    return {str(family): str(n.network_address + HOST_OFFSET[endpoint])
            for family, n in networks(endpoint).items()}


def valid_mac(value):
    require(isinstance(value, str) and re.fullmatch(
        r"[0-9a-f]{2}(?::[0-9a-f]{2}){5}", value), "invalid_fixture_mac")
    raw = bytes.fromhex(value.replace(":", ""))
    require(any(raw) and not raw[0] & 1, "invalid_fixture_mac")
    return value


def endpoint_manifest(a, identities, inventories):
    """Build only a non-authorizing manifest from down-only inventories.

    Reciprocal FD-bound peer identity must already have been checked by
    provisioner; this routine also refuses all unknown names/indices.
    """
    probe.validate_identities(a)
    require(set(identities) == set(inventories) == set(LINK_NAMES),
            "incomplete_fixture_namespaces")
    require(all(isinstance(v, list) and len(v) == 2
                and all(lab.integer(n) and n > 0 for n in v)
                and v != a["host_net_ns"] for v in identities.values())
            and len({tuple(v) for v in identities.values()}) == len(LINK_NAMES),
            "overlapping_fixture_namespaces")
    endpoints = {}
    for name in probe.ENDPOINTS:
        pin = probe.ENDPOINT_PINS[name]
        inventory = inventories[pin]
        require(set(inventory) == LINK_NAMES[pin], "unexpected_fixture_inventory")
        entry = inventory[FIXED_IFNAME[name]]
        require(entry["ifname"] == FIXED_IFNAME[name]
                and lab.integer(entry["ifindex"]) and entry["ifindex"] > 0
                and "UP" not in entry["flags"]
                and "LOWER_UP" not in entry["flags"]
                and entry.get("linkinfo", {}).get("info_kind") == "veth"
                and not ({"master", "master_index", "xdp", "xdp_prog_id",
                          "xdp_attached"} & set(entry)), "unexpected_fixture_link")
        endpoints[name] = {**a["probe_identities"][name], "namespace": identities[pin],
                           "pin": pin, "ifname": entry["ifname"],
                           "ifindex": entry["ifindex"],
                           "addresses": planned_addresses(name),
                           "mac": valid_mac(entry["address"])}
    require(len({e["mac"] for e in endpoints.values()}) == len(endpoints),
            "duplicate_fixture_mac")
    # Reuse the reviewed endpoint pairing/identity checks.
    manifest = dict(a, probe_endpoints=endpoints)
    probe.endpoint_pair(manifest, "v4-input-left", "denied")
    return endpoints


def validate_manifest(a):
    """Exact binding and local synthetic addresses, not caller-selected routes."""
    probe.endpoint_pair(a, "v6-forward-right", "control_after")
    entries = a["probe_endpoints"]
    for name, entry in entries.items():
        require(entry["ifname"] == FIXED_IFNAME[name]
                and entry["addresses"] == planned_addresses(name),
                "unexpected_fixture_address_or_link")
    controls = a["control_links"]
    require(set(controls) == set(CONTROL_PINS), "missing_control_peer_manifest")
    for source, target, endpoint, other in (
            (CONTROL_PINS[0], CONTROL_PINS[1], "control_left", "control_right"),
            (CONTROL_PINS[1], CONTROL_PINS[0], "control_right", "control_left")):
        link = controls[source]
        require(link["namespace"] == entries[endpoint]["namespace"]
                and link["ifname"] == entries[endpoint]["ifname"]
                and link["ifindex"] == entries[endpoint]["ifindex"]
                and link["peer_pin"] == target
                and link["peer_ifindex"] == entries[other]["ifindex"]
                and lab.integer(link["peer_netnsid"]), "control_peer_manifest_mismatch")
    macs = [valid_mac(entry["mac"]) for entry in entries.values()]
    require(len(set(macs)) == len(macs), "duplicate_fixture_mac")
    return entries


def configuration_plan(a):
    """Declarative down-only configuration, no executable shell/argv.

    All targets are fixed namespace pins and interfaces. No default
    route, NAT, ACCEPT, host forwarding, or management path exists.
    Actual adapter/readback still requires review and approval.
    """
    entries = validate_manifest(a)
    settings, addresses, neighbors, routes = [], [], [], []
    # Set forwarding before per-interface settings: changing IPv4
    # forwarding can reset host/router defaults inside that namespace.
    for pin in LINK_NAMES:
        value = int(pin == "resource.net")
        settings.extend(((pin, "net.ipv4.ip_forward", value),
                         (pin, "net.ipv6.conf.all.forwarding", value)))
    for name in probe.ENDPOINTS:
        entry = entries[name]
        pin, iface = entry["pin"], entry["ifname"]
        settings.extend((pin, "net.ipv6.conf." + iface + "." + key, value)
                        for key, value in IPV6_SETTINGS)
        # Disable redirects on the actual fixture interfaces, not host.
        settings.extend((pin, "net.ipv4.conf." + iface + "." + key, 0)
                        for key in ("accept_redirects", "send_redirects"))
        for family, network in networks(name).items():
            addresses.append((pin, iface, family, entry["addresses"][str(family)],
                              network.prefixlen, family == 6))
    for left, right in PAIRS:
        for source, target in ((left, right), (right, left)):
            src, dst = entries[source], entries[target]
            for family in FAMILIES:
                neighbors.append((src["pin"], src["ifname"], family,
                                  dst["addresses"][str(family)], dst["mac"], "permanent"))
    # Only the two opposite peer host routes: never a default route.
    # Resource routing is directly connected; controls are on-link only.
    for source, target, gateway in (("left", "right", "resource_left"),
                                    ("right", "left", "resource_right")):
        src, dst, via = entries[source], entries[target], entries[gateway]
        for family in FAMILIES:
            routes.append((src["pin"], src["ifname"], family,
                           dst["addresses"][str(family)], 32 if family == 4 else 128,
                           via["addresses"][str(family)], "onlink"))
    return {"settings": tuple(settings), "addresses": tuple(addresses),
            "neighbors": tuple(neighbors), "routes": tuple(routes)}


def verify_configured(plan, observed):
    """Compare exact normalized local readback; extras are inconclusive.

    The future collector must acquire full inventories and separately
    check kernel-generated connected/local/link-local routes, rule
    tables, tc/offload, pinned FD identities and carrier states.
    A caller-provided dictionary is not independent kernel evidence.
    """
    require(set(observed) == set(plan), "incomplete_network_readback")
    for key, values in plan.items():
        seen = observed[key]
        require(isinstance(seen, (tuple, list))
                and all(isinstance(row, (tuple, list)) for row in seen)
                and len(seen) == len(values)
                and {tuple((type(v), v) for v in row) for row in seen}
                == {tuple((type(v), v) for v in row) for row in values},
                "network_readback_mismatch")


def review_linkup(now_ns, boot, generation, observations):
    """Offline readiness checkpoint, NEVER a link-up operation.

    Requires fresh independently sourced observations from the same
    boot/lifecycle generation. The future owner must reacquire and
    serialize actual evidence immediately before each fixed action.
    """
    require(lab.integer(now_ns) and lab.integer(boot) and boot > 0
            and lab.integer(generation) and generation > 0,
            "invalid_linkup_review_context")
    require(isinstance(observations, dict) and set(observations) == READY_SOURCES,
            "missing_independent_linkup_sources")
    union = set()
    for source, obs in observations.items():
        require(isinstance(obs, dict) and set(obs) == {
            "source", "boot", "generation", "captured_ns", "facts",
        } and obs["source"] == source
                and type(obs["boot"]) is int and obs["boot"] == boot
                and type(obs["generation"]) is int and obs["generation"] == generation,
                "linkup_evidence_binding_mismatch")
        stamp = obs["captured_ns"]
        require(lab.integer(stamp) and stamp <= now_ns
                and now_ns - stamp < MAX_READINESS_AGE_NS,
                "linkup_evidence_stale")
        facts = obs["facts"]
        require(isinstance(facts, frozenset) and not union & facts,
                "duplicate_or_invalid_linkup_claim")
        union.update(facts)
    require(union == READY_FACTS, "linkup_prerequisite_missing")
    reader_facts = frozenset((
        "all_fixture_links_down", "exact_closed_policy", "all_pins_verified",
        "static_neighbors_verified", "dad_off_verified", "routes_verified",
        "forwarding_verified", "no_management_path", "role_privileges_verified",
    ))
    require(observations["independent_reader"]["facts"] == reader_facts
            and observations["external_lifecycle_owner"]["facts"] == READY_FACTS - reader_facts,
            "wrong_linkup_evidence_source")
    return "linkup_review_candidate_not_permission"


def run():
    # No link-up adapter in this PR; even changing the flag does not
    # enable dispatch. Independent lifecycle owner is still missing.
    raise lab.Blocked("preparation_only_execution_blocked")


if __name__ == "__main__":
    run()
