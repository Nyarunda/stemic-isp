"""Offline preflight and down-only offload regressions; no OS operation."""
import copy
import unittest
from unittest.mock import patch

import closed_only_3a as lab
import fixture_network_3a as net
import inventory_collector_3a as collector
import offload_preflight_3a as offload
import provision_3a as provision
from test_fixture_network_3a import fixture
from test_inventory_collector_3a import features


def candidate():
    a, inv, identities, nsids = fixture()
    a["run_authorized"] = False
    a["linkup_authorized"] = False
    return a, inv, identities, nsids


def tool_inputs():
    a = {"reviewed_inventory_binary_sha256": {path: "a" * 64 for path in collector.TOOLS},
         "inventory_binary_provenance_reviewed": True,
         "inventory_tool_preflight_authorized": True,
         "inventory_tools_reviewed": True}
    versions = {path: "reviewed version\nadditional line" for path in collector.TOOLS}
    a["inventory_tools"] = offload.build_tool_fields(a, versions)
    return a, versions


class PreflightTests(unittest.TestCase):
    def test_candidate_manifest_has_exact_independent_hashes_and_versions(self):
        a, versions = tool_inputs()
        manifest = offload.verify_bootstrap_fields(a)
        self.assertEqual(set(manifest), set(collector.TOOLS))
        for path, item in manifest.items():
            self.assertEqual(item["sha256"], a["reviewed_inventory_binary_sha256"][path])
            self.assertEqual(item["version"], "reviewed version")
        for bad in ({}, dict(versions, unknown="extra")):
            with self.assertRaises(lab.Blocked):
                offload.build_tool_fields(a, bad)
        for flag in ("inventory_tools_reviewed", "inventory_binary_provenance_reviewed",
                     "inventory_tool_preflight_authorized"):
            with self.assertRaises(lab.Blocked):
                offload.verify_bootstrap_fields(dict(a, **{flag: False}))
        bad = copy.deepcopy(a)
        bad["inventory_tools"][offload.ETHTOOL]["sha256"] = "b" * 64
        with self.assertRaises(lab.Blocked):
            offload.verify_bootstrap_fields(bad)

    def test_hash_observation_never_executes_or_approves_binary(self):
        with patch.object(offload, "preflight_context"), \
                patch.object(collector, "tool_file_digest", return_value="b" * 64) as digest, \
                patch.object(provision, "fixed_command") as run:
            result = offload.observe_binary_digests()
        self.assertEqual(result, {"observed_inventory_binary_sha256": {
            path: "b" * 64 for path in collector.TOOLS}, "inventory_tools_reviewed": False})
        self.assertEqual(digest.call_count, len(collector.TOOLS))
        run.assert_not_called()

    def test_versions_checked_against_preverified_bytes_each_time(self):
        a, versions = tool_inputs()
        calls = []
        with patch.object(offload, "gate"), \
                patch.object(collector, "verify_tool_files",
                             side_effect=lambda seed: calls.append("hash")), \
                patch.object(provision, "fixed_command",
                             side_effect=lambda argv: calls.append(argv[0]) or versions[argv[0]]):
            self.assertEqual(offload.observe_versions(a), a["inventory_tools"])
        self.assertEqual(calls, [item for path in collector.TOOLS
                                 for item in ("hash", path, "hash")])
        with patch.object(offload, "gate"), patch.object(provision, "fixed_command") as run:
            with self.assertRaises(lab.Blocked):
                offload.observe_versions(dict(a, inventory_binary_provenance_reviewed=False))
            run.assert_not_called()

    def test_actual_preflight_gate_precedes_approval_and_tool_access(self):
        with patch.object(provision, "read_bootstrap") as read, \
                patch.object(collector, "tool_file_digest") as digest, \
                patch.object(provision, "fixed_command") as run:
            for fn in (offload.observe_binary_digests, offload.produce_tool_fields):
                with self.assertRaisesRegex(lab.Blocked, "preparation_only_execution_blocked"):
                    fn()
            read.assert_not_called()
            digest.assert_not_called()
            run.assert_not_called()


class OffloadTests(unittest.TestCase):
    def test_only_fixed_veth_disable_commands_and_no_fixed_on_override(self):
        a, _, _, _ = candidate()
        for endpoint in a["probe_endpoints"].values():
            pin, iface = endpoint["pin"], endpoint["ifname"]
            for feature, alias in offload.DISABLE:
                raw = features(iface)
                self.assertIsNone(offload.feature_command(a, pin, iface, feature, raw))
                on = raw.replace(feature + ": off", feature + ": on")
                self.assertEqual(offload.feature_command(a, pin, iface, feature, on),
                                 (offload.ETHTOOL, "-K", iface, alias, "off"))
                with self.assertRaises(lab.Blocked):
                    offload.feature_command(a, pin, iface, feature,
                                            on.replace(feature + ": on", feature + ": on [fixed]"))
        for pin, iface, feature in (("left.net", "lo", offload.DISABLE[0][0]),
                                    ("left.net", "sl3a_rp", offload.DISABLE[0][0]),
                                    ("left.net", "sl3a_lp", "unknown")):
            with self.assertRaises(lab.Blocked):
                offload.feature_command(a, pin, iface, feature, features(iface))
        for key in ("run_authorized", "linkup_authorized"):
            with self.assertRaises(lab.Blocked):
                offload.feature_command(dict(a, **{key: True}), "left.net", "sl3a_lp",
                                        offload.DISABLE[0][0], features("sl3a_lp"))

    def test_full_candidate_fields_including_loopback_and_dependent_features(self):
        a, _, _, _ = candidate()
        observed = {pin: {iface: features(iface) for iface in names}
                    for pin, names in net.LINK_NAMES.items()}
        observed["left.net"]["lo"] = observed["left.net"]["lo"].replace(
            "generic-receive-offload: off", "generic-receive-offload: on [fixed]")
        fields = offload.build_offload_fields(a, observed)
        self.assertEqual(set(fields), set(net.LINK_NAMES))
        self.assertEqual(sum(len(v) for v in fields.values()), 11)
        self.assertEqual(fields["left.net"]["lo"]["generic-receive-offload"], "on [fixed]")
        for changed in ("missing", "dependent", "fixed_on", "wrong_iface"):
            bad = copy.deepcopy(observed)
            if changed == "missing":
                del bad["left.net"]["lo"]
            elif changed == "dependent":
                bad["left.net"]["sl3a_lp"] += "\ntx-tcp-test: on"
            elif changed == "fixed_on":
                bad["left.net"]["sl3a_lp"] = bad["left.net"]["sl3a_lp"].replace(
                    "rx-checksumming: off", "rx-checksumming: on [fixed]")
            else:
                bad["left.net"]["sl3a_lp"] = features("sl3a_rp")
            with self.assertRaises(lab.Blocked):
                offload.build_offload_fields(a, bad)

    def test_manifest_rejects_excess_features_and_unknown_interface(self):
        a, _, _, _ = candidate()
        observed = {pin: {iface: features(iface) for iface in names}
                    for pin, names in net.LINK_NAMES.items()}
        fields = offload.build_offload_fields(a, observed)
        fields["left.net"]["sl3a_lp"].update({"extra-" + str(i): "off" for i in range(129)})
        with self.assertRaises(lab.Blocked):
            collector.validate_offload_manifest({"inventory_offloads": fields})

    def test_candidate_keeps_review_flags_false(self):
        from test_provision_3a import bootstrap, sample
        a = bootstrap()
        a.update(tool_inputs()[0], offload_preparation_authorized=True)
        inv, nsids, identities = sample()
        links, peers = provision.peer_manifest(inv, nsids, identities)
        result = provision.approval_candidate(a, identities, [1, 6], links, peers)
        self.assertEqual(result["inventory_tools"], a["inventory_tools"])
        for flag in ("inventory_tools_reviewed", "inventory_offloads_reviewed",
                     "offload_preparation_reviewed", "run_authorized"):
            self.assertIs(result[flag], False)


if __name__ == "__main__":
    unittest.main()
