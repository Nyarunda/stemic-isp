"""Disabled systemd anchor and independent close-only stop candidate.

The anchor performs no resource operations. The stop role can only use
the existing fixed peer closure. This is not a complete owner service
or a verified teardown path.
"""
import ctypes
import os
import select
from pathlib import Path
import signal
import subprocess
import time

import closed_only_3a as lab
import launcher_3a as launcher
import external_containment_3a as ext
import owned_process_3a as owned
import evidence_retention_3a as retention

EXECUTION_READY = False
FIXTURE = "stemic-3a-fixture.service"
GUARD = "stemic-3a-stop-guard.service"
STOP = "stemic-3a-close-only.service"
OWNER = "stemic-3a-owner.service"
OWNER_GROUP = "/system.slice/" + OWNER
WATCHDOG_US = 8_000_000
GUARD_INTERVAL_NS = 1_000_000_000
GUARD_GROUP = "/system.slice/" + GUARD
STOP_GROUP = "/system.slice/" + STOP


def require(condition, reason):
    lab.require(condition, reason)


def gate():
    require(EXECUTION_READY, "preparation_only_execution_blocked")
    retention.gate()


def unit_properties(unit, properties):
    require(unit in (FIXTURE, GUARD, STOP, OWNER), "invalid_unit")
    result = subprocess.run(
        ["/usr/bin/systemctl", "show", "--no-pager",
         "--property=" + ",".join(properties), unit],
        text=True, capture_output=True, timeout=5, close_fds=True, cwd="/",
        env={"PATH": "/usr/sbin:/usr/bin", "LC_ALL": "C"})
    require(result.returncode == 0 and len(result.stdout) <= 8192,
            "unit_readback_failed")
    fields = {}
    for line in result.stdout.splitlines():
        key, sep, value = line.partition("=")
        require(sep == "=" and key in properties and key not in fields,
                "invalid_unit_readback")
        fields[key] = value
    require(set(fields) == set(properties), "incomplete_unit_readback")
    return fields


def guard_contract():
    return {
        "Id": GUARD, "User": "root", "Group": "root",
        "Restart": "no", "Delegate": "no", "KillMode": "control-group",
        "Type": "oneshot", "RemainAfterExit": "yes",
        "ControlGroup": GUARD_GROUP, "ActiveState": "active",
        "SubState": "exited", "DropInPaths": "", "UnitFileState": "static",
        "NeedDaemonReload": "no", "BindsTo": FIXTURE, "PartOf": FIXTURE,
        "OnFailure": STOP,
        "FragmentPath": "/etc/systemd/system/" + GUARD,
    }


def verify_guard(a):
    gate()
    require(a.get("systemd_stop_reviewed") is True, "systemd_stop_review_missing")
    launcher.verify_unit_files(a)
    expected = guard_contract()
    require(unit_properties(GUARD, tuple(expected)) == expected,
            "stop_guard_not_armed")


def context(role):
    gate()
    require(role in ("anchor", "arm", "close-only", "owner"), "invalid_service_role")
    a = lab.read_approval()
    ext.contain.context(a)
    require(a.get("systemd_fixture_reviewed") is True
            and a.get("systemd_stop_reviewed") is True
            and a.get("external_owner_reviewed") is True
            and a.get("scoped_actuator_reviewed") is True,
            "systemd_review_missing")
    launcher.verify_unit_files(a)
    require(Path(__file__).resolve() == launcher.INSTALL / "systemd_lifecycle_3a.py",
            "wrong_service_location")
    expected = {"anchor": {ext.CGROUP_RELATIVE}, "arm": {GUARD_GROUP},
                "close-only": {GUARD_GROUP, STOP_GROUP, OWNER_GROUP},
                "owner": {OWNER_GROUP}}[role]
    membership = Path("/proc/self/cgroup").read_text().splitlines()
    require(len(membership) == 1 and membership[0] in {"0::" + p for p in expected},
            "wrong_service_cgroup")
    return a


def anchor():
    """Inert unit main process. No admission or worker startup here."""
    context("anchor")
    stopping = [False]
    def stop(_sig, _frame):
        stopping[0] = True
    signal.signal(signal.SIGTERM, stop)
    signal.signal(signal.SIGINT, stop)
    while not stopping[0]:
        time.sleep(0.25)
    return 0


def arm():
    a = context("arm")
    # Check the actual fixture unit and main process before arming.
    props = unit_properties(FIXTURE, tuple(owned.UNIT_PROPERTIES) + ("MainPID",))
    pid_text = props.pop("MainPID")
    require(props == owned.UNIT_PROPERTIES and pid_text.isdecimal()
            and int(pid_text) > 1, "fixture_anchor_not_active")
    base = Path("/proc") / pid_text
    expected = (launcher.PYTHON, "-E", "-s", "-B",
                str(launcher.INSTALL / "systemd_lifecycle_3a.py"), "anchor")
    require(base.joinpath("cgroup").read_text().splitlines() ==
            ["0::" + ext.CGROUP_RELATIVE]
            and base.joinpath("cmdline").read_bytes() ==
            b"".join(p.encode() + b"\0" for p in expected), "wrong_anchor_identity")
    # Unit properties and procfs are candidate observations, not a
    # durable pidfd or proof of an independent watchdog.
    launcher.verify_unit_files(a)
    return 0


def close_only():
    a = context("close-only")
    # Never acquire a worker-group admission lock or wait for retention.
    # Existing latch or uncertain closure cannot grant authority.
    result = ext.close_fixed_peers(a, "owner_stop")
    if not result:
        lab.emit("isolation_unverified_console_required")
        return 1
    lab.emit("close_only_candidate_not_drain_proof")
    return 0


def main(role):
    gate()
    require(role in ("anchor", "arm", "close-only"), "invalid_service_role")
    return {"anchor": anchor, "arm": arm, "close-only": close_only,
            "owner": owner_service}[role]()


if __name__ == "__main__":
    import sys
    try:
        gate()
        require(len(sys.argv) == 2, "invalid_service_arguments")
        sys.exit(main(sys.argv[1]))
    except Exception:
        lab.emit("isolation_unverified_console_required")
        sys.exit(1)
