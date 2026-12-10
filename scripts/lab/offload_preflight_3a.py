"""5C2b3a: non-authorizing preflight fields and fixed offload intent.

The producer is separate from the persistent inventory collector.
Only reviewed, already-installed tools may be queried. No installation,
automatic approval promotion, arbitrary feature name or link-up.
"""
import json
import re
import sys

import closed_only_3a as lab
import fixture_network_3a as network
import inventory_collector_3a as collector

EXECUTION_READY = False
ETHTOOL = "/usr/sbin/ethtool"
# Fixed supported ethtool aliases; dependent features must also read off.
DISABLE = (
    ("tcp-segmentation-offload", "tso"),
    ("generic-segmentation-offload", "gso"),
    ("generic-receive-offload", "gro"),
    ("large-receive-offload", "lro"),
    ("tx-checksumming", "tx"),
    ("rx-checksumming", "rx"),
)


def require(condition, reason):
    lab.require(condition, reason)


def gate():
    require(EXECUTION_READY, "preparation_only_execution_blocked")
    # Local import: the provisioner imports this module only at call time.
    import provision_3a as provision
    require(provision.EXECUTION_READY and network.EXECUTION_READY
            and provision.launcher.EXECUTION_READY and lab.EXECUTION_READY
            and provision.ipv6.EXECUTION_READY, "preparation_only_execution_blocked")


def tool_seed(a):
    """Expected hashes come from a separately reviewed local source.

    Do not execute a binary merely to learn whether it is the approved
    binary. The version observation cannot authorize execution.
    """
    hashes = a.get("reviewed_inventory_binary_sha256")
    require(isinstance(hashes, dict) and set(hashes) == set(collector.TOOLS)
            and all(isinstance(v, str) and re.fullmatch(r"[a-f0-9]{64}", v)
                    for v in hashes.values()), "missing_independent_tool_hashes")
    return {"inventory_tools": {path: {"sha256": digest, "version": "unobserved"}
                                for path, digest in hashes.items()}}


def build_tool_fields(a, versions):
    candidate = tool_seed(a)
    require(isinstance(versions, dict) and set(versions) == set(collector.TOOLS),
            "incomplete_tool_version_observations")
    for path, text in versions.items():
        require(isinstance(text, str) and 0 < len(text) <= collector.MAX_TOOL_BYTES,
                "invalid_tool_version_output")
        lines = text.splitlines()
        require(lines and all(32 <= ord(c) < 127 for c in lines[0]),
                "invalid_tool_version_output")
        candidate["inventory_tools"][path]["version"] = lines[0]
    collector.validate_tool_manifest(candidate)
    return candidate["inventory_tools"]


def preflight_context():
    gate()
    import provision_3a as provision
    a = provision.read_bootstrap()
    provision.validate_bootstrap(a)
    provision.verify_context(a)
    require(a.get("inventory_tool_preflight_authorized") is True,
            "tool_preflight_not_authorized")
    return a


def observe_binary_digests():
    """Candidate hashes only; no binary execution and no approval writes."""
    preflight_context()
    return {"observed_inventory_binary_sha256": {
        path: collector.tool_file_digest(path) for path in collector.TOOLS},
        "inventory_tools_reviewed": False}


def observe_versions(a):
    gate()
    require(a.get("inventory_binary_provenance_reviewed") is True,
            "binary_provenance_not_reviewed")
    import provision_3a as provision
    seed = tool_seed(a)
    versions = {}
    for path, args in collector.TOOLS.items():
        collector.verify_tool_files(seed)
        versions[path] = provision.fixed_command([path, *args])
        collector.verify_tool_files(seed)
    return build_tool_fields(a, versions)


def produce_tool_fields():
    """Read-only candidate; independently reviewed hashes are mandatory."""
    a = preflight_context()
    return {"inventory_tools": observe_versions(a),
            "inventory_tools_reviewed": False}


def verify_bootstrap_fields(a):
    """Check the reviewed map is bound to the independently supplied hashes."""
    seed = tool_seed(a)["inventory_tools"]
    manifest = collector.validate_tool_manifest(a)
    require(a.get("inventory_tools_reviewed") is True
            and a.get("inventory_binary_provenance_reviewed") is True
            and a.get("inventory_tool_preflight_authorized") is True
            and all(manifest[path]["sha256"] == seed[path]["sha256"] for path in seed),
            "tool_fields_not_independently_reviewed")
    return manifest


def verify_reviewed_tools(a):
    gate()
    expected = verify_bootstrap_fields(a)
    require(observe_versions(a) == expected, "reviewed_tool_version_mismatch")


def validate_active_fields(a):
    seed = tool_seed(a)["inventory_tools"]
    manifest = collector.validate_tool_manifest(a)
    require(all(a.get(flag) is True for flag in
                ("inventory_tools_reviewed", "inventory_binary_provenance_reviewed",
                 "inventory_offloads_reviewed", "offload_preparation_reviewed"))
            and a.get("offload_preparation_commands_completed") is True
            and all(manifest[path]["sha256"] == seed[path]["sha256"] for path in seed),
            "offload_preflight_not_reviewed")
    collector.validate_offload_manifest(a)


def feature_command(candidate, pin, iface, feature, observed):
    """At most one fixed disable operation, never target loopback/host.

    A required fixed-on feature is a blocker, not an override. Already
    off features need no write. Residual dependent features must pass
    the final strict parser; never dynamically invent a disable command.
    """
    entries = network.validate_manifest(candidate)
    require(candidate.get("run_authorized") is False
            and candidate.get("linkup_authorized") is False
            and pin in network.LINK_NAMES and iface != "lo"
            and any(e["pin"] == pin and e["ifname"] == iface
                    and e["namespace"] != candidate["host_net_ns"]
                    for e in entries.values()), "invalid_offload_target")
    aliases = dict(DISABLE)
    require(feature in aliases, "unreviewed_offload_feature")
    features = collector.parse_feature_map(iface, observed)
    state = features[feature]
    if state in ("off", "off [fixed]"):
        return None
    require(state == "on", "required_offload_fixed_on")
    return (ETHTOOL, "-K", iface, aliases[feature], "off")


def build_offload_fields(candidate, observations):
    """Full independently obtained provisioning readback, not stream output.

    These are candidate expectations only; actual persistent collector
    observations must match after separate owner review.
    """
    network.validate_manifest(candidate)
    require(candidate.get("run_authorized") is False
            and candidate.get("linkup_authorized") is False,
            "offload_candidate_authority_refused")
    require(isinstance(observations, dict) and set(observations) == set(network.LINK_NAMES),
            "incomplete_preflight_offload_namespaces")
    fields = {}
    for pin, interfaces in observations.items():
        require(isinstance(interfaces, dict) and set(interfaces) == network.LINK_NAMES[pin],
                "incomplete_preflight_offload_interfaces")
        fields[pin] = {iface: collector.parse_offload(iface, raw)
                       for iface, raw in interfaces.items()}
    collector.validate_offload_manifest({"inventory_offloads": fields})
    return fields


def main():
    gate()
    require(len(sys.argv) == 2 and sys.argv[1] in ("binary-candidate", "tool-candidate"),
            "invalid_preflight_operation")
    result = (observe_binary_digests() if sys.argv[1] == "binary-candidate"
              else produce_tool_fields())
    print(json.dumps(result, sort_keys=True))


if __name__ == "__main__":
    main()
