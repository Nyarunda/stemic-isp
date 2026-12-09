"""PR 5B: fixed owner-side operation and direct-child accounting.

Preparation only. No standalone service, process admission or systemd
installation. The final unit/cgroup binding must be separately reviewed.
"""
import os
from pathlib import Path
import time

import closed_only_3a as lab
import external_containment_3a as ext
import launcher_3a as launcher
import runtime_owner_3a as runtime
import readback_stream_3a as stream

EXECUTION_READY = False
ROLES = ("supervisor", "reader")
OPERATIONS = frozenset(("supervisor_start", "reader_start", "close_peers",
                        "terminate_group", "retain_readback", "reap_children"))
MAX_OPERATIONS = 32
REAP_NS = 2_000_000_000


def require(condition, reason):
    lab.require(condition, reason)


def gate():
    require(EXECUTION_READY, "preparation_only_execution_blocked")
    runtime.gate()


class Accounting:
    """Single-owner, monotonically sealed accounting; no reset or reuse."""
    def __init__(self):
        self.sealed = False
        self.uncertain = False
        self.active = {}
        self.children = {}
        self.used_roles = set()
        self.next_token = 1

    def seal(self):
        self.sealed = True

    def fail(self):
        self.seal()
        self.uncertain = True

    def begin(self, kind):
        require(kind in OPERATIONS and len(self.active) < MAX_OPERATIONS,
                "invalid_operation")
        require(kind not in ("supervisor_start", "reader_start")
                or not (self.sealed or self.uncertain), "admission_sealed")
        token = self.next_token
        self.next_token += 1
        self.active[token] = kind
        return token

    def finish(self, token, known):
        require(type(token) is int and token in self.active and type(known) is bool,
                "unknown_operation")
        if known:
            del self.active[token]
        else:
            # Unknown completion remains outstanding forever in this lifecycle.
            self.fail()

    def claim_role(self, role):
        require(not self.sealed and not self.uncertain and role in ROLES
                and role not in self.used_roles, "child_admission_refused")
        self.used_roles.add(role)

    def state(self):
        phase = "uncertain" if self.uncertain else "sealed" if self.sealed else "open"
        return (phase, len(self.active), len(self.children))


def fixed_plan(role):
    require(role in ROLES, "invalid_child_role")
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
        group.verify()
        self.group = group
        self.approval = a
        self.owner_pid = os.getpid()
        self.accounting = Accounting()

    def check_owner(self):
        require(os.getpid() == self.owner_pid
                and len(os.listdir("/proc/self/task")) == 1,
                "wrong_or_multithreaded_owner")

    def start(self, role):
        gate()
        self.check_owner()
        ext.contain.context(self.approval)
        self.accounting.claim_role(role)
        token = self.accounting.begin(role + "_start")
        descriptors = []
        child = None
        record = None
        try:
            self.group.verify()
            out_r, out_w = os.pipe2(os.O_CLOEXEC)
            descriptors.extend((out_r, out_w))
            go_r, go_w = os.pipe2(os.O_CLOEXEC)
            descriptors.extend((go_r, go_w))
            argv = fixed_plan(role)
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
            return record
        except BaseException:
            self.accounting.finish(token, False)
            # Closing the private barrier prevents a not-yet-admitted child
            # from executing. A possibly admitted child remains tracked for
            # fixed-group containment and exact direct-child reaping.
            raise
        finally:
            for fd in descriptors:
                os.close(fd)

    def bind_readers(self, boot, generation):
        gate()
        self.check_owner()
        require(set(self.accounting.children) == set(ROLES)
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
        deadline = time.monotonic_ns() + REAP_NS
        for role, record in list(self.accounting.children.items()):
            try:
                while not record["reaped"]:
                    pid, status = os.waitpid(record["pid"], os.WNOHANG)
                    if pid == record["pid"]:
                        record["reaped"] = True
                        break
                    require(pid == 0 and time.monotonic_ns() < deadline,
                            "owned_child_reap_timeout")
                    time.sleep(0.02)
                for key in ("pidfd", "pipe"):
                    if record[key] is not None:
                        os.close(record[key])
                        record[key] = None
                del self.accounting.children[role]
            except Exception:
                self.accounting.fail()
        return not self.accounting.children and not self.accounting.uncertain

    def state(self):
        self.check_owner()
        return self.accounting.state()

    def tracked(self, kind, operation):
        token = self.accounting.begin(kind)
        try:
            result = operation()
            self.accounting.finish(token, result is True)
            return result is True
        except BaseException:
            self.accounting.finish(token, False)
            raise


def bind(a, group, allowed, children):
    """Supply actual owner-side accounting to the conservative inspector."""
    gate()
    require(isinstance(children, OwnedChildren) and children.group is group,
            "wrong_owned_children_binding")
    children.check_owner()
    owner = runtime.bind_runtime_owner(a, group, allowed, children.state)
    close = owner.close_peers
    terminate = owner.terminate_group

    def tracked_close(reason):
        # Seal first, even if close raises or cannot be recorded.
        children.seal()
        # Cleanup proceeds even if accounting cannot reserve a token.
        try:
            token = children.accounting.begin("close_peers")
        except Exception:
            children.accounting.fail()
            close(reason)
            return False
        try:
            result = close(reason)
            children.accounting.finish(token, result is True)
            return result is True
        except BaseException:
            children.accounting.finish(token, False)
            raise

    def tracked_terminate():
        try:
            try:
                empty = children.tracked("terminate_group", terminate)
            except Exception:
                children.accounting.fail()
                empty = False
                # If accounting prevented the attempt, the external console
                # remains mandatory; do not retry a possibly completed kill.
        finally:
            reaped = children.tracked("reap_children", children.reap)
        return empty is True and reaped is True

    owner.close_peers = tracked_close
    owner.terminate_group = tracked_terminate
    return owner


def run():
    raise lab.Blocked("preparation_only_execution_blocked")


if __name__ == "__main__":
    run()
