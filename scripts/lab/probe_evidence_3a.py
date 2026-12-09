"""3A probe evidence contract and independent firewall readback candidate.

No decision here opens a link or grants execution. The evidence consumer
must be fed only by distinct, operator-owned local role pipes. Synthetic
fixtures are not observations of the approved VM.
"""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import time

import closed_only_3a as lab
import ipv6_linklocal_3a as ipv6

EXECUTION_READY = False
HOOKS = lab.HOOKS
SIDES = ("left", "right")
FAMILIES = (4, 6)
CASE_IDS = tuple(f"v{family}-{hook}-{side}" for family in FAMILIES
                 for hook in HOOKS for side in SIDES)
COUNT = 3
# Proposed collection limits; not a measured scheduler/containment guarantee.
READBACK_INTERVAL_NS = 1_000_000_000
MAX_SAMPLE_NS = 15_000_000_000
MAX_GAP_NS = 20_000_000_000
MAX_CASE_NS = 60_000_000_000


def require(condition, reason):
    lab.require(condition, reason)


def case_plan(case_id):
    require(case_id in CASE_IDS, "unknown_probe_case")
    family, hook, side = case_id.split("-")
    other = "right" if side == "left" else "left"
    if hook == "input":
        sender, receiver = side, "resource_" + side
        ingress = "sl3a_" + side
    elif hook == "output":
        sender, receiver = "resource_" + side, side
        ingress = None
    else:
        sender, receiver = side, other
        ingress = "sl3a_" + side
    return {"family": int(family[1:]), "hook": hook, "sender": sender,
            "receiver": receiver, "ingress": ingress,
            "control_sender": "control_" + side,
            "control_receiver": "control_" + other}


def counters(value):
    require(isinstance(value, dict) and set(value) == set(HOOKS), "incomplete_counters")
    for v in value.values():
        require(isinstance(v, dict) and set(v) == {"packets", "bytes"}
                and all(lab.integer(n) for n in v.values()), "invalid_counter")
    return value


def counter_delta(first, second):
    first, second = counters(first), counters(second)
    delta = {}
    for hook in HOOKS:
        delta[hook] = {}
        for key in ("packets", "bytes"):
            require(second[hook][key] >= first[hook][key], "counter_rollback")
            delta[hook][key] = second[hook][key] - first[hook][key]
    return delta


def carrier_state(links, expected):
    """Report resource-side admin/carrier state, not peer containment proof."""
    require(isinstance(links, list) and len(links) == len(lab.LINKS),
            "incomplete_carrier_inventory")
    result = {}
    seen = set()
    for link in links:
        name = link.get("ifname")
        require(name in lab.LINKS and name not in seen
                and link.get("ifindex") == expected[name]["ifindex"],
                "carrier_identity_changed")
        seen.add(name)
        if name == "lo":
            continue
        flags = link.get("flags")
        require(isinstance(flags, list) and all(isinstance(x, str) for x in flags)
                and link.get("operstate") in ("UP", "DOWN", "LOWERLAYERDOWN", "UNKNOWN"),
                "unknown_carrier_state")
        result[name] = {"admin_up": "UP" in flags,
                        "carrier_up": "LOWER_UP" in flags,
                        "operstate": link["operstate"]}
    require(seen == lab.LINKS and set(result) == set(ipv6.VETH), "incomplete_carrier_inventory")
    return result


def validate_sample(sample, sequence, previous=None):
    require(isinstance(sample, dict) and set(sample) == {
        "event", "owner_self_review", "sequence", "started_ns", "finished_ns",
        "phase", "counters", "carrier",
    }, "invalid_readback_frame")
    require(sample["event"] == "independent_closed_readback"
            and sample["owner_self_review"] is True
            and sample["sequence"] == sequence, "wrong_readback_sequence")
    start, end = sample["started_ns"], sample["finished_ns"]
    require(lab.integer(start) and lab.integer(end) and start <= end
            and end - start <= MAX_SAMPLE_NS, "readback_timing_unknown")
    require(sample["phase"] in ("down", "up"), "invalid_phase")
    counters(sample["counters"])
    require(isinstance(sample["carrier"], dict)
            and set(sample["carrier"]) == set(ipv6.VETH), "missing_carrier")
    for state in sample["carrier"].values():
        require(isinstance(state, dict) and set(state) == {
            "admin_up", "carrier_up", "operstate",
        } and type(state["admin_up"]) is bool and type(state["carrier_up"]) is bool
                and state["operstate"] in ("UP", "DOWN", "LOWERLAYERDOWN", "UNKNOWN"),
                "invalid_carrier")
    if previous is not None:
        require(start >= previous["finished_ns"]
                and end - previous["finished_ns"] <= MAX_GAP_NS,
                "readback_gap_or_clock_rollback")
        counter_delta(previous["counters"], sample["counters"])


class ReadbackLedger:
    """Bounded continuity check; must be driven by the external supervisor.

    No health cache grants authority. A missing sample, a failed readback,
    or a stale stream is a containment demand. Retain only the last frame.
    """
    def __init__(self):
        self.last = None
        self.failed = False

    def append(self, sample, now_ns):
        try:
            require(not self.failed, "readback_latched")
            seq = 1 if self.last is None else self.last["sequence"] + 1
            validate_sample(sample, seq, self.last)
            require(lab.integer(now_ns) and sample["finished_ns"] <= now_ns
                    and now_ns - sample["finished_ns"] < MAX_GAP_NS, "readback_stale")
            # Keep an independent copy; callers cannot rewrite prior evidence.
            self.last = json.loads(json.dumps(sample))
        except Exception:
            self.failed = True
            raise

    def tick(self, now_ns):
        if (self.failed or self.last is None or not lab.integer(now_ns)
                or now_ns < self.last["finished_ns"]
                or now_ns - self.last["finished_ns"] >= MAX_GAP_NS):
            self.failed = True
            return False
        return True


def exact_sequences(value, expected, reason):
    require(isinstance(value, list) and all(type(n) is int for n in value)
            and sorted(value) == list(expected), reason)


def validate_window(window, plan, phase, nonce):
    """A future collector binds these fields to distinct trusted pipes.

    Never accept a caller's assertion as independently observed evidence.
    All observation windows are explicit and bounded.
    """
    require(isinstance(window, dict) and set(window) == {
        "phase", "nonce", "family", "sender", "receiver", "started_ns",
        "finished_ns", "attempts", "received", "receiver_ready",
        "receiver_completed", "observer_completed", "ingress", "observed",
    }, "invalid_probe_window")
    require(phase in ("control_before", "denied", "control_after")
            and window["phase"] == phase and window["nonce"] == nonce
            and window["family"] == plan["family"], "probe_binding_mismatch")
    control = phase != "denied"
    require(window["sender"] == plan["control_sender" if control else "sender"]
            and window["receiver"] == plan["control_receiver" if control else "receiver"],
            "wrong_probe_endpoint")
    start, end = window["started_ns"], window["finished_ns"]
    require(lab.integer(start) and lab.integer(end) and start < end
            and end - start <= MAX_CASE_NS, "invalid_probe_window_time")
    require(window["receiver_ready"] is True and window["receiver_completed"] is True
            and window["observer_completed"] is True, "missing_independent_observation")
    attempts = window["attempts"]
    require(isinstance(attempts, list) and len(attempts) == COUNT, "missing_send_attempts")
    for i, attempt in enumerate(attempts, 1):
        require(isinstance(attempt, dict) and set(attempt) == {"sequence", "result"}
                and attempt["sequence"] == i, "wrong_attempt_sequence")
        # Only explicit successful send, or the expected local firewall
        # rejection on OUTPUT. Route/socket errors are inconclusive.
        allowed = {"sent"}
        if not control and plan["hook"] == "output":
            allowed.add("local_permission_denied")
        require(attempt["result"] in allowed, "send_failed_or_uncertain")
    if control:
        require(window["ingress"] == "control", "wrong_control_witness")
        exact_sequences(window["received"], range(1, COUNT + 1), "control_not_delivered")
        exact_sequences(window["observed"], range(1, COUNT + 1), "control_not_observed")
    else:
        require(window["received"] == [], "denied_packet_delivered")
        if plan["hook"] == "output":
            # OUTPUT denial occurs before resource egress. Observe actual
            # independent syscall attempts, not nonexistent wire packets.
            require(window["ingress"] == "local_send_syscall", "missing_output_witness")
        else:
            require(window["ingress"] == plan["ingress"], "wrong_ingress_witness")
        exact_sequences(window["observed"], range(1, COUNT + 1), "attempt_not_observed")


def assemble_window(case, phase, nonce, sender_event, ready_event, receiver_event,
                    witness_event):
    """Assemble records received on separate, pinned local process pipes.

    Caller (future orchestration) must validate process provenance and
    exit status; this function cannot authenticate a Python dictionary.
    Witness is separately acquired ingress capture or OUTPUT syscall
    observation, not a copy of the sender report.
    """
    plan = case_plan(case)
    control = phase != "denied"
    sender = plan["control_sender" if control else "sender"]
    receiver = plan["control_receiver" if control else "receiver"]
    frames = (
        (sender_event, "probe_send_complete", sender, {"attempts"}),
        (ready_event, "probe_receiver_ready", receiver, set()),
        (receiver_event, "probe_receive_complete", receiver, {"received"}),
        (witness_event, "independent_probe_witness_complete", "witness",
         {"ingress", "observed", "started_ns"}),
    )
    common = {"event", "case", "phase", "nonce", "endpoint", "monotonic_ns",
              "owner_self_review"}
    for frame, event, endpoint, extra in frames:
        require(isinstance(frame, dict) and set(frame) == common | extra
                and frame["event"] == event and frame["case"] == case
                and frame["phase"] == phase and frame["nonce"] == nonce
                and frame["endpoint"] == endpoint and frame["owner_self_review"] is True
                and lab.integer(frame["monotonic_ns"]), "probe_frame_binding_mismatch")
    require(lab.integer(witness_event["started_ns"])
            and witness_event["started_ns"] <= ready_event["monotonic_ns"]
            <= sender_event["monotonic_ns"] <= receiver_event["monotonic_ns"]
            <= witness_event["monotonic_ns"], "probe_frames_out_of_order")
    result = {
        "phase": phase, "nonce": nonce, "family": plan["family"], "sender": sender,
        "receiver": receiver, "started_ns": witness_event["started_ns"],
        "finished_ns": witness_event["monotonic_ns"],
        "attempts": sender_event["attempts"], "received": receiver_event["received"],
        "receiver_ready": True, "receiver_completed": True, "observer_completed": True,
        "ingress": witness_event["ingress"], "observed": witness_event["observed"],
    }
    validate_window(result, plan, phase, nonce)
    return json.loads(json.dumps(result))


def evaluate_case(case_id, evidence):
    """Strict offline acceptance. Returns no permission, only a case verdict.

    Requires fresh before/after controls, independent attempt evidence,
    full closed policy snapshots and an exact quiet-window hook delta.
    """
    plan = case_plan(case_id)
    require(isinstance(evidence, dict) and set(evidence) == {
        "control_before", "denied", "control_after", "readbacks",
        "management_before", "management_after",
    }, "incomplete_case_evidence")
    windows = [evidence[k] for k in ("control_before", "denied", "control_after")]
    nonces = [w["nonce"] for w in windows]
    require(all(isinstance(n, str) and len(n) == 32
                and all(c in "0123456789abcdef" for c in n) for n in nonces)
            and len(set(nonces)) == 3, "invalid_or_reused_probe_nonce")
    for window, phase, nonce in zip(windows, ("control_before", "denied", "control_after"), nonces):
        validate_window(window, plan, phase, nonce)
    before, denied, after = windows
    require(before["finished_ns"] <= denied["started_ns"]
            and denied["finished_ns"] <= after["started_ns"]
            and after["finished_ns"] - before["started_ns"] <= MAX_CASE_NS,
            "controls_not_bracketing_case")
    require(evidence["management_before"] is True
            and evidence["management_after"] is True, "management_control_missing")
    readbacks = evidence["readbacks"]
    require(isinstance(readbacks, list) and 2 <= len(readbacks) <= 64,
            "missing_independent_readbacks")
    previous = None
    require(lab.integer(readbacks[0]["sequence"]) and readbacks[0]["sequence"] > 0,
            "invalid_readback_sequence")
    seq = readbacks[0]["sequence"]
    for sample in readbacks:
        validate_sample(sample, seq, previous)
        require(sample["phase"] == "up"
                and all(x["admin_up"] and x["carrier_up"] and x["operstate"] == "UP"
                        for x in sample["carrier"].values()), "path_not_usable")
        previous = sample
        seq += 1
    first, last = readbacks[0], readbacks[-1]
    require(before["finished_ns"] <= first["started_ns"]
            and first["finished_ns"] <= denied["started_ns"]
            and denied["started_ns"] - first["finished_ns"] < MAX_GAP_NS
            and denied["finished_ns"] <= last["started_ns"]
            and last["finished_ns"] <= after["started_ns"]
            and last["finished_ns"] - denied["finished_ns"] < MAX_GAP_NS,
            "readback_not_bracketing_attempts")
    delta = counter_delta(first["counters"], last["counters"])
    # An unconditional counter cannot identify a packet by nonce. Use a
    # serialized quiet window, matched independent attempts and exact
    # packet/byte delta; background traffic is inconclusive, not ignored.
    ip_bytes = 20 if plan["family"] == 4 else 40
    expected_bytes = COUNT * (ip_bytes + 8 + 32)
    for hook in HOOKS:
        expected = {"packets": COUNT, "bytes": expected_bytes} if hook == plan["hook"] else {
            "packets": 0, "bytes": 0}
        require(delta[hook] == expected, "hook_counter_attribution_uncertain")
    return {"case": case_id, "result": "candidate_denial_evidence",
            "owner_self_review": True, "attempts": COUNT,
            "positive_controls_delivered": 2 * COUNT}


def snapshot(a, phase, sequence):
    started = time.monotonic_ns()
    lab.check_namespace(a)
    if phase == "up":
        first_shape = ipv6.collect(a, "up")
    else:
        first_shape = lab.topology(a, down=True)
    first = lab.check_closed_rules(lab.rules(a))
    links = lab.parse_json(lab.command(a, [lab.IP, "-d", "-j", "link", "show"]))
    carrier = carrier_state(links, a["links"])
    if phase == "up":
        last_shape = ipv6.collect(a, "up")
    else:
        last_shape = lab.topology(a, down=True)
    require(first_shape == last_shape, "readback_topology_changed")
    final_links = lab.parse_json(lab.command(a, [lab.IP, "-d", "-j", "link", "show"]))
    require(carrier_state(final_links, a["links"]) == carrier, "carrier_changed")
    second = lab.check_closed_rules(lab.rules(a))
    counter_delta(first, second)
    lab.check_namespace(a)
    result = {"event": "independent_closed_readback", "owner_self_review": True,
              "sequence": sequence, "started_ns": started,
              "finished_ns": time.monotonic_ns(), "phase": phase,
              "counters": second, "carrier": carrier}
    validate_sample(result, sequence)
    return result


def readback_loop(phase):
    require(EXECUTION_READY and lab.EXECUTION_READY and ipv6.EXECUTION_READY,
            "preparation_only_execution_blocked")
    a = lab.read_approval()
    lab.check_worker_context(a, "readback")
    require(a.get("evidence_readback_authorized") is True
            and a.get("ipv6_fixture_authorized") is True
            and hashlib.sha256(Path(__file__).read_bytes()).hexdigest()
            == a.get("evidence_sha256"), "evidence_role_not_approved")
    require(lab.command(a, [lab.NFT, "--version"]).split()[1] == "v" + lab.NFT_VERSION,
            "nft_version_mismatch")
    sequence = 1
    while True:
        sample = snapshot(a, phase, sequence)
        print(json.dumps(sample, sort_keys=True), flush=True)
        sequence += 1
        time.sleep(READBACK_INTERVAL_NS / 1_000_000_000)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("phase", choices=("down", "up"))
    args = parser.parse_args()
    try:
        readback_loop(args.phase)
    except lab.Blocked as exc:
        lab.emit("containment_required", reason=str(exc))
        return 1
    except (OSError, ValueError, KeyError, TypeError, AttributeError, IndexError,
            subprocess.SubprocessError, OverflowError):
        lab.emit("containment_required", reason="independent_readback_unverified")
        return 1
    return 1


if __name__ == "__main__":
    sys.exit(main())
