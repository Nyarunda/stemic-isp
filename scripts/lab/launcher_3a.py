"""3A role launcher candidate; no execution authorization.

Fixed local installation and pre-provisioned namespace pins only.
No interface creation, route changes, link raising, host policy changes,
generic exec interface, automatic restart, or grant path.
"""
import argparse
import ctypes as C
import errno
import fcntl
import hashlib
import os
from pathlib import Path
import socket
import stat
import sys

import closed_only_3a as lab
import ipv6_linklocal_3a as ipv6

EXECUTION_READY = False
INSTALL = Path("/opt/stemic-lab/3a")
PINS = Path("/run/stemic-lab/3a")
PYTHON = "/usr/bin/python3"
NS_GET_PARENT = 0xB702
CLONE_NEWUSER = 0x10000000
CLONE_NEWNET = 0x40000000
NAMESPACE_FLAGS = (0x00020000, 0x02000000, 0x04000000, 0x08000000,
                   0x10000000, 0x20000000, 0x40000000, 0x00000080)
PR_CAPBSET_DROP = 24
PR_SET_KEEPCAPS = 8
PR_SET_NO_NEW_PRIVS = 38
PR_CAP_AMBIENT = 47
PR_CAP_AMBIENT_RAISE = 2
PR_CAP_AMBIENT_CLEAR_ALL = 4
CAP_NET_ADMIN = 12
# Apply before enabling IPv6, only to pinned, down resource veths.
IPV6_VALUES = (
    ("accept_ra", 0), ("autoconf", 0), ("accept_redirects", 0),
    ("router_solicitations", 0), ("addr_gen_mode", 0), ("disable_ipv6", 0),
)
VETH = ("sl3a_left", "sl3a_right")
TASKS = ("configure", "enforcer", "readback", "observer",
         "ipv6-down", "ipv6-up")


def require(condition, reason):
    lab.require(condition, reason)


def plan(task):
    """Fixed task-to-executable and privilege mapping, no user argv."""
    require(task in TASKS, "unknown_launcher_task")
    if task == "configure":
        return None
    if task.startswith("ipv6-"):
        role = "readback"
        script = "ipv6_linklocal_3a.py"
        argument = task.split("-", 1)[1]
    else:
        role, script, argument = task, "closed_only_3a.py", task
    cap = CAP_NET_ADMIN if role in ("enforcer", "readback") else None
    argv = (PYTHON, "-E", "-s", "-B", str(INSTALL / script), argument)
    return role, cap, argv


def validate_mapping(a):
    lab.validate_approval(a, "enforcer")
    require(a.get("peer_pins_reviewed") is True
            and a.get("local_install_reviewed") is True
            and a.get("launcher_reviewed") is True, "launcher_review_missing")
    roles = a["roles"]
    for field in ("host_gid", "host_uid", "uid", "gid"):
        values = [roles[role][field] for role in lab.ROLES]
        require(all(lab.integer(x) and 0 < x < 2**32 - 1 for x in values)
                and len(set(values)) == len(lab.ROLES), "invalid_role_mapping")
    for key in ("launcher_sha256", "worker_sha256", "ipv6_fixture_sha256"):
        value = a[key]
        require(isinstance(value, str) and len(value) == 64
                and all(c in "0123456789abcdef" for c in value),
                "invalid_install_digest")


def mapping_matches(text, expected):
    """Accept exactly root-to-root plus the three approved singleton IDs."""
    rows = [tuple(map(int, line.split())) for line in text.splitlines()]
    return (len(rows) == len(expected)
            and all(len(row) == 3 and row[2] == 1 for row in rows)
            and set(rows) == {(inner, outer, 1) for inner, outer in expected})


def verified_directory(path):
    # All ancestors must be real root-owned directories, never symlinks.
    for part in (path, *path.parents):
        require(lab.root_owned(part.lstat(), stat.S_ISDIR), "unsafe_install_directory")


def verify_install(a):
    verified_directory(INSTALL)
    for name, digest in (
        ("launcher_3a.py", a["launcher_sha256"]),
        ("closed_only_3a.py", a["worker_sha256"]),
        ("ipv6_linklocal_3a.py", a["ipv6_fixture_sha256"]),
    ):
        path = INSTALL / name
        info = path.lstat()
        require(lab.root_owned(info, stat.S_ISREG) and info.st_nlink == 1,
                "unsafe_install_file")
        require(hashlib.sha256(path.read_bytes()).hexdigest() == digest,
                "install_digest_mismatch")
    require(Path(__file__).resolve() == INSTALL / "launcher_3a.py",
            "wrong_launcher_location")


def check_initial_context(a):
    require(os.getresuid() == (0, 0, 0) and os.getresgid() == (0, 0, 0),
            "operator_root_required")
    require(os.environ.get("CI") is None and os.environ.get("GITHUB_ACTIONS") is None,
            "ci_execution_refused")
    require(os.uname().release == lab.KERNEL, "kernel_mismatch")
    release = Path("/etc/os-release").read_text().splitlines()
    require('VERSION_ID="24.04"' in release and 'ID=ubuntu' in release,
            "os_mismatch")
    require(Path("/etc/machine-id").read_text().strip() == a["machine_id"]
            and Path("/proc/sys/kernel/random/boot_id").read_text().strip() == a["boot_id"],
            "host_or_boot_mismatch")
    for kind in ("user", "net"):
        require(lab.identity(os.stat("/proc/self/ns/" + kind)) == a["host_" + kind + "_ns"],
                "unexpected_initial_namespace")
        require(lab.identity(os.stat("/proc/1/ns/" + kind)) == a["host_" + kind + "_ns"],
                "unexpected_host_pid1_namespace")
    verify_install(a)
    for fd in (0, 1, 2):
        info = os.fstat(fd)
        require(stat.S_ISFIFO(info.st_mode) or stat.S_ISREG(info.st_mode)
                or (stat.S_ISCHR(info.st_mode)
                    and info.st_rdev == os.stat("/dev/null").st_rdev),
                "unsafe_stdio")


def libc():
    lib = C.CDLL("libc.so.6", use_errno=True)
    lib.setns.argtypes = [C.c_int, C.c_int]
    lib.setns.restype = C.c_int
    lib.prctl.argtypes = [C.c_int, C.c_ulong, C.c_ulong, C.c_ulong, C.c_ulong]
    lib.prctl.restype = C.c_int
    return lib


def checked(result, reason):
    require(result == 0, reason)


def prctl(lib, option, arg=0, arg2=0):
    checked(lib.prctl(option, arg, arg2, 0, 0), "prctl_failed")


def open_pin(name, identity):
    fd = os.open(PINS / name, os.O_RDONLY | os.O_CLOEXEC | os.O_NOFOLLOW)
    try:
        require(lab.identity(os.fstat(fd)) == identity, "namespace_pin_mismatch")
        return fd
    except BaseException:
        os.close(fd)
        raise


def enter_resource(a, lib):
    verified_directory(PINS)
    userfd = open_pin("resource.user", a["resource_user_ns"])
    try:
        netfd = open_pin("resource.net", a["resource_net_ns"])
        try:
            parent = fcntl.ioctl(userfd, NS_GET_PARENT)
            try:
                require(lab.identity(os.fstat(parent)) == a["host_user_ns"],
                        "wrong_user_namespace_parent")
            finally:
                os.close(parent)
            owner = fcntl.ioctl(netfd, lab.NS_GET_USERNS)
            try:
                require(lab.identity(os.fstat(owner)) == a["resource_user_ns"],
                        "network_owner_mismatch")
            finally:
                os.close(owner)
            checked(lib.setns(userfd, CLONE_NEWUSER), "user_namespace_entry_failed")
            checked(lib.setns(netfd, CLONE_NEWNET), "net_namespace_entry_failed")
        finally:
            os.close(netfd)
    finally:
        os.close(userfd)
    lab.check_namespace(a)
    for key in ("uid", "gid"):
        expected = [(0, 0)] + [
            (a["roles"][r][key], a["roles"][r]["host_" + key])
            for r in lab.ROLES
        ]
        require(mapping_matches(Path("/proc/self/" + key + "_map").read_text(),
                                expected), "namespace_id_mapping_mismatch")


def configure_ipv6(a):
    """Provisioner phase: never configure all/default/lo/eth0 or raise links."""
    lab.check_namespace(a)
    lab.topology(a, down=True)
    require(lab.empty_rules(lab.rules(a)), "nonempty_ruleset_refused")
    for name in VETH:
        for key, value in IPV6_VALUES:
            # Recheck namespace and exact pinned/down topology before writes.
            lab.check_namespace(a)
            lab.topology(a, down=True)
            path = Path("/proc/sys/net/ipv6/conf", name, key)
            fd = os.open(path, os.O_WRONLY | os.O_NOFOLLOW | os.O_CLOEXEC)
            try:
                data = (str(value) + "\n").encode("ascii")
                require(os.write(fd, data) == len(data), "partial_sysctl_write")
            finally:
                os.close(fd)
            require(int(path.read_text().strip()) == value, "sysctl_readback_mismatch")
    lab.topology(a, down=True)
    lab.check_namespace(a)
    require(lab.empty_rules(lab.rules(a)), "nonempty_ruleset_refused")
    for name in VETH:
        for key, value in IPV6_VALUES:
            require(int(Path("/proc/sys/net/ipv6/conf", name, key).read_text().strip())
                    == value, "sysctl_readback_mismatch")
    lab.emit("resource_ipv6_settings_verified_links_down")


class CapHeader(C.Structure):
    _fields_ = [("version", C.c_uint32), ("pid", C.c_int)]


class CapData(C.Structure):
    _fields_ = [("effective", C.c_uint32), ("permitted", C.c_uint32),
                ("inheritable", C.c_uint32)]


def set_caps(lib, cap):
    header = CapHeader(0x20080522, 0)
    data = (CapData * 2)()
    if cap is not None:
        mask = 1 << cap
        data[0] = CapData(mask, mask, mask)
    lib.capset.argtypes = [C.POINTER(CapHeader), C.POINTER(CapData)]
    lib.capset.restype = C.c_int
    checked(lib.capset(C.byref(header), data), "capset_failed")


def drop_identity(a, role, cap, lib):
    r = a["roles"][role]
    last_cap = int(Path("/proc/sys/kernel/cap_last_cap").read_text())
    require(CAP_NET_ADMIN <= last_cap <= 63, "unexpected_capability_range")
    # Drop bounding privileges while child-root still holds SETPCAP.
    for index in range(last_cap + 1):
        if index != cap:
            prctl(lib, PR_CAPBSET_DROP, index)
    prctl(lib, PR_CAP_AMBIENT, PR_CAP_AMBIENT_CLEAR_ALL)
    prctl(lib, PR_SET_KEEPCAPS, 1)
    os.setgroups([])
    os.setresgid(r["gid"], r["gid"], r["gid"])
    os.setresuid(r["uid"], r["uid"], r["uid"])
    set_caps(lib, cap)
    if cap is not None:
        prctl(lib, PR_CAP_AMBIENT, PR_CAP_AMBIENT_RAISE, cap)
    prctl(lib, PR_SET_KEEPCAPS, 0)
    prctl(lib, PR_SET_NO_NEW_PRIVS, 1)


class ArgCmp(C.Structure):
    _fields_ = [("arg", C.c_uint), ("op", C.c_int),
                ("datum_a", C.c_uint64), ("datum_b", C.c_uint64)]


def sandbox_spec():
    """Pure seccomp rule specification. Only netlink sockets for workers."""
    deny = ("unshare", "setns", "mount", "umount2", "pivot_root", "chroot",
            "open_tree", "move_mount", "fsopen", "fsconfig", "fsmount",
            "mount_setattr", "fspick", "ptrace", "process_vm_readv",
            "process_vm_writev", "pidfd_getfd", "bpf", "io_uring_setup",
            "io_uring_enter", "io_uring_register", "kexec_load",
            "kexec_file_load", "init_module", "finit_module", "delete_module",
            "reboot", "swapon", "swapoff", "keyctl", "add_key", "request_key",
            "capset", "setuid", "setgid", "setreuid", "setregid",
            "setresuid", "setresgid", "setfsuid", "setfsgid", "setgroups",
            "socketpair", "userfaultfd")
    rules = [(name, errno.EPERM, ()) for name in deny]
    # clone3 flags live in pointed-to memory; force libc's ordinary clone
    # fallback instead of pretending seccomp can inspect that structure.
    rules.append(("clone3", errno.ENOSYS, ()))
    rules.extend(("clone", errno.EPERM, ((0, 7, flag, flag),))
                 for flag in NAMESPACE_FLAGS)
    # SCMP_CMP_NE = 1. No AF_INET, AF_INET6, AF_PACKET or AF_UNIX sockets.
    rules.append(("socket", errno.EPERM, ((0, 1, socket.AF_NETLINK, 0),)))
    return rules


def install_sandbox():
    sec = C.CDLL("libseccomp.so.2", use_errno=True)
    sec.seccomp_init.argtypes = [C.c_uint32]
    sec.seccomp_init.restype = C.c_void_p
    sec.seccomp_release.argtypes = [C.c_void_p]
    sec.seccomp_syscall_resolve_name.argtypes = [C.c_char_p]
    sec.seccomp_syscall_resolve_name.restype = C.c_int
    sec.seccomp_rule_add_array.argtypes = [
        C.c_void_p, C.c_uint32, C.c_int, C.c_uint, C.POINTER(ArgCmp)]
    sec.seccomp_rule_add_array.restype = C.c_int
    sec.seccomp_load.argtypes = [C.c_void_p]
    sec.seccomp_load.restype = C.c_int
    ctx = sec.seccomp_init(0x7FFF0000)  # SCMP_ACT_ALLOW with explicit deny rules
    require(bool(ctx), "seccomp_init_failed")
    try:
        for name, error, comparisons in sandbox_spec():
            number = sec.seccomp_syscall_resolve_name(name.encode("ascii"))
            require(number >= 0, "unknown_seccomp_syscall")
            array = (ArgCmp * len(comparisons))(
                *(ArgCmp(*comparison) for comparison in comparisons))
            checked(sec.seccomp_rule_add_array(
                ctx, 0x00050000 | error, number, len(array), array),
                "seccomp_rule_failed")
        checked(sec.seccomp_load(ctx), "seccomp_load_failed")
    finally:
        sec.seccomp_release(ctx)


def close_extra_descriptors():
    for name in os.listdir("/proc/self/fd"):
        fd = int(name)
        if fd > 2:
            try:
                os.close(fd)
            except OSError as exc:
                require(exc.errno == errno.EBADF, "descriptor_close_failed")


def verify_role(a, role, cap):
    r = a["roles"][role]
    status = dict(line.split(":", 1) for line in Path("/proc/self/status").read_text()
                  .splitlines() if ":" in line)
    mask = 0 if cap is None else 1 << cap
    require(all(int(status[k].strip(), 16) == mask
                for k in ("CapInh", "CapPrm", "CapEff", "CapBnd", "CapAmb")),
            "role_capability_mismatch")
    require(os.getresuid() == (r["uid"],) * 3
            and os.getresgid() == (r["gid"],) * 3 and not os.getgroups(),
            "role_identity_mismatch")
    require(status["NoNewPrivs"].strip() == "1" and status["Seccomp"].strip() == "2",
            "role_sandbox_missing")
    lab.check_namespace(a)


def launch(task):
    require(EXECUTION_READY and lab.EXECUTION_READY and ipv6.EXECUTION_READY,
            "preparation_only_execution_blocked")
    selected = plan(task)
    # Do not trust an import from an arbitrary checkout. The operator must
    # start this from the root-controlled installed package with -E -s -B.
    verified_directory(INSTALL)
    require(Path(__file__).resolve() == INSTALL / "launcher_3a.py",
            "wrong_launcher_location")
    a = lab.read_approval()
    validate_mapping(a)
    check_initial_context(a)
    lib = libc()
    enter_resource(a, lib)
    if selected is None:
        configure_ipv6(a)
        return
    role, cap, argv = selected
    if task.startswith("ipv6-"):
        require(a.get("ipv6_fixture_authorized") is True, "fixture_not_approved")
    # The launcher does not bring up links or claim containment. Initial
    # enforcer launch must see the approved down/empty fixture.
    if role == "enforcer":
        lab.topology(a, down=True)
        require(lab.empty_rules(lab.rules(a)), "nonempty_ruleset_refused")
        for name in VETH:
            for key, value in IPV6_VALUES:
                require(int(Path("/proc/sys/net/ipv6/conf", name, key).read_text().strip())
                        == value, "ipv6_setup_not_verified")
    os.chdir("/")
    drop_identity(a, role, cap, lib)
    install_sandbox()
    verify_role(a, role, cap)
    close_extra_descriptors()
    os.execve(PYTHON, argv, {"PATH": "/usr/sbin:/usr/bin", "LC_ALL": "C"})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("task", choices=TASKS)
    args = parser.parse_args()
    try:
        launch(args.task)
    except lab.Blocked as exc:
        lab.emit("containment_required", reason=str(exc))
        return 1
    except (OSError, ValueError, KeyError, TypeError, AttributeError, OverflowError):
        lab.emit("containment_required", reason="launcher_unverified_or_uncertain")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
