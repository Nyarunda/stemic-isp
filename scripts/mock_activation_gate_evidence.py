"""External CI evidence runner; no real clock in the model or Rust tests."""
import os
from pathlib import Path
import re
import shutil
import statistics
import subprocess
import tempfile
import time

if os.environ.get("CI") != "true":
    raise SystemExit("CI-only synthetic model measurement")

root = Path(__file__).resolve().parents[1]
source = root / "backend/domain/src/mock_activation_gate"


def compile_model(model, binary):
    subprocess.run(
        ["rustc", "--edition=2021", "--test", "-O", "-F", "unsafe_code",
         str(model / "mod.rs"), "-o", str(binary)],
        check=True, timeout=60,
    )


def run(binary, *args):
    start = time.perf_counter_ns()
    result = subprocess.run(
        [str(binary), *args], text=True, capture_output=True, timeout=30,
    )
    elapsed = time.perf_counter_ns() - start
    return result, elapsed


with tempfile.TemporaryDirectory(prefix="mock-gates-") as directory:
    temp = Path(directory)
    model = temp / "model"
    shutil.copytree(source, model)
    binary = temp / "model-tests"
    compile_model(model, binary)
    baseline, elapsed = run(binary, "--test-threads=1")
    print(baseline.stdout, end="")
    assert baseline.returncode == 0, baseline.stderr
    print(f"MOCK_GATE_TEST_WALL_MS={elapsed / 1_000_000:.3f}")

    # Measure three process-level samples. Includes executable startup,
    # synthetic input construction, black_box and test harness overhead.
    costs = []
    for _ in range(3):
        result, elapsed = run(
            binary, "--ignored", "--exact", "tests::decision_cost_sample", "--nocapture"
        )
        assert result.returncode == 0, (result.stdout, result.stderr)
        match = re.search(r"MOCK_DECISION_SAMPLE decisions=(\d+) grants=(\d+)", result.stdout)
        assert match and match.groups() == ("1000000", "500000"), result.stdout
        costs.append(elapsed / 1_000_000)
    print(
        "MOCK_GATE_COST sample_decisions=1000000 repeats=3 "
        f"median_ns_per_decision={statistics.median(costs):.3f} "
        f"samples_ns={','.join(f'{cost:.3f}' for cost in costs)}"
    )

    # Each mutant starts from pristine source in its own temporary copy.
    # Compilation failure does NOT count as detecting a mutant.
    mutations = [
        (
            "independent traffic denial",
            "firewall.rs",
            "            && self.claims.traffic_denied\n",
            "",
            "tests::firewall_claims_and_provenance_fail_closed",
        ),
        (
            "original lock evidence",
            "fencing.rs",
            "            && self.claims.original_locks\n",
            "",
            "tests::fencing_claims_and_provenance_fail_closed",
        ),
        (
            "helper liveness",
            "mod.rs",
            "            && self.controller_and_helper_live\n",
            "",
            "tests::every_current_fact_is_required_including_independent_tick",
        ),
        (
            "consecutive evidence sequence",
            "mod.rs",
            "old.sequence.checked_add(1) == Some(self.sequence)",
            "self.sequence > old.sequence",
            "tests::replay_gap_future_and_capture_deadline",
        ),
        (
            "exclusive gate deadline",
            "mod.rs",
            "now >= state.deadline",
            "now > state.deadline",
            "tests::earliest_independent_deadline_and_entitlement_cap_win",
        ),
        (
            "failed recovery generation burn",
            "mod.rs",
            "        state.high_water = binding.generation;\n",
            "",
            "tests::failed_recovery_burns_generation_before_success",
        ),
        (
            "strict generation increase",
            "mod.rs",
            "            || !newer\n",
            "",
            "tests::persisted_high_water_rejects_old_generation_even_with_fresh_identity",
        ),
        (
            "successor completion identity",
            "mod.rs",
            "!confirmed || state.in_flight != Some(work) || work.generation != binding.generation",
            "!confirmed || state.in_flight.map(|w| w.sequence) != Some(work.sequence)",
            "tests::completion_must_match_successor_generation_not_just_sequence",
        ),
    ]
    for index, (name, filename, guard, replacement, target) in enumerate(mutations):
        mutant_source = temp / f"mutant-source-{index}"
        shutil.copytree(source, mutant_source)
        changed = mutant_source / filename
        original = changed.read_text()
        assert original.count(guard) == 1, (name, filename)
        mutated = original.replace(guard, replacement, 1)
        if name == "failed recovery generation burn":
            # Preserve successful adoption's high-water update; only
            # defer the burn until after evidence validation succeeds.
            adoption = "        Action::Recover => {\n"
            assert mutated.count(adoption) == 1
            mutated = mutated.replace(
                adoption,
                adoption + "            state.high_water = binding.generation;\n",
                1,
            )
        changed.write_text(mutated)
        mutant = temp / f"mutant-tests-{index}"
        compile_model(mutant_source, mutant)
        result, _ = run(mutant, "--exact", target, "--nocapture")
        assert result.returncode != 0 and f"{target} ... FAILED" in result.stdout, (
            name, result.stdout, result.stderr,
        )
        print(f"PASS: mutation removing or weakening {name} guard was detected")
    print(f"MOCK_GATE_MUTATIONS detected={len(mutations)} total={len(mutations)}")
