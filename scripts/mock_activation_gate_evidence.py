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
guard = "            && self.claims.traffic_denied\n"
target = "tests::firewall_claims_and_provenance_fail_closed"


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

    # A true negative control: mutate only a temporary source copy.
    # Compilation failure does NOT count as detecting the mutant.
    firewall = model / "firewall.rs"
    original = firewall.read_text()
    assert original.count(guard) == 1
    firewall.write_text(original.replace(guard, "", 1))
    mutant = temp / "mutant-tests"
    compile_model(model, mutant)
    result, _ = run(mutant, "--exact", target, "--nocapture")
    assert result.returncode != 0 and f"{target} ... FAILED" in result.stdout, (
        result.stdout, result.stderr,
    )
    print("PASS: mutation removing independent traffic denial guard was detected")
