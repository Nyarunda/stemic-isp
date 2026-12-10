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
    actual = unit_properties(GUARD, tuple(expected) + ("After",))
    require(FIXTURE in actual.pop("After").split() and actual == expected,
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


def owner_contract():
    return {
        "Id": OWNER, "User": "root", "Group": "root",
        "Restart": "no", "Delegate": "no", "KillMode": "control-group",
        "Type": "notify", "NotifyAccess": "main", "ControlGroup": OWNER_GROUP,
        "DropInPaths": "", "UnitFileState": "static", "NeedDaemonReload": "no",
        "FragmentPath": "/etc/systemd/system/" + OWNER, "OnFailure": STOP,
    }


def verify_owner_unit():
    gate()
    expected = owner_contract()
    fields = unit_properties(OWNER, tuple(expected) + ("MainPID", "ActiveState",
                                                        "BindsTo", "PartOf", "After"))
    require(fields.pop("MainPID") == str(os.getpid())
            and fields.pop("ActiveState") in ("activating", "active"),
            "wrong_owner_main_process")
    required = {FIXTURE, GUARD}
    require(set(fields.pop("BindsTo").split()) == required
            and set(fields.pop("PartOf").split()) == required
            and required <= set(fields.pop("After").split())
            and fields == expected, "owner_unit_contract_mismatch")


def verify_fallback_unit():
    expected = {
        "Id": STOP, "Type": "oneshot", "User": "root", "Group": "root",
        "Restart": "no", "Delegate": "no", "KillMode": "control-group",
        "DropInPaths": "", "UnitFileState": "static", "NeedDaemonReload": "no",
        "FragmentPath": "/etc/systemd/system/" + STOP,
    }
    require(unit_properties(STOP, tuple(expected)) == expected,
            "close_only_unit_contract_mismatch")


class ServiceMonitor:
    """Main-thread watchdog progress, no detached heartbeat or restart.

    The systemd manager is the independent watchdog candidate. READY and
    WATCHDOG notifications are emitted only after a real owner iteration
    and fresh supervisor/reader evidence. A stalled fsync or polling
    operation cannot renew the watchdog.
    """
    def __init__(self, a):
        gate()
        require(a.get("systemd_owner_reviewed") is True, "owner_service_not_reviewed")
        self.a = a
        self.last_check = None
        self.ready = False
        self.failed = False
        self.anchor_pid = None
        self.anchor_fd = None
        self.lib = ctypes.CDLL("libsystemd.so.0")
        self.lib.sd_watchdog_enabled.argtypes = [ctypes.c_int,
                                                ctypes.POINTER(ctypes.c_uint64)]
        self.lib.sd_watchdog_enabled.restype = ctypes.c_int
        self.lib.sd_notify.argtypes = [ctypes.c_int, ctypes.c_char_p]
        self.lib.sd_notify.restype = ctypes.c_int
        interval = ctypes.c_uint64()
        require(self.lib.sd_watchdog_enabled(0, ctypes.byref(interval)) == 1
                and interval.value == WATCHDOG_US, "owner_watchdog_not_bound")

    def check(self, force=False):
        gate()
        require(not self.failed, "owner_monitor_latched")
        try:
            now = time.monotonic_ns()
            require(self.last_check is None or now >= self.last_check,
                    "owner_monitor_clock_rollback")
            if not force and self.last_check is not None and now - self.last_check < GUARD_INTERVAL_NS:
                return
            verify_guard(self.a)
            verify_owner_unit()
            verify_fallback_unit()
            props = unit_properties(FIXTURE, tuple(owned.UNIT_PROPERTIES) + ("MainPID",))
            pid = props.pop("MainPID")
            require(props == owned.UNIT_PROPERTIES and pid.isdecimal() and int(pid) > 1,
                    "fixture_anchor_not_active")
            pid = int(pid)
            if self.anchor_fd is None:
                self.anchor_fd = os.pidfd_open(pid)
                self.anchor_pid = pid
            require(pid == self.anchor_pid, "fixture_anchor_replaced")
            poller = select.poll()
            poller.register(self.anchor_fd, select.POLLIN)
            require(not poller.poll(0), "fixture_anchor_dead")
            base = Path("/proc") / str(pid)
            expected = (launcher.PYTHON, "-E", "-s", "-B",
                        str(launcher.INSTALL / "systemd_lifecycle_3a.py"), "anchor")
            require(base.joinpath("cgroup").read_text().splitlines() ==
                    ["0::" + ext.CGROUP_RELATIVE]
                    and base.joinpath("cmdline").read_bytes() ==
                    b"".join(p.encode() + b"\0" for p in expected)
                    and not poller.poll(0), "fixture_anchor_identity_changed")
            require(not os.path.lexists(launcher.PINS / ext.contain.LATCH),
                    "existing_containment_latch")
            self.last_check = time.monotonic_ns()
        except Exception:
            self.failed = True
            raise

    def progress(self, owner, supervisor, reader, boot, generation):
        gate()
        require(not owner.latched and not self.failed, "owner_progress_latched")
        self.check()
        now = time.monotonic_ns()
        heartbeat = supervisor.frames.heartbeat
        status = reader.stream.tick(now, boot, generation)
        require(not heartbeat.failed and heartbeat.last <= now
                and now - heartbeat.last < ext.SUPERVISOR_TIMEOUT_NS
                and status != "containment_required", "owner_progress_stale")
        if not heartbeat.seen or status != "fresh_readback_not_permission":
            require(not self.ready, "owner_readiness_lost")
            return
        payload = b"WATCHDOG=1" if self.ready else b"READY=1\nWATCHDOG=1"
        require(self.lib.sd_notify(0, payload) > 0, "owner_watchdog_notify_failed")
        self.ready = True

    def close(self):
        if self.anchor_fd is not None:
            os.close(self.anchor_fd)
            self.anchor_fd = None


def owner_service():
    """Fixed down-only owner candidate, never a link-up executor."""
    a = context("owner")
    require(a.get("systemd_owner_reviewed") is True
            and a.get("run_authorized") is True, "owner_service_not_reviewed")
    generation = a.get("lifecycle_generation")
    require(lab.integer(generation) and 0 < generation <= 2**63 - 1,
            "owner_generation_missing")
    launcher.verified_directory(launcher.PINS)
    # Boot-local exclusive admission; never remove or reuse in this service.
    lock = os.open(launcher.PINS / "owner.lock", os.O_WRONLY | os.O_CREAT
                   | os.O_EXCL | os.O_NOFOLLOW | os.O_CLOEXEC, 0o600)
    monitor = group = children = sink = None
    stopping = [False]

    def stop(_sig, _frame):
        stopping[0] = True

    try:
        signal.signal(signal.SIGTERM, stop)
        signal.signal(signal.SIGINT, stop)
        monitor = ServiceMonitor(a)
        monitor.check(force=True)
        group = ext.FixedGroup(lab.identity(os.stat(ext.CGROUP, follow_symlinks=False)))
        children = owned.OwnedChildren(a, group)
        sink = retention.LocalSink(a, generation)
        roles = owned.ROLES
        if a.get("inventory_stream_reviewed") is True:
            import inventory_stream_3a as inventory
            inventory.gate()
            require(a.get("offload_preparation_reviewed") is True
                    and a.get("inventory_tools_reviewed") is True
                    and a.get("inventory_offloads_reviewed") is True,
                    "offload_preflight_not_reviewed")
            # Admit persistent collectors last during startup, before READY,
            # never fork/verify_unit repeatedly from the watchdog loop.
            roles = roles + owned.INVENTORY_ROLES
        for role in roles:
            require(not stopping[0], "operator_stop_requested")
            monitor.check(force=True)
            children.start(role)
        # Existing down-phase reader may race baseline installation;
        # failure is containment, not a reason to relax readiness.
        retention.drive(a, group, (), children, sink, generation,
                        lambda: ("idle", None), lambda: stopping[0], monitor=monitor)
    except Exception:
        if children is not None:
            try:
                owned.bind(a, group, (), children).contain("uncertain")
            except Exception:
                pass  # independent systemd close-only fallback is mandatory
    finally:
        for item in (sink, group, monitor):
            if item is not None:
                item.close()
        os.close(lock)
    # Any end to the owner is a failure, not a restart or a healthy exit.
    return 1


def main(role):
    gate()
    require(role in ("anchor", "arm", "close-only", "owner"), "invalid_service_role")
    return {"anchor": anchor, "arm": arm, "close-only": close_only,
            "owner": owner_service}[role]()


if __name__ == "__main__":
    import sys
    try:
        gate()
        require(len(sys.argv) == 2, "invalid_service_arguments")
        # Use the canonical module identity for the loop's typed binding.
        sys.modules["systemd_lifecycle_3a"] = sys.modules[__name__]
        sys.exit(main(sys.argv[1]))
    except Exception:
        lab.emit("isolation_unverified_console_required")
        sys.exit(1)
