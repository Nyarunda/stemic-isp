"""PR 5B: fixed owner-side operation and direct-child accounting.

Preparation only. No standalone service, process admission or systemd
installation. The final unit/cgroup binding must be separately reviewed.
"""
import os
import subprocess
import hashlib
import stat
from pathlib import Path
import time

import closed_only_3a as lab
import external_containment_3a as ext
import launcher_3a as launcher
import runtime_owner_3a as runtime
import readback_stream_3a as stream

EXECUTION_READY = False
ROLES = ("supervisor", "reader")
INVENTORY_ROLES = tuple("inventory:" + pin for pin in
                        ("resource.net", "left.net", "right.net",
                         "control-left.net", "control-right.net"))
import probe_evidence_3a as probe_evidence
import probe_udp_3a as probe_udp

WINDOW_ROLES = tuple("witness:" + case + ":" + phase
                     for case in probe_evidence.CASE_IDS for phase in probe_udp.PHASES
                     if phase != "denied" or probe_evidence.case_plan(case)["hook"] != "output")

ADMISSION_ROLES = ROLES + INVENTORY_ROLES + WINDOW_ROLES
OPERATIONS = frozenset(("supervisor_start", "reader_start", "close_peers",
                        "terminate_group", "retain_readback", "reap_children", "inventory_collect"))
OPERATIONS |= frozenset(role + "_start" for role in INVENTORY_ROLES + WINDOW_ROLES)
OPERATIONS |= frozenset(("witness_window", "trace_window"))
MAX_OPERATIONS = 32
REAP_NS = 2_000_000_000


def require(condition, reason):
    lab.require(condition, reason)


def gate():
    require(EXECUTION_READY, "preparation_only_execution_blocked")
    runtime.gate()


UNIT = "stemic-3a-fixture.service"
UNIT_PROPERTIES = {
    "Id": UNIT, "User": "root", "Group": "root", "Restart": "no",
    "Delegate": "no", "KillMode": "control-group", "Type": "exec",
    "ControlGroup": ext.CGROUP_RELATIVE, "ActiveState": "active",
    "FragmentPath": "/etc/systemd/system/" + UNIT, "DropInPaths": "",
    "UnitFileState": "static", "NeedDaemonReload": "no",
}


def check_unit_properties(text):
    require(isinstance(text, str) and len(text) <= 8192, "invalid_unit_readback")
    fields = {}
    for line in text.splitlines():
        key, sep, value = line.partition("=")
        require(sep == "=" and key in UNIT_PROPERTIES and key not in fields,
                "invalid_unit_readback")
        fields[key] = value
    require(fields == UNIT_PROPERTIES, "fixture_unit_contract_mismatch")


def verify_unit(a, group):
    """Read-only fixed systemd contract; no service installation or control.

    The final reviewed anchor unit and independent stop ordering are
    still required. A property snapshot does not prove those semantics.
    """
    gate()
    require(a.get("systemd_fixture_reviewed") is True, "fixture_unit_not_reviewed")
    group.verify()
    path = Path(UNIT_PROPERTIES["FragmentPath"])
    launcher.verified_directory(path.parent)
    info = path.lstat()
    require(lab.root_owned(info, stat.S_ISREG) and info.st_nlink == 1,
            "unsafe_fixture_unit")
    digest = a.get("fixture_unit_sha256")
    require(isinstance(digest, str) and len(digest) == 64
            and hashlib.sha256(path.read_bytes()).hexdigest() == digest,
            "fixture_unit_digest_mismatch")
    result = subprocess.run(
        ["/usr/bin/systemctl", "show", "--no-pager",
         "--property=" + ",".join(UNIT_PROPERTIES), UNIT],
        text=True, capture_output=True, timeout=5, close_fds=True, cwd="/",
        env={"PATH": "/usr/sbin:/usr/bin", "LC_ALL": "C"})
    require(result.returncode == 0, "fixture_unit_readback_failed")
    check_unit_properties(result.stdout)
    # Local import avoids circular module initialization. Admission requires
    # the independently armed guard and every reviewed unit fragment.
    import systemd_lifecycle_3a as systemd
    systemd.verify_guard(a)
    require(not os.path.lexists(launcher.PINS / ext.contain.LATCH),
            "existing_containment_latch")
    group.verify()


class Accounting:
    """Single-owner, monotonically sealed accounting; no reset or reuse."""
    def __init__(self):
        self.sealed = False
        self.uncertain = False
        self.active = {}
        self.unknown = set()
        self.children = {}
        self.used_roles = set()
        self.used_window_nonces = set()
        self.trace_transport = None
        self.next_token = 1

    def seal(self):
        self.sealed = True

    def fail(self):
        self.seal()
        self.uncertain = True

    def begin(self, kind):
        require(kind in OPERATIONS and len(self.active) < MAX_OPERATIONS,
                "invalid_operation")
        require(kind not in ({role + "_start" for role in ADMISSION_ROLES} | {"witness_window", "trace_window"})
                or not (self.sealed or self.uncertain), "admission_sealed")
        token = self.next_token
        self.next_token += 1
        self.active[token] = kind
        return token

    def finish(self, token, known):
        require(type(token) is int and token in self.active and type(known) is bool,
                "unknown_operation")
        require(token not in self.unknown, "uncertain_operation_cannot_complete")
        if known:
            del self.active[token]
        else:
            # Unknown completion remains outstanding forever in this lifecycle.
            self.unknown.add(token)
            self.fail()

    def claim_role(self, role):
        require(not self.sealed and not self.uncertain and role in ADMISSION_ROLES
                and role not in self.used_roles, "child_admission_refused")
        self.used_roles.add(role)

    def reserve_window(self, role, nonce):
        """Reserve one case/phase and globally unique nonce for this lifecycle."""
        require(role in WINDOW_ROLES and isinstance(nonce, str)
                and len(nonce) == 32 and all(c in "0123456789abcdef" for c in nonce)
                and nonce not in self.used_window_nonces
                and not any(r in self.children for r in WINDOW_ROLES)
                and not {"witness_window", "trace_window"}.intersection(self.active.values())
                and self.trace_transport is None
                and len(self.active) <= MAX_OPERATIONS - 2,
                "witness_window_reservation_refused")
        self.claim_role(role)
        self.used_window_nonces.add(nonce)
        return self.begin("witness_window")

    def reserve_trace(self, role, nonce):
        """Reserve a denied OUTPUT role, without permitting generic start()."""
        from owned_witness_3a import TRACE_ROLES
        require(not self.sealed and not self.uncertain and role in TRACE_ROLES
                and role not in self.used_roles and isinstance(nonce, str)
                and len(nonce) == 32 and all(c in "0123456789abcdef" for c in nonce)
                and nonce not in self.used_window_nonces
                and self.trace_transport is None
                and not any(r in self.children for r in INVENTORY_ROLES + WINDOW_ROLES + TRACE_ROLES)
                and not {"witness_window", "trace_window"}.intersection(self.active.values())
                and len(self.active) <= MAX_OPERATIONS - 2,
                "trace_window_reservation_refused")
        self.used_roles.add(role)
        self.used_window_nonces.add(nonce)
        return self.begin("trace_window")

    def state(self):
        phase = "uncertain" if self.uncertain else "sealed" if self.sealed else "open"
        return (phase, len(self.active), len(self.children))


def fixed_plan(role):
    require(role in ROLES + INVENTORY_ROLES, "invalid_child_role")
    if role in INVENTORY_ROLES:
        return (launcher.PYTHON, "-E", "-s", "-B",
                str(launcher.INSTALL / "inventory_collector_3a.py"), role.split(":", 1)[1])
    if role == "supervisor":
        return (launcher.PYTHON, "-E", "-s", "-B",
                str(launcher.INSTALL / "contain_3a.py"))
    return stream.launch_plan("down")


class OwnedChildren:
    """Direct children created by this owner, never adopted by numeric PID.

    The gated launch candidate uses a private startup barrier and the
    exact independently pinned fixture cgroup. No child executes its
    fixed program until membership is checked. No arbitrary argv.
    """
    def __init__(self, a, group):
        gate()
        ext.contain.context(a)
        require(a.get("owned_process_reviewed") is True, "owned_process_not_reviewed")
        require(isinstance(group, ext.FixedGroup), "invalid_owned_group")
        verify_unit(a, group)
        self.group = group
        self.approval = a
        self.owner_pid = os.getpid()
        self.accounting = Accounting()
        self.runtime_owner = None

    def check_owner(self):
        require(os.getpid() == self.owner_pid
                and len(os.listdir("/proc/self/task")) == 1,
                "wrong_or_multithreaded_owner")

    def start(self, role, *, window=None):
        gate()
        self.check_owner()
        ext.contain.context(self.approval)
        if role in INVENTORY_ROLES:
            import inventory_stream_3a as inventory
            inventory.gate()
            require(self.approval.get("inventory_collector_reviewed") is True
                    and self.approval.get("inventory_stream_reviewed") is True,
                    "inventory_not_approved")
        argv = None
        window_token = None
        if role in WINDOW_ROLES:
            import owned_witness_3a as witness_window
            witness_window.gate()
            require(isinstance(window, tuple) and len(window) == 3,
                    "missing_fixed_witness_window")
            expected, argv = witness_window.fixed_argv(self.approval, *window)
            require(expected == role and not any(r in self.accounting.children
                        for r in INVENTORY_ROLES + WINDOW_ROLES)
                    and window[2] not in self.accounting.used_window_nonces,
                    "witness_window_admission_refused")
            # The phase controller is not implemented. This mandatory
            # interlock refuses before any reservation, pipe or fork.
            witness_window.require_phase_handoff()
            window_token = self.accounting.reserve_window(role, window[2])
        else:
            require(window is None, "unexpected_window_arguments")
            self.accounting.claim_role(role)
        token = self.accounting.begin(role + "_start")
        descriptors = []
        child = None
        record = None
        try:
            verify_unit(self.approval, self.group)
            out_r, out_w = os.pipe2(os.O_CLOEXEC)
            descriptors.extend((out_r, out_w))
            go_r, go_w = os.pipe2(os.O_CLOEXEC)
            descriptors.extend((go_r, go_w))
            argv = fixed_plan(role) if argv is None else argv
            started = time.monotonic_ns()
            child = os.fork()
            if child == 0:
                try:
                    os.close(out_r)
                    os.close(go_w)
                    # EOF or wrong byte means no execution.
                    if os.read(go_r, 1) != b"G":
                        os._exit(1)
                    os.close(go_r)
                    null = os.open("/dev/null", os.O_RDWR | os.O_CLOEXEC)
                    os.dup2(null, 0)
                    os.dup2(out_w, 1)
                    os.dup2(null, 2)
                    launcher.close_extra_descriptors()
                    os.chdir("/")
                    os.execve(argv[0], argv, {"PATH": "/usr/sbin:/usr/bin", "LC_ALL": "C"})
                except BaseException:
                    os._exit(1)
            # Track the direct unreaped child before any further fallible call.
            record = {"pid": child, "pidfd": None, "pipe": None, "started_ns": started,
                      "reaped": False}
            if window_token is not None:
                record.update(window_nonce=window[2], window_token=window_token)
            self.accounting.children[role] = record
            for fd in (out_w, go_r):
                os.close(fd)
                descriptors.remove(fd)
            record["pidfd"] = os.pidfd_open(child)
            record["pipe"] = out_r
            descriptors.remove(out_r)
            os.set_blocking(out_r, False)
            self.group.verify()
            target = os.open("cgroup.procs", os.O_WRONLY | os.O_CLOEXEC | os.O_NOFOLLOW,
                             dir_fd=self.group.fd)
            try:
                value = str(child).encode("ascii")
                require(os.write(target, value) == len(value), "child_group_move_uncertain")
            finally:
                os.close(target)
            self.group.verify()
            require(Path(f"/proc/{child}/cgroup").read_text().splitlines()
                    == ["0::" + ext.CGROUP_RELATIVE], "child_group_mismatch")
            require(os.write(go_w, b"G") == 1, "child_start_uncertain")
            os.close(go_w)
            descriptors.remove(go_w)
            self.accounting.finish(token, True)
            return role
        except BaseException:
            if token in self.accounting.active and token not in self.accounting.unknown:
                self.accounting.finish(token, False)
            else:
                self.accounting.fail()
            if window_token is not None and window_token in self.accounting.active:
                self.accounting.finish(window_token, False)
            # Closing the private barrier prevents a not-yet-admitted child
            # from executing. A possibly admitted child remains tracked for
            # fixed-group containment and exact direct-child reaping.
            raise
        finally:
            for fd in descriptors:
                os.close(fd)

    def prepare_trace(self, case, nonce):
        """Owned transport only; admission still refuses before allocation."""
        gate()
        import confined_trace_3a as trace
        trace.require_phase_handoff()
        return trace.OwnedTracePipes(self, case, nonce)

    def bind_readers(self, boot, generation):
        gate()
        self.check_owner()
        expected = ROLES + INVENTORY_ROLES if self.approval.get("inventory_stream_reviewed") is True else ROLES
        require(set(self.accounting.children) == set(expected)
                and not self.accounting.sealed and not self.accounting.uncertain,
                "owned_roles_incomplete")
        supervisor = self.accounting.children["supervisor"]
        reader = self.accounting.children["reader"]
        return (
            runtime.SupervisorPipe(supervisor["pipe"], supervisor["pidfd"],
                                   supervisor["started_ns"]),
            stream.BoundReader(stream.Stream("down", boot, generation,
                                              reader["started_ns"]),
                               reader["pipe"], reader["pidfd"]),
        )

    def seal(self):
        self.accounting.seal()

    def reap(self):
        """Reap only exact owned direct children, after close/group stop.

        No arbitrary PID signal, no assumption that pidfd readiness or an
        empty group is sufficient. A timeout retains the child record.
        """
        gate()
        self.check_owner()
        require(self.accounting.sealed, "admission_not_sealed")
        from owned_witness_3a import TRACE_ROLES
        deadline = time.monotonic_ns() + REAP_NS
        for role, record in list(self.accounting.children.items()):
            try:
                if role in TRACE_ROLES:
                    # Trace children never fall back to numeric-PID waits.
                    import confined_trace_3a as trace
                    transport = record.get("trace_transport")
                    require(transport is self.accounting.trace_transport
                            and transport is not None
                            and transport.record is record
                            and transport.pid == record["pid"]
                            and not record.get("close_uncertain"),
                            "trace_reap_unbound")
                    fd = record["pidfd"]
                    if fd is not None:
                        while not record["reaped"]:
                            require(trace.verify_pidfd(fd, record["pid"])
                                    == transport.pidfd_identity,
                                    "trace_reap_identity_changed")
                            status = os.waitid(os.P_PIDFD, fd, os.WEXITED | os.WNOHANG)
                            if status is not None:
                                require(status.si_pid == record["pid"],
                                        "trace_reap_wrong_child")
                                record["reaped"] = True
                                break
                            require(time.monotonic_ns() < deadline,
                                    "owned_child_reap_timeout")
                            time.sleep(0.02)
                        require(trace.verify_pidfd(fd, record["pid"], reaped=True)
                                == transport.pidfd_identity,
                                "trace_reap_close_identity_changed")
                    require(record["reaped"] and record["pipe"] is None,
                            "trace_reap_incomplete")
                else:
                    while not record["reaped"]:
                        pid, status = os.waitpid(record["pid"], os.WNOHANG)
                        if pid == record["pid"]:
                            record["reaped"] = True
                            break
                        require(pid == 0 and time.monotonic_ns() < deadline,
                                "owned_child_reap_timeout")
                        time.sleep(0.02)
                require(not record.get("close_uncertain"), "owned_close_uncertain")
                for key in ("pidfd", "pipe"):
                    fd = record[key]
                    if fd is not None:
                        # Relinquish the number before close: an error may
                        # mean the descriptor was already released.
                        record[key] = None
                        try:
                            os.close(fd)
                        except BaseException:
                            record["close_uncertain"] = True
                            raise
                del self.accounting.children[role]
            except Exception:
                self.accounting.fail()
        # Even a transport whose child never started must be closed. A failed
        # trace remains outstanding and can never count as a successful drain.
        transport = self.accounting.trace_transport
        if transport is not None:
            try:
                transport.abort()
            except Exception:
                self.accounting.fail()
        return (not self.accounting.children and self.accounting.trace_transport is None
                and not self.accounting.uncertain)

    def state(self):
        self.check_owner()
        return self.accounting.state()

    def tracked(self, kind, operation):
        gate()
        self.check_owner()
        try:
            token = self.accounting.begin(kind)
        except Exception:
            self.accounting.fail()
            if kind in ("close_peers", "terminate_group", "reap_children"):
                # Accounting failure must not prevent safety cleanup.
                operation()
                return False
            raise
        try:
            result = operation()
            self.accounting.finish(token, result is True)
            return result is True
        except BaseException:
            if token in self.accounting.active and token not in self.accounting.unknown:
                self.accounting.finish(token, False)
            else:
                self.accounting.fail()
            raise


def bind(a, group, allowed, children):
    """Supply actual owner-side accounting to the conservative inspector."""
    gate()
    require(isinstance(children, OwnedChildren) and children.group is group
            and children.approval == a,
            "wrong_owned_children_binding")
    children.check_owner()
    require(getattr(children, "runtime_owner", None) is None, "runtime_owner_already_bound")
    owner = runtime.bind_runtime_owner(a, group, allowed, children.state)
    close = owner.close_peers
    terminate = owner.terminate_group

    def tracked_close(reason):
        children.seal()
        return children.tracked("close_peers", lambda: close(reason))

    def tracked_terminate():
        empty = False
        try:
            empty = children.tracked("terminate_group", terminate)
        finally:
            reaped = children.tracked("reap_children", children.reap)
        return empty is True and reaped is True

    owner.close_peers = tracked_close
    owner.terminate_group = tracked_terminate
    children.runtime_owner = owner
    return owner


def run():
    raise lab.Blocked("preparation_only_execution_blocked")


if __name__ == "__main__":
    run()
